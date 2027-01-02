//! Pure-Rust machine-checked evidence-grading verifier for `wordcraft-validate`.
//!
//! Validates `RULES ∪ SITE_GRADES ∪ DOCTYPE_CELLS` against the parallel `PROVENANCE` table
//! and the typed run records in `corpus/evidence.json` (joining strictly on registry IDs and
//! typed enum fields; never parsing or matching against human prose). No external interpreters
//! are invoked; anchored fixture membership is verified against Git.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Component, Path, PathBuf};
use std::process::Command;

use serde::{Deserialize, Serialize};

use crate::grades::{RULES, RuleSpec, SITE_GRADES, SiteGrade};
use crate::{DOCTYPE_CELLS, DoctypeCell, DoctypeFormKey, DoctypeRole, Evidence, Severity};

const EVIDENCE_JSON: &str = include_str!("../corpus/evidence.json");
const RECORD_MANIFEST: &str = include_str!("../corpus/evidence-record-sha256.json");
const GRADES_RS: &str = include_str!("grades.rs");

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize, Serialize)]
pub(crate) enum Consumer {
    #[serde(rename = "WordWeb")]
    Web,
    #[serde(rename = "WordWindows")]
    Windows,
    #[serde(rename = "WordMac")]
    Mac,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
pub(crate) enum Outcome {
    RefusedOpen,
    RefusedEdit,
    /// Consumer presented a recovery/repair prompt (e.g. Word for Mac desktop recovery prompt).
    RecoveryPrompt,
    CorruptionBanner,
    HangOrTimeout,
    SilentContentLoss,
    /// Consumer opened cleanly and preserved visible text, but silently dropped markup semantics
    /// (e.g. `25-move-unpaired`: move demoted to plain text). Judgeable Warning-tier outcome,
    /// distinct from `Tolerated` and not adverse for Error/Corrupt.
    SilentSemanticLoss,
    Tolerated,
    NotJudgeable,
}

impl Outcome {
    fn is_adverse(self) -> bool {
        matches!(
            self,
            Self::RefusedOpen | Self::RefusedEdit | Self::RecoveryPrompt | Self::CorruptionBanner | Self::HangOrTimeout | Self::SilentContentLoss
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
pub(crate) enum Control {
    Clean,
    /// Matched control still refused editing for a different reason (e.g. unsupported-feature
    /// refusal on `w:customXml` in `small-valid.docx`). Does not satisfy I1b's Clean-control rule.
    RefusedDifferentReason,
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
    // The validator establishes the violation. Historical probes retain the existing severity
    // while a reproducible consumer attestation is pending.
    PendingAttestation { probes: &'static [&'static str], isolation: Isolation, spec: Option<&'static str> },
    Spec { citation: &'static str, tolerated_probes: &'static [&'static str] },
    Construction { kind: ConstructionKind, why: &'static str },
    Inferred { rationale: &'static str, field_report: Option<&'static str> },
    Interim { owes: &'static str, added: &'static str, spec: Option<&'static str> },
}

impl Basis {
    fn label(self) -> &'static str {
        match self {
            Self::Measured { .. } => "Measured",
            Self::PendingAttestation { .. } => "PendingAttestation",
            Self::Spec { .. } => "Spec",
            Self::Construction { .. } => "Construction",
            Self::Inferred { .. } => "Inferred",
            Self::Interim { .. } => "Interim",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize, Serialize)]
pub(crate) enum RecordStatus {
    /// Repo-verifiable minimal fixture checked into the repository at `fixture_path`
    /// whose SHA-256 digest matches `fixture_sha256`.
    #[serde(rename = "anchored")]
    Anchored,
    /// External / VM record. Historical records may lack a harness version or fixture digest.
    #[serde(rename = "attested-external")]
    AttestedExternal,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct EvidenceRegistry {
    pub schema_version: u32,
    pub records: Vec<EvidenceRecord>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct EvidenceRecord {
    pub id: String,
    pub status: RecordStatus,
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
    #[serde(default)]
    pub source_filename_sha256: Option<String>,
    pub run_id: Option<String>,
    pub harness_version: Option<String>,
}

impl EvidenceRecord {
    fn has_complete_attestation(&self) -> bool {
        self.run_id.as_deref().is_some_and(|value| !value.trim().is_empty())
            && self.harness_version.as_deref().is_some_and(|value| !value.trim().is_empty())
            && self.fixture_sha256.as_deref().is_some_and(|sha| is_valid_sha256(sha) && !is_placeholder_sha256(sha))
    }

    fn record_sha256(&self) -> String {
        sha256_hex(&serde_json::to_vec(self).expect("record has a serializable schema"))
    }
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
    UnqualifiedControl,
    DoctypeByConstructionWarning,
}

impl LegacyDebtKind {
    fn label(self) -> &'static str {
        match self {
            Self::ErrorOnInferred => "ErrorOnInferred",
            Self::ErrorOnSpec => "ErrorOnSpec",
            Self::MissingObservedRecord => "MissingObservedRecord",
            Self::UnqualifiedControl => "UnqualifiedControl",
            Self::DoctypeByConstructionWarning => "DoctypeByConstructionWarning",
        }
    }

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

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct DebtReport {
    pub total_grades: usize,
    pub interim_count: usize,
    pub total_debt: usize,
    pub error_class_debt: usize,
    pub unqualified_control_debt: usize,
    pub companion_debt: usize,
    pub debt_by_kind: BTreeMap<&'static str, usize>,
}

/// Derive debt and interim counts directly from the live grade inventory, provenance table, and
/// `LEGACY_DEBT` slice. Reported informatively; nothing fails on a ceiling.
pub(crate) fn summarize_debt(grades: &[GradeEntry], provenance: &[ProvenanceEntry], legacy_debt: &[LegacyDebtEntry]) -> DebtReport {
    let grade_map: HashMap<(&str, &str), &GradeEntry> = grades.iter().map(|g| ((g.rule.as_str(), g.variant.as_str()), g)).collect();
    let mut r = DebtReport {
        total_grades: grades.len(),
        interim_count: provenance.iter().filter(|p| matches!(p.basis, Basis::Interim { .. } | Basis::PendingAttestation { .. })).count(),
        total_debt: legacy_debt.len(),
        ..DebtReport::default()
    };
    for d in legacy_debt {
        *r.debt_by_kind.entry(d.kind.label()).or_insert(0) += 1;
        let grade_is_error = grade_map.get(&(d.rule, d.variant)).is_some_and(|g| matches!(g.severity, Severity::Error | Severity::Corrupt));
        if d.kind == LegacyDebtKind::UnqualifiedControl {
            r.unqualified_control_debt += 1;
        } else if grade_is_error && d.kind.is_error_class() {
            r.error_class_debt += 1;
        } else {
            r.companion_debt += 1;
        }
    }
    r
}

impl std::fmt::Display for DebtReport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        writeln!(
            f,
            "debt-report (non-gating): grades={} interim={} total_debt={} (error_class={}, unqualified_control={}, companion={})",
            self.total_grades, self.interim_count, self.total_debt, self.error_class_debt, self.unqualified_control_debt, self.companion_debt
        )?;
        write!(f, "  debt_by_kind: {:?}", self.debt_by_kind)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct RegistrySummary {
    pub total: usize,
    pub anchored: usize,
    pub attested_external: usize,
    pub attested_external_with_digest: usize,
    pub attested_external_without_digest: usize,
    pub attested_external_with_harness: usize,
    pub by_consumer: BTreeMap<&'static str, usize>,
    pub by_outcome: BTreeMap<&'static str, usize>,
    pub by_control: BTreeMap<&'static str, usize>,
}

fn consumer_label(c: Consumer) -> &'static str {
    match c {
        Consumer::Web => "WordWeb",
        Consumer::Windows => "WordWindows",
        Consumer::Mac => "WordMac",
    }
}

fn outcome_label(o: Outcome) -> &'static str {
    match o {
        Outcome::RefusedOpen => "RefusedOpen",
        Outcome::RefusedEdit => "RefusedEdit",
        Outcome::RecoveryPrompt => "RecoveryPrompt",
        Outcome::CorruptionBanner => "CorruptionBanner",
        Outcome::HangOrTimeout => "HangOrTimeout",
        Outcome::SilentContentLoss => "SilentContentLoss",
        Outcome::SilentSemanticLoss => "SilentSemanticLoss",
        Outcome::Tolerated => "Tolerated",
        Outcome::NotJudgeable => "NotJudgeable",
    }
}

fn control_label(c: Control) -> &'static str {
    match c {
        Control::Clean => "Clean",
        Control::RefusedDifferentReason => "RefusedDifferentReason",
        Control::Failed => "Failed",
        Control::NotApplicable => "NotApplicable",
    }
}

pub(crate) fn summarize_registry(registry: &EvidenceRegistry) -> RegistrySummary {
    let mut s = RegistrySummary { total: registry.records.len(), ..RegistrySummary::default() };
    for rec in &registry.records {
        match rec.status {
            RecordStatus::Anchored => s.anchored += 1,
            RecordStatus::AttestedExternal => {
                s.attested_external += 1;
                if rec.fixture_sha256.is_some() {
                    s.attested_external_with_digest += 1;
                } else {
                    s.attested_external_without_digest += 1;
                }
                if rec.harness_version.is_some() {
                    s.attested_external_with_harness += 1;
                }
            }
        }
        *s.by_consumer.entry(consumer_label(rec.consumer)).or_insert(0) += 1;
        *s.by_outcome.entry(outcome_label(rec.outcome)).or_insert(0) += 1;
        *s.by_control.entry(control_label(rec.control)).or_insert(0) += 1;
    }
    s
}

impl std::fmt::Display for RegistrySummary {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        writeln!(
            f,
            "registry: total={} anchored={} attested-external={} (with_digest={}, without_digest={}, with_harness={})",
            self.total,
            self.anchored,
            self.attested_external,
            self.attested_external_with_digest,
            self.attested_external_without_digest,
            self.attested_external_with_harness
        )?;
        writeln!(f, "  by_consumer: {:?}", self.by_consumer)?;
        writeln!(f, "  by_outcome: {:?}", self.by_outcome)?;
        write!(f, "  by_control: {:?}", self.by_control)
    }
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
        DoctypeFormKey::EntityThenParameterEntity => "entity-then-parameter-entity",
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
    if !bytes[0..4].iter().all(u8::is_ascii_digit) || !bytes[5..7].iter().all(u8::is_ascii_digit) || !bytes[8..10].iter().all(u8::is_ascii_digit) {
        return false;
    }
    let Ok(y) = s[0..4].parse::<u32>() else { return false };
    let Ok(m) = s[5..7].parse::<u32>() else { return false };
    let Ok(d) = s[8..10].parse::<u32>() else { return false };
    if !(2020..=2100).contains(&y) || !(1..=12).contains(&m) || d == 0 {
        return false;
    }
    let is_leap = (y.is_multiple_of(4) && !y.is_multiple_of(100)) || y.is_multiple_of(400);
    let max_day = match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if is_leap => 29,
        2 => 28,
        _ => return false,
    };
    d <= max_day
}

fn is_valid_sha256(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn is_placeholder_sha256(s: &str) -> bool {
    if !is_valid_sha256(s) {
        return false;
    }
    let bytes = s.as_bytes();
    // Reject all-same hex (e.g. 64 zeros, 64 '1's) and trivial short repeating patterns (2/4/8 chars).
    for period in [1usize, 2, 4, 8] {
        if bytes.chunks_exact(period).all(|c| c == &bytes[..period]) {
            return true;
        }
    }
    false
}

/// Pure-Rust SHA-256 (FIPS 180-4) used in tests to verify committed `HEAD` `fixture_path` blob
/// bytes against `fixture_sha256` and bind run-uniqueness to real fixture content with zero extra dependencies.
fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be,
        0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa,
        0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85,
        0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3,
        0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f,
        0x682e6ff3, 0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
    ];
    let mut h: [u32; 8] = [0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19];
    let bit_len = (data.len() as u64) * 8;
    let mut padded = data.to_vec();
    padded.push(0x80);
    while (padded.len() % 64) != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in padded.as_chunks::<64>().0 {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([chunk[4 * i], chunk[4 * i + 1], chunk[4 * i + 2], chunk[4 * i + 3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = hh.wrapping_add(s1).wrapping_add(ch).wrapping_add(K[i]).wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        for (dst, add) in h.iter_mut().zip([a, b, c, d, e, f, g, hh]) {
            *dst = dst.wrapping_add(add);
        }
    }
    let mut out = String::with_capacity(64);
    for word in h {
        use std::fmt::Write;
        let _ = write!(&mut out, "{word:08x}");
    }
    out
}

fn shape_key(rule: &str, variant: &str) -> String {
    format!("{rule}::{variant}")
}

thread_local! {
    static EMITTED_SHAPES: RefCell<Option<HashSet<String>>> = const { RefCell::new(None) };
}

fn record_shape(shape: impl FnOnce() -> String) {
    EMITTED_SHAPES.with_borrow_mut(|slot| {
        if let Some(shapes) = slot {
            shapes.insert(shape());
        }
    });
}

pub(super) fn record_default_shape(rule: &RuleSpec) {
    record_shape(|| shape_key(rule.id(), "default"));
}

pub(super) fn record_site_shape(grade: &SiteGrade) {
    record_shape(|| {
        let (variant, _) = SITE_GRADES.iter().find(|(_, registered)| std::ptr::eq(*registered, grade)).expect("emitted site grade is registered");
        shape_key(grade.rule(), variant)
    });
}

pub(super) fn record_doctype_shape(cell: &DoctypeCell) {
    record_shape(|| shape_key("XML-DOCTYPE", &doctype_cell_variant(cell)));
}

fn validate_fixture_shapes(bytes: &[u8]) -> HashSet<String> {
    EMITTED_SHAPES.with_borrow_mut(|slot| *slot = Some(HashSet::new()));
    crate::validate_bytes(bytes);
    EMITTED_SHAPES.with_borrow_mut(|slot| slot.take().expect("fixture validation was traced"))
}

fn push_violation(out: &mut Vec<Violation>, rule: &str, variant: &str, invariant: &'static str, message: String) {
    out.push(Violation { rule: rule.to_string(), variant: variant.to_string(), invariant, message });
}

fn check_record_manifest(registry: &EvidenceRegistry, manifest: &BTreeMap<String, String>) -> Vec<Violation> {
    let mut violations = Vec::new();
    let mut unmatched: BTreeSet<_> = manifest.keys().collect();
    for record in &registry.records {
        let pinned = manifest.get(&record.id);
        unmatched.remove(&record.id);
        let problem = match pinned {
            Some(sha) if record.record_sha256() != *sha => "record differs from its pinned SHA-256",
            None if record.status == RecordStatus::Anchored || record.has_complete_attestation() => "record is missing a SHA-256 pin",
            _ => continue,
        };
        push_violation(&mut violations, "<registry>", &record.id, "REG-RECORD-PIN", problem.to_string());
    }
    for id in unmatched {
        push_violation(&mut violations, "<registry>", id, "REG-RECORD-PIN", "pinned record is missing from the registry".to_string());
    }
    violations
}

const GIT_OVERRIDE_ENV_VARS: &[&str] = &[
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_CEILING_DIRECTORIES",
    "GIT_COMMON_DIR",
    "GIT_CONFIG",
    "GIT_CONFIG_COUNT",
    "GIT_CONFIG_PARAMETERS",
    "GIT_DIR",
    "GIT_DISCOVERY_ACROSS_FILESYSTEM",
    "GIT_GRAFT_FILE",
    "GIT_IMPLICIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_NAMESPACE",
    "GIT_NO_REPLACE_OBJECTS",
    "GIT_OBJECT_DIRECTORY",
    "GIT_PREFIX",
    "GIT_REPLACE_REF_BASE",
    "GIT_SHALLOW_FILE",
    "GIT_SUPER_PREFIX",
    "GIT_WORK_TREE",
];

fn git_command(dir: &Path) -> Command {
    let mut cmd = Command::new("git");
    cmd.current_dir(dir);
    for var in GIT_OVERRIDE_ENV_VARS {
        cmd.env_remove(var);
    }
    cmd
}

struct CheckoutIndex {
    root: PathBuf,
    head_blobs: HashMap<String, String>,
}

impl CheckoutIndex {
    fn load(crate_root: &Path) -> Result<Self, String> {
        let top = git_command(crate_root)
            .args(["rev-parse", "--show-toplevel"])
            .output()
            .map_err(|e| format!("git rev-parse --show-toplevel failed: {e}"))?;
        if !top.status.success() {
            return Err(format!("git rev-parse --show-toplevel failed ({}): {}", top.status, String::from_utf8_lossy(&top.stderr).trim()));
        }
        let top_str = std::str::from_utf8(&top.stdout).map_err(|e| format!("non-UTF-8 git checkout path: {e}"))?.trim_end_matches(['\r', '\n']);
        let root = std::fs::canonicalize(Path::new(top_str)).map_err(|e| format!("failed to canonicalize git checkout root {top_str:?}: {e}"))?;

        let ls = git_command(&root)
            .args(["--no-replace-objects", "ls-tree", "-r", "-z", "HEAD"])
            .output()
            .map_err(|e| format!("git ls-tree HEAD failed: {e}"))?;
        if !ls.status.success() {
            return Err(format!("git ls-tree HEAD failed ({}): {}", ls.status, String::from_utf8_lossy(&ls.stderr).trim()));
        }
        let mut head_blobs = HashMap::new();
        for entry in ls.stdout.split(|&b| b == 0).filter(|e| !e.is_empty()) {
            let Some(tab) = entry.iter().position(|&b| b == b'\t') else { continue };
            let Ok(meta) = std::str::from_utf8(&entry[..tab]) else { continue };
            let mut parts = meta.split_ascii_whitespace();
            let (Some(mode), Some(kind), Some(oid), None) = (parts.next(), parts.next(), parts.next(), parts.next()) else { continue };
            if !((mode == "100644" || mode == "100755") && kind == "blob") {
                continue;
            }
            if let Ok(path) = std::str::from_utf8(&entry[tab + 1..]) {
                head_blobs.insert(path.to_string(), oid.to_string());
            }
        }
        Ok(Self { root, head_blobs })
    }

    fn read_blob(&self, oid: &str) -> Result<Vec<u8>, String> {
        let out = git_command(&self.root)
            .args(["--no-replace-objects", "cat-file", "blob", oid])
            .output()
            .map_err(|e| format!("git cat-file blob {oid} failed: {e}"))?;
        if !out.status.success() {
            return Err(format!("git cat-file blob {oid} failed ({}): {}", out.status, String::from_utf8_lossy(&out.stderr).trim()));
        }
        Ok(out.stdout)
    }
}

fn is_relative_fixture_path(path: &str) -> bool {
    if path.is_empty() || path.starts_with('/') || path.starts_with('\\') || path.contains('\\') {
        return false;
    }
    if path.split('/').any(|seg| seg.is_empty() || seg == "." || seg == "..") {
        return false;
    }
    let p = Path::new(path);
    p.is_relative() && p.components().all(|c| matches!(c, Component::Normal(_)))
}

fn git_rel_path(rel: &Path, fixture_path: &str) -> Result<String, String> {
    let mut parts = Vec::new();
    for comp in rel.components() {
        match comp {
            Component::Normal(seg) => {
                let s = seg.to_str().ok_or_else(|| format!("fixture_path {fixture_path:?} contains non-UTF-8 path segment"))?;
                parts.push(s);
            }
            _ => return Err(format!("fixture_path {fixture_path:?} produced unexpected repo-relative path {}", rel.display())),
        }
    }
    Ok(parts.join("/"))
}

struct ResolvedFixture<'a> {
    checkout: &'a CheckoutIndex,
    working_path: PathBuf,
    head_blob_oid: &'a str,
}

fn resolve_tracked_fixture<'a>(crate_root: &Path, path: &str, checkout: Result<&'a CheckoutIndex, &str>) -> Result<ResolvedFixture<'a>, String> {
    if !is_relative_fixture_path(path) {
        return Err(format!("fixture_path {path:?} must be a relative path within the checkout"));
    }
    let checkout = checkout.map_err(|err| format!("cannot verify tracked fixture {path:?}: {err}"))?;
    let canon_crate_root =
        std::fs::canonicalize(crate_root).map_err(|e| format!("failed to canonicalize crate root {}: {e}", crate_root.display()))?;
    let crate_rel = canon_crate_root
        .strip_prefix(&checkout.root)
        .map_err(|_| format!("crate root {} is outside the repository checkout ({})", canon_crate_root.display(), checkout.root.display()))?;
    let declared_git_path = git_rel_path(&crate_rel.join(path), path)?;
    let Some(head_blob_oid) = checkout.head_blobs.get(&declared_git_path) else {
        return Err(format!(
            "fixture_path {path:?} declares uncommitted or non-regular path {declared_git_path:?}; anchored fixtures must be committed regular files in HEAD"
        ));
    };

    let full = canon_crate_root.join(path);
    let resolved = std::fs::canonicalize(&full).map_err(|_| format!("fixture_path {path:?} does not exist at {}", full.display()))?;
    if !resolved.is_file() {
        return Err(format!("fixture_path {path:?} resolved to non-file {}", resolved.display()));
    }
    let repo_rel = resolved
        .strip_prefix(&checkout.root)
        .map_err(|_| format!("fixture_path {path:?} resolves outside the repository checkout ({})", resolved.display()))?;
    let resolved_git_path = git_rel_path(repo_rel, path)?;
    if resolved_git_path != declared_git_path {
        return Err(format!(
            "fixture_path {path:?} resolves to {resolved_git_path:?} instead of declared path {declared_git_path:?}; anchored fixtures must not use aliases or symlinks"
        ));
    }
    Ok(ResolvedFixture { checkout, working_path: resolved, head_blob_oid: head_blob_oid.as_str() })
}

struct RecordCheckCtx<'a> {
    known_shapes: Option<&'a HashSet<String>>,
    crate_root: &'a Path,
    checkout: Result<&'a CheckoutIndex, &'a str>,
}

#[derive(Default)]
pub(crate) struct RegistryVerification {
    pub computed_shas: HashMap<String, String>,
    verified_anchors: HashSet<String>,
}

/// Validate `evidence.json` structural integrity, per-record `anchored` / `attested-external`
/// status invariants, shape-key resolution against `known_shapes`, placeholder-digest rejection,
/// committed `HEAD` fixture SHA-256 and shape verification, and working-tree drift checks.
pub(crate) fn check_registry(
    registry: &EvidenceRegistry,
    known_shapes: Option<&HashSet<String>>,
    crate_root: &Path,
) -> (Vec<Violation>, RegistryVerification) {
    let mut violations = Vec::new();
    let mut verified = RegistryVerification::default();
    if registry.schema_version != 2 {
        push_violation(
            &mut violations,
            "<registry>",
            "schema_version",
            "REG-SCHEMA",
            format!("unsupported evidence.json schema_version {}; expected 2", registry.schema_version),
        );
    }
    if registry.records.is_empty() {
        push_violation(&mut violations, "<registry>", "records", "REG-EMPTY", "evidence.json registry must contain at least one record".to_string());
    }

    let checkout_index = registry.records.iter().any(|r| r.fixture_path.is_some()).then(|| CheckoutIndex::load(crate_root));
    let checkout = match &checkout_index {
        Some(Ok(index)) => Ok(index),
        Some(Err(err)) => Err(err.as_str()),
        None => Err("checkout index not loaded"),
    };
    let ctx = RecordCheckCtx { known_shapes, crate_root, checkout };
    let mut seen_ids = HashSet::new();
    for rec in &registry.records {
        check_record(rec, &ctx, &mut seen_ids, &mut verified, &mut violations);
    }
    (violations, verified)
}

fn check_record<'a>(
    rec: &'a EvidenceRecord,
    ctx: &RecordCheckCtx<'_>,
    seen_ids: &mut HashSet<&'a str>,
    verified: &mut RegistryVerification,
    violations: &mut Vec<Violation>,
) {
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
    if let Some(shapes) = ctx.known_shapes {
        if !shapes.contains(&rec.shape_key) {
            push_violation(
                violations,
                "<registry>",
                &rec.id,
                "REG-UNKNOWN-SHAPE",
                format!(
                    "record {:?} shape_key {:?} does not resolve to any live grade in RULES ∪ SITE_GRADES ∪ DOCTYPE_CELLS",
                    rec.id, rec.shape_key
                ),
            );
        }
        for cs in &rec.combined_shapes {
            if !shapes.contains(cs) {
                push_violation(
                    violations,
                    "<registry>",
                    &rec.id,
                    "REG-UNKNOWN-SHAPE",
                    format!(
                        "record {:?} combined_shapes entry {:?} does not resolve to any live grade in RULES ∪ SITE_GRADES ∪ DOCTYPE_CELLS",
                        rec.id, cs
                    ),
                );
            }
        }
    }
    if rec.build.as_deref().is_some_and(|b| b.trim().is_empty()) {
        push_violation(violations, "<registry>", &rec.id, "REG-BUILD", format!("record {:?} has blank build string; use null when unknown", rec.id));
    }
    if rec.harness_version.as_deref().is_some_and(|h| h.trim().is_empty()) {
        push_violation(
            violations,
            "<registry>",
            &rec.id,
            "REG-HARNESS",
            format!("record {:?} has blank harness_version string; use null when unknown", rec.id),
        );
    }
    if !is_valid_iso_date(&rec.date) {
        push_violation(
            violations,
            "<registry>",
            &rec.id,
            "REG-DATE",
            format!("record {:?} has invalid ISO calendar date {:?}; expected real YYYY-MM-DD", rec.id, rec.date),
        );
    }
    if rec.run_id.as_deref().is_some_and(|r| r.trim().is_empty()) {
        push_violation(violations, "<registry>", &rec.id, "REG-RUN-ID", format!("record {:?} has blank run_id string", rec.id));
    }

    match rec.status {
        RecordStatus::Anchored => {
            if rec.fixture_path.is_none() || rec.fixture_sha256.is_none() {
                push_violation(
                    violations,
                    "<registry>",
                    &rec.id,
                    "REG-STATUS-FIELDS",
                    format!("anchored record {:?} must provide both fixture_path and fixture_sha256", rec.id),
                );
            }
        }
        RecordStatus::AttestedExternal => {
            if rec.fixture_path.is_some() {
                push_violation(
                    violations,
                    "<registry>",
                    &rec.id,
                    "REG-STATUS-FIELDS",
                    format!("attested-external record {:?} must have fixture_path=null (use status=\"anchored\" for repo fixtures)", rec.id),
                );
            }
            if rec.run_id.as_deref().map(str::trim).is_none_or(str::is_empty) {
                push_violation(
                    violations,
                    "<registry>",
                    &rec.id,
                    "REG-RUN-ID",
                    format!("attested-external record {:?} is missing a non-empty run_id", rec.id),
                );
            }
        }
    }

    if let Some(path) = &rec.fixture_path {
        match resolve_tracked_fixture(ctx.crate_root, path, ctx.checkout) {
            Ok(resolved) => match resolved.checkout.read_blob(resolved.head_blob_oid) {
                Ok(head_bytes) => {
                    let actual_sha = sha256_hex(&head_bytes);
                    if let Some(expected_sha) = &rec.fixture_sha256
                        && actual_sha != *expected_sha
                    {
                        push_violation(
                            violations,
                            "<registry>",
                            &rec.id,
                            "REG-SHA256-MISMATCH",
                            format!("record {:?} fixture_sha256 {} does not match HEAD blob of {} ({})", rec.id, expected_sha, path, actual_sha),
                        );
                    }
                    let working_clean = match std::fs::read(&resolved.working_path) {
                        Ok(working_bytes) if working_bytes == head_bytes => true,
                        Ok(working_bytes) => {
                            push_violation(
                                violations,
                                "<registry>",
                                &rec.id,
                                "REG-FIXTURE-DRIFT",
                                format!(
                                    "record {:?} working-tree bytes of {} ({}) differ from committed HEAD blob {} ({}); commit or revert fixture edits",
                                    rec.id,
                                    path,
                                    sha256_hex(&working_bytes),
                                    resolved.head_blob_oid,
                                    actual_sha
                                ),
                            );
                            false
                        }
                        Err(_) => {
                            push_violation(
                                violations,
                                "<registry>",
                                &rec.id,
                                "REG-FIXTURE",
                                format!("record {:?} fixture_path {:?} could not be read at {}", rec.id, path, resolved.working_path.display()),
                            );
                            false
                        }
                    };
                    if rec.status == RecordStatus::Anchored && rec.fixture_sha256.as_ref() == Some(&actual_sha) {
                        let shapes = validate_fixture_shapes(&head_bytes);
                        let missing: Vec<_> =
                            std::iter::once(&rec.shape_key).chain(&rec.combined_shapes).filter(|shape| !shapes.contains(*shape)).collect();
                        if !missing.is_empty() {
                            push_violation(
                                violations,
                                "<registry>",
                                &rec.id,
                                "REG-FIXTURE-SHAPE",
                                format!("committed HEAD fixture {path:?} did not emit claimed shapes {missing:?}"),
                            );
                        } else if working_clean {
                            verified.verified_anchors.insert(rec.id.clone());
                        }
                    }
                    verified.computed_shas.insert(rec.id.clone(), actual_sha);
                }
                Err(reason) => {
                    push_violation(
                        violations,
                        "<registry>",
                        &rec.id,
                        "REG-FIXTURE",
                        format!("record {:?} fixture_path {:?} HEAD blob could not be read: {reason}", rec.id, path),
                    );
                }
            },
            Err(reason) => {
                push_violation(violations, "<registry>", &rec.id, "REG-FIXTURE", format!("record {:?} {reason}", rec.id));
            }
        }
    }
    if let Some(sha) = &rec.fixture_sha256 {
        if !is_valid_sha256(sha) {
            push_violation(
                violations,
                "<registry>",
                &rec.id,
                "REG-SHA256",
                format!("record {:?} has invalid fixture_sha256 {:?}; expected 64 lowercase hex chars", rec.id, sha),
            );
        } else if is_placeholder_sha256(sha) {
            push_violation(
                violations,
                "<registry>",
                &rec.id,
                "REG-SHA256-PLACEHOLDER",
                format!("record {:?} carries placeholder fixture_sha256 {:?}; real fixture bytes hash required", rec.id, sha),
            );
        }
        if rec.source_filename_sha256.as_deref() == Some(sha.as_str()) {
            push_violation(
                violations,
                "<registry>",
                &rec.id,
                "REG-SHA256-FILENAME",
                format!("record {:?} places source_filename_sha256 into fixture_sha256; fixture_sha256 must hash fixture bytes", rec.id),
            );
        }
    }
    if let Some(sha) = &rec.source_filename_sha256
        && !is_valid_sha256(sha)
    {
        push_violation(
            violations,
            "<registry>",
            &rec.id,
            "REG-SHA256",
            format!("record {:?} has invalid source_filename_sha256 {:?}; expected 64 lowercase hex chars", rec.id, sha),
        );
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ClaimKind {
    OneFactor,
    CombinedSet,
    SpecTolerated,
}

struct CheckState<'a> {
    records_by_id: HashMap<&'a str, &'a EvidenceRecord>,
    probe_claims: HashMap<&'a str, Vec<(&'a str, &'a str, ClaimKind)>>,
    debt_used: HashSet<(&'a str, &'a str)>,
    violations: Vec<Violation>,
    verified: &'a RegistryVerification,
}

fn check_grades_with_verification(
    grades: &[GradeEntry],
    provenance: &[ProvenanceEntry],
    registry: &EvidenceRegistry,
    legacy_debt: &[LegacyDebtEntry],
    crate_root: &Path,
) -> (Vec<Violation>, RegistryVerification) {
    let known_shapes: HashSet<String> = grades.iter().map(|g| shape_key(&g.rule, &g.variant)).collect();
    let (reg_violations, verified) = check_registry(registry, Some(&known_shapes), crate_root);
    let mut state = CheckState {
        records_by_id: registry.records.iter().map(|r| (r.id.as_str(), r)).collect(),
        probe_claims: HashMap::new(),
        debt_used: HashSet::new(),
        violations: reg_violations,
        verified: &verified,
    };

    let (grade_map, prov_map) = index_bijection(grades, provenance, &mut state.violations);
    let debt_map = index_and_check_debt(legacy_debt, &grade_map, &mut state.violations);

    for (&(rule, variant), grade) in &grade_map {
        let Some(prov) = prov_map.get(&(rule, variant)) else { continue };
        let entry_debt = debt_map.get(&(rule, variant)).copied();
        check_entry(grade, prov, entry_debt, &mut state);
    }

    check_probe_uniqueness(&state.probe_claims, &state.records_by_id, &verified, &mut state.violations);
    check_stale_debt(legacy_debt, &grade_map, &state.debt_used, &mut state.violations);
    (state.violations, verified)
}

/// Pure, parameterized evidence-grading checker over grades, provenance, registry, and debt.
pub(crate) fn check_grades(
    grades: &[GradeEntry],
    provenance: &[ProvenanceEntry],
    registry: &EvidenceRegistry,
    legacy_debt: &[LegacyDebtEntry],
    crate_root: &Path,
) -> Vec<Violation> {
    check_grades_with_verification(grades, provenance, registry, legacy_debt, crate_root).0
}

fn index_bijection<'a>(
    grades: &'a [GradeEntry],
    provenance: &'a [ProvenanceEntry],
    violations: &mut Vec<Violation>,
) -> (BTreeMap<(&'a str, &'a str), &'a GradeEntry>, BTreeMap<(&'a str, &'a str), &'a ProvenanceEntry>) {
    if grades.is_empty() {
        push_violation(violations, "<grades>", "empty", "I5-EMPTY-GRADES", "grade inventory must not be empty".to_string());
    }
    if provenance.is_empty() {
        push_violation(violations, "<provenance>", "empty", "I5-EMPTY-PROV", "PROVENANCE table must not be empty".to_string());
    }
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
    violations: &mut Vec<Violation>,
) -> HashMap<(&'a str, &'a str), &'a LegacyDebtEntry> {
    let mut debt_map: HashMap<(&str, &str), &LegacyDebtEntry> = HashMap::new();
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
                "LEGACY_DEBT entry does not match any live grade; delete it now that the target is absent".to_string(),
            );
        }
    }
    debt_map
}

fn check_entry<'a>(grade: &'a GradeEntry, prov: &'a ProvenanceEntry, debt: Option<&LegacyDebtEntry>, state: &mut CheckState<'a>) {
    let key = (prov.rule, prov.variant);
    let expected_shape = shape_key(prov.rule, prov.variant);
    let is_error_or_corrupt = matches!(grade.severity, Severity::Error | Severity::Corrupt);

    // Typed invariant (Item 3): no Error/Corrupt grade on Evidence::Inferred, regardless of Basis
    // (outside explicit legacy debt entries).
    if is_error_or_corrupt && grade.evidence == Evidence::Inferred {
        if grade.severity == Severity::Error && debt.is_some_and(|d| d.kind == LegacyDebtKind::ErrorOnInferred) {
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

    let pair_legal = match (grade.evidence, prov.basis) {
        (Evidence::Observed, Basis::Measured { .. })
        | (Evidence::MsDocumented, Basis::Spec { .. })
        | (Evidence::ByConstruction, Basis::Construction { .. })
        | (Evidence::Inferred, Basis::Inferred { .. })
        | (Evidence::Inferred | Evidence::MsDocumented, Basis::Interim { .. }) => true,
        (Evidence::ByConstruction, Basis::PendingAttestation { .. }) if grade.severity == Severity::Error => true,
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
        Basis::Measured { probes, isolation, .. } | Basis::PendingAttestation { probes, isolation, .. } => {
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
        }
        Basis::Interim { owes, added, .. } => {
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
        if matches!(prov.basis, Basis::PendingAttestation { .. }) {
            return;
        }
        if grade.severity == Severity::Warning && debt.is_some_and(|d| d.kind == LegacyDebtKind::MissingObservedRecord) {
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
    let mut any_refused_different_adverse = false;
    let mut any_anchored_attestation = false;
    let claim_kind = match isolation {
        Isolation::OneFactor => ClaimKind::OneFactor,
        Isolation::CombinedSet => ClaimKind::CombinedSet,
    };
    for &probe_id in probes {
        state.probe_claims.entry(probe_id).or_default().push((prov.rule, prov.variant, claim_kind));
        let Some(rec) = state.records_by_id.get(probe_id).copied() else {
            push_violation(
                &mut state.violations,
                prov.rule,
                prov.variant,
                "I1-MISSING-RECORD",
                format!("Measured probe {:?} does not exist in corpus/evidence.json", probe_id),
            );
            continue;
        };
        let shape_matches = match isolation {
            Isolation::OneFactor => rec.shape_key == expected_shape && rec.combined_shapes.iter().all(|s| s == expected_shape),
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
                if shape_matches
                    && rec.status == RecordStatus::Anchored
                    && rec.has_complete_attestation()
                    && state.verified.verified_anchors.contains(probe_id)
                {
                    any_anchored_attestation = true;
                }
            }
        } else if rec.control == Control::RefusedDifferentReason && rec.outcome.is_adverse() {
            any_refused_different_adverse = true;
        }
    }
    if !any_clean_judgeable {
        if any_refused_different_adverse && debt.is_some_and(|d| d.kind == LegacyDebtKind::UnqualifiedControl) {
            state.debt_used.insert((prov.rule, prov.variant));
        } else {
            push_violation(
                &mut state.violations,
                prov.rule,
                prov.variant,
                "I1b-NOT-JUDGEABLE",
                format!(
                    "grade ({:?}, Observed) has no probe with Clean control and a judgeable outcome; NotJudgeable, RefusedDifferentReason, Failed, or NotApplicable controls never satisfy Measured",
                    grade.severity
                ),
            );
        }
    } else if matches!(grade.severity, Severity::Error | Severity::Corrupt) && !any_clean_adverse {
        push_violation(
            &mut state.violations,
            prov.rule,
            prov.variant,
            "I1b-TOLERATED-AT-ERROR",
            format!(
                "grade ({:?}, Observed) is backed only by non-adverse probe outcomes; Tolerated/SilentSemanticLoss back Warning only — measure an adverse consumer outcome or downgrade to Warning",
                grade.severity
            ),
        );
    }

    if matches!(grade.severity, Severity::Error | Severity::Corrupt) && grade.evidence == Evidence::Observed && !any_anchored_attestation {
        push_violation(
            &mut state.violations,
            prov.rule,
            prov.variant,
            "I1-INCOMPLETE-ATTESTATION",
            format!(
                "probes {probes:?} include no verified local shape fixture with a clean adverse attestation carrying run_id, harness_version and fixture_sha256"
            ),
        );
    }
    if matches!(prov.basis, Basis::PendingAttestation { .. }) && any_anchored_attestation {
        push_violation(
            &mut state.violations,
            prov.rule,
            prov.variant,
            "I1-STALE-INTERIM",
            "a verified local fixture with a complete adverse attestation can now support Observed".to_string(),
        );
    }
}

fn check_spec_basis<'a>(
    grade: &GradeEntry,
    prov: &'a ProvenanceEntry,
    citation: &str,
    tolerated_probes: &'static [&'static str],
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
        state.probe_claims.entry(probe_id).or_default().push((prov.rule, prov.variant, ClaimKind::SpecTolerated));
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

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum RunIdentityKey {
    RecordId(String),
    FixturePath(String),
    FixtureSha256(String),
}

fn record_run_keys(rec: &EvidenceRecord, verified: &RegistryVerification) -> Vec<RunIdentityKey> {
    let mut keys = vec![RunIdentityKey::RecordId(rec.id.clone())];
    if let Some(path) = &rec.fixture_path {
        keys.push(RunIdentityKey::FixturePath(path.replace('\\', "/")));
    }
    if let Some(sha) = &rec.fixture_sha256 {
        keys.push(RunIdentityKey::FixtureSha256(sha.clone()));
    }
    if let Some(computed) = verified.computed_shas.get(&rec.id)
        && rec.fixture_sha256.as_deref() != Some(computed.as_str())
    {
        keys.push(RunIdentityKey::FixtureSha256(computed.clone()));
    }
    keys
}

fn check_probe_uniqueness(
    probe_claims: &HashMap<&str, Vec<(&str, &str, ClaimKind)>>,
    records_by_id: &HashMap<&str, &EvidenceRecord>,
    verified: &RegistryVerification,
    violations: &mut Vec<Violation>,
) {
    // Bind uniqueness across ALL claim kinds (OneFactor, CombinedSet, SpecTolerated) strictly on
    // typed registry fields (record ID, fixture path, and declared/computed fixture SHA-256).
    type RunClaim<'a> = (&'a str, &'a str, ClaimKind, &'a str);
    let mut by_run_key: HashMap<RunIdentityKey, Vec<RunClaim<'_>>> = HashMap::new();
    for (&probe_id, claims) in probe_claims {
        let keys = match records_by_id.get(probe_id) {
            Some(rec) => record_run_keys(rec, verified),
            None => vec![RunIdentityKey::RecordId(probe_id.to_string())],
        };
        for key in keys {
            let bucket = by_run_key.entry(key).or_default();
            for &(r, v, kind) in claims {
                bucket.push((r, v, kind, probe_id));
            }
        }
    }

    let mut reported: HashSet<(&str, &str, String)> = HashSet::new();
    for (run_key, claims) in by_run_key {
        let unique_shapes: BTreeSet<(&str, &str)> = claims.iter().map(|&(r, v, _, _)| (r, v)).collect();
        if unique_shapes.len() <= 1 {
            continue;
        }
        let all_combined = claims.iter().all(|&(_, _, kind, _)| kind == ClaimKind::CombinedSet);
        let probe_ids: BTreeSet<&str> = claims.iter().map(|&(_, _, _, id)| id).collect();
        let all_records_declare_all = probe_ids.iter().all(|&pid| {
            records_by_id.get(pid).is_some_and(|rec| {
                unique_shapes.iter().all(|&(r, v)| {
                    let s = shape_key(r, v);
                    rec.shape_key == s || rec.combined_shapes.contains(&s)
                })
            })
        });
        if !all_combined || !all_records_declare_all {
            let key_desc = format!("{run_key:?}");
            for &(r, v) in &unique_shapes {
                if reported.insert((r, v, key_desc.clone())) {
                    push_violation(
                        violations,
                        r,
                        v,
                        "ANTI-GAMING-PROBE-REUSE",
                        format!(
                            "underlying measurement {run_key:?} (records {probe_ids:?}) is claimed by multiple shapes {unique_shapes:?} without Isolation::CombinedSet and explicit combined_shapes in evidence.json"
                        ),
                    );
                }
            }
        }
    }
}

fn check_stale_debt(
    legacy_debt: &[LegacyDebtEntry],
    grade_map: &BTreeMap<(&str, &str), &GradeEntry>,
    debt_used: &HashSet<(&str, &str)>,
    violations: &mut Vec<Violation>,
) {
    for d in legacy_debt {
        let key = (d.rule, d.variant);
        if grade_map.contains_key(&key) && !debt_used.contains(&key) {
            push_violation(violations, d.rule, d.variant, "DEBT-STALE", format!("LEGACY_DEBT entry ({:?}) is no longer needed; delete it", d.kind));
        }
    }
}

fn raw_string_open(bytes: &[u8], i: usize) -> Option<(usize, usize)> {
    if i > 0 && (bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_') {
        return None;
    }
    let after_prefix = if bytes[i] == b'r' {
        i + 1
    } else if i + 1 < bytes.len() && matches!(bytes[i], b'b' | b'c') && bytes[i + 1] == b'r' {
        i + 2
    } else {
        return None;
    };
    let mut j = after_prefix;
    while j < bytes.len() && bytes[j] == b'#' {
        j += 1;
    }
    if j < bytes.len() && bytes[j] == b'"' { Some((j, j - after_prefix)) } else { None }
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
        } else if let Some((open_quote, hashes)) = raw_string_open(bytes, i) {
            masked[open_quote] = b'"';
            i = open_quote + 1;
            while i < bytes.len() {
                if bytes[i] == b'"' && i + 1 + hashes <= bytes.len() && bytes[i + 1..i + 1 + hashes].iter().all(|&b| b == b'#') {
                    masked[i] = b'"';
                    i += 1 + hashes;
                    break;
                }
                if bytes[i] == b'\n' {
                    masked[i] = b'\n';
                }
                i += 1;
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
fn live_grade_inventory_enumerates_rules_sites_and_doctype_cells_uniquely() {
    assert!(!RULES.is_empty(), "RULES target must not be empty");
    assert!(!SITE_GRADES.is_empty(), "SITE_GRADES target must not be empty");
    assert!(!DOCTYPE_CELLS.is_empty(), "DOCTYPE_CELLS target must not be empty");
    let grades = collect_live_grades();
    assert_eq!(grades.len(), RULES.len() + SITE_GRADES.len() + DOCTYPE_CELLS.len());
    let mut keys = HashSet::new();
    for g in &grades {
        assert!(keys.insert((g.rule.as_str(), g.variant.as_str())), "duplicate live grade ({}, {})", g.rule, g.variant);
    }
}

const REQUIRED_SOURCE_FILES: &[&str] = &[
    "contracts_generated.rs",
    "coreprops_timestamp.rs",
    "lib.rs",
    "media_boundary.rs",
    "media_workspace.rs",
    "model.rs",
    "observed.rs",
    "ownership.rs",
    "package.rs",
    "reserved.rs",
    "resolution.rs",
    "scan.rs",
    "tiff_admission.rs",
    "xml.rs",
];

fn check_source_sealing(src_files: &[(&str, &str)], grades_rs: &str) -> Vec<String> {
    let mut errs = Vec::new();
    let scanned: HashSet<&str> = src_files.iter().map(|&(name, _)| name).collect();
    for &required in REQUIRED_SOURCE_FILES {
        if !scanned.contains(required) {
            errs.push(format!("missing required source target {required}"));
        }
    }

    for &(name, raw) in src_files {
        let prod = strip_test_modules_and_comments(raw);
        if prod.trim().is_empty() {
            errs.push(format!("empty required source target {name}"));
            continue;
        }
        if name == "lib.rs" && raw.contains("#[cfg(test)]\npub(crate) use grades::") {
            errs.push("lib.rs must not have any test-only re-exports from grades".to_string());
        }
        if prod.matches("RuleSpec {").count() != 0 {
            errs.push(format!("{name} must not construct RuleSpec"));
        }
        if prod.matches("SiteGrade {").count() != 0 {
            errs.push(format!("{name} must not construct SiteGrade"));
        }
        if prod.matches("DoctypeCell {").count() != 0 {
            errs.push(format!("{name} must not construct DoctypeCell"));
        }
        if prod.matches("struct Acc").count() != 0 {
            errs.push(format!("{name} must not define Acc outside grades.rs"));
        }
        if prod.matches(".findings.push").count() != 0 {
            errs.push(format!("{name} must not push directly to findings"));
        }
        let allowed_struct_finding = usize::from(name == "lib.rs");
        if prod.matches("Finding {").count().saturating_sub(prod.matches("struct Finding {").count()) != 0 {
            errs.push(format!("{name} must not construct Finding directly outside grades.rs"));
        }
        if prod.matches("struct Finding {").count() != allowed_struct_finding {
            errs.push(format!("{name} has unexpected struct Finding count"));
        }
        if prod.matches("add(&XML_DOCTYPE").count() != 0 {
            errs.push(format!("{name} must not emit XML-DOCTYPE via Acc::add"));
        }
    }

    let prod_grades = strip_test_modules_and_comments(grades_rs);
    if prod_grades.trim().is_empty() {
        errs.push("empty required source target grades.rs".to_string());
        return errs;
    }
    let rule_spec_literals = prod_grades
        .matches("RuleSpec {")
        .count()
        .saturating_sub(prod_grades.matches("struct RuleSpec {").count())
        .saturating_sub(prod_grades.matches("impl RuleSpec {").count());
    if rule_spec_literals != RULES.len() {
        errs.push(format!("RuleSpec literal count {rule_spec_literals} != RULES.len() {}", RULES.len()));
    }
    let site_grade_literals = prod_grades
        .matches("SiteGrade {")
        .count()
        .saturating_sub(prod_grades.matches("struct SiteGrade {").count())
        .saturating_sub(prod_grades.matches("impl SiteGrade {").count());
    if site_grade_literals != SITE_GRADES.len() {
        errs.push(format!("SiteGrade literal count {site_grade_literals} != SITE_GRADES.len() {}", SITE_GRADES.len()));
    }
    let finding_literals = prod_grades.matches("Finding {").count();
    if finding_literals != 4 {
        errs.push(format!("expected 4 Finding literals in grades.rs, got {finding_literals}"));
    }
    match prod_grades.split_once("struct Acc {").and_then(|(_, rest)| rest.split_once('}')) {
        Some((fields, _)) if fields.lines().any(|line| line.trim_start().starts_with("findings:")) => {}
        _ => errs.push("Acc.findings must remain private to grades.rs".to_string()),
    }
    if prod_grades.matches("fn findings(").count() != 0 {
        errs.push("Acc must not expose a findings accessor outside grades.rs".to_string());
    }
    if prod_grades.matches("pub struct Findings(Vec<Finding>);").count() != 1 {
        errs.push("Findings must wrap a private Vec<Finding> inside grades.rs".to_string());
    }
    if prod_grades.matches("DerefMut").count() != 0 || prod_grades.matches("IndexMut").count() != 0 {
        errs.push("Findings must not implement DerefMut or IndexMut".to_string());
    }
    if prod_grades.matches("const XML_DOCTYPE:").count() != 0 {
        errs.push("XML-DOCTYPE must have no RuleSpec in production or test builds".to_string());
    }
    let mut lines = prod_grades.lines().map(str::trim).peekable();
    while let Some(line) = lines.next() {
        if line.contains("#[cfg(test)]")
            && !matches!(
                lines.peek().copied(),
                Some(
                    "crate::evidence_audit_tests::record_default_shape(spec);"
                        | "crate::evidence_audit_tests::record_site_shape(grade);"
                        | "crate::evidence_audit_tests::record_doctype_shape(cell);"
                )
            )
        {
            errs.push("grades.rs must not expose any #[cfg(test)] items outside its private mod tests".to_string());
        }
    }
    errs
}

fn load_sealing_sources() -> Vec<(String, String)> {
    let src_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut loaded: Vec<(String, String)> = Vec::new();
    for entry in std::fs::read_dir(&src_dir).expect("read crates/validate/src") {
        let path = entry.expect("dir entry").path();
        if path.extension().and_then(|s| s.to_str()) != Some("rs") {
            continue;
        }
        let name = path.file_name().and_then(|s| s.to_str()).unwrap_or("");
        if name == "grades.rs" || name.ends_with("_tests.rs") {
            continue;
        }
        loaded.push((name.to_string(), std::fs::read_to_string(&path).expect("read validate source")));
    }
    loaded
}

#[test]
fn source_sealing_forbids_unregistered_specs_or_direct_finding_construction() {
    let loaded = load_sealing_sources();
    let refs: Vec<_> = loaded.iter().map(|(name, body)| (name.as_str(), body.as_str())).collect();
    let errs = check_source_sealing(&refs, GRADES_RS);
    assert!(errs.is_empty(), "source sealing violations:\n{}", errs.join("\n"));
}

#[test]
fn mutation_source_sealing_rejects_corrupted_sources_and_missing_targets() {
    let loaded = load_sealing_sources();
    let refs: Vec<_> = loaded.iter().map(|(name, body)| (name.as_str(), body.as_str())).collect();
    assert!(check_source_sealing(&refs, GRADES_RS).is_empty());
    for &required in REQUIRED_SOURCE_FILES {
        let missing: Vec<_> = refs.iter().copied().filter(|(name, _)| *name != required).collect();
        let errors = check_source_sealing(&missing, GRADES_RS);
        assert!(errors.contains(&format!("missing required source target {required}")), "{errors:?}");
    }
    for &(name, _) in &refs {
        let empty: Vec<_> = refs.iter().copied().filter(|(other, _)| *other != name).chain([(name, "// production body removed")]).collect();
        let errors = check_source_sealing(&empty, GRADES_RS);
        assert!(errors.contains(&format!("empty required source target {name}")), "{errors:?}");
    }
    let with_optional: Vec<_> = refs.iter().copied().chain([("optional_extra.rs", "pub(crate) fn helper() {}")]).collect();
    assert!(check_source_sealing(&with_optional, GRADES_RS).is_empty());
    let empty_optional: Vec<_> = refs.iter().copied().chain([("optional_extra.rs", "// production body removed")]).collect();
    let optional_errors = check_source_sealing(&empty_optional, GRADES_RS);
    assert!(optional_errors.contains(&"empty required source target optional_extra.rs".to_string()), "{optional_errors:?}");
    let missing_grades = check_source_sealing(&refs, "");
    assert!(missing_grades.iter().any(|e| e == "empty required source target grades.rs"), "{missing_grades:?}");

    // Corrupting a sibling source to push to findings or construct Finding / RuleSpec fails red.
    let bad_sibling = "fn cheat() { let _ = Finding { }; report.findings.push(x); let _ = RuleSpec { }; }";
    let corrupted = refs.iter().map(|&(name, body)| (name, if name == "ownership.rs" { bad_sibling } else { body })).collect::<Vec<_>>();
    let sibling_errs = check_source_sealing(&corrupted, GRADES_RS);
    assert!(sibling_errs.iter().any(|e| e.contains("must not construct Finding")), "{sibling_errs:?}");
    assert!(sibling_errs.iter().any(|e| e.contains("must not push directly to findings")), "{sibling_errs:?}");
    assert!(sibling_errs.iter().any(|e| e.contains("must not construct RuleSpec")), "{sibling_errs:?}");

    // Corrupting grades.rs to expose DerefMut on Findings or an extra unregistered RuleSpec fails red.
    let bad_grades = format!("{GRADES_RS}\nimpl DerefMut for Findings {{}}\nconst EXTRA: RuleSpec = RuleSpec {{}};");
    let grades_errs = check_source_sealing(&refs, &bad_grades);
    assert!(grades_errs.iter().any(|e| e.contains("DerefMut")), "{grades_errs:?}");
    assert!(grades_errs.iter().any(|e| e.contains("RuleSpec literal count")), "{grades_errs:?}");
}

#[test]
fn source_sealing_masks_raw_string_literals_by_hash_count() {
    let loaded = load_sealing_sources();
    let refs: Vec<_> = loaded.iter().map(|(name, body)| (name.as_str(), body.as_str())).collect();

    let clean_raw = concat!(
        "const A: &str = r#\"expected \" Finding { text\"#;\n",
        "const B: &str = r##\"nested \"# Finding { \"##;\n",
        "const C: &[u8] = br#\"bytes \" RuleSpec { \"#;\n",
        "const D: &std::ffi::CStr = cr#\"cstr \" SiteGrade { \"#;\n",
        "const E: &str = r\"trailing backslash\\\";\n",
    );
    let with_clean_raw: Vec<_> = refs.iter().copied().chain([("extra_raw.rs", clean_raw)]).collect();
    let errs = check_source_sealing(&with_clean_raw, GRADES_RS);
    assert!(errs.is_empty(), "{errs:?}");

    let raw_then_real = concat!("const A: &str = r#\"expected \" text\"#;\n", "fn cheat() { let _ = Finding { }; }\n",);
    let with_real: Vec<_> = refs.iter().copied().chain([("extra_raw.rs", raw_then_real)]).collect();
    let errs = check_source_sealing(&with_real, GRADES_RS);
    assert!(errs.iter().any(|e| e.contains("must not construct Finding")), "{errs:?}");

    let raw_backslash_then_real = concat!("const E: &str = r\"trailing backslash\\\";\n", "fn cheat() { let _ = Finding { }; }\n",);
    let with_backslash_real: Vec<_> = refs.iter().copied().chain([("extra_raw.rs", raw_backslash_then_real)]).collect();
    let errs = check_source_sealing(&with_backslash_real, GRADES_RS);
    assert!(errs.iter().any(|e| e.contains("must not construct Finding")), "{errs:?}");
}

fn format_violations(vs: &[Violation]) -> String {
    vs.iter().map(ToString::to_string).collect::<Vec<_>>().join("\n")
}

// ---------------------------------------------------------------------------
// Hostile mutation tests (proving the checker catches the NEXT violation)
// ---------------------------------------------------------------------------

fn sample_registry() -> EvidenceRegistry {
    EvidenceRegistry {
        schema_version: 2,
        records: vec![
            EvidenceRecord {
                id: "probe-adverse".into(),
                status: RecordStatus::Anchored,
                shape_key: "PKG-NOT-ZIP::default".into(),
                combined_shapes: vec![],
                consumer: Consumer::Web,
                build: None,
                date: "2026-11-30".into(),
                outcome: Outcome::RefusedOpen,
                control: Control::Clean,
                fixture_path: Some("corpus/calibration/01-not-zip.docx".into()),
                fixture_sha256: Some("7040d0be0810f86cd9eac153915469478ebebe4344f2d3fdd5b6ab2c19fe4347".into()),
                source_filename_sha256: None,
                run_id: Some("synthetic-run-1".into()),
                harness_version: Some("synthetic-harness-v1".into()),
            },
            EvidenceRecord {
                id: "probe-tolerated".into(),
                status: RecordStatus::AttestedExternal,
                shape_key: "PKG-NOT-ZIP::default".into(),
                combined_shapes: vec![],
                consumer: Consumer::Web,
                build: None,
                date: "2026-11-30".into(),
                outcome: Outcome::Tolerated,
                control: Control::Clean,
                fixture_path: None,
                fixture_sha256: Some("a1b2c3d4e5f60718293a4b5c6d7e8f90a1b2c3d4e5f60718293a4b5c6d7e8f91".into()),
                source_filename_sha256: None,
                run_id: Some("synthetic-run-2".into()),
                harness_version: Some("vm-harness-v1".into()),
            },
            EvidenceRecord {
                id: "probe-nj".into(),
                status: RecordStatus::AttestedExternal,
                shape_key: "PKG-NOT-ZIP::default".into(),
                combined_shapes: vec![],
                consumer: Consumer::Web,
                build: None,
                date: "2026-11-30".into(),
                outcome: Outcome::NotJudgeable,
                control: Control::Clean,
                fixture_path: None,
                fixture_sha256: Some("b1b2c3d4e5f60718293a4b5c6d7e8f90a1b2c3d4e5f60718293a4b5c6d7e8f92".into()),
                source_filename_sha256: None,
                run_id: Some("synthetic-run-3".into()),
                harness_version: None,
            },
            EvidenceRecord {
                id: "probe-failed-control".into(),
                status: RecordStatus::AttestedExternal,
                shape_key: "PKG-NOT-ZIP::default".into(),
                combined_shapes: vec![],
                consumer: Consumer::Web,
                build: None,
                date: "2026-11-30".into(),
                outcome: Outcome::RefusedOpen,
                control: Control::Failed,
                fixture_path: None,
                fixture_sha256: Some("c1b2c3d4e5f60718293a4b5c6d7e8f90a1b2c3d4e5f60718293a4b5c6d7e8f93".into()),
                source_filename_sha256: None,
                run_id: Some("synthetic-run-4".into()),
                harness_version: None,
            },
            EvidenceRecord {
                id: "probe-other-shape".into(),
                status: RecordStatus::AttestedExternal,
                shape_key: "OTHER-RULE::default".into(),
                combined_shapes: vec![],
                consumer: Consumer::Web,
                build: None,
                date: "2026-11-30".into(),
                outcome: Outcome::RefusedOpen,
                control: Control::Clean,
                fixture_path: None,
                fixture_sha256: Some("d1b2c3d4e5f60718293a4b5c6d7e8f90a1b2c3d4e5f60718293a4b5c6d7e8f94".into()),
                source_filename_sha256: None,
                run_id: Some("synthetic-run-5".into()),
                harness_version: None,
            },
            EvidenceRecord {
                id: "probe-combined".into(),
                status: RecordStatus::AttestedExternal,
                shape_key: "RULE-A::default".into(),
                combined_shapes: vec!["RULE-A::default".into(), "RULE-B::default".into()],
                consumer: Consumer::Web,
                build: None,
                date: "2026-11-30".into(),
                outcome: Outcome::RefusedEdit,
                control: Control::Clean,
                fixture_path: None,
                fixture_sha256: Some("e1b2c3d4e5f60718293a4b5c6d7e8f90a1b2c3d4e5f60718293a4b5c6d7e8f95".into()),
                source_filename_sha256: None,
                run_id: Some("synthetic-run-6".into()),
                harness_version: None,
            },
        ],
    }
}

fn registry_subset(ids: &[&str]) -> EvidenceRegistry {
    let mut reg = sample_registry();
    reg.records.retain(|r| ids.contains(&r.id.as_str()));
    reg
}

fn run_synthetic(grades: &[GradeEntry], prov: &[ProvenanceEntry], reg: &EvidenceRegistry, debt: &[LegacyDebtEntry]) -> Vec<Violation> {
    check_grades(grades, prov, reg, debt, Path::new(env!("CARGO_MANIFEST_DIR")))
}

#[test]
fn mutation_observed_error_without_record_is_rejected() {
    let grades = [GradeEntry { rule: "PKG-NOT-ZIP".into(), variant: "default".into(), severity: Severity::Error, evidence: Evidence::Observed }];
    let prov = [ProvenanceEntry {
        rule: "PKG-NOT-ZIP",
        variant: "default",
        basis: Basis::Measured { probes: &["nonexistent-probe"], isolation: Isolation::OneFactor, spec: None },
    }];
    let vs = run_synthetic(&grades, &prov, &registry_subset(&["probe-adverse"]), &[]);
    assert!(vs.iter().any(|v| v.invariant == "I1-MISSING-RECORD"), "{vs:?}");
}

#[test]
fn mutation_observed_error_pointing_at_wrong_shape_is_rejected() {
    let grades = [GradeEntry { rule: "PKG-NOT-ZIP".into(), variant: "default".into(), severity: Severity::Error, evidence: Evidence::Observed }];
    let prov = [ProvenanceEntry {
        rule: "PKG-NOT-ZIP",
        variant: "default",
        basis: Basis::Measured { probes: &["probe-other-shape"], isolation: Isolation::OneFactor, spec: None },
    }];
    let vs = run_synthetic(&grades, &prov, &registry_subset(&["probe-other-shape"]), &[]);
    assert!(vs.iter().any(|v| v.invariant == "I1-SHAPE-MISMATCH"), "{vs:?}");
}

#[test]
fn observed_error_and_corrupt_require_a_verified_anchor_and_complete_attestation() {
    let prov = [ProvenanceEntry {
        rule: "PKG-NOT-ZIP",
        variant: "default",
        basis: Basis::Measured { probes: &["probe-adverse"], isolation: Isolation::OneFactor, spec: None },
    }];
    let registry = registry_subset(&["probe-adverse"]);
    let mut external = registry.clone();
    external.records[0].status = RecordStatus::AttestedExternal;
    external.records[0].fixture_path = None;
    let missing_field_registries: Vec<_> = ["run_id", "harness_version", "fixture_sha256"]
        .into_iter()
        .map(|key| {
            let mut record = serde_json::to_value(&registry.records[0]).unwrap();
            record.as_object_mut().unwrap().remove(key).expect("complete record field");
            (key, EvidenceRegistry { schema_version: registry.schema_version, records: vec![serde_json::from_value(record).unwrap()] })
        })
        .collect();

    for severity in [Severity::Error, Severity::Corrupt] {
        let grades = [GradeEntry { rule: "PKG-NOT-ZIP".into(), variant: "default".into(), severity, evidence: Evidence::Observed }];
        let valid = run_synthetic(&grades, &prov, &registry, &[]);
        assert!(valid.is_empty(), "{severity:?}: {valid:?}");

        let assert_incomplete = |label: &str, registry: &EvidenceRegistry| {
            let violations = run_synthetic(&grades, &prov, registry, &[]);
            assert!(
                violations.iter().any(|v| v.rule == "PKG-NOT-ZIP" && v.variant == "default" && v.invariant == "I1-INCOMPLETE-ATTESTATION"),
                "{severity:?} ({label}): {violations:?}"
            );
        };

        assert_incomplete("attested-external", &external);
        for (key, incomplete) in &missing_field_registries {
            assert_incomplete(key, incomplete);
        }
    }
}

#[test]
fn record_manifest_rejects_deleted_and_replaced_attestation_fields() {
    let mut registry = registry_subset(&["probe-adverse"]);
    let record = &mut registry.records[0];
    record.status = RecordStatus::AttestedExternal;
    record.fixture_path = None;
    assert!(record.has_complete_attestation());
    let id = record.id.clone();
    let manifest = BTreeMap::from([(id.clone(), record.record_sha256())]);
    let baseline = serde_json::to_value(record).unwrap();
    let valid = check_record_manifest(&registry, &manifest);
    assert!(valid.is_empty(), "{valid:?}");
    let assert_unpinned = |registry: &EvidenceRegistry, manifest: &BTreeMap<String, String>| {
        let violations = check_record_manifest(registry, manifest);
        assert!(violations.iter().any(|v| v.variant == id && v.invariant == "REG-RECORD-PIN"), "{violations:?}");
    };
    assert_unpinned(&registry, &BTreeMap::new());

    for (key, replacement) in [
        ("run_id", "another-run"),
        ("harness_version", "synthetic-harness-v2"),
        ("fixture_sha256", "d1b2c3d4e5f60718293a4b5c6d7e8f90a1b2c3d4e5f60718293a4b5c6d7e8f94"),
        ("consumer", "WordMac"),
        ("outcome", "Tolerated"),
    ] {
        let mut changed = baseline.clone();
        changed[key] = replacement.into();
        registry.records[0] = serde_json::from_value(changed).unwrap();
        assert!(registry.records[0].has_complete_attestation());
        assert_unpinned(&registry, &manifest);

        let mut changed = baseline.clone();
        changed.as_object_mut().unwrap().remove(key).expect("complete record field");
        match serde_json::from_value(changed) {
            Ok(record) => {
                registry.records[0] = record;
                assert_unpinned(&registry, &manifest);
            }
            Err(err) => assert!(err.to_string().contains(key), "{err:?}"),
        }
    }
    registry.records.clear();
    assert_unpinned(&registry, &manifest);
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
    let vs = run_synthetic(&grades, &prov, &registry_subset(&["probe-combined"]), &[]);
    assert!(vs.iter().any(|v| v.invariant == "ANTI-GAMING-PROBE-REUSE"), "{vs:?}");
}

#[test]
fn mutation_probe_reused_by_two_shapes_with_combined_set_is_accepted() {
    let grades = [
        GradeEntry { rule: "REL-TYPED".into(), variant: "default".into(), severity: Severity::Error, evidence: Evidence::Observed },
        GradeEntry { rule: "REF-HEADER".into(), variant: "default".into(), severity: Severity::Error, evidence: Evidence::Observed },
    ];
    let prov = [
        ProvenanceEntry {
            rule: "REL-TYPED",
            variant: "default",
            basis: Basis::Measured { probes: &["probe-combined"], isolation: Isolation::CombinedSet, spec: None },
        },
        ProvenanceEntry {
            rule: "REF-HEADER",
            variant: "default",
            basis: Basis::Measured { probes: &["probe-combined"], isolation: Isolation::CombinedSet, spec: None },
        },
    ];
    let mut registry = registry_subset(&["probe-combined"]);
    let record = &mut registry.records[0];
    record.shape_key = "REL-TYPED::default".into();
    record.combined_shapes = vec!["REF-HEADER::default".into()];
    record.status = RecordStatus::Anchored;
    let path = "corpus/calibration/13-rel-typed.docx";
    let bytes = std::fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join(path)).unwrap();
    record.fixture_path = Some(path.into());
    record.fixture_sha256 = Some(sha256_hex(&bytes));
    record.harness_version = Some("synthetic-harness-v1".into());
    let vs = run_synthetic(&grades, &prov, &registry, &[]);
    assert!(vs.is_empty(), "{vs:?}");
}

#[test]
fn mutation_one_factor_rejects_two_shape_anchor_with_sole_claimant() {
    let grades = [
        GradeEntry { rule: "REL-TYPED".into(), variant: "default".into(), severity: Severity::Error, evidence: Evidence::Observed },
        GradeEntry { rule: "REF-HEADER".into(), variant: "default".into(), severity: Severity::Warning, evidence: Evidence::Inferred },
    ];
    let prov = [
        ProvenanceEntry {
            rule: "REL-TYPED",
            variant: "default",
            basis: Basis::Measured { probes: &["probe-combined"], isolation: Isolation::OneFactor, spec: None },
        },
        ProvenanceEntry {
            rule: "REF-HEADER",
            variant: "default",
            basis: Basis::Inferred { rationale: "unclaimed second shape", field_report: None },
        },
    ];
    let mut registry = registry_subset(&["probe-combined"]);
    let record = &mut registry.records[0];
    record.shape_key = "REL-TYPED::default".into();
    record.combined_shapes = vec!["REF-HEADER::default".into()];
    record.status = RecordStatus::Anchored;
    let path = "corpus/calibration/13-rel-typed.docx";
    let bytes = std::fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join(path)).unwrap();
    record.fixture_path = Some(path.into());
    record.fixture_sha256 = Some(sha256_hex(&bytes));
    record.harness_version = Some("synthetic-harness-v1".into());
    assert!(record.has_complete_attestation());

    let vs = run_synthetic(&grades, &prov, &registry, &[]);
    assert!(vs.iter().any(|v| v.rule == "REL-TYPED" && v.invariant == "I1-SHAPE-MISMATCH"), "{vs:?}");
    assert!(vs.iter().any(|v| v.rule == "REL-TYPED" && v.invariant == "I1-INCOMPLETE-ATTESTATION"), "{vs:?}");

    // A repeated primary key adds no distinct second factor and remains valid for OneFactor.
    registry.records[0].combined_shapes = vec!["REL-TYPED::default".into()];
    let vs_repeated = run_synthetic(&grades, &prov, &registry, &[]);
    assert!(vs_repeated.is_empty(), "{vs_repeated:?}");
}

#[test]
fn mutation_tolerated_probe_cannot_back_error() {
    let grades = [GradeEntry { rule: "PKG-NOT-ZIP".into(), variant: "default".into(), severity: Severity::Error, evidence: Evidence::Observed }];
    let prov = [ProvenanceEntry {
        rule: "PKG-NOT-ZIP",
        variant: "default",
        basis: Basis::Measured { probes: &["probe-tolerated"], isolation: Isolation::OneFactor, spec: None },
    }];
    let vs = run_synthetic(&grades, &prov, &registry_subset(&["probe-tolerated"]), &[]);
    assert!(vs.iter().any(|v| v.invariant == "I1b-TOLERATED-AT-ERROR"), "{vs:?}");
}

#[test]
fn mutation_not_judgeable_or_failed_control_never_satisfies_measured() {
    let grades = [GradeEntry { rule: "PKG-NOT-ZIP".into(), variant: "default".into(), severity: Severity::Warning, evidence: Evidence::Observed }];
    for probes in [&["probe-nj"][..], &["probe-failed-control"][..]] {
        let prov = [ProvenanceEntry {
            rule: "PKG-NOT-ZIP",
            variant: "default",
            basis: Basis::Measured { probes, isolation: Isolation::OneFactor, spec: None },
        }];
        let vs = run_synthetic(&grades, &prov, &registry_subset(probes), &[]);
        assert!(vs.iter().any(|v| v.invariant == "I1b-NOT-JUDGEABLE"), "{probes:?}: {vs:?}");
    }
}

#[test]
fn mutation_construction_requires_non_empty_why_and_accepts_closed_kinds() {
    let reg = registry_subset(&["probe-adverse"]);
    for kind in [ConstructionKind::UnreadableContainer, ConstructionKind::MissingPackageManifest, ConstructionKind::UnparseableXml] {
        let grades =
            [GradeEntry { rule: "PKG-NOT-ZIP".into(), variant: "default".into(), severity: Severity::Corrupt, evidence: Evidence::ByConstruction }];
        let ok_prov =
            [ProvenanceEntry { rule: "PKG-NOT-ZIP", variant: "default", basis: Basis::Construction { kind, why: "structural impossibility" } }];
        assert!(run_synthetic(&grades, &ok_prov, &reg, &[]).is_empty());

        let bad_prov = [ProvenanceEntry { rule: "PKG-NOT-ZIP", variant: "default", basis: Basis::Construction { kind, why: "   " } }];
        let vs = run_synthetic(&grades, &bad_prov, &reg, &[]);
        assert!(vs.iter().any(|v| v.invariant == "I3-EMPTY-WHY"), "{vs:?}");
    }
}

#[test]
fn mutation_error_on_interim_inferred_or_spec_is_rejected_by_i4() {
    let reg = registry_subset(&["probe-adverse"]);
    let cases = [
        (Severity::Error, Evidence::Inferred, Basis::Interim { owes: "#8079", added: "2026-11-30", spec: None }, "I4-INTERIM-AT-ERROR"),
        (Severity::Error, Evidence::Inferred, Basis::Inferred { rationale: "theory only", field_report: None }, "I4-INFERRED-AT-ERROR"),
        (Severity::Corrupt, Evidence::Inferred, Basis::Inferred { rationale: "theory only", field_report: None }, "I4-INFERRED-AT-ERROR"),
        (
            Severity::Error,
            Evidence::Inferred,
            Basis::Measured { probes: &["probe-adverse"], isolation: Isolation::OneFactor, spec: None },
            "I4-INFERRED-AT-ERROR",
        ),
        (Severity::Error, Evidence::MsDocumented, Basis::Spec { citation: "ECMA-376 §1.1", tolerated_probes: &[] }, "I4-SPEC-AT-ERROR"),
        (Severity::Corrupt, Evidence::Inferred, Basis::Interim { owes: "#8079", added: "2026-11-30", spec: None }, "I4-INTERIM-AT-ERROR"),
    ];
    for (severity, evidence, basis, want) in cases {
        let grades = [GradeEntry { rule: "PKG-NOT-ZIP".into(), variant: "default".into(), severity, evidence }];
        let prov = [ProvenanceEntry { rule: "PKG-NOT-ZIP", variant: "default", basis }];
        let vs = run_synthetic(&grades, &prov, &reg, &[]);
        assert!(vs.iter().any(|v| v.invariant == want), "expected {want}, got {vs:?}");
    }
}

#[test]
fn mutation_interim_requires_valid_issue_and_date() {
    let reg = registry_subset(&["probe-adverse"]);
    let grades = [GradeEntry { rule: "PKG-NOT-ZIP".into(), variant: "default".into(), severity: Severity::Warning, evidence: Evidence::Inferred }];
    let bad_prov =
        [ProvenanceEntry { rule: "PKG-NOT-ZIP", variant: "default", basis: Basis::Interim { owes: "TBD", added: "2026-13-99", spec: None } }];
    let vs = run_synthetic(&grades, &bad_prov, &reg, &[]);
    assert!(vs.iter().any(|v| v.invariant == "INTERIM-OWES"), "{vs:?}");
    assert!(vs.iter().any(|v| v.invariant == "INTERIM-DATE"), "{vs:?}");
}

#[test]
fn mutation_missing_or_orphaned_provenance_fails_bijection() {
    let reg = registry_subset(&["probe-adverse"]);
    let grades = [GradeEntry { rule: "PKG-NOT-ZIP".into(), variant: "default".into(), severity: Severity::Warning, evidence: Evidence::Inferred }];
    let vs_missing = run_synthetic(&grades, &[], &reg, &[]);
    assert!(vs_missing.iter().any(|v| v.invariant == "I5-MISSING-PROV"), "{vs_missing:?}");

    let orphan_prov =
        [ProvenanceEntry { rule: "ORPHAN-RULE", variant: "default", basis: Basis::Inferred { rationale: "stale", field_report: None } }];
    let vs_orphan = run_synthetic(&[], &orphan_prov, &reg, &[]);
    assert!(vs_orphan.iter().any(|v| v.invariant == "I5-ORPHAN-PROV"), "{vs_orphan:?}");
}

#[test]
fn mutation_missing_fixture_path_is_rejected() {
    let mut reg = registry_subset(&["probe-adverse"]);
    reg.records[0].fixture_path = Some("corpus/calibration/does-not-exist.docx".into());
    let (vs, _) = check_registry(&reg, None, Path::new(env!("CARGO_MANIFEST_DIR")));
    assert!(vs.iter().any(|v| v.invariant == "REG-FIXTURE"), "{vs:?}");
}

struct TempDirGuard(PathBuf);

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn unique_temp_dir(label: &str) -> TempDirGuard {
    use std::sync::atomic::{AtomicU64, Ordering};

    static SEQ: AtomicU64 = AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.subsec_nanos());
    let raw_dir = std::env::temp_dir().join(format!("wordcraft-validate-{label}-{}-{nanos}-{seq}", std::process::id()));
    let dir = std::path::absolute(&raw_dir).unwrap();
    assert!(dir.is_absolute(), "sandbox temp dir must be absolute: {}", dir.display());
    std::fs::create_dir_all(&dir).unwrap();
    TempDirGuard(dir)
}

fn run_test_git(repo_root: &Path, args: &[&str]) -> String {
    let out = git_command(repo_root).args(args).output().unwrap();
    assert!(out.status.success(), "git {args:?} failed: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8(out.stdout).unwrap()
}

fn init_temp_git_repo(repo_root: &Path) {
    run_test_git(repo_root, &["init"]);
    let reported_top = run_test_git(repo_root, &["rev-parse", "--show-toplevel"]);
    let git_root = Path::new(reported_top.trim_end_matches(['\r', '\n']));
    let reported_root = std::fs::canonicalize(git_root).unwrap();
    let expected_root = std::fs::canonicalize(repo_root).unwrap();
    assert_eq!(reported_root, expected_root, "temporary git repo must resolve to its own root before staging");
    let empty_hooks = git_root.join(".git").join("wordcraft-empty-hooks");
    assert!(empty_hooks.is_absolute(), "empty hooks path must be absolute: {}", empty_hooks.display());
    std::fs::create_dir(&empty_hooks).unwrap();
    let empty_hooks_arg = empty_hooks.to_str().expect("temp hooks path must be UTF-8");
    run_test_git(repo_root, &["config", "--local", "core.autocrlf", "false"]);
    run_test_git(repo_root, &["config", "--local", "core.hooksPath", empty_hooks_arg]);
}

fn commit_test_git(repo_root: &Path, message: &str) {
    run_test_git(
        repo_root,
        &["-c", "user.name=WordCraft Test", "-c", "user.email=test@wordcraft.invalid", "-c", "commit.gpgsign=false", "commit", "-m", message],
    );
}

#[test]
fn mutation_anchored_fixture_requires_relative_tracked_checkout_path() {
    let sandbox = unique_temp_dir("anchor-test");
    let repo_root = sandbox.0.join("repo");
    let crate_root = repo_root.join("crates/validate");
    let fixture_dir = crate_root.join("corpus/calibration");
    std::fs::create_dir_all(&fixture_dir).unwrap();

    let source_bytes = std::fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("corpus/calibration/01-not-zip.docx")).unwrap();
    let tracked = fixture_dir.join("01-not-zip.docx");
    let untracked = fixture_dir.join("untracked.docx");
    let staged_only = fixture_dir.join("staged-only.docx");
    let outside = sandbox.0.join("outside.docx");
    std::fs::write(&tracked, &source_bytes).unwrap();
    std::fs::write(&untracked, &source_bytes).unwrap();
    std::fs::write(&staged_only, &source_bytes).unwrap();
    std::fs::write(&outside, &source_bytes).unwrap();

    init_temp_git_repo(&repo_root);
    run_test_git(&repo_root, &["add", "crates/validate/corpus/calibration/01-not-zip.docx"]);
    commit_test_git(&repo_root, "commit baseline anchored fixture");

    let grades = [GradeEntry { rule: "PKG-NOT-ZIP".into(), variant: "default".into(), severity: Severity::Error, evidence: Evidence::Observed }];
    let prov = [ProvenanceEntry {
        rule: "PKG-NOT-ZIP",
        variant: "default",
        basis: Basis::Measured { probes: &["probe-adverse"], isolation: Isolation::OneFactor, spec: None },
    }];

    // Baseline: relative committed fixture inside the checkout succeeds and enters verified_anchors.
    let base_reg = registry_subset(&["probe-adverse"]);
    let (vs, verified) = check_registry(&base_reg, None, &crate_root);
    assert!(vs.is_empty(), "{vs:?}");
    assert!(verified.verified_anchors.contains("probe-adverse"));
    assert!(check_grades(&grades, &prov, &base_reg, &[], &crate_root).is_empty());

    let hardlink_to_tracked = fixture_dir.join("untracked-hardlink.docx");
    std::fs::hard_link(&tracked, &hardlink_to_tracked).unwrap();

    let mut bad_paths: Vec<(&str, String)> = vec![
        ("absolute-tracked", tracked.to_string_lossy().into_owned()),
        ("untracked-in-checkout", "corpus/calibration/untracked.docx".into()),
        ("staged-uncommitted", "corpus/calibration/staged-only.docx".into()),
        ("parent-escape-outside-checkout", "../../../outside.docx".into()),
        ("dotdot-alias-to-tracked", "corpus/calibration/../calibration/01-not-zip.docx".into()),
        ("untracked-hardlink-to-tracked", "corpus/calibration/untracked-hardlink.docx".into()),
    ];

    #[cfg(unix)]
    {
        let link_untracked = fixture_dir.join("link-untracked.docx");
        let link_outside = fixture_dir.join("link-outside.docx");
        let untracked_link_to_tracked = fixture_dir.join("untracked-link-to-tracked.docx");
        let tracked_link_to_tracked = fixture_dir.join("tracked-link-to-tracked.docx");
        let alias_dir = crate_root.join("corpus/alias-dir");
        std::os::unix::fs::symlink(&untracked, &link_untracked).unwrap();
        std::os::unix::fs::symlink(&outside, &link_outside).unwrap();
        std::os::unix::fs::symlink(&tracked, &untracked_link_to_tracked).unwrap();
        std::os::unix::fs::symlink(&tracked, &tracked_link_to_tracked).unwrap();
        std::os::unix::fs::symlink(&fixture_dir, &alias_dir).unwrap();
        run_test_git(
            &repo_root,
            &[
                "add",
                "crates/validate/corpus/calibration/link-untracked.docx",
                "crates/validate/corpus/calibration/link-outside.docx",
                "crates/validate/corpus/calibration/tracked-link-to-tracked.docx",
            ],
        );
        commit_test_git(&repo_root, "commit symlink fixtures");
        bad_paths.push(("tracked-symlink-to-untracked", "corpus/calibration/link-untracked.docx".into()));
        bad_paths.push(("tracked-symlink-to-outside", "corpus/calibration/link-outside.docx".into()));
        bad_paths.push(("untracked-symlink-to-tracked", "corpus/calibration/untracked-link-to-tracked.docx".into()));
        bad_paths.push(("tracked-symlink-to-tracked", "corpus/calibration/tracked-link-to-tracked.docx".into()));
        bad_paths.push(("untracked-dir-symlink-to-tracked", "corpus/alias-dir/01-not-zip.docx".into()));
    }

    // Stage staged-only.docx after the symlink commit so it exists in the index but not in HEAD.
    run_test_git(&repo_root, &["add", "crates/validate/corpus/calibration/staged-only.docx"]);

    for (label, path) in bad_paths {
        let mut reg = registry_subset(&["probe-adverse"]);
        reg.records[0].fixture_path = Some(path);
        let (vs, verified) = check_registry(&reg, None, &crate_root);
        assert!(vs.iter().any(|v| v.invariant == "REG-FIXTURE"), "{label}: {vs:?}");
        assert!(!verified.verified_anchors.contains("probe-adverse"), "{label} must not verify anchor");
        let grade_vs = check_grades(&grades, &prov, &reg, &[], &crate_root);
        assert!(grade_vs.iter().any(|v| v.invariant == "I1-INCOMPLETE-ATTESTATION"), "{label}: {grade_vs:?}");
    }
}

fn verify_child_test_output(out: &std::process::Output, marker: &str) -> Result<(), String> {
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    if !out.status.success() {
        return Err(format!("child test failed ({}):\nstdout:\n{stdout}\nstderr:\n{stderr}", out.status));
    }
    if !stdout.lines().any(|line| line.trim_end_matches('\r') == marker) {
        return Err(format!("child test exited successfully without exact completion marker {marker:?}:\nstdout:\n{stdout}\nstderr:\n{stderr}"));
    }
    Ok(())
}

#[test]
fn mutation_anchored_fixture_ignores_inherited_git_env_overrides() {
    const CHILD_ENV: &str = "WORDCRAFT_VALIDATE_GIT_ENV_CHILD";
    const CHILD_DONE_MARKER: &str = "WORDCRAFT_VALIDATE_GIT_ENV_CHILD_VERIFIED";

    let cmd = git_command(Path::new(env!("CARGO_MANIFEST_DIR")));
    let removed: HashSet<&str> = cmd.get_envs().filter_map(|(k, v)| v.is_none().then(|| k.to_str()).flatten()).collect();
    for required in ["GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE", "GIT_COMMON_DIR", "GIT_OBJECT_DIRECTORY"] {
        assert!(removed.contains(required), "git_command must strip {required}");
    }

    if std::env::var_os(CHILD_ENV).is_some() {
        for required in ["GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE", "GIT_COMMON_DIR", "GIT_OBJECT_DIRECTORY"] {
            assert!(std::env::var_os(required).is_some(), "child test expects {required} to be poisoned");
        }
        let sandbox = unique_temp_dir("git-env-child");
        let repo_root = sandbox.0.join("repo");
        let crate_root = repo_root.join("crates/validate");
        let fixture_dir = crate_root.join("corpus/calibration");
        std::fs::create_dir_all(&fixture_dir).unwrap();

        let source_bytes = std::fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("corpus/calibration/01-not-zip.docx")).unwrap();
        std::fs::write(fixture_dir.join("01-not-zip.docx"), &source_bytes).unwrap();

        init_temp_git_repo(&repo_root);
        run_test_git(&repo_root, &["add", "crates/validate/corpus/calibration/01-not-zip.docx"]);
        commit_test_git(&repo_root, "commit fixture");

        let base_reg = registry_subset(&["probe-adverse"]);
        let (vs, verified) = check_registry(&base_reg, None, &crate_root);
        assert!(vs.is_empty(), "{vs:?}");
        assert!(verified.verified_anchors.contains("probe-adverse"));
        println!("{CHILD_DONE_MARKER}");
        return;
    }

    let sandbox = unique_temp_dir("git-env-parent");
    let poison_file = sandbox.0.join("not-a-git-dir");
    std::fs::write(&poison_file, b"poison").unwrap();

    let out = Command::new(std::env::current_exe().unwrap())
        .env(CHILD_ENV, "1")
        .env("GIT_DIR", &poison_file)
        .env("GIT_WORK_TREE", &poison_file)
        .env("GIT_INDEX_FILE", &poison_file)
        .env("GIT_COMMON_DIR", &poison_file)
        .env("GIT_OBJECT_DIRECTORY", &poison_file)
        .args(["--exact", "evidence_audit_tests::mutation_anchored_fixture_ignores_inherited_git_env_overrides", "--nocapture"])
        .output()
        .unwrap();
    verify_child_test_output(&out, CHILD_DONE_MARKER).unwrap_or_else(|err| panic!("poisoned Git env {err}"));
}

#[test]
fn mutation_child_test_verification_rejects_vacuous_exit_zero_filter() {
    const MARKER: &str = "WORDCRAFT_VALIDATE_GIT_ENV_CHILD_VERIFIED";

    let stale_out = Command::new(std::env::current_exe().unwrap())
        .env("WORDCRAFT_VALIDATE_GIT_ENV_CHILD", "1")
        .args(["--exact", "evidence_audit_tests::nonexistent_stale_child_test", "--nocapture"])
        .output()
        .unwrap();
    assert!(stale_out.status.success(), "sanity: libtest exits 0 when exact filter matches zero tests");
    assert!(verify_child_test_output(&stale_out, MARKER).is_err(), "vacuous exit-0 child without completion marker must be rejected");

    let mut substring_only = stale_out.clone();
    substring_only.stdout = format!("prefix-{MARKER}-suffix\n").into_bytes();
    assert!(verify_child_test_output(&substring_only, MARKER).is_err(), "partial line match must not satisfy exact marker check");

    let mut exact_match = stale_out;
    exact_match.stdout = format!("running 1 test\n{MARKER}\ntest result: ok.\n").into_bytes();
    verify_child_test_output(&exact_match, MARKER).unwrap();
}

#[test]
fn mutation_anchored_fixture_hashes_head_blob_and_rejects_working_tree_drift() {
    let sandbox = unique_temp_dir("head-blob-test");
    let repo_root = sandbox.0.join("repo");
    let crate_root = repo_root.join("crates/validate");
    let fixture_dir = crate_root.join("corpus/calibration");
    std::fs::create_dir_all(&fixture_dir).unwrap();

    let live_root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let not_zip_bytes = std::fs::read(live_root.join("corpus/calibration/01-not-zip.docx")).unwrap();
    let no_main_bytes = std::fs::read(live_root.join("corpus/calibration/05-no-main.docx")).unwrap();

    let good_fixture = fixture_dir.join("01-not-zip.docx");
    let bad_head_fixture = fixture_dir.join("bad-head.docx");
    let wrong_shape_fixture = fixture_dir.join("wrong-shape.docx");
    std::fs::write(&good_fixture, &not_zip_bytes).unwrap();
    std::fs::write(&bad_head_fixture, b"committed-but-wrong-bytes").unwrap();
    std::fs::write(&wrong_shape_fixture, &no_main_bytes).unwrap();

    init_temp_git_repo(&repo_root);
    run_test_git(
        &repo_root,
        &[
            "add",
            "crates/validate/corpus/calibration/01-not-zip.docx",
            "crates/validate/corpus/calibration/bad-head.docx",
            "crates/validate/corpus/calibration/wrong-shape.docx",
        ],
    );
    commit_test_git(&repo_root, "commit anchored test fixtures");

    let grades = [GradeEntry { rule: "PKG-NOT-ZIP".into(), variant: "default".into(), severity: Severity::Error, evidence: Evidence::Observed }];
    let prov = [ProvenanceEntry {
        rule: "PKG-NOT-ZIP",
        variant: "default",
        basis: Basis::Measured { probes: &["probe-adverse"], isolation: Isolation::OneFactor, spec: None },
    }];

    // Clean baseline passes.
    let base_reg = registry_subset(&["probe-adverse"]);
    let (vs, verified) = check_registry(&base_reg, None, &crate_root);
    assert!(vs.is_empty(), "{vs:?}");
    assert!(verified.verified_anchors.contains("probe-adverse"));

    // 1. Committed HEAD blob matches digest and shape, but working tree has uncommitted drift:
    //    digest/shape still validate the HEAD blob (no REG-SHA256-MISMATCH / REG-FIXTURE-SHAPE),
    //    while working-tree drift is reported separately via REG-FIXTURE-DRIFT and withholds anchor verification.
    let mut dirty_bytes = not_zip_bytes.clone();
    dirty_bytes.push(b'\n');
    std::fs::write(&good_fixture, &dirty_bytes).unwrap();
    for stage in [false, true] {
        if stage {
            run_test_git(&repo_root, &["add", "crates/validate/corpus/calibration/01-not-zip.docx"]);
        }
        let (vs, verified) = check_registry(&base_reg, None, &crate_root);
        assert!(vs.iter().any(|v| v.invariant == "REG-FIXTURE-DRIFT"), "stage={stage}: {vs:?}");
        assert!(!vs.iter().any(|v| v.invariant == "REG-SHA256-MISMATCH"), "stage={stage} must hash HEAD blob: {vs:?}");
        assert!(!vs.iter().any(|v| v.invariant == "REG-FIXTURE-SHAPE"), "stage={stage} must shape-check HEAD blob: {vs:?}");
        assert_eq!(verified.computed_shas.get("probe-adverse"), base_reg.records[0].fixture_sha256.as_ref());
        assert!(!verified.verified_anchors.contains("probe-adverse"), "stage={stage} dirty fixture must not verify anchor");
        let grade_vs = check_grades(&grades, &prov, &base_reg, &[], &crate_root);
        assert!(grade_vs.iter().any(|v| v.invariant == "REG-FIXTURE-DRIFT"), "stage={stage}: {grade_vs:?}");
        assert!(grade_vs.iter().any(|v| v.invariant == "I1-INCOMPLETE-ATTESTATION"), "stage={stage}: {grade_vs:?}");
    }

    // 2. Converse: HEAD blob does NOT match record digest, while working tree (and even index) is edited
    //    to match the expected bytes. Must fail REG-SHA256-MISMATCH and REG-FIXTURE-DRIFT, never verify.
    std::fs::write(&bad_head_fixture, &not_zip_bytes).unwrap();
    run_test_git(&repo_root, &["add", "crates/validate/corpus/calibration/bad-head.docx"]);
    let mut bad_head_reg = registry_subset(&["probe-adverse"]);
    bad_head_reg.records[0].fixture_path = Some("corpus/calibration/bad-head.docx".into());
    let (vs, verified) = check_registry(&bad_head_reg, None, &crate_root);
    assert!(vs.iter().any(|v| v.invariant == "REG-SHA256-MISMATCH"), "{vs:?}");
    assert!(vs.iter().any(|v| v.invariant == "REG-FIXTURE-DRIFT"), "{vs:?}");
    assert!(!verified.verified_anchors.contains("probe-adverse"));

    // 3. Shape check also consumes the HEAD blob: HEAD matches fixture_sha256 (05-no-main.docx) but does
    //    not emit PKG-NOT-ZIP::default, while working tree is replaced with 01-not-zip.docx.
    std::fs::write(&wrong_shape_fixture, &not_zip_bytes).unwrap();
    let mut wrong_shape_reg = registry_subset(&["probe-adverse"]);
    wrong_shape_reg.records[0].fixture_path = Some("corpus/calibration/wrong-shape.docx".into());
    wrong_shape_reg.records[0].fixture_sha256 = Some(sha256_hex(&no_main_bytes));
    let (vs, verified) = check_registry(&wrong_shape_reg, None, &crate_root);
    assert!(!vs.iter().any(|v| v.invariant == "REG-SHA256-MISMATCH"), "{vs:?}");
    assert!(vs.iter().any(|v| v.invariant == "REG-FIXTURE-SHAPE"), "{vs:?}");
    assert!(vs.iter().any(|v| v.invariant == "REG-FIXTURE-DRIFT"), "{vs:?}");
    assert!(!verified.verified_anchors.contains("probe-adverse"));
}

#[test]
fn mutation_anchored_fixture_ignores_git_replace_refs() {
    let sandbox = unique_temp_dir("replace-ref-test");
    let repo_root = sandbox.0.join("repo");
    let crate_root = repo_root.join("crates/validate");
    let fixture_dir = crate_root.join("corpus/calibration");
    std::fs::create_dir_all(&fixture_dir).unwrap();

    let live_root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let good_bytes = std::fs::read(live_root.join("corpus/calibration/01-not-zip.docx")).unwrap();
    let bad_bytes = b"committed-bad-bytes-masked-by-replace-ref".to_vec();
    let fixture = fixture_dir.join("01-not-zip.docx");
    let git_path = "crates/validate/corpus/calibration/01-not-zip.docx";

    init_temp_git_repo(&repo_root);
    std::fs::write(&fixture, &bad_bytes).unwrap();
    run_test_git(&repo_root, &["add", git_path]);
    commit_test_git(&repo_root, "commit bad fixture");
    let bad_commit = run_test_git(&repo_root, &["rev-parse", "HEAD"]).trim().to_string();
    let bad_blob = run_test_git(&repo_root, &["rev-parse", &format!("HEAD:{git_path}")]).trim().to_string();

    std::fs::write(&fixture, &good_bytes).unwrap();
    run_test_git(&repo_root, &["add", git_path]);
    commit_test_git(&repo_root, "commit good fixture");
    let good_commit = run_test_git(&repo_root, &["rev-parse", "HEAD"]).trim().to_string();
    let good_blob = run_test_git(&repo_root, &["rev-parse", &format!("HEAD:{git_path}")]).trim().to_string();

    // Move HEAD back to bad_commit, while placing good_bytes in the working tree.
    run_test_git(&repo_root, &["reset", "--hard", &bad_commit]);
    std::fs::write(&fixture, &good_bytes).unwrap();

    let base_reg = registry_subset(&["probe-adverse"]);

    // 1. Blob replace ref: Git's default view swaps bad_blob -> good_blob, but the audit must
    //    pass --no-replace-objects to cat-file and still see bad_bytes from HEAD.
    run_test_git(&repo_root, &["replace", &bad_blob, &good_blob]);
    let default_cat = git_command(&repo_root).args(["cat-file", "blob", &bad_blob]).output().unwrap();
    assert!(default_cat.status.success());
    assert_eq!(default_cat.stdout, good_bytes, "sanity: blob replace ref should alter default git cat-file");

    let (vs, verified) = check_registry(&base_reg, None, &crate_root);
    assert!(vs.iter().any(|v| v.invariant == "REG-SHA256-MISMATCH"), "blob replace ref must not mask bad HEAD blob: {vs:?}");
    assert!(vs.iter().any(|v| v.invariant == "REG-FIXTURE-DRIFT"), "blob replace ref must not mask working-tree drift: {vs:?}");
    assert!(!verified.verified_anchors.contains("probe-adverse"));
    run_test_git(&repo_root, &["replace", "-d", &bad_blob]);

    // 2. Commit replace ref: Git's default view swaps bad_commit -> good_commit, but the audit
    //    must pass --no-replace-objects to ls-tree and still see bad_blob in HEAD's tree.
    run_test_git(&repo_root, &["replace", &bad_commit, &good_commit]);
    let default_ls = run_test_git(&repo_root, &["ls-tree", "-r", "HEAD", git_path]);
    assert!(default_ls.contains(&good_blob), "sanity: commit replace ref should alter default git ls-tree: {default_ls}");

    let (vs, verified) = check_registry(&base_reg, None, &crate_root);
    assert!(vs.iter().any(|v| v.invariant == "REG-SHA256-MISMATCH"), "commit replace ref must not mask bad HEAD tree: {vs:?}");
    assert!(vs.iter().any(|v| v.invariant == "REG-FIXTURE-DRIFT"), "commit replace ref must not mask working-tree drift: {vs:?}");
    assert!(!verified.verified_anchors.contains("probe-adverse"));
    run_test_git(&repo_root, &["replace", "-d", &bad_commit]);

    // 3. Converse: a valid HEAD fixture remains verifiable even when local replace refs point
    //    both HEAD and its blob at bad objects.
    run_test_git(&repo_root, &["reset", "--hard", &good_commit]);
    run_test_git(&repo_root, &["replace", &good_blob, &bad_blob]);
    run_test_git(&repo_root, &["replace", &good_commit, &bad_commit]);

    let (vs, verified) = check_registry(&base_reg, None, &crate_root);
    assert!(vs.is_empty(), "valid HEAD must be immune to hostile replace refs: {vs:?}");
    assert!(verified.verified_anchors.contains("probe-adverse"));
}

#[test]
fn mutation_check_registry_loads_fresh_checkout_index_per_call() {
    const CHILD_ENV: &str = "WORDCRAFT_VALIDATE_FRESH_INDEX_CHILD";
    const CHILD_DONE_MARKER: &str = "WORDCRAFT_VALIDATE_FRESH_INDEX_CHILD_VERIFIED";

    if std::env::var_os(CHILD_ENV).is_some() {
        let live_root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let base_reg = registry_subset(&["probe-adverse"]);
        for call in 0..2 {
            let (vs, verified) = check_registry(&base_reg, None, live_root);
            assert!(vs.is_empty(), "live call {call} failed: {vs:?}");
            assert!(verified.verified_anchors.contains("probe-adverse"));
        }
        println!("{CHILD_DONE_MARKER}");
        return;
    }

    // 1. Temp repo: advancing HEAD in the same process is observed immediately by subsequent
    //    check_registry calls (bad -> good -> bad), without stale index caching.
    let sandbox = unique_temp_dir("fresh-index-test");
    let repo_root = sandbox.0.join("repo");
    let crate_root = repo_root.join("crates/validate");
    let fixture_dir = crate_root.join("corpus/calibration");
    std::fs::create_dir_all(&fixture_dir).unwrap();

    let live_root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let good_bytes = std::fs::read(live_root.join("corpus/calibration/01-not-zip.docx")).unwrap();
    let fixture = fixture_dir.join("01-not-zip.docx");
    let git_path = "crates/validate/corpus/calibration/01-not-zip.docx";
    let base_reg = registry_subset(&["probe-adverse"]);

    init_temp_git_repo(&repo_root);
    std::fs::write(&fixture, b"v1-bad-bytes").unwrap();
    run_test_git(&repo_root, &["add", git_path]);
    commit_test_git(&repo_root, "commit v1 bad fixture");

    let (vs, verified) = check_registry(&base_reg, None, &crate_root);
    assert!(vs.iter().any(|v| v.invariant == "REG-SHA256-MISMATCH"), "v1 must fail: {vs:?}");
    assert!(!verified.verified_anchors.contains("probe-adverse"));

    std::fs::write(&fixture, &good_bytes).unwrap();
    run_test_git(&repo_root, &["add", git_path]);
    commit_test_git(&repo_root, "commit v2 good fixture");

    let (vs, verified) = check_registry(&base_reg, None, &crate_root);
    assert!(vs.is_empty(), "v2 must see updated HEAD without stale index: {vs:?}");
    assert!(verified.verified_anchors.contains("probe-adverse"));

    std::fs::write(&fixture, b"v3-bad-bytes").unwrap();
    run_test_git(&repo_root, &["add", git_path]);
    commit_test_git(&repo_root, "commit v3 bad fixture");

    let (vs, verified) = check_registry(&base_reg, None, &crate_root);
    assert!(vs.iter().any(|v| v.invariant == "REG-SHA256-MISMATCH"), "v3 must see reverted HEAD: {vs:?}");
    assert!(!verified.verified_anchors.contains("probe-adverse"));

    // 2. Live crate root: two check_registry calls in one process must each run `git ls-tree`
    //    (proving no process-wide OnceLock caches the first HEAD tree for CARGO_MANIFEST_DIR).
    let trace_path = sandbox.0.join("git-trace.log");
    let out = Command::new(std::env::current_exe().unwrap())
        .env(CHILD_ENV, "1")
        .env("GIT_TRACE", &trace_path)
        .args(["--exact", "evidence_audit_tests::mutation_check_registry_loads_fresh_checkout_index_per_call", "--nocapture"])
        .output()
        .unwrap();
    verify_child_test_output(&out, CHILD_DONE_MARKER).unwrap_or_else(|err| panic!("live fresh-index {err}"));
    let trace = std::fs::read_to_string(&trace_path).unwrap();
    let ls_tree_calls = trace.lines().filter(|line| line.contains("ls-tree")).count();
    assert_eq!(ls_tree_calls, 2, "two live check_registry calls must each load a fresh HEAD tree:\n{trace}");
}

fn write_git_config_hooks_path(dir: &Path, config_file: &Path, hooks_dir: &Path) {
    let out = git_command(dir).arg("config").arg("--file").arg(config_file).arg("core.hooksPath").arg(hooks_dir).output().unwrap();
    assert!(out.status.success(), "git config --file failed: {}", String::from_utf8_lossy(&out.stderr));
}

#[test]
fn mutation_temp_git_repo_ignores_developer_hooks() {
    const CHILD_ENV: &str = "WORDCRAFT_VALIDATE_HOOKS_CHILD";
    const CHILD_DONE_MARKER: &str = "WORDCRAFT_VALIDATE_HOOKS_CHILD_VERIFIED";
    const HOOK_REJECT_MSG: &str = "hostile developer hook rejected synthetic commit";

    if std::env::var_os(CHILD_ENV).is_some() {
        let sandbox = unique_temp_dir("hooks-child");
        let canon_sandbox = std::fs::canonicalize(&sandbox.0).unwrap();

        #[cfg(unix)]
        {
            let raw_repo = sandbox.0.join("raw-repo");
            std::fs::create_dir_all(&raw_repo).unwrap();
            run_test_git(&raw_repo, &["init"]);
            std::fs::write(raw_repo.join("probe.txt"), b"x").unwrap();
            run_test_git(&raw_repo, &["add", "probe.txt"]);
            let rejected = git_command(&raw_repo)
                .args([
                    "-c",
                    "user.name=WordCraft Test",
                    "-c",
                    "user.email=test@wordcraft.invalid",
                    "-c",
                    "commit.gpgsign=false",
                    "commit",
                    "-m",
                    "commit fixture",
                ])
                .output()
                .unwrap();
            let stderr = String::from_utf8_lossy(&rejected.stderr);
            assert!(!rejected.status.success() && stderr.contains(HOOK_REJECT_MSG), "sanity: global hook should reject unisolated commit: {stderr}");
        }

        let repo_root = sandbox.0.join("repo");
        let crate_root = repo_root.join("crates/validate");
        let fixture_dir = crate_root.join("corpus/calibration");
        std::fs::create_dir_all(&fixture_dir).unwrap();

        let source_bytes = std::fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("corpus/calibration/01-not-zip.docx")).unwrap();
        std::fs::write(fixture_dir.join("01-not-zip.docx"), &source_bytes).unwrap();

        init_temp_git_repo(&repo_root);
        let configured_hooks = run_test_git(&repo_root, &["config", "--get", "core.hooksPath"]);
        let hooks_path = Path::new(configured_hooks.trim_end_matches(['\r', '\n']));
        assert!(hooks_path.is_absolute(), "local core.hooksPath must be absolute: {}", hooks_path.display());
        assert!(
            std::fs::canonicalize(hooks_path).unwrap().starts_with(&canon_sandbox),
            "local core.hooksPath must live inside sandbox: {}",
            hooks_path.display()
        );
        assert!(std::fs::read_dir(hooks_path).unwrap().next().is_none(), "local core.hooksPath directory must be empty");

        run_test_git(&repo_root, &["add", "crates/validate/corpus/calibration/01-not-zip.docx"]);
        commit_test_git(&repo_root, "commit fixture");

        let base_reg = registry_subset(&["probe-adverse"]);
        let (vs, verified) = check_registry(&base_reg, None, &crate_root);
        assert!(vs.is_empty(), "{vs:?}");
        assert!(verified.verified_anchors.contains("probe-adverse"));
        println!("{CHILD_DONE_MARKER}");
        return;
    }

    let sandbox = unique_temp_dir("hooks-parent");
    let hostile_hooks = sandbox.0.join("hostile-hooks");
    std::fs::create_dir_all(&hostile_hooks).unwrap();
    let script = format!("#!/bin/sh\necho '{HOOK_REJECT_MSG}' >&2\nexit 1\n");
    for hook in ["pre-commit", "commit-msg"] {
        let hook_path = hostile_hooks.join(hook);
        std::fs::write(&hook_path, &script).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&hook_path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
    }
    let global_cfg = sandbox.0.join("global.gitconfig");
    write_git_config_hooks_path(&sandbox.0, &global_cfg, &hostile_hooks);

    let out = Command::new(std::env::current_exe().unwrap())
        .env(CHILD_ENV, "1")
        .env("GIT_CONFIG_GLOBAL", &global_cfg)
        .args(["--exact", "evidence_audit_tests::mutation_temp_git_repo_ignores_developer_hooks", "--nocapture"])
        .output()
        .unwrap();
    verify_child_test_output(&out, CHILD_DONE_MARKER).unwrap_or_else(|err| panic!("hook-immunity {err}"));
}

#[test]
fn mutation_sandbox_temp_dir_is_absolute_under_relative_tmpdir() {
    const CHILD_ENV: &str = "WORDCRAFT_VALIDATE_REL_TMPDIR_CHILD";
    const CHILD_DONE_MARKER: &str = "WORDCRAFT_VALIDATE_REL_TMPDIR_CHILD_VERIFIED";

    if std::env::var_os(CHILD_ENV).is_some() {
        #[cfg(unix)]
        assert!(std::env::temp_dir().is_relative(), "sanity: relative TMPDIR should yield a relative temp_dir");

        let sandbox = unique_temp_dir("rel-tmpdir-child");
        assert!(sandbox.0.is_absolute(), "unique_temp_dir must absolutize relative TMPDIR: {}", sandbox.0.display());
        let expected_parent = std::fs::canonicalize("rel-tmp").unwrap();
        let actual_sandbox = std::fs::canonicalize(&sandbox.0).unwrap();
        assert!(
            actual_sandbox.starts_with(&expected_parent),
            "sandbox {} must live inside relative temp root {}",
            actual_sandbox.display(),
            expected_parent.display()
        );

        // Exercise both Git-env-sensitive regressions under the relative TMPDIR so GIT_TRACE and
        // GIT_CONFIG_GLOBAL receive absolute paths end-to-end.
        mutation_check_registry_loads_fresh_checkout_index_per_call();
        mutation_temp_git_repo_ignores_developer_hooks();

        println!("{CHILD_DONE_MARKER}");
        return;
    }

    let outer = unique_temp_dir("rel-tmpdir-parent");
    let rel_tmp = outer.0.join("rel-tmp");
    std::fs::create_dir_all(&rel_tmp).unwrap();

    let mut cmd = Command::new(std::env::current_exe().unwrap());
    cmd.current_dir(&outer.0).env(CHILD_ENV, "1").env("TMPDIR", "rel-tmp").args([
        "--exact",
        "evidence_audit_tests::mutation_sandbox_temp_dir_is_absolute_under_relative_tmpdir",
        "--nocapture",
    ]);
    #[cfg(windows)]
    cmd.env("TMP", "rel-tmp").env("TEMP", "rel-tmp");
    let out = cmd.output().unwrap();
    verify_child_test_output(&out, CHILD_DONE_MARKER).unwrap_or_else(|err| panic!("relative-TMPDIR {err}"));
}

#[test]
fn mutation_temp_git_repo_hooks_config_handles_hash_in_sandbox_path() {
    const CHILD_ENV: &str = "WORDCRAFT_VALIDATE_HASH_TMPDIR_CHILD";
    const CHILD_DONE_MARKER: &str = "WORDCRAFT_VALIDATE_HASH_TMPDIR_CHILD_VERIFIED";

    if std::env::var_os(CHILD_ENV).is_some() {
        assert!(std::env::temp_dir().to_string_lossy().contains('#'), "sanity: child temp_dir must contain '#': {}", std::env::temp_dir().display());

        let sandbox = unique_temp_dir("hash-hooks-check");
        let hooks_dir = sandbox.0.join("hostile-hooks");
        std::fs::create_dir_all(&hooks_dir).unwrap();
        let cfg = sandbox.0.join("global.gitconfig");
        write_git_config_hooks_path(&sandbox.0, &cfg, &hooks_dir);

        let read_back = git_command(&sandbox.0).arg("config").arg("--file").arg(&cfg).arg("--get").arg("core.hooksPath").output().unwrap();
        assert!(read_back.status.success(), "git config --file --get failed: {}", String::from_utf8_lossy(&read_back.stderr));
        let got = String::from_utf8(read_back.stdout).unwrap();
        assert_eq!(Path::new(got.trim_end_matches(['\r', '\n'])), hooks_dir.as_path(), "core.hooksPath must round-trip full path containing '#'");

        // Run the full hook-immunity regression under the '#'-containing temp root so both
        // global core.hooksPath and local init_temp_git_repo core.hooksPath are verified end-to-end.
        mutation_temp_git_repo_ignores_developer_hooks();

        println!("{CHILD_DONE_MARKER}");
        return;
    }

    let outer = unique_temp_dir("hash-tmpdir-parent");
    let hash_tmp = outer.0.join("wordcraft#test");
    std::fs::create_dir_all(&hash_tmp).unwrap();

    let mut cmd = Command::new(std::env::current_exe().unwrap());
    cmd.env(CHILD_ENV, "1").env("TMPDIR", &hash_tmp).args([
        "--exact",
        "evidence_audit_tests::mutation_temp_git_repo_hooks_config_handles_hash_in_sandbox_path",
        "--nocapture",
    ]);
    #[cfg(windows)]
    cmd.env("TMP", &hash_tmp).env("TEMP", &hash_tmp);
    let out = cmd.output().unwrap();
    verify_child_test_output(&out, CHILD_DONE_MARKER).unwrap_or_else(|err| panic!("hash-TMPDIR {err}"));
}

#[test]
fn mutation_missing_anchored_fixture_digest_is_rejected_at_the_record() {
    let mut value: serde_json::Value = serde_json::from_str(EVIDENCE_JSON).unwrap();
    let entry = value["records"].as_array_mut().unwrap().iter_mut().find(|rec| rec["id"] == "05-no-main").unwrap();
    assert!(entry.as_object_mut().unwrap().remove("fixture_sha256").is_some());
    let registry: EvidenceRegistry = serde_json::from_value(value).unwrap();
    let (violations, _) = check_registry(&registry, None, Path::new(env!("CARGO_MANIFEST_DIR")));
    assert!(violations.iter().any(|v| v.variant == "05-no-main" && v.invariant == "REG-STATUS-FIELDS"), "{violations:?}");
}

#[test]
fn mutation_swapped_anchored_paths_and_digests_are_rejected_for_each_shape() {
    let registry: EvidenceRegistry = serde_json::from_str(EVIDENCE_JSON).unwrap();
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    for (left, right) in [("05-no-main", "06-ct-undeclared"), ("08-xml-malformed-main", "09-xml-malformed-unused")] {
        let mut left_rec = registry.records.iter().find(|rec| rec.id == left).unwrap().clone();
        let mut right_rec = registry.records.iter().find(|rec| rec.id == right).unwrap().clone();
        std::mem::swap(&mut left_rec.fixture_path, &mut right_rec.fixture_path);
        std::mem::swap(&mut left_rec.fixture_sha256, &mut right_rec.fixture_sha256);
        let swapped = EvidenceRegistry { schema_version: registry.schema_version, records: vec![left_rec, right_rec] };
        // Check the fixture itself independently of the record manifest.
        let (violations, verified) = check_registry(&swapped, None, root);
        for id in [left, right] {
            assert!(violations.iter().any(|v| v.variant == id && v.invariant == "REG-FIXTURE-SHAPE"), "{violations:?}");
            assert!(!verified.verified_anchors.contains(id));
        }
    }
}

#[test]
fn derived_debt_report_does_not_gate_on_ceiling_and_rejects_bad_debt_fields() {
    // Item 5: nothing fails on a debt ceiling or cutoff date; derived counts report what is in
    // the table, while malformed debt metadata and stale/orphan targets still fail.
    let reg = registry_subset(&["probe-adverse"]);
    let grades = [GradeEntry { rule: "PKG-NOT-ZIP".into(), variant: "default".into(), severity: Severity::Error, evidence: Evidence::MsDocumented }];
    let prov =
        [ProvenanceEntry { rule: "PKG-NOT-ZIP", variant: "default", basis: Basis::Spec { citation: "ECMA-376 §1.1", tolerated_probes: &[] } }];
    let valid_debt = [LegacyDebtEntry {
        rule: "PKG-NOT-ZIP",
        variant: "default",
        tracking_issue: "#8079",
        added: "2027-01-15",
        kind: LegacyDebtKind::ErrorOnSpec,
        reason: "post-cutoff date is not a gating ceiling",
    }];
    let vs_ok = run_synthetic(&grades, &prov, &reg, &valid_debt);
    assert!(vs_ok.is_empty(), "{vs_ok:?}");
    let report = summarize_debt(&grades, &prov, &valid_debt);
    assert_eq!(report.total_debt, valid_debt.len());
    assert_eq!(report.error_class_debt, 1);

    let bad_debt = [LegacyDebtEntry {
        rule: "PKG-NOT-ZIP",
        variant: "default",
        tracking_issue: "not-an-issue",
        added: "2026-02-31",
        kind: LegacyDebtKind::ErrorOnSpec,
        reason: "   ",
    }];
    let vs_bad = run_synthetic(&grades, &prov, &reg, &bad_debt);
    assert!(vs_bad.iter().any(|v| v.invariant == "DEBT-ISSUE"), "{vs_bad:?}");
    assert!(vs_bad.iter().any(|v| v.invariant == "DEBT-DATE"), "{vs_bad:?}");
    assert!(vs_bad.iter().any(|v| v.invariant == "DEBT-REASON"), "{vs_bad:?}");

    let dup_debt = [valid_debt[0], valid_debt[0]];
    let vs_dup = run_synthetic(&grades, &prov, &reg, &dup_debt);
    assert!(vs_dup.iter().any(|v| v.invariant == "DEBT-DUP"), "{vs_dup:?}");

    let clean_grades =
        [GradeEntry { rule: "PKG-NOT-ZIP".into(), variant: "default".into(), severity: Severity::Error, evidence: Evidence::Observed }];
    let clean_prov = [ProvenanceEntry {
        rule: "PKG-NOT-ZIP",
        variant: "default",
        basis: Basis::Measured { probes: &["probe-adverse"], isolation: Isolation::OneFactor, spec: None },
    }];
    let vs_stale = run_synthetic(&clean_grades, &clean_prov, &reg, &valid_debt);
    assert!(vs_stale.iter().any(|v| v.invariant == "DEBT-STALE"), "{vs_stale:?}");

    let orphan_debt = [LegacyDebtEntry {
        rule: "NO-SUCH-RULE",
        variant: "default",
        tracking_issue: "#8079",
        added: "2026-11-30",
        kind: LegacyDebtKind::ErrorOnSpec,
        reason: "debt pointing at missing grade target",
    }];
    let vs_orphan_debt = run_synthetic(&clean_grades, &clean_prov, &reg, &orphan_debt);
    assert!(vs_orphan_debt.iter().any(|v| v.invariant == "DEBT-STALE" && v.rule == "NO-SUCH-RULE"), "{vs_orphan_debt:?}");
}

#[test]
fn mutation_all_remaining_registry_and_basis_invariants_turn_red() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));

    // REG-SCHEMA, REG-ID (empty + duplicate), REG-SHAPE (missing '::'), REG-BUILD (blank), REG-SHA256 (invalid hex).
    let mut bad_reg = registry_subset(&["probe-tolerated"]);
    bad_reg.schema_version = 99;
    let mut dup = bad_reg.records[0].clone();
    dup.shape_key = "MALFORMED_NO_COLON".into();
    dup.build = Some("   ".into());
    dup.fixture_sha256 = Some("not-a-valid-sha256".into());
    bad_reg.records.push(dup);
    let mut empty_id = bad_reg.records[0].clone();
    empty_id.id = "   ".into();
    bad_reg.records.push(empty_id);
    let (vs_reg, _) = check_registry(&bad_reg, None, root);
    for inv in ["REG-SCHEMA", "REG-ID", "REG-SHAPE", "REG-BUILD", "REG-SHA256"] {
        assert!(vs_reg.iter().any(|v| v.invariant == inv), "expected {inv} in {vs_reg:?}");
    }

    // I5-EMPTY-GRADES, I5-EMPTY-PROV, I5-DUP-GRADE, I5-DUP-PROV.
    let reg = registry_subset(&["probe-adverse"]);
    let vs_empty_bijection = run_synthetic(&[], &[], &reg, &[]);
    assert!(vs_empty_bijection.iter().any(|v| v.invariant == "I5-EMPTY-GRADES"), "{vs_empty_bijection:?}");
    assert!(vs_empty_bijection.iter().any(|v| v.invariant == "I5-EMPTY-PROV"), "{vs_empty_bijection:?}");

    let dup_grades = [
        GradeEntry { rule: "PKG-NOT-ZIP".into(), variant: "default".into(), severity: Severity::Warning, evidence: Evidence::Inferred },
        GradeEntry { rule: "PKG-NOT-ZIP".into(), variant: "default".into(), severity: Severity::Warning, evidence: Evidence::Inferred },
    ];
    let dup_prov = [
        ProvenanceEntry { rule: "PKG-NOT-ZIP", variant: "default", basis: Basis::Inferred { rationale: "ok", field_report: None } },
        ProvenanceEntry { rule: "PKG-NOT-ZIP", variant: "default", basis: Basis::Inferred { rationale: "ok", field_report: None } },
    ];
    let vs_dups = run_synthetic(&dup_grades, &dup_prov, &reg, &[]);
    assert!(vs_dups.iter().any(|v| v.invariant == "I5-DUP-GRADE"), "{vs_dups:?}");
    assert!(vs_dups.iter().any(|v| v.invariant == "I5-DUP-PROV"), "{vs_dups:?}");

    // PAIR, I1-EMPTY-PROBES, I4-EMPTY-RATIONALE.
    let g_obs = [GradeEntry { rule: "PKG-NOT-ZIP".into(), variant: "default".into(), severity: Severity::Warning, evidence: Evidence::Observed }];
    let p_mismatch = [ProvenanceEntry { rule: "PKG-NOT-ZIP", variant: "default", basis: Basis::Inferred { rationale: "   ", field_report: None } }];
    let vs_pair = run_synthetic(&g_obs, &p_mismatch, &reg, &[]);
    assert!(vs_pair.iter().any(|v| v.invariant == "PAIR"), "{vs_pair:?}");
    assert!(vs_pair.iter().any(|v| v.invariant == "I4-EMPTY-RATIONALE"), "{vs_pair:?}");

    let p_empty_probes = [ProvenanceEntry {
        rule: "PKG-NOT-ZIP",
        variant: "default",
        basis: Basis::Measured { probes: &[], isolation: Isolation::OneFactor, spec: None },
    }];
    let vs_empty_probes = run_synthetic(&g_obs, &p_empty_probes, &reg, &[]);
    assert!(vs_empty_probes.iter().any(|v| v.invariant == "I1-EMPTY-PROBES"), "{vs_empty_probes:?}");

    // I2-EMPTY-CITATION, I2-MISSING-TOLERATED, I2-SHAPE-MISMATCH, I2-NOT-TOLERATED.
    let g_spec =
        [GradeEntry { rule: "PKG-NOT-ZIP".into(), variant: "default".into(), severity: Severity::Warning, evidence: Evidence::MsDocumented }];
    let p_spec_bad = [ProvenanceEntry {
        rule: "PKG-NOT-ZIP",
        variant: "default",
        basis: Basis::Spec { citation: "   ", tolerated_probes: &["no-such-probe", "probe-other-shape", "probe-adverse"] },
    }];
    let vs_spec = run_synthetic(&g_spec, &p_spec_bad, &registry_subset(&["probe-adverse", "probe-other-shape"]), &[]);
    for inv in ["I2-EMPTY-CITATION", "I2-MISSING-TOLERATED", "I2-SHAPE-MISMATCH", "I2-NOT-TOLERATED"] {
        assert!(vs_spec.iter().any(|v| v.invariant == inv), "expected {inv} in {vs_spec:?}");
    }
}

#[test]
fn mutation_status_field_invariants_and_enum_deserialization_are_enforced() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));

    // Anchored without fixture_path or fixture_sha256 fails REG-STATUS-FIELDS.
    let mut reg_anchored = registry_subset(&["probe-adverse"]);
    reg_anchored.records[0].fixture_path = None;
    let (vs, _) = check_registry(&reg_anchored, None, root);
    assert!(vs.iter().any(|v| v.invariant == "REG-STATUS-FIELDS"), "{vs:?}");

    // AttestedExternal with fixture_path fails REG-STATUS-FIELDS.
    let mut reg_ext_path = registry_subset(&["probe-tolerated"]);
    reg_ext_path.records[0].fixture_path = Some("corpus/calibration/01-not-zip.docx".into());
    let (vs, _) = check_registry(&reg_ext_path, None, root);
    assert!(vs.iter().any(|v| v.invariant == "REG-STATUS-FIELDS"), "{vs:?}");

    // AttestedExternal with missing or blank run_id fails REG-RUN-ID.
    let mut reg_run = registry_subset(&["probe-tolerated"]);
    reg_run.records[0].run_id = None;
    let (vs_none, _) = check_registry(&reg_run, None, root);
    assert!(vs_none.iter().any(|v| v.invariant == "REG-RUN-ID"), "{vs_none:?}");

    reg_run.records[0].run_id = Some("   ".into());
    let (vs_blank, _) = check_registry(&reg_run, None, root);
    assert!(vs_blank.iter().any(|v| v.invariant == "REG-RUN-ID"), "{vs_blank:?}");

    // Blank harness_version fails REG-HARNESS.
    let mut reg_harness = registry_subset(&["probe-tolerated"]);
    reg_harness.records[0].harness_version = Some("   ".into());
    let (vs_harness, _) = check_registry(&reg_harness, None, root);
    assert!(vs_harness.iter().any(|v| v.invariant == "REG-HARNESS"), "{vs_harness:?}");

    // Empty registry fails REG-EMPTY.
    let empty_reg = EvidenceRegistry { schema_version: 2, records: vec![] };
    let (vs_empty, _) = check_registry(&empty_reg, None, root);
    assert!(vs_empty.iter().any(|v| v.invariant == "REG-EMPTY"), "{vs_empty:?}");

    // Typed enums reject free strings; deny_unknown_fields rejects prose escape fields.
    let valid_json = r#"{
        "schema_version": 2,
        "records": [{
            "id": "synth-1",
            "status": "attested-external",
            "shape_key": "PKG-NOT-ZIP::default",
            "combined_shapes": [],
            "consumer": "WordWeb",
            "build": null,
            "date": "2026-11-30",
            "outcome": "RefusedOpen",
            "control": "Clean",
            "fixture_path": null,
            "fixture_sha256": null,
            "source_filename_sha256": null,
            "run_id": "vm-run-1",
            "harness_version": "vm-harness-v1"
        }]
    }"#;
    assert!(serde_json::from_str::<EvidenceRegistry>(valid_json).is_ok());
    assert!(serde_json::from_str::<EvidenceRegistry>(&valid_json.replace("\"WordWeb\"", "\"free-string-consumer\"")).is_err());
    assert!(serde_json::from_str::<EvidenceRegistry>(&valid_json.replace("\"RefusedOpen\"", "\"opens clean\"")).is_err());
    assert!(serde_json::from_str::<EvidenceRegistry>(&valid_json.replace("\"attested-external\"", "\"prose-only\"")).is_err());
    assert!(serde_json::from_str::<EvidenceRegistry>(&valid_json.replace("\"Clean\"", "\"mostly-clean\"")).is_err());
    assert!(
        serde_json::from_str::<EvidenceRegistry>(
            &valid_json.replace("\"harness_version\": \"vm-harness-v1\"", "\"evidence_md_anchor\": \"| row |\"")
        )
        .is_err()
    );
}

#[test]
fn mutation_copied_record_under_new_id_for_unrelated_rule_is_rejected() {
    // Copy an anchored record under a new record ID and claim the copy for another rule as
    // OneFactor. Must fail field-level run uniqueness (FixturePath / FixtureSha256).
    let grades = [
        GradeEntry { rule: "PKG-NOT-ZIP".into(), variant: "default".into(), severity: Severity::Error, evidence: Evidence::Observed },
        GradeEntry { rule: "OTHER-RULE".into(), variant: "default".into(), severity: Severity::Error, evidence: Evidence::Observed },
    ];
    let mut reg = registry_subset(&["probe-adverse"]);
    let mut copy = reg.records[0].clone();
    copy.id = "probe-adverse-copy".into();
    copy.shape_key = "OTHER-RULE::default".into();
    reg.records.push(copy);

    let prov = [
        ProvenanceEntry {
            rule: "PKG-NOT-ZIP",
            variant: "default",
            basis: Basis::Measured { probes: &["probe-adverse"], isolation: Isolation::OneFactor, spec: None },
        },
        ProvenanceEntry {
            rule: "OTHER-RULE",
            variant: "default",
            basis: Basis::Measured { probes: &["probe-adverse-copy"], isolation: Isolation::OneFactor, spec: None },
        },
    ];
    let vs = run_synthetic(&grades, &prov, &reg, &[]);
    assert!(vs.iter().any(|v| v.invariant == "ANTI-GAMING-PROBE-REUSE"), "{vs:?}");
}

#[test]
fn mutation_unclaimed_nonexistent_shape_key_is_rejected() {
    let grades = [GradeEntry { rule: "PKG-NOT-ZIP".into(), variant: "default".into(), severity: Severity::Error, evidence: Evidence::Observed }];
    let prov = [ProvenanceEntry {
        rule: "PKG-NOT-ZIP",
        variant: "default",
        basis: Basis::Measured { probes: &["probe-adverse"], isolation: Isolation::OneFactor, spec: None },
    }];
    let mut reg = registry_subset(&["probe-adverse", "probe-other-shape"]);
    reg.records[1].shape_key = "NOT-A-LIVE-RULE::missing".into();
    let vs = run_synthetic(&grades, &prov, &reg, &[]);
    assert!(vs.iter().any(|v| v.invariant == "REG-UNKNOWN-SHAPE"), "{vs:?}");
}

#[test]
fn mutation_unqualified_control_and_not_applicable_control_fail_measured() {
    let grades = [GradeEntry { rule: "PKG-NOT-ZIP".into(), variant: "default".into(), severity: Severity::Error, evidence: Evidence::Observed }];
    let prov = [ProvenanceEntry {
        rule: "PKG-NOT-ZIP",
        variant: "default",
        basis: Basis::Measured { probes: &["probe-adverse"], isolation: Isolation::OneFactor, spec: None },
    }];
    for (control, outcome) in [(Control::RefusedDifferentReason, Outcome::RefusedEdit), (Control::NotApplicable, Outcome::RecoveryPrompt)] {
        let mut reg = registry_subset(&["probe-adverse"]);
        reg.records[0].control = control;
        reg.records[0].outcome = outcome;
        let vs = run_synthetic(&grades, &prov, &reg, &[]);
        assert!(vs.iter().any(|v| v.invariant == "I1b-NOT-JUDGEABLE"), "{control:?}/{outcome:?}: {vs:?}");
    }
}

#[test]
fn mutation_silent_semantic_loss_cannot_back_error() {
    let grades = [GradeEntry { rule: "PKG-NOT-ZIP".into(), variant: "default".into(), severity: Severity::Error, evidence: Evidence::Observed }];
    let prov = [ProvenanceEntry {
        rule: "PKG-NOT-ZIP",
        variant: "default",
        basis: Basis::Measured { probes: &["probe-tolerated"], isolation: Isolation::OneFactor, spec: None },
    }];
    let mut reg = registry_subset(&["probe-tolerated"]);
    reg.records[0].outcome = Outcome::SilentSemanticLoss;
    let vs = run_synthetic(&grades, &prov, &reg, &[]);
    assert!(vs.iter().any(|v| v.invariant == "I1b-TOLERATED-AT-ERROR"), "{vs:?}");
}

#[test]
fn mutation_impossible_calendar_dates_are_rejected() {
    assert!(!is_valid_iso_date("2026-02-31"));
    assert!(!is_valid_iso_date("2026-02-29"));
    assert!(!is_valid_iso_date("2026-04-31"));
    assert!(!is_valid_iso_date("2100-02-29"));
    assert!(!is_valid_iso_date("2026-00-10"));
    assert!(is_valid_iso_date("2024-02-29"));
    assert!(is_valid_iso_date("2026-11-30"));
    assert!(is_valid_iso_date("2026-12-01"));

    let mut reg = registry_subset(&["probe-adverse"]);
    reg.records[0].date = "2026-02-31".into();
    let (vs, _) = check_registry(&reg, None, Path::new(env!("CARGO_MANIFEST_DIR")));
    assert!(vs.iter().any(|v| v.invariant == "REG-DATE"), "{vs:?}");
}

#[test]
fn mutation_zero_digest_and_mismatched_disk_digest_are_rejected() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));

    let mut reg_zero = registry_subset(&["probe-adverse"]);
    reg_zero.records[0].fixture_sha256 = Some("0".repeat(64));
    let (vs_zero, _) = check_registry(&reg_zero, None, root);
    assert!(vs_zero.iter().any(|v| v.invariant == "REG-SHA256-PLACEHOLDER"), "{vs_zero:?}");
    assert!(vs_zero.iter().any(|v| v.invariant == "REG-SHA256-MISMATCH"), "{vs_zero:?}");

    let mut reg_wrong = registry_subset(&["probe-adverse"]);
    reg_wrong.records[0].fixture_sha256 = Some("a1b2c3d4e5f60718293a4b5c6d7e8f90a1b2c3d4e5f60718293a4b5c6d7e8f90".into());
    let (vs_wrong, _) = check_registry(&reg_wrong, None, root);
    assert!(vs_wrong.iter().any(|v| v.invariant == "REG-SHA256-MISMATCH"), "{vs_wrong:?}");

    let mut reg_fname = registry_subset(&["probe-tolerated"]);
    reg_fname.records[0].source_filename_sha256 = reg_fname.records[0].fixture_sha256.clone();
    let (vs_fname, _) = check_registry(&reg_fname, None, root);
    assert!(vs_fname.iter().any(|v| v.invariant == "REG-SHA256-FILENAME"), "{vs_fname:?}");
}

#[test]
fn mutation_spec_tolerated_probe_copy_by_fixture_fields_is_rejected() {
    // Copying a probe under a new ID as a tolerated probe on another rule (Basis::Spec)
    // must fail unified field-level uniqueness across all claim kinds.
    let grades = [
        GradeEntry { rule: "PKG-NOT-ZIP".into(), variant: "default".into(), severity: Severity::Warning, evidence: Evidence::Observed },
        GradeEntry { rule: "SPEC-RULE".into(), variant: "default".into(), severity: Severity::Warning, evidence: Evidence::MsDocumented },
    ];
    let mut reg = registry_subset(&["probe-tolerated"]);
    let mut copy = reg.records[0].clone();
    copy.id = "probe-tolerated-spec-copy".into();
    copy.shape_key = "SPEC-RULE::default".into();
    reg.records.push(copy);

    let prov = [
        ProvenanceEntry {
            rule: "PKG-NOT-ZIP",
            variant: "default",
            basis: Basis::Measured { probes: &["probe-tolerated"], isolation: Isolation::OneFactor, spec: None },
        },
        ProvenanceEntry {
            rule: "SPEC-RULE",
            variant: "default",
            basis: Basis::Spec { citation: "ECMA-376 §1.1", tolerated_probes: &["probe-tolerated-spec-copy"] },
        },
    ];
    let vs = run_synthetic(&grades, &prov, &reg, &[]);
    assert!(vs.iter().any(|v| v.invariant == "ANTI-GAMING-PROBE-REUSE"), "{vs:?}");
}

#[test]
fn mutation_signed_or_whitespace_dates_are_rejected() {
    for bad in ["2026-+2-01", "2026-02-+1", "+026-02-01", "2026- 2-01", "2026-02- 1", "2026--2-01"] {
        assert!(!is_valid_iso_date(bad), "date {bad:?} must be rejected");
    }
    let reg = registry_subset(&["probe-adverse"]);
    let grades = [GradeEntry { rule: "PKG-NOT-ZIP".into(), variant: "default".into(), severity: Severity::Error, evidence: Evidence::MsDocumented }];
    let prov =
        [ProvenanceEntry { rule: "PKG-NOT-ZIP", variant: "default", basis: Basis::Spec { citation: "ECMA-376 §1.1", tolerated_probes: &[] } }];
    for bad_date in ["2026-+2-01", "2026-02-+1"] {
        let debt = [LegacyDebtEntry {
            rule: "PKG-NOT-ZIP",
            variant: "default",
            tracking_issue: "#8079",
            added: bad_date,
            kind: LegacyDebtKind::ErrorOnSpec,
            reason: "signed date test",
        }];
        let vs = run_synthetic(&grades, &prov, &reg, &debt);
        assert!(vs.iter().any(|v| v.invariant == "DEBT-DATE"), "{bad_date}: {vs:?}");
    }
}

// ---------------------------------------------------------------------------
// Live-tree PROVENANCE bijection and LEGACY_DEBT table (non-gating reporting)
// ---------------------------------------------------------------------------

const fn pending_attestation(probes: &'static [&'static str], isolation: Isolation, spec: Option<&'static str>) -> Basis {
    Basis::PendingAttestation { probes, isolation, spec }
}

const PROVENANCE: &[ProvenanceEntry] = &[
    ProvenanceEntry {
        rule: "PKG-NOT-ZIP",
        variant: "default",
        basis: Basis::Construction { kind: ConstructionKind::UnreadableContainer, why: "input bytes cannot be opened as a ZIP container" },
    },
    ProvenanceEntry { rule: "PKG-DUP-ENTRY", variant: "default", basis: pending_attestation(&["02-dup-entry"], Isolation::OneFactor, None) },
    ProvenanceEntry {
        rule: "PKG-CASE-COLLISION",
        variant: "default",
        basis: pending_attestation(&["03-case-collision"], Isolation::OneFactor, None),
    },
    ProvenanceEntry {
        rule: "PKG-NO-CONTENT-TYPES",
        variant: "default",
        basis: Basis::Construction { kind: ConstructionKind::MissingPackageManifest, why: "OPC package has no [Content_Types].xml manifest" },
    },
    ProvenanceEntry { rule: "PKG-NO-MAIN", variant: "default", basis: pending_attestation(&["05-no-main"], Isolation::OneFactor, None) },
    ProvenanceEntry { rule: "CT-UNDECLARED", variant: "default", basis: pending_attestation(&["06-ct-undeclared"], Isolation::OneFactor, None) },
    ProvenanceEntry { rule: "CT-MAIN-TYPE", variant: "default", basis: pending_attestation(&["07-ct-main-type"], Isolation::OneFactor, None) },
    ProvenanceEntry {
        rule: "CT-DUP-MAIN",
        variant: "default",
        basis: pending_attestation(&["small-valid-glossary-main-ct"], Isolation::CombinedSet, Some("ECMA-376-1 §11.3.10")),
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
    ProvenanceEntry { rule: "STRUCT-END-P", variant: "default", basis: pending_attestation(&[], Isolation::OneFactor, Some("ECMA-376-1 §17.4.65")) },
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
        basis: pending_attestation(&[], Isolation::OneFactor, Some("MS-OI29500 Part 1 §17.13.5.24(a)")),
    },
    ProvenanceEntry {
        rule: "NOTE-PR-LISTING",
        variant: "default",
        basis: pending_attestation(&[], Isolation::OneFactor, Some("ECMA-376-1 §17.11.9")),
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
        basis: pending_attestation(&[], Isolation::OneFactor, Some("MS-OI29500 Part 1 §17.14.16(a)")),
    },
    ProvenanceEntry {
        rule: "DML-COORDINATE",
        variant: "default",
        basis: Basis::Measured {
            probes: &["28-dml-fractional-win", "28-dml-fractional-mac"],
            isolation: Isolation::OneFactor,
            spec: Some("ECMA-376 Part 1 §20.1.10.16, §20.1.10.42 (ST_AdjCoordinate/ST_PositiveCoordinate)"),
        },
    },
    ProvenanceEntry {
        rule: "CONTENTPART-TYPE",
        variant: "default",
        basis: pending_attestation(&[], Isolation::OneFactor, Some("MS-OI29500 Part 1 §17.3.3.2(a)")),
    },
    ProvenanceEntry { rule: "REL-DUP-ID", variant: "default", basis: pending_attestation(&["11-rel-dup-id"], Isolation::OneFactor, None) },
    ProvenanceEntry { rule: "REL-DANGLING", variant: "default", basis: pending_attestation(&["12-rel-dangling"], Isolation::OneFactor, None) },
    ProvenanceEntry { rule: "REL-TYPED", variant: "default", basis: pending_attestation(&["13-rel-typed"], Isolation::OneFactor, None) },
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
        basis: pending_attestation(&["14-comment-dup"], Isolation::OneFactor, Some("ECMA-376-1 §17.13.4.2")),
    },
    ProvenanceEntry { rule: "ID-COMMENT-REF", variant: "default", basis: pending_attestation(&["15-comment-ref"], Isolation::OneFactor, None) },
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
    ProvenanceEntry { rule: "REF-NOTE", variant: "default", basis: pending_attestation(&["19-note-ref"], Isolation::OneFactor, None) },
    ProvenanceEntry { rule: "REF-HEADER", variant: "default", basis: pending_attestation(&["20-header-ref"], Isolation::OneFactor, None) },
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
        basis: pending_attestation(&[], Isolation::OneFactor, Some("MS-OI29500 §22.3.2.2(g)")),
    },
    ProvenanceEntry {
        rule: "COREPROP-TIMESTAMP",
        variant: "default",
        basis: Basis::Measured {
            probes: &[
                "31-coreprop-modified-frac10-z-win",
                "32-coreprop-modified-frac4-offset-win",
                "33-coreprop-modified-frac1-neg1201-win",
                "34-coreprop-modified-frac1-pos1261-win",
                "35-coreprop-modified-lowerz-win",
                "36-coreprop-modified-tab-leading-win",
                "37-coreprop-created-frac9-win",
            ],
            isolation: Isolation::OneFactor,
            spec: Some("ECMA-376-2 §11.1 (dcterms:created, dcterms:modified W3CDTF)"),
        },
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
        basis: pending_attestation(&["22-fld-unbalanced"], Isolation::OneFactor, Some("ECMA-376-1 §17.16.18")),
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
        basis: Basis::Inferred {
            rationale: "downgraded to Inferred until drawing target selection is one predicate over resolved relationship state (#8079)",
            field_report: None,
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
        basis: pending_attestation(&["small-valid-glossary-main-ct"], Isolation::CombinedSet, Some("ECMA-376-1 §11.3.10")),
    },
    ProvenanceEntry {
        rule: "CT-MISMATCH",
        variant: "extension",
        basis: pending_attestation(&["spelling-msword"], Isolation::CombinedSet, Some("MS-DOCX §2.5")),
    },
    ProvenanceEntry {
        rule: "MEDIA-MAGIC",
        variant: "warn",
        basis: Basis::Inferred {
            rationale: "unused media mismatches and usable alternate raster encodings; downgraded to Inferred pending resolved relationship-state predicate (#8079)",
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
        rule: "DML-COORDINATE",
        variant: "observed-context",
        basis: Basis::Measured {
            probes: &["29-dml-fallback-fractional-win", "29-dml-fallback-fractional-mac"],
            isolation: Isolation::OneFactor,
            spec: Some("ECMA-376 Part 1 §20.1.10.16, §20.1.10.42; Part 3 MCE"),
        },
    },
    ProvenanceEntry {
        rule: "DML-COORDINATE",
        variant: "unmeasured",
        basis: Basis::Spec {
            citation: "ECMA-376 Part 1 §20.1.10.16, §20.1.10.42, §20.1.10.2 (ST_AdjCoordinate, ST_PositiveCoordinate, ST_AdjAngle)",
            tolerated_probes: &[],
        },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "main-document/internal-entity",
        basis: pending_attestation(&["doctype-iso-main-document-internal-entity"], Isolation::OneFactor, Some("OPC §9.1.2")),
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "main-document/internal-attlist",
        basis: pending_attestation(&["doctype-forms-main-document-internal-attlist"], Isolation::OneFactor, Some("OPC §9.1.2")),
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "main-document/external-system",
        basis: pending_attestation(&["doctype-expa-main-document-external-system"], Isolation::OneFactor, Some("OPC §9.1.2")),
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "main-document/external-public",
        basis: pending_attestation(&["doctype-b4-main-document-external-public"], Isolation::OneFactor, Some("OPC §9.1.2")),
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "settings/internal-entity",
        basis: pending_attestation(&["doctype-iso-settings-internal-entity"], Isolation::OneFactor, Some("OPC §9.1.2")),
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "settings/internal-attlist",
        basis: pending_attestation(&["doctype-forms-settings-internal-attlist"], Isolation::OneFactor, Some("OPC §9.1.2")),
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "settings/external-system",
        basis: pending_attestation(&["doctype-forms-settings-external-system"], Isolation::OneFactor, Some("OPC §9.1.2")),
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "settings/external-public",
        basis: pending_attestation(&["doctype-b4-settings-external-public"], Isolation::OneFactor, Some("OPC §9.1.2")),
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "styles/internal-entity",
        basis: pending_attestation(&["doctype-iso-styles-internal-entity"], Isolation::OneFactor, Some("OPC §9.1.2")),
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "styles/internal-attlist",
        basis: pending_attestation(&["doctype-forms-styles-internal-attlist"], Isolation::OneFactor, Some("OPC §9.1.2")),
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "styles/external-system",
        basis: pending_attestation(&["doctype-forms-styles-external-system"], Isolation::OneFactor, Some("OPC §9.1.2")),
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "styles/external-public",
        basis: pending_attestation(&["doctype-b4-styles-external-public"], Isolation::OneFactor, Some("OPC §9.1.2")),
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "styles-with-effects/internal-entity",
        basis: pending_attestation(&["doctype-closure-styles-with-effects-internal-entity"], Isolation::OneFactor, Some("OPC §9.1.2")),
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "styles-with-effects/internal-attlist",
        basis: pending_attestation(&["doctype-forms-styles-with-effects-internal-attlist"], Isolation::OneFactor, Some("OPC §9.1.2")),
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "styles-with-effects/external-system",
        basis: pending_attestation(&["doctype-forms-styles-with-effects-external-system"], Isolation::OneFactor, Some("OPC §9.1.2")),
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "styles-with-effects/external-public",
        basis: pending_attestation(&["doctype-b4-styles-with-effects-external-public"], Isolation::OneFactor, Some("OPC §9.1.2")),
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "font-table/internal-entity",
        basis: pending_attestation(&["doctype-iso-font-table-internal-entity"], Isolation::OneFactor, Some("OPC §9.1.2")),
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "font-table/internal-attlist",
        basis: pending_attestation(&["doctype-forms-font-table-internal-attlist"], Isolation::OneFactor, Some("OPC §9.1.2")),
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "font-table/external-system",
        basis: pending_attestation(&["doctype-forms-font-table-external-system"], Isolation::OneFactor, Some("OPC §9.1.2")),
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "font-table/external-public",
        basis: pending_attestation(&["doctype-b4-font-table-external-public"], Isolation::OneFactor, Some("OPC §9.1.2")),
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "theme/internal-entity",
        basis: pending_attestation(&["doctype-iso-theme-internal-entity"], Isolation::OneFactor, Some("OPC §9.1.2")),
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "theme/internal-attlist",
        basis: pending_attestation(&["doctype-forms-theme-internal-attlist"], Isolation::OneFactor, Some("OPC §9.1.2")),
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "theme/external-system",
        basis: pending_attestation(&["doctype-forms-theme-external-system"], Isolation::OneFactor, Some("OPC §9.1.2")),
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "theme/external-public",
        basis: pending_attestation(&["doctype-b4-theme-external-public"], Isolation::OneFactor, Some("OPC §9.1.2")),
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "numbering/internal-entity",
        basis: pending_attestation(&["doctype-iso-numbering-internal-entity"], Isolation::OneFactor, Some("OPC §9.1.2")),
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "numbering/internal-attlist",
        basis: pending_attestation(&["doctype-forms-numbering-internal-attlist"], Isolation::OneFactor, Some("OPC §9.1.2")),
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "numbering/external-system",
        basis: pending_attestation(&["doctype-forms-numbering-external-system"], Isolation::OneFactor, Some("OPC §9.1.2")),
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "numbering/external-public",
        basis: pending_attestation(&["doctype-b4-numbering-external-public"], Isolation::OneFactor, Some("OPC §9.1.2")),
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "header/internal-entity",
        basis: pending_attestation(&["doctype-iso-header-internal-entity"], Isolation::OneFactor, Some("OPC §9.1.2")),
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "header/internal-attlist",
        basis: pending_attestation(&["doctype-b1-header-internal-attlist"], Isolation::OneFactor, Some("OPC §9.1.2")),
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "header/external-system",
        basis: pending_attestation(&["doctype-b1-header-external-system"], Isolation::OneFactor, Some("OPC §9.1.2")),
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "header/external-public",
        basis: pending_attestation(&["doctype-b3-header-external-public"], Isolation::OneFactor, Some("OPC §9.1.2")),
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "footer/internal-entity",
        basis: pending_attestation(&["doctype-iso-footer-internal-entity"], Isolation::OneFactor, Some("OPC §9.1.2")),
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "footer/internal-attlist",
        basis: pending_attestation(&["doctype-b1-footer-internal-attlist"], Isolation::OneFactor, Some("OPC §9.1.2")),
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "footer/external-system",
        basis: pending_attestation(&["doctype-b1-footer-external-system"], Isolation::OneFactor, Some("OPC §9.1.2")),
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "footer/external-public",
        basis: pending_attestation(&["doctype-b3-footer-external-public"], Isolation::OneFactor, Some("OPC §9.1.2")),
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "footnotes/internal-entity",
        basis: pending_attestation(&["doctype-iso-footnotes-internal-entity"], Isolation::OneFactor, Some("OPC §9.1.2")),
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "footnotes/internal-attlist",
        basis: pending_attestation(&["doctype-b1-footnotes-internal-attlist"], Isolation::OneFactor, Some("OPC §9.1.2")),
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "footnotes/external-system",
        basis: pending_attestation(&["doctype-b1-footnotes-external-system"], Isolation::OneFactor, Some("OPC §9.1.2")),
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "footnotes/external-public",
        basis: pending_attestation(&["doctype-b3-footnotes-external-public"], Isolation::OneFactor, Some("OPC §9.1.2")),
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "endnotes/internal-entity",
        basis: pending_attestation(&["doctype-iso-endnotes-internal-entity"], Isolation::OneFactor, Some("OPC §9.1.2")),
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "endnotes/internal-attlist",
        basis: pending_attestation(&["doctype-b1-endnotes-internal-attlist"], Isolation::OneFactor, Some("OPC §9.1.2")),
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "endnotes/external-system",
        basis: pending_attestation(&["doctype-b1-endnotes-external-system"], Isolation::OneFactor, Some("OPC §9.1.2")),
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "endnotes/external-public",
        basis: pending_attestation(&["doctype-b3-endnotes-external-public"], Isolation::OneFactor, Some("OPC §9.1.2")),
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "comments/internal-entity",
        basis: pending_attestation(&["doctype-iso-comments-internal-entity"], Isolation::OneFactor, Some("OPC §9.1.2")),
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "comments/internal-attlist",
        basis: pending_attestation(&["doctype-b1-comments-internal-attlist"], Isolation::OneFactor, Some("OPC §9.1.2")),
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "comments/external-system",
        basis: pending_attestation(&["doctype-b1-comments-external-system"], Isolation::OneFactor, Some("OPC §9.1.2")),
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "comments/external-public",
        basis: pending_attestation(&["doctype-b3-comments-external-public"], Isolation::OneFactor, Some("OPC §9.1.2")),
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "glossary/internal-entity",
        basis: pending_attestation(&["doctype-iso-glossary-internal-entity"], Isolation::OneFactor, Some("OPC §9.1.2")),
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "glossary/internal-attlist",
        basis: pending_attestation(&["doctype-b1-glossary-internal-attlist"], Isolation::OneFactor, Some("OPC §9.1.2")),
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "glossary/external-system",
        basis: pending_attestation(&["doctype-b1-glossary-external-system"], Isolation::OneFactor, Some("OPC §9.1.2")),
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "glossary/external-public",
        basis: pending_attestation(&["doctype-b3-glossary-external-public"], Isolation::OneFactor, Some("OPC §9.1.2")),
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "chart/internal-entity",
        basis: pending_attestation(&["doctype-iso-chart-internal-entity"], Isolation::OneFactor, Some("OPC §9.1.2")),
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "chart/internal-attlist",
        basis: pending_attestation(&["doctype-b1-chart-internal-attlist"], Isolation::OneFactor, Some("OPC §9.1.2")),
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "chart/external-system",
        basis: pending_attestation(&["doctype-b1-chart-external-system"], Isolation::OneFactor, Some("OPC §9.1.2")),
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "chart/external-public",
        basis: pending_attestation(&["doctype-b3-chart-external-public"], Isolation::OneFactor, Some("OPC §9.1.2")),
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "custom-xml-item/internal-entity",
        basis: pending_attestation(&["doctype-iso-custom-xml-item-internal-entity"], Isolation::OneFactor, Some("OPC §9.1.2")),
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "custom-xml-item/internal-attlist",
        basis: pending_attestation(&["doctype-b1-custom-xml-item-internal-attlist"], Isolation::OneFactor, Some("OPC §9.1.2")),
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "custom-xml-item/external-system",
        basis: pending_attestation(&["doctype-b1-custom-xml-item-external-system"], Isolation::OneFactor, Some("OPC §9.1.2")),
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "custom-xml-item/external-public",
        basis: pending_attestation(&["doctype-b3-custom-xml-item-external-public"], Isolation::OneFactor, Some("OPC §9.1.2")),
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "core-properties/internal-entity",
        basis: pending_attestation(&["doctype-iso-core-properties-internal-entity"], Isolation::OneFactor, Some("OPC §9.1.2")),
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "core-properties/internal-attlist",
        basis: pending_attestation(&["doctype-b1-core-properties-internal-attlist"], Isolation::OneFactor, Some("OPC §9.1.2")),
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "core-properties/external-system",
        basis: pending_attestation(&["doctype-b1-core-properties-external-system"], Isolation::OneFactor, Some("OPC §9.1.2")),
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "core-properties/external-public",
        basis: pending_attestation(&["doctype-b3-core-properties-external-public"], Isolation::OneFactor, Some("OPC §9.1.2")),
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "comments-extended/internal-entity",
        basis: pending_attestation(&["doctype-closure-comments-extended-internal-entity"], Isolation::OneFactor, Some("OPC §9.1.2")),
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "comments-extended/internal-attlist",
        basis: pending_attestation(&["doctype-b2a-comments-extended-internal-attlist"], Isolation::OneFactor, Some("OPC §9.1.2")),
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "comments-extended/external-system",
        basis: pending_attestation(&["doctype-b2a-comments-extended-external-system"], Isolation::OneFactor, Some("OPC §9.1.2")),
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "comments-extended/external-public",
        basis: pending_attestation(&["doctype-b3-comments-extended-external-public"], Isolation::OneFactor, Some("OPC §9.1.2")),
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "comments-ids/internal-entity",
        basis: pending_attestation(&["doctype-closure-comments-ids-internal-entity"], Isolation::OneFactor, Some("OPC §9.1.2")),
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "comments-ids/internal-attlist",
        basis: pending_attestation(&["doctype-b2a-comments-ids-internal-attlist"], Isolation::OneFactor, Some("OPC §9.1.2")),
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "comments-ids/external-system",
        basis: pending_attestation(&["doctype-b2a-comments-ids-external-system"], Isolation::OneFactor, Some("OPC §9.1.2")),
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "comments-ids/external-public",
        basis: pending_attestation(&["doctype-b3-comments-ids-external-public"], Isolation::OneFactor, Some("OPC §9.1.2")),
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "people/internal-entity",
        basis: pending_attestation(&["doctype-closure-people-internal-entity"], Isolation::OneFactor, Some("OPC §9.1.2")),
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "people/internal-attlist",
        basis: pending_attestation(&["doctype-b2a-people-internal-attlist"], Isolation::OneFactor, Some("OPC §9.1.2")),
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "people/external-system",
        basis: pending_attestation(&["doctype-b2a-people-external-system"], Isolation::OneFactor, Some("OPC §9.1.2")),
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "people/external-public",
        basis: pending_attestation(&["doctype-b3-people-external-public"], Isolation::OneFactor, Some("OPC §9.1.2")),
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "diagram-data/internal-entity",
        basis: pending_attestation(&["doctype-closure-diagram-data-internal-entity"], Isolation::OneFactor, Some("OPC §9.1.2")),
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "diagram-data/internal-attlist",
        basis: pending_attestation(&["doctype-b2b-diagram-data-internal-attlist"], Isolation::OneFactor, Some("OPC §9.1.2")),
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "diagram-data/external-system",
        basis: pending_attestation(&["doctype-b2b-diagram-data-external-system"], Isolation::OneFactor, Some("OPC §9.1.2")),
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "diagram-data/external-public",
        basis: pending_attestation(&["doctype-b3-diagram-data-external-public"], Isolation::OneFactor, Some("OPC §9.1.2")),
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "label-info/internal-entity",
        basis: pending_attestation(&["doctype-closure-label-info-internal-entity"], Isolation::OneFactor, Some("OPC §9.1.2")),
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "label-info/internal-attlist",
        basis: pending_attestation(&["doctype-b2a-label-info-internal-attlist"], Isolation::OneFactor, Some("OPC §9.1.2")),
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "label-info/external-system",
        basis: pending_attestation(&["doctype-b2a-label-info-external-system"], Isolation::OneFactor, Some("OPC §9.1.2")),
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "label-info/external-public",
        basis: Basis::Spec { citation: "OPC §9.1.2 (prohibits DTD in XML parts)", tolerated_probes: &["doctype-b3-label-info-external-public"] },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "web-extension/internal-entity",
        basis: pending_attestation(&["doctype-closure-web-extension-internal-entity"], Isolation::OneFactor, Some("OPC §9.1.2")),
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "web-extension/internal-attlist",
        basis: pending_attestation(&["doctype-b2a-web-extension-internal-attlist"], Isolation::OneFactor, Some("OPC §9.1.2")),
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "web-extension/external-system",
        basis: pending_attestation(&["doctype-b2a-web-extension-external-system"], Isolation::OneFactor, Some("OPC §9.1.2")),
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
        basis: pending_attestation(&["doctype-iso-package-rels-internal-entity"], Isolation::OneFactor, Some("OPC §9.1.2")),
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "package-rels/internal-attlist",
        basis: pending_attestation(&["doctype-iso-package-rels-internal-attlist"], Isolation::OneFactor, Some("OPC §9.1.2")),
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "package-rels/external-system",
        basis: pending_attestation(&["doctype-b2a-package-rels-external-system"], Isolation::OneFactor, Some("OPC §9.1.2")),
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "package-rels/external-public",
        basis: pending_attestation(&["doctype-b3-package-rels-external-public"], Isolation::OneFactor, Some("OPC §9.1.2")),
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "main-document-rels/internal-entity",
        basis: pending_attestation(&["doctype-iso-main-document-rels-internal-entity"], Isolation::OneFactor, Some("OPC §9.1.2")),
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "main-document-rels/internal-attlist",
        basis: Basis::Interim { owes: "#7735", added: "2026-11-30", spec: Some("OPC §9.1.2") },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "main-document-rels/external-system",
        basis: pending_attestation(&["doctype-b2a-main-document-rels-external-system"], Isolation::OneFactor, Some("OPC §9.1.2")),
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "main-document-rels/external-public",
        basis: pending_attestation(&["doctype-b3-main-document-rels-external-public"], Isolation::OneFactor, Some("OPC §9.1.2")),
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "chart-rels/internal-entity",
        basis: pending_attestation(&["doctype-iso-chart-rels-internal-entity"], Isolation::OneFactor, Some("OPC §9.1.2")),
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "chart-rels/internal-attlist",
        basis: pending_attestation(&["doctype-iso-chart-rels-internal-attlist"], Isolation::OneFactor, Some("OPC §9.1.2")),
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "chart-rels/external-system",
        basis: pending_attestation(&["doctype-b2a-chart-rels-external-system"], Isolation::OneFactor, Some("OPC §9.1.2")),
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "chart-rels/external-public",
        basis: pending_attestation(&["doctype-b3-chart-rels-external-public"], Isolation::OneFactor, Some("OPC §9.1.2")),
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "custom-xml-item-rels/internal-entity",
        basis: pending_attestation(&["doctype-iso-custom-xml-item-rels-internal-entity"], Isolation::OneFactor, Some("OPC §9.1.2")),
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "custom-xml-item-rels/internal-attlist",
        basis: pending_attestation(&["doctype-iso-custom-xml-item-rels-internal-attlist"], Isolation::OneFactor, Some("OPC §9.1.2")),
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "custom-xml-item-rels/external-system",
        basis: pending_attestation(&["doctype-b2a-custom-xml-item-rels-external-system"], Isolation::OneFactor, Some("OPC §9.1.2")),
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "custom-xml-item-rels/external-public",
        basis: pending_attestation(&["doctype-b3-custom-xml-item-rels-external-public"], Isolation::OneFactor, Some("OPC §9.1.2")),
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "header-rels/internal-entity",
        basis: pending_attestation(&["doctype-closure-header-rels-internal-entity"], Isolation::OneFactor, Some("OPC §9.1.2")),
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "header-rels/internal-attlist",
        basis: pending_attestation(&["doctype-b2a-header-rels-internal-attlist"], Isolation::OneFactor, Some("OPC §9.1.2")),
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "header-rels/external-system",
        basis: pending_attestation(&["doctype-b2a-header-rels-external-system"], Isolation::OneFactor, Some("OPC §9.1.2")),
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "header-rels/external-public",
        basis: pending_attestation(&["doctype-b3-header-rels-external-public"], Isolation::OneFactor, Some("OPC §9.1.2")),
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "footer-rels/internal-entity",
        basis: pending_attestation(&["doctype-closure-footer-rels-internal-entity"], Isolation::OneFactor, Some("OPC §9.1.2")),
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "footer-rels/internal-attlist",
        basis: pending_attestation(&["doctype-b2a-footer-rels-internal-attlist"], Isolation::OneFactor, Some("OPC §9.1.2")),
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "footer-rels/external-system",
        basis: pending_attestation(&["doctype-b2a-footer-rels-external-system"], Isolation::OneFactor, Some("OPC §9.1.2")),
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "footer-rels/external-public",
        basis: pending_attestation(&["doctype-b3-footer-rels-external-public"], Isolation::OneFactor, Some("OPC §9.1.2")),
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "endnotes-rels/internal-entity",
        basis: pending_attestation(&["doctype-closure-endnotes-rels-internal-entity"], Isolation::OneFactor, Some("OPC §9.1.2")),
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "endnotes-rels/internal-attlist",
        basis: pending_attestation(&["doctype-b2a-endnotes-rels-internal-attlist"], Isolation::OneFactor, Some("OPC §9.1.2")),
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "endnotes-rels/external-system",
        basis: pending_attestation(&["doctype-b2a-endnotes-rels-external-system"], Isolation::OneFactor, Some("OPC §9.1.2")),
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "endnotes-rels/external-public",
        basis: pending_attestation(&["doctype-b3-endnotes-rels-external-public"], Isolation::OneFactor, Some("OPC §9.1.2")),
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "comments-rels/internal-entity",
        basis: pending_attestation(&["doctype-closure-comments-rels-internal-entity"], Isolation::OneFactor, Some("OPC §9.1.2")),
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "comments-rels/internal-attlist",
        basis: pending_attestation(&["doctype-b2a-comments-rels-internal-attlist"], Isolation::OneFactor, Some("OPC §9.1.2")),
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "comments-rels/external-system",
        basis: pending_attestation(&["doctype-b2a-comments-rels-external-system"], Isolation::OneFactor, Some("OPC §9.1.2")),
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "comments-rels/external-public",
        basis: pending_attestation(&["doctype-b3-comments-rels-external-public"], Isolation::OneFactor, Some("OPC §9.1.2")),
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
        basis: pending_attestation(&["doctype-b2a-footnotes-rels-external-system"], Isolation::OneFactor, Some("OPC §9.1.2")),
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "footnotes-rels/external-public",
        basis: pending_attestation(&["doctype-b3-footnotes-rels-external-public"], Isolation::OneFactor, Some("OPC §9.1.2")),
    },
    // Issue #10832 EntityThenParameterEntity ([G P]) cells across all 35 roles.
    // All 35 cells are Held / UnmeasuredInterim pending #10832 follow-up measurements:
    // MainDocument and CustomXmlItem remain Held pending their independent per-role M1
    // matched-control grids (DESIGN-v4 B3/B4; file-level refusal observations of s2b and s2a
    // from WO-2026-GATING-mac and WO-2026-10832C-win remain on record in corpus/evidence.json
    // and corpus/EVIDENCE.md without premature Isolation::OneFactor claims), and the other 33
    // roles remain unmeasured pending M3/M4.
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "main-document/entity-then-parameter-entity",
        basis: Basis::Interim { owes: "#10832", added: "2026-12-30", spec: Some("OPC §9.1.2") },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "settings/entity-then-parameter-entity",
        basis: Basis::Interim { owes: "#10832", added: "2026-12-30", spec: Some("OPC §9.1.2") },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "styles/entity-then-parameter-entity",
        basis: Basis::Interim { owes: "#10832", added: "2026-12-30", spec: Some("OPC §9.1.2") },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "styles-with-effects/entity-then-parameter-entity",
        basis: Basis::Interim { owes: "#10832", added: "2026-12-30", spec: Some("OPC §9.1.2") },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "font-table/entity-then-parameter-entity",
        basis: Basis::Interim { owes: "#10832", added: "2026-12-30", spec: Some("OPC §9.1.2") },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "theme/entity-then-parameter-entity",
        basis: Basis::Interim { owes: "#10832", added: "2026-12-30", spec: Some("OPC §9.1.2") },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "numbering/entity-then-parameter-entity",
        basis: Basis::Interim { owes: "#10832", added: "2026-12-30", spec: Some("OPC §9.1.2") },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "header/entity-then-parameter-entity",
        basis: Basis::Interim { owes: "#10832", added: "2026-12-30", spec: Some("OPC §9.1.2") },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "footer/entity-then-parameter-entity",
        basis: Basis::Interim { owes: "#10832", added: "2026-12-30", spec: Some("OPC §9.1.2") },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "footnotes/entity-then-parameter-entity",
        basis: Basis::Interim { owes: "#10832", added: "2026-12-30", spec: Some("OPC §9.1.2") },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "endnotes/entity-then-parameter-entity",
        basis: Basis::Interim { owes: "#10832", added: "2026-12-30", spec: Some("OPC §9.1.2") },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "comments/entity-then-parameter-entity",
        basis: Basis::Interim { owes: "#10832", added: "2026-12-30", spec: Some("OPC §9.1.2") },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "glossary/entity-then-parameter-entity",
        basis: Basis::Interim { owes: "#10832", added: "2026-12-30", spec: Some("OPC §9.1.2") },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "chart/entity-then-parameter-entity",
        basis: Basis::Interim { owes: "#10832", added: "2026-12-30", spec: Some("OPC §9.1.2") },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "custom-xml-item/entity-then-parameter-entity",
        basis: Basis::Interim { owes: "#10832", added: "2026-12-30", spec: Some("OPC §9.1.2") },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "core-properties/entity-then-parameter-entity",
        basis: Basis::Interim { owes: "#10832", added: "2026-12-30", spec: Some("OPC §9.1.2") },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "comments-extended/entity-then-parameter-entity",
        basis: Basis::Interim { owes: "#10832", added: "2026-12-30", spec: Some("OPC §9.1.2") },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "comments-ids/entity-then-parameter-entity",
        basis: Basis::Interim { owes: "#10832", added: "2026-12-30", spec: Some("OPC §9.1.2") },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "people/entity-then-parameter-entity",
        basis: Basis::Interim { owes: "#10832", added: "2026-12-30", spec: Some("OPC §9.1.2") },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "diagram-data/entity-then-parameter-entity",
        basis: Basis::Interim { owes: "#10832", added: "2026-12-30", spec: Some("OPC §9.1.2") },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "label-info/entity-then-parameter-entity",
        basis: Basis::Interim { owes: "#10832", added: "2026-12-30", spec: Some("OPC §9.1.2") },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "web-extension/entity-then-parameter-entity",
        basis: Basis::Interim { owes: "#10832", added: "2026-12-30", spec: Some("OPC §9.1.2") },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "diagram-layout/entity-then-parameter-entity",
        basis: Basis::Interim { owes: "#10832", added: "2026-12-30", spec: Some("OPC §9.1.2") },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "diagram-colors/entity-then-parameter-entity",
        basis: Basis::Interim { owes: "#10832", added: "2026-12-30", spec: Some("OPC §9.1.2") },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "diagram-quickstyle/entity-then-parameter-entity",
        basis: Basis::Interim { owes: "#10832", added: "2026-12-30", spec: Some("OPC §9.1.2") },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "xhtml-altchunk/entity-then-parameter-entity",
        basis: Basis::Interim { owes: "#10832", added: "2026-12-30", spec: Some("OPC §9.1.2") },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "package-rels/entity-then-parameter-entity",
        basis: Basis::Interim { owes: "#10832", added: "2026-12-30", spec: Some("OPC §9.1.2") },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "main-document-rels/entity-then-parameter-entity",
        basis: Basis::Interim { owes: "#10832", added: "2026-12-30", spec: Some("OPC §9.1.2") },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "chart-rels/entity-then-parameter-entity",
        basis: Basis::Interim { owes: "#10832", added: "2026-12-30", spec: Some("OPC §9.1.2") },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "custom-xml-item-rels/entity-then-parameter-entity",
        basis: Basis::Interim { owes: "#10832", added: "2026-12-30", spec: Some("OPC §9.1.2") },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "header-rels/entity-then-parameter-entity",
        basis: Basis::Interim { owes: "#10832", added: "2026-12-30", spec: Some("OPC §9.1.2") },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "footer-rels/entity-then-parameter-entity",
        basis: Basis::Interim { owes: "#10832", added: "2026-12-30", spec: Some("OPC §9.1.2") },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "endnotes-rels/entity-then-parameter-entity",
        basis: Basis::Interim { owes: "#10832", added: "2026-12-30", spec: Some("OPC §9.1.2") },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "comments-rels/entity-then-parameter-entity",
        basis: Basis::Interim { owes: "#10832", added: "2026-12-30", spec: Some("OPC §9.1.2") },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "footnotes-rels/entity-then-parameter-entity",
        basis: Basis::Interim { owes: "#10832", added: "2026-12-30", spec: Some("OPC §9.1.2") },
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
        rule: "MEDIA-MAGIC",
        variant: "default",
        tracking_issue: "#8079",
        added: "2026-11-30",
        kind: LegacyDebtKind::ErrorOnInferred,
        reason: "MEDIA-MAGIC downgraded Observed -> Inferred until drawing target selection is one predicate over resolved relationship state",
    },
    LegacyDebtEntry {
        rule: "CT-DUP-MAIN",
        variant: "default",
        tracking_issue: "#8079",
        added: "2026-11-30",
        kind: LegacyDebtKind::UnqualifiedControl,
        reason: "small-valid-glossary-main-ct matched one-string correction still refused for custom XML (RefusedDifferentReason); needs clean one-factor control probe",
    },
    LegacyDebtEntry {
        rule: "CT-MISMATCH",
        variant: "glossary",
        tracking_issue: "#8079",
        added: "2026-11-30",
        kind: LegacyDebtKind::UnqualifiedControl,
        reason: "small-valid-glossary-main-ct matched one-string correction still refused for custom XML (RefusedDifferentReason); needs clean one-factor control probe",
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
    // Unmeasured EntityThenParameterEntity cells across all 35 roles: MainDocument and
    // CustomXmlItem are Held pending their independent per-role M1 matched-control grids
    // (s2b/s2a file observations retained in corpus/evidence.json and corpus/EVIDENCE.md),
    // and the other 33 roles are unmeasured pending #10832 M3/M4.
    LegacyDebtEntry {
        rule: "XML-DOCTYPE",
        variant: "main-document/entity-then-parameter-entity",
        tracking_issue: "#10832",
        added: "2026-12-30",
        kind: LegacyDebtKind::DoctypeByConstructionWarning,
        reason: "Held EntityThenParameterEntity DOCTYPE cell keeps Warning/ByConstruction stamp pending #10832 MainDocument M1 grid",
    },
    LegacyDebtEntry {
        rule: "XML-DOCTYPE",
        variant: "settings/entity-then-parameter-entity",
        tracking_issue: "#10832",
        added: "2026-12-30",
        kind: LegacyDebtKind::DoctypeByConstructionWarning,
        reason: "unmeasured EntityThenParameterEntity DOCTYPE cell keeps Warning/ByConstruction stamp pending #10832 M3/M4",
    },
    LegacyDebtEntry {
        rule: "XML-DOCTYPE",
        variant: "styles/entity-then-parameter-entity",
        tracking_issue: "#10832",
        added: "2026-12-30",
        kind: LegacyDebtKind::DoctypeByConstructionWarning,
        reason: "unmeasured EntityThenParameterEntity DOCTYPE cell keeps Warning/ByConstruction stamp pending #10832 M3/M4",
    },
    LegacyDebtEntry {
        rule: "XML-DOCTYPE",
        variant: "styles-with-effects/entity-then-parameter-entity",
        tracking_issue: "#10832",
        added: "2026-12-30",
        kind: LegacyDebtKind::DoctypeByConstructionWarning,
        reason: "unmeasured EntityThenParameterEntity DOCTYPE cell keeps Warning/ByConstruction stamp pending #10832 M3/M4",
    },
    LegacyDebtEntry {
        rule: "XML-DOCTYPE",
        variant: "font-table/entity-then-parameter-entity",
        tracking_issue: "#10832",
        added: "2026-12-30",
        kind: LegacyDebtKind::DoctypeByConstructionWarning,
        reason: "unmeasured EntityThenParameterEntity DOCTYPE cell keeps Warning/ByConstruction stamp pending #10832 M3/M4",
    },
    LegacyDebtEntry {
        rule: "XML-DOCTYPE",
        variant: "theme/entity-then-parameter-entity",
        tracking_issue: "#10832",
        added: "2026-12-30",
        kind: LegacyDebtKind::DoctypeByConstructionWarning,
        reason: "unmeasured EntityThenParameterEntity DOCTYPE cell keeps Warning/ByConstruction stamp pending #10832 M3/M4",
    },
    LegacyDebtEntry {
        rule: "XML-DOCTYPE",
        variant: "numbering/entity-then-parameter-entity",
        tracking_issue: "#10832",
        added: "2026-12-30",
        kind: LegacyDebtKind::DoctypeByConstructionWarning,
        reason: "unmeasured EntityThenParameterEntity DOCTYPE cell keeps Warning/ByConstruction stamp pending #10832 M3/M4",
    },
    LegacyDebtEntry {
        rule: "XML-DOCTYPE",
        variant: "header/entity-then-parameter-entity",
        tracking_issue: "#10832",
        added: "2026-12-30",
        kind: LegacyDebtKind::DoctypeByConstructionWarning,
        reason: "unmeasured EntityThenParameterEntity DOCTYPE cell keeps Warning/ByConstruction stamp pending #10832 M3/M4",
    },
    LegacyDebtEntry {
        rule: "XML-DOCTYPE",
        variant: "footer/entity-then-parameter-entity",
        tracking_issue: "#10832",
        added: "2026-12-30",
        kind: LegacyDebtKind::DoctypeByConstructionWarning,
        reason: "unmeasured EntityThenParameterEntity DOCTYPE cell keeps Warning/ByConstruction stamp pending #10832 M3/M4",
    },
    LegacyDebtEntry {
        rule: "XML-DOCTYPE",
        variant: "footnotes/entity-then-parameter-entity",
        tracking_issue: "#10832",
        added: "2026-12-30",
        kind: LegacyDebtKind::DoctypeByConstructionWarning,
        reason: "unmeasured EntityThenParameterEntity DOCTYPE cell keeps Warning/ByConstruction stamp pending #10832 M3/M4",
    },
    LegacyDebtEntry {
        rule: "XML-DOCTYPE",
        variant: "endnotes/entity-then-parameter-entity",
        tracking_issue: "#10832",
        added: "2026-12-30",
        kind: LegacyDebtKind::DoctypeByConstructionWarning,
        reason: "unmeasured EntityThenParameterEntity DOCTYPE cell keeps Warning/ByConstruction stamp pending #10832 M3/M4",
    },
    LegacyDebtEntry {
        rule: "XML-DOCTYPE",
        variant: "comments/entity-then-parameter-entity",
        tracking_issue: "#10832",
        added: "2026-12-30",
        kind: LegacyDebtKind::DoctypeByConstructionWarning,
        reason: "unmeasured EntityThenParameterEntity DOCTYPE cell keeps Warning/ByConstruction stamp pending #10832 M3/M4",
    },
    LegacyDebtEntry {
        rule: "XML-DOCTYPE",
        variant: "glossary/entity-then-parameter-entity",
        tracking_issue: "#10832",
        added: "2026-12-30",
        kind: LegacyDebtKind::DoctypeByConstructionWarning,
        reason: "unmeasured EntityThenParameterEntity DOCTYPE cell keeps Warning/ByConstruction stamp pending #10832 M3/M4",
    },
    LegacyDebtEntry {
        rule: "XML-DOCTYPE",
        variant: "chart/entity-then-parameter-entity",
        tracking_issue: "#10832",
        added: "2026-12-30",
        kind: LegacyDebtKind::DoctypeByConstructionWarning,
        reason: "unmeasured EntityThenParameterEntity DOCTYPE cell keeps Warning/ByConstruction stamp pending #10832 M3/M4",
    },
    LegacyDebtEntry {
        rule: "XML-DOCTYPE",
        variant: "custom-xml-item/entity-then-parameter-entity",
        tracking_issue: "#10832",
        added: "2026-12-30",
        kind: LegacyDebtKind::DoctypeByConstructionWarning,
        reason: "Held EntityThenParameterEntity DOCTYPE cell keeps Warning/ByConstruction stamp pending #10832 CustomXmlItem M1 grid",
    },
    LegacyDebtEntry {
        rule: "XML-DOCTYPE",
        variant: "core-properties/entity-then-parameter-entity",
        tracking_issue: "#10832",
        added: "2026-12-30",
        kind: LegacyDebtKind::DoctypeByConstructionWarning,
        reason: "unmeasured EntityThenParameterEntity DOCTYPE cell keeps Warning/ByConstruction stamp pending #10832 M3/M4",
    },
    LegacyDebtEntry {
        rule: "XML-DOCTYPE",
        variant: "comments-extended/entity-then-parameter-entity",
        tracking_issue: "#10832",
        added: "2026-12-30",
        kind: LegacyDebtKind::DoctypeByConstructionWarning,
        reason: "unmeasured EntityThenParameterEntity DOCTYPE cell keeps Warning/ByConstruction stamp pending #10832 M3/M4",
    },
    LegacyDebtEntry {
        rule: "XML-DOCTYPE",
        variant: "comments-ids/entity-then-parameter-entity",
        tracking_issue: "#10832",
        added: "2026-12-30",
        kind: LegacyDebtKind::DoctypeByConstructionWarning,
        reason: "unmeasured EntityThenParameterEntity DOCTYPE cell keeps Warning/ByConstruction stamp pending #10832 M3/M4",
    },
    LegacyDebtEntry {
        rule: "XML-DOCTYPE",
        variant: "people/entity-then-parameter-entity",
        tracking_issue: "#10832",
        added: "2026-12-30",
        kind: LegacyDebtKind::DoctypeByConstructionWarning,
        reason: "unmeasured EntityThenParameterEntity DOCTYPE cell keeps Warning/ByConstruction stamp pending #10832 M3/M4",
    },
    LegacyDebtEntry {
        rule: "XML-DOCTYPE",
        variant: "diagram-data/entity-then-parameter-entity",
        tracking_issue: "#10832",
        added: "2026-12-30",
        kind: LegacyDebtKind::DoctypeByConstructionWarning,
        reason: "unmeasured EntityThenParameterEntity DOCTYPE cell keeps Warning/ByConstruction stamp pending #10832 M3/M4",
    },
    LegacyDebtEntry {
        rule: "XML-DOCTYPE",
        variant: "label-info/entity-then-parameter-entity",
        tracking_issue: "#10832",
        added: "2026-12-30",
        kind: LegacyDebtKind::DoctypeByConstructionWarning,
        reason: "unmeasured EntityThenParameterEntity DOCTYPE cell keeps Warning/ByConstruction stamp pending #10832 M3/M4",
    },
    LegacyDebtEntry {
        rule: "XML-DOCTYPE",
        variant: "web-extension/entity-then-parameter-entity",
        tracking_issue: "#10832",
        added: "2026-12-30",
        kind: LegacyDebtKind::DoctypeByConstructionWarning,
        reason: "unmeasured EntityThenParameterEntity DOCTYPE cell keeps Warning/ByConstruction stamp pending #10832 M3/M4",
    },
    LegacyDebtEntry {
        rule: "XML-DOCTYPE",
        variant: "diagram-layout/entity-then-parameter-entity",
        tracking_issue: "#10832",
        added: "2026-12-30",
        kind: LegacyDebtKind::DoctypeByConstructionWarning,
        reason: "unmeasured EntityThenParameterEntity DOCTYPE cell keeps Warning/ByConstruction stamp pending #10832 M3/M4",
    },
    LegacyDebtEntry {
        rule: "XML-DOCTYPE",
        variant: "diagram-colors/entity-then-parameter-entity",
        tracking_issue: "#10832",
        added: "2026-12-30",
        kind: LegacyDebtKind::DoctypeByConstructionWarning,
        reason: "unmeasured EntityThenParameterEntity DOCTYPE cell keeps Warning/ByConstruction stamp pending #10832 M3/M4",
    },
    LegacyDebtEntry {
        rule: "XML-DOCTYPE",
        variant: "diagram-quickstyle/entity-then-parameter-entity",
        tracking_issue: "#10832",
        added: "2026-12-30",
        kind: LegacyDebtKind::DoctypeByConstructionWarning,
        reason: "unmeasured EntityThenParameterEntity DOCTYPE cell keeps Warning/ByConstruction stamp pending #10832 M3/M4",
    },
    LegacyDebtEntry {
        rule: "XML-DOCTYPE",
        variant: "xhtml-altchunk/entity-then-parameter-entity",
        tracking_issue: "#10832",
        added: "2026-12-30",
        kind: LegacyDebtKind::DoctypeByConstructionWarning,
        reason: "unmeasured EntityThenParameterEntity DOCTYPE cell keeps Warning/ByConstruction stamp pending #10832 M3/M4",
    },
    LegacyDebtEntry {
        rule: "XML-DOCTYPE",
        variant: "package-rels/entity-then-parameter-entity",
        tracking_issue: "#10832",
        added: "2026-12-30",
        kind: LegacyDebtKind::DoctypeByConstructionWarning,
        reason: "unmeasured EntityThenParameterEntity DOCTYPE cell keeps Warning/ByConstruction stamp pending #10832 M3/M4",
    },
    LegacyDebtEntry {
        rule: "XML-DOCTYPE",
        variant: "main-document-rels/entity-then-parameter-entity",
        tracking_issue: "#10832",
        added: "2026-12-30",
        kind: LegacyDebtKind::DoctypeByConstructionWarning,
        reason: "unmeasured EntityThenParameterEntity DOCTYPE cell keeps Warning/ByConstruction stamp pending #10832 M3/M4",
    },
    LegacyDebtEntry {
        rule: "XML-DOCTYPE",
        variant: "chart-rels/entity-then-parameter-entity",
        tracking_issue: "#10832",
        added: "2026-12-30",
        kind: LegacyDebtKind::DoctypeByConstructionWarning,
        reason: "unmeasured EntityThenParameterEntity DOCTYPE cell keeps Warning/ByConstruction stamp pending #10832 M3/M4",
    },
    LegacyDebtEntry {
        rule: "XML-DOCTYPE",
        variant: "custom-xml-item-rels/entity-then-parameter-entity",
        tracking_issue: "#10832",
        added: "2026-12-30",
        kind: LegacyDebtKind::DoctypeByConstructionWarning,
        reason: "unmeasured EntityThenParameterEntity DOCTYPE cell keeps Warning/ByConstruction stamp pending #10832 M3/M4",
    },
    LegacyDebtEntry {
        rule: "XML-DOCTYPE",
        variant: "header-rels/entity-then-parameter-entity",
        tracking_issue: "#10832",
        added: "2026-12-30",
        kind: LegacyDebtKind::DoctypeByConstructionWarning,
        reason: "unmeasured EntityThenParameterEntity DOCTYPE cell keeps Warning/ByConstruction stamp pending #10832 M3/M4",
    },
    LegacyDebtEntry {
        rule: "XML-DOCTYPE",
        variant: "footer-rels/entity-then-parameter-entity",
        tracking_issue: "#10832",
        added: "2026-12-30",
        kind: LegacyDebtKind::DoctypeByConstructionWarning,
        reason: "unmeasured EntityThenParameterEntity DOCTYPE cell keeps Warning/ByConstruction stamp pending #10832 M3/M4",
    },
    LegacyDebtEntry {
        rule: "XML-DOCTYPE",
        variant: "endnotes-rels/entity-then-parameter-entity",
        tracking_issue: "#10832",
        added: "2026-12-30",
        kind: LegacyDebtKind::DoctypeByConstructionWarning,
        reason: "unmeasured EntityThenParameterEntity DOCTYPE cell keeps Warning/ByConstruction stamp pending #10832 M3/M4",
    },
    LegacyDebtEntry {
        rule: "XML-DOCTYPE",
        variant: "comments-rels/entity-then-parameter-entity",
        tracking_issue: "#10832",
        added: "2026-12-30",
        kind: LegacyDebtKind::DoctypeByConstructionWarning,
        reason: "unmeasured EntityThenParameterEntity DOCTYPE cell keeps Warning/ByConstruction stamp pending #10832 M3/M4",
    },
    LegacyDebtEntry {
        rule: "XML-DOCTYPE",
        variant: "footnotes-rels/entity-then-parameter-entity",
        tracking_issue: "#10832",
        added: "2026-12-30",
        kind: LegacyDebtKind::DoctypeByConstructionWarning,
        reason: "unmeasured EntityThenParameterEntity DOCTYPE cell keeps Warning/ByConstruction stamp pending #10832 M3/M4",
    },
];

#[test]
fn live_tree_evidence_grades_satisfy_all_invariants() {
    let grades = collect_live_grades();
    let registry: EvidenceRegistry = serde_json::from_str(EVIDENCE_JSON).expect("valid corpus/evidence.json");
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let (mut violations, verified) = check_grades_with_verification(&grades, PROVENANCE, &registry, LEGACY_DEBT, root);
    let manifest = serde_json::from_str(RECORD_MANIFEST).expect("valid evidence record SHA-256 manifest");
    violations.extend(check_record_manifest(&registry, &manifest));
    let reg_summary = summarize_registry(&registry);
    let debt_report = summarize_debt(&grades, PROVENANCE, LEGACY_DEBT);
    println!("{reg_summary}");
    println!("{debt_report}");
    assert!(violations.is_empty(), "live-tree evidence-grading violations ({}):\n{}", violations.len(), format_violations(&violations));
    assert_eq!(PROVENANCE.len(), grades.len());
    assert_eq!(reg_summary.total, reg_summary.anchored + reg_summary.attested_external);
    assert_eq!(verified.computed_shas.len(), reg_summary.anchored, "every anchored record must hash its on-disk fixture");
}

#[test]
fn observed_error_cannot_use_a_missing_record_waiver() {
    let registry = registry_subset(&["probe-adverse"]);
    let grades = [GradeEntry { rule: "PKG-NOT-ZIP".into(), variant: "default".into(), severity: Severity::Error, evidence: Evidence::Observed }];
    let provenance = [ProvenanceEntry {
        rule: "PKG-NOT-ZIP",
        variant: "default",
        basis: Basis::Measured { probes: &[], isolation: Isolation::OneFactor, spec: None },
    }];
    let debt = [LegacyDebtEntry {
        rule: "PKG-NOT-ZIP",
        variant: "default",
        tracking_issue: "#8079",
        added: "2026-11-30",
        kind: LegacyDebtKind::MissingObservedRecord,
        reason: "empty legacy probe list",
    }];
    let violations = run_synthetic(&grades, &provenance, &registry, &debt);
    assert!(violations.iter().any(|v| v.rule == "PKG-NOT-ZIP" && v.variant == "default" && v.invariant == "I1-EMPTY-PROBES"), "{violations:?}");
}

#[test]
fn error_on_inferred_debt_is_bound_to_its_recorded_grade() {
    let grades = collect_live_grades();
    let registry: EvidenceRegistry = serde_json::from_str(EVIDENCE_JSON).expect("valid corpus/evidence.json");
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut waivers = LEGACY_DEBT.iter().filter(|d| d.kind == LegacyDebtKind::ErrorOnInferred).peekable();
    assert!(waivers.peek().is_some(), "expected live ErrorOnInferred waivers");
    for waiver in waivers {
        let target = grades.iter().position(|g| g.rule == waiver.rule && g.variant == waiver.variant).expect("waiver targets a live grade");
        let mut changed = grades.clone();
        changed[target].severity = Severity::Corrupt;
        let violations = check_grades(&changed, PROVENANCE, &registry, LEGACY_DEBT, root);
        assert!(
            violations.iter().any(|v| v.rule == waiver.rule && v.variant == waiver.variant && v.invariant == "I4-INFERRED-AT-ERROR"),
            "{waiver:?}: {violations:?}"
        );

        changed[target].severity = Severity::Error;
        changed[target].evidence = Evidence::ByConstruction;
        let violations = check_grades(&changed, PROVENANCE, &registry, LEGACY_DEBT, root);
        assert!(
            violations.iter().any(|v| v.rule == waiver.rule && v.variant == waiver.variant && v.invariant == "DEBT-STALE"),
            "{waiver:?}: {violations:?}"
        );
    }
}
