//! Pure-Rust machine-checked evidence-grading verifier for `wordcraft-validate`.
//!
//! Validates `RULES ∪ SITE_GRADES ∪ DOCTYPE_CELLS` against the parallel `PROVENANCE` table,
//! the verified run records in `corpus/evidence.json`, the human record in `corpus/EVIDENCE.md`,
//! and the ratcheted `LEGACY_DEBT` table. No subprocesses or external interpreters are invoked.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::Path;

use serde::Deserialize;

use crate::grades::{RULES, SITE_GRADES};
use crate::{DOCTYPE_CELLS, DoctypeCell, DoctypeFormKey, DoctypeRole, Evidence, Severity};

const EVIDENCE_JSON: &str = include_str!("../corpus/evidence.json");
const EVIDENCE_MD: &str = include_str!("../corpus/EVIDENCE.md");
const LIB_RS: &str = include_str!("lib.rs");
const GRADES_RS: &str = include_str!("grades.rs");

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize)]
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub(crate) enum FixtureBytes {
    /// Fixture bytes live in-repo at `fixture_path` and are hashed on every check.
    OnDisk,
    /// Fixture bytes are outside the repo, and their byte SHA-256 is printed verbatim in the
    /// anchored `EVIDENCE.md` row/section and matched by the checker.
    ExternalRecordedSha256,
    /// Historical external probe whose bytes cannot be produced in-repo and carry no byte SHA-256
    /// in `EVIDENCE.md`; cannot serve as sole support for an `Error`/`Corrupt` + `Observed` grade
    /// outside the shrinking pre-cutoff `LEGACY_FIXTURE_HASH_BACKFILL` table.
    Unavailable,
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
    pub fixture_bytes: FixtureBytes,
    pub fixture_path: Option<String>,
    pub fixture_sha256: Option<String>,
    #[serde(default)]
    pub source_filename_sha256: Option<String>,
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
    UnqualifiedControl,
    DoctypeByConstructionWarning,
}

/// Closed set of pre-cutoff glossary shapes permitted to carry `LegacyDebtKind::UnqualifiedControl`
/// (audit basis: `corpus/EVIDENCE.md:484-499`, `small-valid-glossary-main-ct`). Accounted outside
/// the 18-entry general Error debt cap so the Error ceiling remains strictly 18 and no other rule
/// may borrow a control waiver.
const ALLOWED_UNQUALIFIED_CONTROL_SHAPES: &[(&str, &str)] = &[("CT-DUP-MAIN", "default"), ("CT-MISMATCH", "glossary")];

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
pub(crate) struct FixtureBackfillEntry {
    pub record_id: &'static str,
    pub tracking_issue: &'static str,
    pub added: &'static str,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RatchetPolicy {
    pub cutoff_date: &'static str,
    pub error_cap: usize,
    pub companion_cap: usize,
    pub fixture_backfill_cap: usize,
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

/// Extract all exact 64-character lowercase hex tokens from `text`.
fn extract_hex64(text: &str) -> Vec<&str> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if matches!(bytes[i], b'0'..=b'9' | b'a'..=b'f') {
            let start = i;
            while i < bytes.len() && matches!(bytes[i], b'0'..=b'9' | b'a'..=b'f') {
                i += 1;
            }
            if i - start == 64 {
                out.push(&text[start..i]);
            }
        } else {
            i += 1;
        }
    }
    out
}

/// Pure-Rust SHA-256 (FIPS 180-4) used in tests to verify on-disk `fixture_path` bytes against
/// `fixture_sha256` and bind run-uniqueness to real fixture content with zero extra dependencies.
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

fn push_violation(out: &mut Vec<Violation>, rule: &str, variant: &str, invariant: &'static str, message: String) {
    out.push(Violation { rule: rule.to_string(), variant: variant.to_string(), invariant, message });
}

fn parse_md_table_cells(line: &str) -> Vec<&str> {
    let trimmed = line.trim();
    let stripped = trimmed.strip_prefix('|').unwrap_or(trimmed);
    let stripped = stripped.strip_suffix('|').unwrap_or(stripped);
    stripped.split('|').map(str::trim).collect()
}

fn consumer_from_text(text: &str) -> Option<Consumer> {
    let lower = text.to_ascii_lowercase();
    if lower.contains("word for the web") {
        Some(Consumer::Web)
    } else if lower.contains("word for windows") {
        Some(Consumer::Windows)
    } else if lower.contains("word for mac") {
        Some(Consumer::Mac)
    } else {
        None
    }
}

fn section_consumer_for_line(lines: &[&str], idx: usize) -> Option<Consumer> {
    for &line in lines[..=idx].iter().rev() {
        if line.starts_with("**Consumer") {
            return consumer_from_text(line);
        }
        if line.contains("Word for the web was used to open the drawn probes") {
            return Some(Consumer::Web);
        }
        if line.to_ascii_lowercase().contains("same consumer") {
            for &header in lines.iter().take(20) {
                if header.starts_with("**Consumer") {
                    return consumer_from_text(header);
                }
            }
        }
    }
    None
}

/// Total, fail-closed positive classifier for every `EVIDENCE.md` outcome cell (calibration,
/// isolated series, matrix consumer legs, media probes, and A/B tables). Any cell text that does
/// not match an explicit positive category returns `Err` (`REG-OUTCOME-UNBOUND`).
fn classify_evidence_cell(cell: &str) -> Result<Outcome, &'static str> {
    let lower = cell.trim().to_ascii_lowercase();
    if lower.is_empty() || lower == "owed" {
        return Err("missing or owed consumer cell");
    }
    if lower.contains("not judgeable") {
        return Ok(Outcome::NotJudgeable);
    }
    if lower.contains("semantic loss") {
        return Ok(Outcome::SilentSemanticLoss);
    }
    if lower.contains("content loss") || lower == "missing" {
        return Ok(Outcome::SilentContentLoss);
    }
    if lower.contains("hang") || lower.contains("timed out") {
        return Ok(Outcome::HangOrTimeout);
    }
    if lower.contains("recovery prompt") {
        return Ok(Outcome::RecoveryPrompt);
    }
    if lower.contains("corruption banner")
        || lower.contains("\"document corrupted\" banner")
        || lower.contains("corrupted\" banner")
        || lower == "view-only"
    {
        return Ok(Outcome::CorruptionBanner);
    }
    if lower.contains("tolerated")
        || lower == "displayed"
        || lower == "opened"
        || lower.starts_with("opened clean")
        || lower.starts_with("opens clean")
        || lower.starts_with("opens for editing")
        || lower.starts_with("opened in view mode")
    {
        return Ok(Outcome::Tolerated);
    }
    if lower.contains("edit refused") || lower.contains("editing refused") || lower.contains("edit-refused") {
        return Ok(Outcome::RefusedEdit);
    }
    if lower.contains("refusal,")
        || lower.contains("open refused")
        || lower.contains("opening refused")
        || lower.contains("open failed")
        || lower.contains("browser refused")
        || lower.contains("refused outright")
        || lower.contains("refused in batch 2a")
    {
        return Ok(Outcome::RefusedOpen);
    }
    Err("unrecognized EVIDENCE.md outcome cell wording")
}

/// Positive classifier for prose-anchored `EVIDENCE.md` records.
fn classify_prose_outcome(lines: &[&str], line_idx: usize, consumer: Consumer) -> Result<Outcome, &'static str> {
    let line = lines[line_idx].to_ascii_lowercase();
    let window = lines[line_idx.saturating_sub(2)..=(line_idx + 2).min(lines.len().saturating_sub(1))].join(" ").to_ascii_lowercase();
    if line.contains("open-only") || line.contains("no consuming drawings") {
        return Ok(Outcome::NotJudgeable);
    }
    if consumer == Consumer::Web && line.contains("opened it in editing mode without a banner") {
        return Ok(Outcome::Tolerated);
    }
    if consumer == Consumer::Mac && line.contains("opened") && line.contains("cleanly") {
        return Ok(Outcome::Tolerated);
    }
    if window.contains("web open was refused") {
        return Ok(Outcome::RefusedOpen);
    }
    if window.contains("lost the corruption refusal") || window.contains("edit-refused") {
        return Ok(Outcome::RefusedEdit);
    }
    Err("unrecognized EVIDENCE.md prose outcome wording")
}

fn enclosing_section_range(lines: &[&str], line_idx: usize) -> (usize, usize) {
    let mut start = 0usize;
    for i in (0..=line_idx).rev() {
        let trimmed = lines[i].trim_start();
        if trimmed.starts_with("## ") || trimmed.starts_with("### ") {
            start = i;
            break;
        }
    }
    (start, line_idx)
}

fn verify_external_record_ref(
    rec: &EvidenceRecord,
    lines: &[&str],
    line_idx: usize,
    table_record_cell: Option<&str>,
    violations: &mut Vec<Violation>,
) {
    if rec.fixture_path.is_some() {
        return;
    }
    let Some(rref) = rec.record_ref.as_deref().map(str::trim).filter(|s| !s.is_empty()) else {
        push_violation(
            violations,
            "<registry>",
            &rec.id,
            "REG-RECORD-REF",
            format!("external record {:?} is missing a dedicated run reference (record_ref); no backfill exception waives it", rec.id),
        );
        return;
    };
    if let Some(cell) = table_record_cell {
        if rref != cell.trim() {
            push_violation(
                violations,
                "<registry>",
                &rec.id,
                "REG-RECORD-REF",
                format!("external record {:?} record_ref {:?} does not match anchored EVIDENCE.md Record column {:?}", rec.id, rref, cell.trim()),
            );
        }
        return;
    }
    let (sec_start, sec_end) = enclosing_section_range(lines, line_idx);
    let resolved_in_section = lines[sec_start..=sec_end].iter().any(|l| !l.trim_start().starts_with('|') && l.contains(rref));
    if !resolved_in_section {
        push_violation(
            violations,
            "<registry>",
            &rec.id,
            "REG-RECORD-REF",
            format!("external record {:?} record_ref {:?} does not resolve inside its anchored EVIDENCE.md section", rec.id, rref),
        );
    }
}

/// Bind a registry record's consumer, typed outcome, control flag, external `record_ref`, and
/// recorded digests directly against its anchored measurement row/section in `corpus/EVIDENCE.md`.
fn verify_evidence_md_binding(rec: &EvidenceRecord, lines: &[&str], line_idx: usize, violations: &mut Vec<Violation>) {
    let paragraph_window: String =
        lines[line_idx.saturating_sub(2)..=(line_idx + 3).min(lines.len().saturating_sub(1))].join(" ").to_ascii_lowercase();

    if rec.control == Control::Clean && paragraph_window.contains("unsupported-feature refusal") {
        push_violation(
            violations,
            "<registry>",
            &rec.id,
            "REG-CONTROL-MISMATCH",
            format!("record {:?} claims Control::Clean but its anchored EVIDENCE.md record describes an unqualified or failed control", rec.id),
        );
    }

    if lines[line_idx].trim_start().starts_with('|') {
        verify_table_row_binding(rec, lines, line_idx, violations);
    } else {
        verify_prose_binding(rec, lines, line_idx, violations);
    }
}

fn verify_outcome_cell(rec: &EvidenceRecord, cell_label: &str, raw_cell: &str, violations: &mut Vec<Violation>) -> Option<Outcome> {
    match classify_evidence_cell(raw_cell) {
        Ok(expected_outcome) => {
            if rec.outcome != expected_outcome {
                push_violation(
                    violations,
                    "<registry>",
                    &rec.id,
                    "REG-OUTCOME-MISMATCH",
                    format!(
                        "record {:?} encodes {:?}, but {cell_label} cell {:?} in EVIDENCE.md classifies as {:?}",
                        rec.id, rec.outcome, raw_cell, expected_outcome
                    ),
                );
            }
            Some(expected_outcome)
        }
        Err(reason) => {
            push_violation(
                violations,
                "<registry>",
                &rec.id,
                "REG-OUTCOME-UNBOUND",
                format!("record {:?} {cell_label} cell {:?} in EVIDENCE.md could not be classified: {reason}", rec.id, raw_cell),
            );
            None
        }
    }
}

fn verify_table_row_digests(rec: &EvidenceRecord, headers: &[&str], cells: &[&str], violations: &mut Vec<Violation>) {
    if let Some(fi) = headers.iter().position(|&h| h == "Corpus filename SHA-256")
        && let Some(cell) = cells.get(fi)
        && let Some(md_fsha) = extract_hex64(cell).into_iter().next()
        && let Some(rec_fsha) = rec.source_filename_sha256.as_deref()
        && rec_fsha != md_fsha
    {
        push_violation(
            violations,
            "<registry>",
            &rec.id,
            "REG-SHA256-MISMATCH",
            format!("record {:?} source_filename_sha256 {} does not match EVIDENCE.md column {}", rec.id, rec_fsha, md_fsha),
        );
    }
    if rec.fixture_bytes == FixtureBytes::ExternalRecordedSha256 {
        let md_sha = headers.iter().position(|&h| h == "SHA-256").and_then(|si| cells.get(si)).and_then(|c| extract_hex64(c).into_iter().next());
        match (rec.fixture_sha256.as_deref(), md_sha) {
            (Some(rec_sha), Some(expected_sha)) if rec_sha == expected_sha => {}
            (Some(rec_sha), Some(expected_sha)) => push_violation(
                violations,
                "<registry>",
                &rec.id,
                "REG-SHA256-MISMATCH",
                format!("record {:?} fixture_sha256 {} does not match anchored EVIDENCE.md SHA-256 {}", rec.id, rec_sha, expected_sha),
            ),
            (_, None) => push_violation(
                violations,
                "<registry>",
                &rec.id,
                "REG-SHA256-MISMATCH",
                format!("record {:?} claims ExternalRecordedSha256, but anchored EVIDENCE.md table row carries no fixture SHA-256", rec.id),
            ),
            (None, _) => {}
        }
    }
}

fn verify_table_row_binding(rec: &EvidenceRecord, lines: &[&str], line_idx: usize, violations: &mut Vec<Violation>) {
    let mut header_idx = line_idx;
    while header_idx > 0 && lines[header_idx - 1].trim_start().starts_with('|') {
        header_idx -= 1;
    }
    let headers = parse_md_table_cells(lines[header_idx]);
    let cells = parse_md_table_cells(lines[line_idx]);
    let record_col_cell = headers.iter().position(|&h| h == "Record").and_then(|ri| cells.get(ri).copied());
    verify_external_record_ref(rec, lines, line_idx, record_col_cell, violations);
    verify_table_row_digests(rec, &headers, &cells, violations);

    if let Some(ci) = headers.iter().position(|&h| h == "Consumer") {
        let expected = cells.get(ci).and_then(|c| consumer_from_text(c));
        if expected != Some(rec.consumer) {
            push_violation(
                violations,
                "<registry>",
                &rec.id,
                "REG-CONSUMER-MISMATCH",
                format!(
                    "record {:?} attributes consumer {:?}, but its EVIDENCE.md row names {:?} ({:?})",
                    rec.id,
                    rec.consumer,
                    expected,
                    cells.get(ci).copied().unwrap_or("")
                ),
            );
        }
        if let Some(oi) = headers.iter().position(|&h| h == "Mode and outcome")
            && let Some(&oc) = cells.get(oi)
        {
            verify_outcome_cell(rec, "Mode and outcome", oc, violations);
        }
        return;
    }

    if headers.iter().any(|&h| matches!(h, "Word for Mac" | "Word for Windows" | "Word for the web")) {
        let col_name = match rec.consumer {
            Consumer::Web => "Word for the web",
            Consumer::Windows => "Word for Windows",
            Consumer::Mac => "Word for Mac",
        };
        let Some(ci) = headers.iter().position(|&h| h == col_name) else {
            push_violation(
                violations,
                "<registry>",
                &rec.id,
                "REG-CONSUMER-MISMATCH",
                format!("record {:?} claims {:?}, which has no column in the anchored EVIDENCE.md table", rec.id, rec.consumer),
            );
            return;
        };
        let raw_cell = cells.get(ci).copied().unwrap_or("");
        let cell = raw_cell.to_ascii_lowercase();
        if cell == "owed" || cell.is_empty() {
            push_violation(
                violations,
                "<registry>",
                &rec.id,
                "REG-CONSUMER-MISMATCH",
                format!("record {:?} claims {:?}, but EVIDENCE.md marks that consumer leg as {:?}", rec.id, rec.consumer, raw_cell),
            );
            return;
        }
        if verify_outcome_cell(rec, col_name, raw_cell, violations) == Some(Outcome::NotJudgeable)
            && rec.control == Control::Clean
            && cell.contains("identical to control")
        {
            push_violation(
                violations,
                "<registry>",
                &rec.id,
                "REG-CONTROL-MISMATCH",
                format!("record {:?} claims Control::Clean but its consumer cell says {:?}", rec.id, raw_cell),
            );
        }
        return;
    }

    match section_consumer_for_line(lines, header_idx) {
        Some(c) if c == rec.consumer => {}
        Some(c) => push_violation(
            violations,
            "<registry>",
            &rec.id,
            "REG-CONSUMER-MISMATCH",
            format!("record {:?} attributes consumer {:?}, but its EVIDENCE.md section declares {:?}", rec.id, rec.consumer, c),
        ),
        None => push_violation(
            violations,
            "<registry>",
            &rec.id,
            "REG-CONSUMER-UNBOUND",
            format!("record {:?} anchored table in EVIDENCE.md has no declared consumer", rec.id),
        ),
    }
    let outcome_cell = headers.iter().position(|&h| matches!(h, "Outcome" | "Web picture outcome")).and_then(|oi| cells.get(oi).copied());
    match outcome_cell {
        Some(oc) => {
            verify_outcome_cell(rec, "Outcome", oc, violations);
        }
        None => push_violation(
            violations,
            "<registry>",
            &rec.id,
            "REG-OUTCOME-UNBOUND",
            format!("record {:?} anchored table has no recognized Outcome column", rec.id),
        ),
    }
}

fn verify_prose_binding(rec: &EvidenceRecord, lines: &[&str], line_idx: usize, violations: &mut Vec<Violation>) {
    let line = lines[line_idx];
    let lower_line = line.to_ascii_lowercase();
    verify_external_record_ref(rec, lines, line_idx, None, violations);
    if rec.fixture_bytes == FixtureBytes::ExternalRecordedSha256 {
        let line_shas = extract_hex64(line);
        match rec.fixture_sha256.as_deref() {
            Some(rec_sha) if line_shas.contains(&rec_sha) => {}
            Some(rec_sha) => push_violation(
                violations,
                "<registry>",
                &rec.id,
                "REG-SHA256-MISMATCH",
                format!("record {:?} fixture_sha256 {} does not match any SHA-256 recorded on its anchored EVIDENCE.md line", rec.id, rec_sha),
            ),
            None => {}
        }
    }
    let lower_anchor = rec.evidence_md_anchor.to_ascii_lowercase();
    let prev_line = if line_idx > 0 { lines[line_idx - 1].to_ascii_lowercase() } else { String::new() };
    let expected = if lower_anchor.contains("word for mac") {
        Some(Consumer::Mac)
    } else if lower_anchor.contains("word for windows") {
        Some(Consumer::Windows)
    } else if lower_anchor.contains("word for the web") || lower_line.contains("web open") || prev_line.contains("web open") {
        Some(Consumer::Web)
    } else {
        section_consumer_for_line(lines, line_idx)
    };
    match expected {
        Some(c) if c == rec.consumer => {}
        Some(c) => push_violation(
            violations,
            "<registry>",
            &rec.id,
            "REG-CONSUMER-MISMATCH",
            format!("record {:?} attributes consumer {:?}, but its anchored EVIDENCE.md record names {:?}", rec.id, rec.consumer, c),
        ),
        None => push_violation(
            violations,
            "<registry>",
            &rec.id,
            "REG-CONSUMER-UNBOUND",
            format!("record {:?} anchored prose in EVIDENCE.md has no bound consumer", rec.id),
        ),
    }
    match classify_prose_outcome(lines, line_idx, rec.consumer) {
        Ok(expected_outcome) if expected_outcome == rec.outcome => {}
        Ok(expected_outcome) => push_violation(
            violations,
            "<registry>",
            &rec.id,
            "REG-OUTCOME-MISMATCH",
            format!("record {:?} encodes {:?}, but anchored EVIDENCE.md prose classifies as {:?}", rec.id, rec.outcome, expected_outcome),
        ),
        Err(reason) => push_violation(
            violations,
            "<registry>",
            &rec.id,
            "REG-OUTCOME-UNBOUND",
            format!("record {:?} anchored EVIDENCE.md prose could not be classified: {reason}", rec.id),
        ),
    }
}

struct RecordCheckCtx<'a> {
    md_lines: &'a [&'a str],
    known_shapes: Option<&'a HashSet<String>>,
    crate_root: &'a Path,
}

#[derive(Default)]
pub(crate) struct RegistryVerification {
    pub computed_shas: HashMap<String, String>,
    /// Resolved 1-based line index in `corpus/EVIDENCE.md` per record ID.
    pub resolved_lines: HashMap<String, usize>,
}

#[derive(Clone, Copy)]
pub(crate) struct DebtTables<'a> {
    pub legacy_debt: &'a [LegacyDebtEntry],
    pub fixture_backfill: &'a [FixtureBackfillEntry],
    pub policy: RatchetPolicy,
}
/// Validate `evidence.json` structural integrity, unique anchor/consumer/outcome/run-ref binding in
/// `EVIDENCE.md`, shape-key resolution against `known_shapes`, placeholder-digest rejection,
/// on-disk fixture SHA-256 recomputation, and pre-cutoff fixture-backfill hygiene.
pub(crate) fn check_registry(
    registry: &EvidenceRegistry,
    evidence_md: &str,
    known_shapes: Option<&HashSet<String>>,
    fixture_backfill: &[FixtureBackfillEntry],
    policy: RatchetPolicy,
    crate_root: &Path,
) -> (Vec<Violation>, RegistryVerification) {
    let mut violations = Vec::new();
    let mut verified = RegistryVerification::default();
    if registry.schema_version != 1 {
        push_violation(
            &mut violations,
            "<registry>",
            "schema_version",
            "REG-SCHEMA",
            format!("unsupported evidence.json schema_version {}; expected 1", registry.schema_version),
        );
    }
    let mut backfill_map: HashMap<&str, &FixtureBackfillEntry> = HashMap::new();
    for entry in fixture_backfill {
        if !is_valid_issue_ref(entry.tracking_issue) {
            push_violation(
                &mut violations,
                "<fixture-backfill>",
                entry.record_id,
                "DEBT-ISSUE",
                format!("fixture backfill tracking_issue {:?} must match '#<digits>'", entry.tracking_issue),
            );
        }
        if !is_valid_iso_date(entry.added) {
            push_violation(
                &mut violations,
                "<fixture-backfill>",
                entry.record_id,
                "DEBT-DATE",
                format!("fixture backfill added date {:?} must be a real YYYY-MM-DD calendar date", entry.added),
            );
        } else if entry.added > policy.cutoff_date {
            push_violation(
                &mut violations,
                "<fixture-backfill>",
                entry.record_id,
                "DEBT-CUTOFF",
                format!("fixture backfill entry added on {} is past cutoff {}", entry.added, policy.cutoff_date),
            );
        }
        if backfill_map.insert(entry.record_id, entry).is_some() {
            push_violation(
                &mut violations,
                "<fixture-backfill>",
                entry.record_id,
                "DEBT-DUP",
                "duplicate record_id in LEGACY_FIXTURE_HASH_BACKFILL".to_string(),
            );
        }
    }
    if fixture_backfill.len() > policy.fixture_backfill_cap {
        push_violation(
            &mut violations,
            "<fixture-backfill>",
            "cap",
            "DEBT-CAP",
            format!(
                "fixture-hash backfill count {} exceeds hard cap {}; backfill debt may only shrink",
                fixture_backfill.len(),
                policy.fixture_backfill_cap
            ),
        );
    }

    let md_lines: Vec<&str> = evidence_md.lines().collect();
    let ctx = RecordCheckCtx { md_lines: &md_lines, known_shapes, crate_root };
    let mut seen_ids = HashSet::new();
    let mut records_by_id: HashMap<&str, &EvidenceRecord> = HashMap::new();
    for rec in &registry.records {
        check_record(rec, &ctx, &mut seen_ids, &mut verified, &mut violations);
        records_by_id.insert(rec.id.as_str(), rec);
    }
    for entry in fixture_backfill {
        match records_by_id.get(entry.record_id) {
            Some(rec) if rec.fixture_bytes == FixtureBytes::Unavailable && rec.date.as_str() <= policy.cutoff_date => {}
            _ => push_violation(
                &mut violations,
                "<fixture-backfill>",
                entry.record_id,
                "DEBT-STALE",
                "fixture-hash backfill entry is no longer needed (record missing, post-cutoff, or now carries verified fixture bytes); delete it"
                    .to_string(),
            ),
        }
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
    if !is_valid_iso_date(&rec.date) {
        push_violation(
            violations,
            "<registry>",
            &rec.id,
            "REG-DATE",
            format!("record {:?} has invalid ISO calendar date {:?}; expected real YYYY-MM-DD", rec.id, rec.date),
        );
    }
    let anchor_matches: Vec<usize> = if rec.evidence_md_anchor.trim().is_empty() {
        Vec::new()
    } else {
        ctx.md_lines.iter().enumerate().filter_map(|(idx, line)| line.contains(&rec.evidence_md_anchor).then_some(idx)).collect()
    };
    match anchor_matches.as_slice() {
        [idx] => {
            verified.resolved_lines.insert(rec.id.clone(), idx + 1);
            verify_evidence_md_binding(rec, ctx.md_lines, *idx, violations);
        }
        [] => push_violation(
            violations,
            "<registry>",
            &rec.id,
            "REG-ANCHOR",
            format!(
                "record {:?} anchor {:?} does not appear in corpus/EVIDENCE.md; remedy: record the real measurement in EVIDENCE.md and match its exact text",
                rec.id, rec.evidence_md_anchor
            ),
        ),
        many => push_violation(
            violations,
            "<registry>",
            &rec.id,
            "REG-ANCHOR-AMBIGUOUS",
            format!(
                "record {:?} anchor {:?} matched {} lines in corpus/EVIDENCE.md; anchor must uniquely identify one row",
                rec.id,
                rec.evidence_md_anchor,
                many.len()
            ),
        ),
    }

    match rec.fixture_bytes {
        FixtureBytes::OnDisk => {
            if rec.fixture_path.is_none() || rec.fixture_sha256.is_none() {
                push_violation(
                    violations,
                    "<registry>",
                    &rec.id,
                    "REG-FIXTURE-ID",
                    format!("record {:?} with fixture_bytes=OnDisk must provide both fixture_path and fixture_sha256", rec.id),
                );
            }
        }
        FixtureBytes::ExternalRecordedSha256 => {
            if rec.fixture_path.is_some() || rec.fixture_sha256.is_none() {
                push_violation(
                    violations,
                    "<registry>",
                    &rec.id,
                    "REG-FIXTURE-ID",
                    format!(
                        "record {:?} with fixture_bytes=ExternalRecordedSha256 must have fixture_path=null and a non-null fixture_sha256",
                        rec.id
                    ),
                );
            }
        }
        FixtureBytes::Unavailable => {
            if rec.fixture_path.is_some() || rec.fixture_sha256.is_some() {
                push_violation(
                    violations,
                    "<registry>",
                    &rec.id,
                    "REG-FIXTURE-ID",
                    format!("record {:?} with fixture_bytes=Unavailable must have null fixture_path and null fixture_sha256", rec.id),
                );
            }
        }
    }

    if let Some(path) = &rec.fixture_path {
        let full = ctx.crate_root.join(path);
        match std::fs::read(&full) {
            Ok(bytes) => {
                let actual_sha = sha256_hex(&bytes);
                if let Some(expected_sha) = &rec.fixture_sha256
                    && actual_sha != *expected_sha
                {
                    push_violation(
                        violations,
                        "<registry>",
                        &rec.id,
                        "REG-SHA256-MISMATCH",
                        format!("record {:?} fixture_sha256 {} does not match bytes of {} ({})", rec.id, expected_sha, path, actual_sha),
                    );
                }
                verified.computed_shas.insert(rec.id.clone(), actual_sha);
            }
            Err(_) => {
                push_violation(
                    violations,
                    "<registry>",
                    &rec.id,
                    "REG-FIXTURE",
                    format!("record {:?} fixture_path {:?} does not exist at {}", rec.id, path, full.display()),
                );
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
    backfill_map: HashMap<&'a str, &'a FixtureBackfillEntry>,
    cutoff_date: &'a str,
    probe_claims: HashMap<&'a str, Vec<(&'a str, &'a str, ClaimKind)>>,
    debt_used: HashSet<(&'a str, &'a str)>,
    backfill_used: HashSet<&'a str>,
    interim_count: usize,
    violations: Vec<Violation>,
}

/// Pure, parameterized evidence-grading checker over grades, provenance, registry, and debt ratchet.
pub(crate) fn check_grades(
    grades: &[GradeEntry],
    provenance: &[ProvenanceEntry],
    registry: &EvidenceRegistry,
    evidence_md: &str,
    debt: DebtTables<'_>,
    crate_root: &Path,
) -> Vec<Violation> {
    let known_shapes: HashSet<String> = grades.iter().map(|g| shape_key(&g.rule, &g.variant)).collect();
    let (reg_violations, verified) = check_registry(registry, evidence_md, Some(&known_shapes), debt.fixture_backfill, debt.policy, crate_root);
    let mut state = CheckState {
        records_by_id: registry.records.iter().map(|r| (r.id.as_str(), r)).collect(),
        backfill_map: debt.fixture_backfill.iter().map(|e| (e.record_id, e)).collect(),
        cutoff_date: debt.policy.cutoff_date,
        probe_claims: HashMap::new(),
        debt_used: HashSet::new(),
        backfill_used: HashSet::new(),
        interim_count: 0,
        violations: reg_violations,
    };

    let (grade_map, prov_map) = index_bijection(grades, provenance, &mut state.violations);
    let debt_map = index_and_check_debt(debt.legacy_debt, &grade_map, debt.policy, &mut state.violations);

    for (&(rule, variant), grade) in &grade_map {
        let Some(prov) = prov_map.get(&(rule, variant)) else { continue };
        let entry_debt = debt_map.get(&(rule, variant)).copied();
        check_entry(grade, prov, entry_debt, &mut state);
    }

    check_probe_uniqueness(&state.probe_claims, &state.records_by_id, &verified, &mut state.violations);
    check_interim_and_stale_debt(state.interim_count, debt, &grade_map, &state.debt_used, &state.backfill_used, &mut state.violations);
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
        if d.kind == LegacyDebtKind::UnqualifiedControl {
            if !ALLOWED_UNQUALIFIED_CONTROL_SHAPES.contains(&key) {
                push_violation(
                    violations,
                    d.rule,
                    d.variant,
                    "DEBT-SCOPE",
                    "LegacyDebtKind::UnqualifiedControl is strictly closed to the two pre-cutoff glossary dissection shapes (CT-DUP-MAIN::default, CT-MISMATCH::glossary)"
                        .to_string(),
                );
            }
        } else if grade_is_error && d.kind.is_error_class() {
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
    let mut any_verified_clean_adverse = false;
    let mut unavailable_clean_adverse: Vec<&'a EvidenceRecord> = Vec::new();
    let mut any_refused_different_adverse = false;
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
                match rec.fixture_bytes {
                    FixtureBytes::OnDisk | FixtureBytes::ExternalRecordedSha256 => any_verified_clean_adverse = true,
                    FixtureBytes::Unavailable => unavailable_clean_adverse.push(rec),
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
    } else if matches!(grade.severity, Severity::Error | Severity::Corrupt) && !any_verified_clean_adverse {
        let mut backfilled = false;
        for rec in unavailable_clean_adverse {
            if state.backfill_map.contains_key(rec.id.as_str()) && rec.date.as_str() <= state.cutoff_date {
                state.backfill_used.insert(rec.id.as_str());
                backfilled = true;
            }
        }
        if !backfilled {
            push_violation(
                &mut state.violations,
                prov.rule,
                prov.variant,
                "I1-UNVERIFIED-BYTES",
                format!(
                    "grade ({:?}, Observed) is supported solely by FixtureBytes::Unavailable record(s); a probe without verifiable fixture bytes cannot serve as sole support for Error/Corrupt Observed",
                    grade.severity
                ),
            );
        }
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
    ResolvedEvidenceRow(&'static str, usize),
    ResolvedEvidenceCell(&'static str, usize, Consumer),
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
    if let Some(&line_no) = verified.resolved_lines.get(&rec.id) {
        keys.push(RunIdentityKey::ResolvedEvidenceRow("corpus/EVIDENCE.md", line_no));
        keys.push(RunIdentityKey::ResolvedEvidenceCell("corpus/EVIDENCE.md", line_no, rec.consumer));
    }
    keys
}

fn check_probe_uniqueness(
    probe_claims: &HashMap<&str, Vec<(&str, &str, ClaimKind)>>,
    records_by_id: &HashMap<&str, &EvidenceRecord>,
    verified: &RegistryVerification,
    violations: &mut Vec<Violation>,
) {
    // Bind uniqueness across ALL claim kinds (OneFactor, CombinedSet, SpecTolerated) on the
    // RESOLVED underlying measurement identity (resolved EVIDENCE.md source+row+cell, fixture
    // path, declared & computed fixture SHA-256, and record ID) rather than editable anchor text.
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

fn check_interim_and_stale_debt(
    interim_count: usize,
    debt: DebtTables<'_>,
    grade_map: &BTreeMap<(&str, &str), &GradeEntry>,
    debt_used: &HashSet<(&str, &str)>,
    backfill_used: &HashSet<&str>,
    violations: &mut Vec<Violation>,
) {
    if let Some(expected) = debt.policy.expected_interim_count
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
    for d in debt.legacy_debt {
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
    for entry in debt.fixture_backfill {
        if !backfill_used.contains(entry.record_id) {
            push_violation(
                violations,
                "<fixture-backfill>",
                entry.record_id,
                "DEBT-STALE",
                "LEGACY_FIXTURE_HASH_BACKFILL entry is not needed by any Error/Corrupt Observed grade; delete it to shrink backfill debt".to_string(),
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
    let known_shapes: HashSet<String> = collect_live_grades().iter().map(|g| shape_key(&g.rule, &g.variant)).collect();
    let (violations, _) = check_registry(&registry, EVIDENCE_MD, Some(&known_shapes), LEGACY_FIXTURE_HASH_BACKFILL, LIVE_POLICY, root);
    assert!(violations.is_empty(), "evidence.json registry violations:\n{}", format_violations(&violations));
    assert!(registry.records.len() >= 160, "expected full verified EVIDENCE.md record inventory, got {}", registry.records.len());
}

#[test]
fn live_grade_inventory_enumerates_rules_sites_and_doctype_cells_uniquely() {
    let grades = collect_live_grades();
    // 58 non-DOCTYPE RULES + 10 SITE_GRADES + 140 DOCTYPE_CELLS = 208
    assert_eq!(grades.len(), RULES.len() + SITE_GRADES.len() + DOCTYPE_CELLS.len());
    let mut keys = HashSet::new();
    for g in &grades {
        assert!(keys.insert((g.rule.as_str(), g.variant.as_str())), "duplicate live grade ({}, {})", g.rule, g.variant);
    }
}

#[test]
fn source_sealing_forbids_unregistered_specs_or_direct_finding_construction() {
    // Primary sealing is type-real: `RuleSpec`, `SiteGrade`, `DoctypeCell`, and `Acc` all live
    // inside the private `grades` module with private fields (including `Acc.findings`), zero grade
    // constructors outside `grades.rs`, and identical surface in production and test builds.
    // This test adds defense-in-depth across every non-test source file in `crates/validate/src/`
    // (including `ownership.rs`) and inside `grades.rs` itself.
    let src_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let prod_grades = strip_test_modules_and_comments(GRADES_RS);

    for entry in std::fs::read_dir(&src_dir).expect("read crates/validate/src") {
        let path = entry.expect("dir entry").path();
        if path.extension().and_then(|s| s.to_str()) != Some("rs") {
            continue;
        }
        let name = path.file_name().and_then(|s| s.to_str()).unwrap_or("");
        if name == "grades.rs" || name.ends_with("_tests.rs") {
            continue;
        }
        let raw = std::fs::read_to_string(&path).expect("read validate source");
        let prod = strip_test_modules_and_comments(&raw);
        assert_eq!(prod.matches("RuleSpec {").count(), 0, "{name} must not construct RuleSpec");
        assert_eq!(prod.matches("SiteGrade {").count(), 0, "{name} must not construct SiteGrade");
        assert_eq!(prod.matches("DoctypeCell {").count(), 0, "{name} must not construct DoctypeCell");
        assert_eq!(prod.matches("struct Acc").count(), 0, "{name} must not define Acc outside grades.rs");
        assert_eq!(prod.matches(".findings.push").count(), 0, "{name} must not push directly to findings");
        let allowed_struct_finding = usize::from(name == "lib.rs");
        assert_eq!(
            prod.matches("Finding {").count() - prod.matches("struct Finding {").count(),
            0,
            "{name} must not construct Finding directly outside grades.rs"
        );
        assert_eq!(prod.matches("struct Finding {").count(), allowed_struct_finding);
        assert_eq!(prod.matches("add(&XML_DOCTYPE").count(), 0, "{name} must not emit XML-DOCTYPE via Acc::add");
    }

    let rule_spec_literals =
        prod_grades.matches("RuleSpec {").count() - prod_grades.matches("struct RuleSpec {").count() - prod_grades.matches("impl RuleSpec {").count();
    assert_eq!(rule_spec_literals, RULES.len(), "every RuleSpec literal in grades.rs must be registered in RULES");

    let site_grade_literals = prod_grades.matches("SiteGrade {").count()
        - prod_grades.matches("struct SiteGrade {").count()
        - prod_grades.matches("impl SiteGrade {").count();
    assert_eq!(site_grade_literals, SITE_GRADES.len(), "every SiteGrade literal in grades.rs must be registered in SITE_GRADES");

    let finding_literals = prod_grades.matches("Finding {").count();
    assert_eq!(finding_literals, 4, "Finding construction must remain sealed to Acc::add, add_graded, add_proven, and add_doctype_cell in grades.rs");
    assert_eq!(prod_grades.matches("pub(crate) findings").count(), 0, "Acc.findings must remain private to grades.rs");
    assert_eq!(prod_grades.matches("pub findings").count(), 0, "Acc.findings must remain private to grades.rs");
    assert_eq!(prod_grades.matches("fn findings(").count(), 0, "Acc must not expose a findings accessor outside grades.rs");
    assert_eq!(prod_grades.matches("pub struct Findings(Vec<Finding>);").count(), 1, "Findings must wrap a private Vec<Finding> inside grades.rs");
    assert_eq!(prod_grades.matches("DerefMut").count(), 0, "Findings must not implement DerefMut");
    assert_eq!(prod_grades.matches("IndexMut").count(), 0, "Findings must not implement IndexMut");
    assert_eq!(prod_grades.matches("const XML_DOCTYPE:").count(), 0, "XML-DOCTYPE must have no RuleSpec in production or test builds");
    assert!(!prod_grades.contains("#[cfg(test)]"), "grades.rs must not expose any #[cfg(test)] items outside its private mod tests");
    assert!(!LIB_RS.contains("#[cfg(test)]\npub(crate) use grades::"), "lib.rs must not have any test-only re-exports from grades");
}

fn format_violations(vs: &[Violation]) -> String {
    vs.iter().map(ToString::to_string).collect::<Vec<_>>().join("\n")
}

// ---------------------------------------------------------------------------
// Hostile mutation tests (proving the checker catches the NEXT violation)
// ---------------------------------------------------------------------------

const SAMPLE_EVIDENCE_MD: &str = "\
## Synthetic calibration test section
**Consumer for the original calibration:** Word for the web

| Fixture | SHA-256 | Outcome |
|---|---|---|
| probe-adverse | `7040d0be0810f86cd9eac153915469478ebebe4344f2d3fdd5b6ab2c19fe4347` | refusal, blocking dialog |
| probe-tolerated | `a1b2c3d4e5f60718293a4b5c6d7e8f90a1b2c3d4e5f60718293a4b5c6d7e8f91` | opens clean |
| probe-nj | `b1b2c3d4e5f60718293a4b5c6d7e8f90a1b2c3d4e5f60718293a4b5c6d7e8f92` | not judgeable |
| probe-failed-control | `c1b2c3d4e5f60718293a4b5c6d7e8f90a1b2c3d4e5f60718293a4b5c6d7e8f93` | refusal, blocking dialog |
| probe-other-shape | `d1b2c3d4e5f60718293a4b5c6d7e8f90a1b2c3d4e5f60718293a4b5c6d7e8f94` | refusal, blocking dialog |
| probe-combined | `e1b2c3d4e5f60718293a4b5c6d7e8f90a1b2c3d4e5f60718293a4b5c6d7e8f95` | edit refused |
";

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
                fixture_bytes: FixtureBytes::OnDisk,
                fixture_path: Some("corpus/calibration/01-not-zip.docx".into()),
                fixture_sha256: Some("7040d0be0810f86cd9eac153915469478ebebe4344f2d3fdd5b6ab2c19fe4347".into()),
                source_filename_sha256: None,
                record_ref: Some("## Synthetic calibration test section".into()),
                evidence_md_anchor: "| probe-adverse |".into(),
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
                fixture_bytes: FixtureBytes::ExternalRecordedSha256,
                fixture_path: None,
                fixture_sha256: Some("a1b2c3d4e5f60718293a4b5c6d7e8f90a1b2c3d4e5f60718293a4b5c6d7e8f91".into()),
                source_filename_sha256: None,
                record_ref: Some("## Synthetic calibration test section".into()),
                evidence_md_anchor: "| probe-tolerated |".into(),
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
                fixture_bytes: FixtureBytes::ExternalRecordedSha256,
                fixture_path: None,
                fixture_sha256: Some("b1b2c3d4e5f60718293a4b5c6d7e8f90a1b2c3d4e5f60718293a4b5c6d7e8f92".into()),
                source_filename_sha256: None,
                record_ref: Some("## Synthetic calibration test section".into()),
                evidence_md_anchor: "| probe-nj |".into(),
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
                fixture_bytes: FixtureBytes::ExternalRecordedSha256,
                fixture_path: None,
                fixture_sha256: Some("c1b2c3d4e5f60718293a4b5c6d7e8f90a1b2c3d4e5f60718293a4b5c6d7e8f93".into()),
                source_filename_sha256: None,
                record_ref: Some("## Synthetic calibration test section".into()),
                evidence_md_anchor: "| probe-failed-control |".into(),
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
                fixture_bytes: FixtureBytes::ExternalRecordedSha256,
                fixture_path: None,
                fixture_sha256: Some("d1b2c3d4e5f60718293a4b5c6d7e8f90a1b2c3d4e5f60718293a4b5c6d7e8f94".into()),
                source_filename_sha256: None,
                record_ref: Some("## Synthetic calibration test section".into()),
                evidence_md_anchor: "| probe-other-shape |".into(),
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
                fixture_bytes: FixtureBytes::ExternalRecordedSha256,
                fixture_path: None,
                fixture_sha256: Some("e1b2c3d4e5f60718293a4b5c6d7e8f90a1b2c3d4e5f60718293a4b5c6d7e8f95".into()),
                source_filename_sha256: None,
                record_ref: Some("## Synthetic calibration test section".into()),
                evidence_md_anchor: "| probe-combined |".into(),
            },
        ],
    }
}

fn registry_subset(ids: &[&str]) -> EvidenceRegistry {
    let mut reg = sample_registry();
    reg.records.retain(|r| ids.contains(&r.id.as_str()));
    reg
}

fn default_policy() -> RatchetPolicy {
    RatchetPolicy { cutoff_date: "2026-11-30", error_cap: 5, companion_cap: 5, fixture_backfill_cap: 0, expected_interim_count: None }
}

fn live_debt_tables() -> DebtTables<'static> {
    DebtTables { legacy_debt: LEGACY_DEBT, fixture_backfill: LEGACY_FIXTURE_HASH_BACKFILL, policy: LIVE_POLICY }
}

fn run_synthetic(
    grades: &[GradeEntry],
    prov: &[ProvenanceEntry],
    reg: &EvidenceRegistry,
    debt: &[LegacyDebtEntry],
    policy: RatchetPolicy,
) -> Vec<Violation> {
    check_grades(
        grades,
        prov,
        reg,
        SAMPLE_EVIDENCE_MD,
        DebtTables { legacy_debt: debt, fixture_backfill: &[], policy },
        Path::new(env!("CARGO_MANIFEST_DIR")),
    )
}

#[test]
fn mutation_observed_error_without_record_is_rejected() {
    let grades = [GradeEntry { rule: "FAKE-RULE".into(), variant: "default".into(), severity: Severity::Error, evidence: Evidence::Observed }];
    let prov = [ProvenanceEntry {
        rule: "FAKE-RULE",
        variant: "default",
        basis: Basis::Measured { probes: &["nonexistent-probe"], isolation: Isolation::OneFactor, spec: None },
    }];
    let vs = run_synthetic(&grades, &prov, &registry_subset(&["probe-adverse"]), &[], default_policy());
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
    let vs = run_synthetic(&grades, &prov, &registry_subset(&["probe-other-shape"]), &[], default_policy());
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
    let vs = run_synthetic(&grades, &prov, &registry_subset(&["probe-combined"]), &[], default_policy());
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
    let vs = run_synthetic(&grades, &prov, &registry_subset(&["probe-combined"]), &[], default_policy());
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
    let vs = run_synthetic(&grades, &prov, &registry_subset(&["probe-tolerated"]), &[], default_policy());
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
        let vs = run_synthetic(&grades, &prov, &registry_subset(probes), &[], default_policy());
        assert!(vs.iter().any(|v| v.invariant == "I1b-NOT-JUDGEABLE"), "{probes:?}: {vs:?}");
    }
}

#[test]
fn mutation_construction_requires_non_empty_why_and_accepts_closed_kinds() {
    let empty_reg = EvidenceRegistry { schema_version: 1, records: vec![] };
    for kind in [ConstructionKind::UnreadableContainer, ConstructionKind::MissingPackageManifest, ConstructionKind::UnparseableXml] {
        let grades =
            [GradeEntry { rule: "FAKE-RULE".into(), variant: "default".into(), severity: Severity::Corrupt, evidence: Evidence::ByConstruction }];
        let ok_prov =
            [ProvenanceEntry { rule: "FAKE-RULE", variant: "default", basis: Basis::Construction { kind, why: "structural impossibility" } }];
        assert!(run_synthetic(&grades, &ok_prov, &empty_reg, &[], default_policy()).is_empty());

        let bad_prov = [ProvenanceEntry { rule: "FAKE-RULE", variant: "default", basis: Basis::Construction { kind, why: "   " } }];
        let vs = run_synthetic(&grades, &bad_prov, &empty_reg, &[], default_policy());
        assert!(vs.iter().any(|v| v.invariant == "I3-EMPTY-WHY"), "{vs:?}");
    }
}

#[test]
fn mutation_error_on_interim_inferred_or_spec_is_rejected_by_i4() {
    let empty_reg = EvidenceRegistry { schema_version: 1, records: vec![] };
    let cases = [
        (Severity::Error, Evidence::Inferred, Basis::Interim { owes: "#8079", added: "2026-11-30", spec: None }, "I4-INTERIM-AT-ERROR"),
        (Severity::Error, Evidence::Inferred, Basis::Inferred { rationale: "theory only", field_report: None }, "I4-INFERRED-AT-ERROR"),
        (Severity::Error, Evidence::MsDocumented, Basis::Spec { citation: "ECMA-376 §1.1", tolerated_probes: &[] }, "I4-SPEC-AT-ERROR"),
        (Severity::Corrupt, Evidence::Inferred, Basis::Interim { owes: "#8079", added: "2026-11-30", spec: None }, "I4-INTERIM-AT-ERROR"),
    ];
    for (severity, evidence, basis, want) in cases {
        let grades = [GradeEntry { rule: "FAKE-RULE".into(), variant: "default".into(), severity, evidence }];
        let prov = [ProvenanceEntry { rule: "FAKE-RULE", variant: "default", basis }];
        let vs = run_synthetic(&grades, &prov, &empty_reg, &[], default_policy());
        assert!(vs.iter().any(|v| v.invariant == want), "expected {want}, got {vs:?}");
    }
}

#[test]
fn mutation_interim_requires_valid_issue_and_date_and_count() {
    let empty_reg = EvidenceRegistry { schema_version: 1, records: vec![] };
    let grades = [GradeEntry { rule: "FAKE-RULE".into(), variant: "default".into(), severity: Severity::Warning, evidence: Evidence::Inferred }];
    let bad_prov =
        [ProvenanceEntry { rule: "FAKE-RULE", variant: "default", basis: Basis::Interim { owes: "TBD", added: "2026-13-99", spec: None } }];
    let vs = run_synthetic(&grades, &bad_prov, &empty_reg, &[], default_policy());
    assert!(vs.iter().any(|v| v.invariant == "INTERIM-OWES"), "{vs:?}");
    assert!(vs.iter().any(|v| v.invariant == "INTERIM-DATE"), "{vs:?}");

    let good_prov =
        [ProvenanceEntry { rule: "FAKE-RULE", variant: "default", basis: Basis::Interim { owes: "#8079", added: "2026-11-30", spec: None } }];
    let mut policy = default_policy();
    policy.expected_interim_count = Some(0);
    let vs_count = run_synthetic(&grades, &good_prov, &empty_reg, &[], policy);
    assert!(vs_count.iter().any(|v| v.invariant == "INTERIM-COUNT"), "{vs_count:?}");
}

#[test]
fn mutation_missing_or_orphaned_provenance_fails_bijection() {
    let empty_reg = EvidenceRegistry { schema_version: 1, records: vec![] };
    let grades = [GradeEntry { rule: "FAKE-RULE".into(), variant: "default".into(), severity: Severity::Warning, evidence: Evidence::Inferred }];
    let vs_missing = run_synthetic(&grades, &[], &empty_reg, &[], default_policy());
    assert!(vs_missing.iter().any(|v| v.invariant == "I5-MISSING-PROV"), "{vs_missing:?}");

    let orphan_prov =
        [ProvenanceEntry { rule: "ORPHAN-RULE", variant: "default", basis: Basis::Inferred { rationale: "stale", field_report: None } }];
    let vs_orphan = run_synthetic(&[], &orphan_prov, &empty_reg, &[], default_policy());
    assert!(vs_orphan.iter().any(|v| v.invariant == "I5-ORPHAN-PROV"), "{vs_orphan:?}");
}

#[test]
fn mutation_missing_fixture_path_and_broken_anchor_are_rejected() {
    let mut reg = registry_subset(&["probe-adverse"]);
    reg.records[0].fixture_path = Some("corpus/calibration/does-not-exist.docx".into());
    reg.records[0].evidence_md_anchor = "anchor-not-in-evidence-md".into();
    let (vs, _) = check_registry(&reg, SAMPLE_EVIDENCE_MD, None, &[], default_policy(), Path::new(env!("CARGO_MANIFEST_DIR")));
    assert!(vs.iter().any(|v| v.invariant == "REG-FIXTURE"), "{vs:?}");
    assert!(vs.iter().any(|v| v.invariant == "REG-ANCHOR"), "{vs:?}");
}

#[test]
fn mutation_legacy_debt_ratchet_rejects_post_cutoff_over_cap_and_stale_entries() {
    let reg = registry_subset(&["probe-adverse"]);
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
    let vs = run_synthetic(&grades, &prov, &reg, &post_cutoff, default_policy());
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
    let vs_cap = run_synthetic(&grades, &prov, &reg, &valid_debt, cap_zero);
    assert!(vs_cap.iter().any(|v| v.invariant == "DEBT-CAP"), "{vs_cap:?}");

    let clean_grades = [GradeEntry { rule: "FAKE-RULE".into(), variant: "default".into(), severity: Severity::Error, evidence: Evidence::Observed }];
    let clean_prov = [ProvenanceEntry {
        rule: "FAKE-RULE",
        variant: "default",
        basis: Basis::Measured { probes: &["probe-adverse"], isolation: Isolation::OneFactor, spec: None },
    }];
    let vs_stale = run_synthetic(&clean_grades, &clean_prov, &reg, &valid_debt, default_policy());
    assert!(vs_stale.iter().any(|v| v.invariant == "DEBT-STALE"), "{vs_stale:?}");
}

#[test]
fn mutation_bare_record_ref_without_fixture_id_is_rejected() {
    let mut reg = registry_subset(&["probe-tolerated"]);
    reg.records[0].fixture_path = None;
    reg.records[0].fixture_sha256 = None;
    reg.records[0].record_ref = Some("bare-run-ref-only".into());
    let (vs, _) = check_registry(&reg, SAMPLE_EVIDENCE_MD, None, &[], default_policy(), Path::new(env!("CARGO_MANIFEST_DIR")));
    assert!(vs.iter().any(|v| v.invariant == "REG-FIXTURE-ID"), "{vs:?}");
}

#[test]
fn mutation_copied_record_under_new_id_for_unrelated_rule_is_rejected() {
    // Astra review High 4 attack: copy `06-ct-undeclared` under a new record ID and claim the copy
    // for `REL-DUP-ID` as OneFactor. Must fail because both records identify the same underlying run.
    let grades = collect_live_grades();
    let mut registry: EvidenceRegistry = serde_json::from_str(EVIDENCE_JSON).expect("valid corpus/evidence.json");
    let mut copy = registry.records.iter().find(|r| r.id == "06-ct-undeclared").unwrap().clone();
    copy.id = "06-ct-undeclared-copy".into();
    copy.shape_key = "REL-DUP-ID::default".into();
    registry.records.push(copy);

    let mut prov: Vec<ProvenanceEntry> = PROVENANCE.to_vec();
    for entry in &mut prov {
        if entry.rule == "REL-DUP-ID" && entry.variant == "default" {
            entry.basis = Basis::Measured { probes: &["06-ct-undeclared-copy"], isolation: Isolation::OneFactor, spec: None };
        }
    }
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let vs = check_grades(&grades, &prov, &registry, EVIDENCE_MD, live_debt_tables(), root);
    assert!(vs.iter().any(|v| v.invariant == "ANTI-GAMING-PROBE-REUSE"), "{vs:?}");
}

#[test]
fn mutation_consumer_swap_without_changing_evidence_md_is_rejected() {
    // Astra review Medium 7 attack: swap `06-ct-undeclared` from WordWeb to WordMac without
    // changing EVIDENCE.md. Must fail consumer attribution binding.
    let grades = collect_live_grades();
    let mut registry: EvidenceRegistry = serde_json::from_str(EVIDENCE_JSON).expect("valid corpus/evidence.json");
    let rec = registry.records.iter_mut().find(|r| r.id == "06-ct-undeclared").unwrap();
    rec.consumer = Consumer::Mac;
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let vs = check_grades(&grades, PROVENANCE, &registry, EVIDENCE_MD, live_debt_tables(), root);
    assert!(vs.iter().any(|v| v.invariant == "REG-CONSUMER-MISMATCH"), "{vs:?}");
}

#[test]
fn mutation_unclaimed_nonexistent_shape_key_is_rejected() {
    // Astra review Medium 9 attack: point `01-not-zip` (whose rule uses Basis::Construction) at
    // `NOT-A-LIVE-RULE::missing`. Must fail live-inventory shape validation.
    let grades = collect_live_grades();
    let mut registry: EvidenceRegistry = serde_json::from_str(EVIDENCE_JSON).expect("valid corpus/evidence.json");
    let rec = registry.records.iter_mut().find(|r| r.id == "01-not-zip").unwrap();
    rec.shape_key = "NOT-A-LIVE-RULE::missing".into();
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let vs = check_grades(&grades, PROVENANCE, &registry, EVIDENCE_MD, live_debt_tables(), root);
    assert!(vs.iter().any(|v| v.invariant == "REG-UNKNOWN-SHAPE"), "{vs:?}");
}

/// Compute the exact set of `(rule, variant)` shapes whose live grade + provenance + registry
/// state requires a `LegacyDebtKind::UnqualifiedControl` waiver. No test hard-codes rule names.
fn live_control_waiver_shapes(grades: &[GradeEntry], prov: &[ProvenanceEntry], registry: &EvidenceRegistry) -> BTreeSet<(String, String)> {
    let prov_map: HashMap<(&str, &str), &ProvenanceEntry> = prov.iter().map(|p| ((p.rule, p.variant), p)).collect();
    let rec_map: HashMap<&str, &EvidenceRecord> = registry.records.iter().map(|r| (r.id.as_str(), r)).collect();
    let mut required = BTreeSet::new();
    for g in grades {
        if g.evidence != Evidence::Observed {
            continue;
        }
        let Some(p) = prov_map.get(&(g.rule.as_str(), g.variant.as_str())) else { continue };
        let Basis::Measured { probes, .. } = p.basis else { continue };
        if probes.is_empty() {
            continue;
        }
        let has_clean_judgeable =
            probes.iter().filter_map(|id| rec_map.get(id)).any(|r| r.control == Control::Clean && r.outcome != Outcome::NotJudgeable);
        let has_refused_different_adverse =
            probes.iter().filter_map(|id| rec_map.get(id)).any(|r| r.control == Control::RefusedDifferentReason && r.outcome.is_adverse());
        if !has_clean_judgeable && has_refused_different_adverse {
            required.insert((g.rule.clone(), g.variant.clone()));
        }
    }
    required
}

#[test]
fn mutation_unqualified_glossary_control_fails_without_waiver_and_clean_flag_is_rejected() {
    // (a) Claiming Control::Clean on `small-valid-glossary-main-ct` is rejected against EVIDENCE.md.
    let grades = collect_live_grades();
    let mut reg_clean: EvidenceRegistry = serde_json::from_str(EVIDENCE_JSON).expect("valid corpus/evidence.json");
    let rec = reg_clean.records.iter_mut().find(|r| r.id == "small-valid-glossary-main-ct").unwrap();
    rec.control = Control::Clean;
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let vs_clean = check_grades(&grades, PROVENANCE, &reg_clean, EVIDENCE_MD, live_debt_tables(), root);
    assert!(vs_clean.iter().any(|v| v.invariant == "REG-CONTROL-MISMATCH"), "{vs_clean:?}");

    // (b) Control-waiver requirements are computed from live grade + provenance + registry state.
    // Removing UnqualifiedControl waivers fails I1b-NOT-JUDGEABLE for every live shape that needs one.
    let registry: EvidenceRegistry = serde_json::from_str(EVIDENCE_JSON).expect("valid corpus/evidence.json");
    let required = live_control_waiver_shapes(&grades, PROVENANCE, &registry);
    let debt_without_control: Vec<LegacyDebtEntry> = LEGACY_DEBT.iter().copied().filter(|d| d.kind != LegacyDebtKind::UnqualifiedControl).collect();
    let vs_unwaived = check_grades(
        &grades,
        PROVENANCE,
        &registry,
        EVIDENCE_MD,
        DebtTables { legacy_debt: &debt_without_control, fixture_backfill: LEGACY_FIXTURE_HASH_BACKFILL, policy: LIVE_POLICY },
        root,
    );
    for (rule, variant) in &required {
        assert!(
            vs_unwaived.iter().any(|v| v.rule == *rule && v.variant == *variant && v.invariant == "I1b-NOT-JUDGEABLE"),
            "missing I1b-NOT-JUDGEABLE for ({rule}, {variant}) in {vs_unwaived:?}"
        );
    }
    let unexpected: Vec<&Violation> =
        vs_unwaived.iter().filter(|v| v.invariant == "I1b-NOT-JUDGEABLE" && !required.contains(&(v.rule.clone(), v.variant.clone()))).collect();
    assert!(unexpected.is_empty(), "unexpected I1b-NOT-JUDGEABLE violations: {unexpected:?}");
}

#[test]
fn mutation_repaying_rel_ref_missing_debt_passes_live_policy() {
    // Astra review Medium 6: downgrading REL-REF-MISSING to Warning and deleting its LEGACY_DEBT
    // entry must pass the full live check (upper-bound caps allow repayment).
    let mut grades = collect_live_grades();
    for g in &mut grades {
        if g.rule == "REL-REF-MISSING" && g.variant == "default" {
            g.severity = Severity::Warning;
        }
    }
    let repaid_debt: Vec<LegacyDebtEntry> =
        LEGACY_DEBT.iter().copied().filter(|d| !(d.rule == "REL-REF-MISSING" && d.variant == "default")).collect();
    let registry: EvidenceRegistry = serde_json::from_str(EVIDENCE_JSON).expect("valid corpus/evidence.json");
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let vs = check_grades(
        &grades,
        PROVENANCE,
        &registry,
        EVIDENCE_MD,
        DebtTables { legacy_debt: &repaid_debt, fixture_backfill: LEGACY_FIXTURE_HASH_BACKFILL, policy: LIVE_POLICY },
        root,
    );
    assert!(vs.is_empty(), "repaying REL-REF-MISSING debt should pass, got:\n{}", format_violations(&vs));
}

#[test]
fn mutation_typed_outcomes_preserve_semantic_loss_and_recovery_prompt() {
    // Medium 8: 25-move-unpaired must be SilentSemanticLoss (not Tolerated) and historical
    // dtd-attlist must be RecoveryPrompt (not RefusedOpen).
    let grades = collect_live_grades();
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));

    let mut reg_move: EvidenceRegistry = serde_json::from_str(EVIDENCE_JSON).expect("valid corpus/evidence.json");
    let move_rec = reg_move.records.iter_mut().find(|r| r.id == "25-move-unpaired").unwrap();
    assert_eq!(move_rec.outcome, Outcome::SilentSemanticLoss);
    move_rec.outcome = Outcome::Tolerated;
    let vs_move = check_grades(&grades, PROVENANCE, &reg_move, EVIDENCE_MD, live_debt_tables(), root);
    assert!(vs_move.iter().any(|v| v.invariant == "REG-OUTCOME-MISMATCH"), "{vs_move:?}");

    let mut reg_dtd: EvidenceRegistry = serde_json::from_str(EVIDENCE_JSON).expect("valid corpus/evidence.json");
    let dtd_rec = reg_dtd.records.iter_mut().find(|r| r.id == "doctype-historical-dtd-attlist-excluded").unwrap();
    assert_eq!(dtd_rec.outcome, Outcome::RecoveryPrompt);
    dtd_rec.outcome = Outcome::RefusedOpen;
    let vs_dtd = check_grades(&grades, PROVENANCE, &reg_dtd, EVIDENCE_MD, live_debt_tables(), root);
    assert!(vs_dtd.iter().any(|v| v.invariant == "REG-OUTCOME-MISMATCH"), "{vs_dtd:?}");
}

#[test]
fn mutation_impossible_calendar_dates_are_rejected_while_cutoff_holds() {
    // Low 10: impossible calendar dates fail is_valid_iso_date, valid leap days pass, and
    // post-cutoff valid dates are still caught by DEBT-CUTOFF.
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
    let (vs, _) = check_registry(&reg, SAMPLE_EVIDENCE_MD, None, &[], default_policy(), Path::new(env!("CARGO_MANIFEST_DIR")));
    assert!(vs.iter().any(|v| v.invariant == "REG-DATE"), "{vs:?}");
}

#[test]
fn mutation_zero_digest_and_unavailable_bytes_for_error_are_rejected() {
    // Finding 2 (High 4): (a) 64-zero digest on `probe-media-drawn-jpeg` is rejected as both a
    // placeholder digest and a mismatch against the SHA-256 recorded in EVIDENCE.md;
    // (b) a non-placeholder wrong digest is also rejected against EVIDENCE.md;
    // (c) a FixtureBytes::Unavailable record cannot serve as sole support for Error/Observed.
    let grades = collect_live_grades();
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));

    let mut reg_zero: EvidenceRegistry = serde_json::from_str(EVIDENCE_JSON).expect("valid corpus/evidence.json");
    let rec = reg_zero.records.iter_mut().find(|r| r.id == "probe-media-drawn-jpeg").unwrap();
    rec.fixture_sha256 = Some("0".repeat(64));
    let vs_zero = check_grades(&grades, PROVENANCE, &reg_zero, EVIDENCE_MD, live_debt_tables(), root);
    assert!(vs_zero.iter().any(|v| v.invariant == "REG-SHA256-PLACEHOLDER"), "{vs_zero:?}");
    assert!(vs_zero.iter().any(|v| v.invariant == "REG-SHA256-MISMATCH"), "{vs_zero:?}");

    let mut reg_wrong: EvidenceRegistry = serde_json::from_str(EVIDENCE_JSON).expect("valid corpus/evidence.json");
    let rec = reg_wrong.records.iter_mut().find(|r| r.id == "probe-media-drawn-jpeg").unwrap();
    rec.fixture_sha256 = Some("a1b2c3d4e5f60718293a4b5c6d7e8f90a1b2c3d4e5f60718293a4b5c6d7e8f90".into());
    let vs_wrong = check_grades(&grades, PROVENANCE, &reg_wrong, EVIDENCE_MD, live_debt_tables(), root);
    assert!(vs_wrong.iter().any(|v| v.invariant == "REG-SHA256-MISMATCH"), "{vs_wrong:?}");

    let mut unavail_reg = registry_subset(&["probe-adverse"]);
    unavail_reg.records[0].fixture_bytes = FixtureBytes::Unavailable;
    unavail_reg.records[0].fixture_path = None;
    unavail_reg.records[0].fixture_sha256 = None;
    let fake_grades = [GradeEntry { rule: "FAKE-RULE".into(), variant: "default".into(), severity: Severity::Error, evidence: Evidence::Observed }];
    let fake_prov = [ProvenanceEntry {
        rule: "FAKE-RULE",
        variant: "default",
        basis: Basis::Measured { probes: &["probe-adverse"], isolation: Isolation::OneFactor, spec: None },
    }];
    let vs_unavail = run_synthetic(&fake_grades, &fake_prov, &unavail_reg, &[], default_policy());
    assert!(vs_unavail.iter().any(|v| v.invariant == "I1-UNVERIFIED-BYTES"), "{vs_unavail:?}");
}

#[test]
fn mutation_spec_tolerated_probe_copy_and_anchor_respelling_are_rejected() {
    // Finding 3 (High 5 + new High):
    // (a) Copying `17-bookmark-dup` under a new ID as a tolerated probe on `STYLE-COUNT`
    //     (Basis::Spec) must fail unified uniqueness across all claim kinds.
    let grades = collect_live_grades();
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));

    let mut reg_spec: EvidenceRegistry = serde_json::from_str(EVIDENCE_JSON).expect("valid corpus/evidence.json");
    let mut copy = reg_spec.records.iter().find(|r| r.id == "17-bookmark-dup").unwrap().clone();
    copy.id = "17-bookmark-dup-style-copy".into();
    copy.shape_key = "STYLE-COUNT::default".into();
    reg_spec.records.push(copy);

    let mut prov_spec: Vec<ProvenanceEntry> = PROVENANCE.to_vec();
    for entry in &mut prov_spec {
        if entry.rule == "STYLE-COUNT" && entry.variant == "default" {
            entry.basis = Basis::Spec { citation: "MS-OI29500 §17.7.4.17(c)", tolerated_probes: &["17-bookmark-dup-style-copy"] };
        }
    }
    let vs_spec = check_grades(&grades, &prov_spec, &reg_spec, EVIDENCE_MD, live_debt_tables(), root);
    assert!(vs_spec.iter().any(|v| v.invariant == "ANTI-GAMING-PROBE-REUSE"), "{vs_spec:?}");

    // (b) Respell `doctype-b1-footer-external-system`'s anchor to a longer substring of the
    //     `header/SYSTEM` row (line 241, Windows cell) so two OneFactor DOCTYPE claims resolve
    //     to the same EVIDENCE.md row under different anchor strings. Must fail uniqueness.
    let mut reg_respell: EvidenceRegistry = serde_json::from_str(EVIDENCE_JSON).expect("valid corpus/evidence.json");
    let footer_rec = reg_respell.records.iter_mut().find(|r| r.id == "doctype-b1-footer-external-system").unwrap();
    footer_rec.evidence_md_anchor = "| Header | External SYSTEM | Desktop open refused (`0x800A1401`) |".into();
    let vs_respell = check_grades(&grades, PROVENANCE, &reg_respell, EVIDENCE_MD, live_debt_tables(), root);
    assert!(vs_respell.iter().any(|v| v.invariant == "ANTI-GAMING-PROBE-REUSE"), "{vs_respell:?}");
}

#[test]
fn mutation_ct_dup_main_repayment_passes_live_policy_and_updates_control_expectations() {
    // Finding 4 (Medium 7): Repaying `CT-DUP-MAIN` to Warning/Inferred with Basis::Inferred and
    // deleting its UnqualifiedControl waiver must pass the full live checker AND dynamically drop
    // `CT-DUP-MAIN` from live-derived control-waiver expectations while keeping `CT-MISMATCH::glossary`.
    let mut grades = collect_live_grades();
    for g in &mut grades {
        if g.rule == "CT-DUP-MAIN" && g.variant == "default" {
            g.severity = Severity::Warning;
            g.evidence = Evidence::Inferred;
        }
    }
    let mut prov: Vec<ProvenanceEntry> = PROVENANCE.to_vec();
    for p in &mut prov {
        if p.rule == "CT-DUP-MAIN" && p.variant == "default" {
            p.basis = Basis::Inferred { rationale: "repaid pending clean one-factor control probe", field_report: None };
        }
    }
    let repaid_debt: Vec<LegacyDebtEntry> = LEGACY_DEBT.iter().copied().filter(|d| !(d.rule == "CT-DUP-MAIN" && d.variant == "default")).collect();
    let registry: EvidenceRegistry = serde_json::from_str(EVIDENCE_JSON).expect("valid corpus/evidence.json");
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));

    let vs = check_grades(
        &grades,
        &prov,
        &registry,
        EVIDENCE_MD,
        DebtTables { legacy_debt: &repaid_debt, fixture_backfill: LEGACY_FIXTURE_HASH_BACKFILL, policy: LIVE_POLICY },
        root,
    );
    assert!(vs.is_empty(), "repaying CT-DUP-MAIN should pass live policy, got:\n{}", format_violations(&vs));

    let required = live_control_waiver_shapes(&grades, &prov, &registry);
    assert!(!required.contains(&("CT-DUP-MAIN".to_string(), "default".to_string())));
    assert!(required.contains(&("CT-MISMATCH".to_string(), "glossary".to_string())));

    let debt_without_control: Vec<LegacyDebtEntry> = repaid_debt.iter().copied().filter(|d| d.kind != LegacyDebtKind::UnqualifiedControl).collect();
    let vs_unwaived = check_grades(
        &grades,
        &prov,
        &registry,
        EVIDENCE_MD,
        DebtTables { legacy_debt: &debt_without_control, fixture_backfill: LEGACY_FIXTURE_HASH_BACKFILL, policy: LIVE_POLICY },
        root,
    );
    assert!(!vs_unwaived.iter().any(|v| v.rule == "CT-DUP-MAIN" && v.invariant == "I1b-NOT-JUDGEABLE"), "{vs_unwaived:?}");
    assert!(vs_unwaived.iter().any(|v| v.rule == "CT-MISMATCH" && v.variant == "glossary" && v.invariant == "I1b-NOT-JUDGEABLE"), "{vs_unwaived:?}");
}

#[test]
fn mutation_consumer_swaps_with_different_cell_outcomes_are_rejected() {
    // Finding 5 (Medium 8): Both Astra consumer swaps must fail exact cell-outcome binding:
    // (a) batch 3 `chart-relationships/PUBLIC` Web→Windows (Windows cell records tolerance, claim RefusedEdit);
    // (b) batch 1 `chart/SYSTEM` Windows→Web (Web cell records corruption banner, claim RefusedOpen).
    let grades = collect_live_grades();
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));

    let mut reg_b3: EvidenceRegistry = serde_json::from_str(EVIDENCE_JSON).expect("valid corpus/evidence.json");
    let b3 = reg_b3.records.iter_mut().find(|r| r.id == "doctype-b3-chart-rels-external-public").unwrap();
    assert_eq!((b3.consumer, b3.outcome), (Consumer::Web, Outcome::RefusedEdit));
    b3.consumer = Consumer::Windows;
    let vs_b3 = check_grades(&grades, PROVENANCE, &reg_b3, EVIDENCE_MD, live_debt_tables(), root);
    assert!(vs_b3.iter().any(|v| v.invariant == "REG-OUTCOME-MISMATCH"), "{vs_b3:?}");

    let mut reg_b1: EvidenceRegistry = serde_json::from_str(EVIDENCE_JSON).expect("valid corpus/evidence.json");
    let b1 = reg_b1.records.iter_mut().find(|r| r.id == "doctype-b1-chart-external-system").unwrap();
    assert_eq!((b1.consumer, b1.outcome), (Consumer::Windows, Outcome::RefusedOpen));
    b1.consumer = Consumer::Web;
    let vs_b1 = check_grades(&grades, PROVENANCE, &reg_b1, EVIDENCE_MD, live_debt_tables(), root);
    assert!(vs_b1.iter().any(|v| v.invariant == "REG-OUTCOME-MISMATCH"), "{vs_b1:?}");
}

#[test]
fn mutation_clean_calibration_observation_cannot_qualify_error() {
    // Finding 7 (High): Flipping `17-bookmark-dup` from Tolerated to RefusedOpen and promoting
    // `ID-BOOKMARK-DUP` to Error must fail against the recorded `opens clean` calibration cell.
    let mut grades = collect_live_grades();
    for g in &mut grades {
        if g.rule == "ID-BOOKMARK-DUP" && g.variant == "default" {
            g.severity = Severity::Error;
        }
    }
    let mut registry: EvidenceRegistry = serde_json::from_str(EVIDENCE_JSON).expect("valid corpus/evidence.json");
    let rec = registry.records.iter_mut().find(|r| r.id == "17-bookmark-dup").unwrap();
    assert_eq!(rec.outcome, Outcome::Tolerated);
    rec.outcome = Outcome::RefusedOpen;
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let vs = check_grades(&grades, PROVENANCE, &registry, EVIDENCE_MD, live_debt_tables(), root);
    assert!(vs.iter().any(|v| v.invariant == "REG-OUTCOME-MISMATCH" && v.variant == "17-bookmark-dup"), "{vs:?}");
}

#[test]
fn mutation_deleted_or_unresolved_record_ref_on_external_record_is_rejected() {
    // Finding 8 (Medium): Deleting `record_ref` from a hashless listed batch-1 record (or pointing
    // it at an unresolved run ref) must fail REG-RECORD-REF; no backfill exception waives it.
    let grades = collect_live_grades();
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));

    let mut reg_none: EvidenceRegistry = serde_json::from_str(EVIDENCE_JSON).expect("valid corpus/evidence.json");
    let rec = reg_none.records.iter_mut().find(|r| r.id == "doctype-b1-header-external-system").unwrap();
    rec.record_ref = None;
    let vs_none = check_grades(&grades, PROVENANCE, &reg_none, EVIDENCE_MD, live_debt_tables(), root);
    assert!(vs_none.iter().any(|v| v.invariant == "REG-RECORD-REF" && v.variant == "doctype-b1-header-external-system"), "{vs_none:?}");

    let mut reg_bad: EvidenceRegistry = serde_json::from_str(EVIDENCE_JSON).expect("valid corpus/evidence.json");
    let rec = reg_bad.records.iter_mut().find(|r| r.id == "doctype-b1-header-external-system").unwrap();
    rec.record_ref = Some("#7735 comment 9999999999".into());
    let vs_bad = check_grades(&grades, PROVENANCE, &reg_bad, EVIDENCE_MD, live_debt_tables(), root);
    assert!(vs_bad.iter().any(|v| v.invariant == "REG-RECORD-REF" && v.variant == "doctype-b1-header-external-system"), "{vs_bad:?}");
}

#[test]
fn mutation_signed_or_whitespace_dates_are_rejected() {
    // Finding 9 (Low): Both Astra signed dates (`2026-+2-01` and `2026-02-+1`) plus whitespace
    // and non-digit characters must fail strict YYYY-MM-DD digit validation.
    for bad in ["2026-+2-01", "2026-02-+1", "+026-02-01", "2026- 2-01", "2026-02- 1", "2026--2-01"] {
        assert!(!is_valid_iso_date(bad), "date {bad:?} must be rejected");
    }
    let reg = registry_subset(&["probe-adverse"]);
    let grades = [GradeEntry { rule: "FAKE-RULE".into(), variant: "default".into(), severity: Severity::Error, evidence: Evidence::MsDocumented }];
    let prov = [ProvenanceEntry { rule: "FAKE-RULE", variant: "default", basis: Basis::Spec { citation: "ECMA-376 §1.1", tolerated_probes: &[] } }];
    for bad_date in ["2026-+2-01", "2026-02-+1"] {
        let debt = [LegacyDebtEntry {
            rule: "FAKE-RULE",
            variant: "default",
            tracking_issue: "#8079",
            added: bad_date,
            kind: LegacyDebtKind::ErrorOnSpec,
            reason: "signed date test",
        }];
        let vs = run_synthetic(&grades, &prov, &reg, &debt, default_policy());
        assert!(vs.iter().any(|v| v.invariant == "DEBT-DATE"), "{bad_date}: {vs:?}");
    }
}

#[test]
fn monotonicity_error_cap_is_18_and_unqualified_control_is_strictly_scoped() {
    // Monotonicity (a): Error cap returned to audit §4A's 18; adding a 19th Error debt entry fails
    // DEBT-CAP even though the 2 glossary UnqualifiedControl waivers sit outside error_cap; and
    // UnqualifiedControl is rejected on any rule outside the 2 named glossary shapes (DEBT-SCOPE).
    assert_eq!(LEGACY_DEBT_ERROR_CAP, 18);
    assert_eq!(LEGACY_DEBT_COMPANION_CAP, 24);
    assert_eq!(LEGACY_FIXTURE_HASH_BACKFILL_CAP, 119);
    assert_eq!(LEGACY_FIXTURE_HASH_BACKFILL.len(), 119);

    let mut grades = collect_live_grades();
    grades.push(GradeEntry { rule: "EXTRA-ERROR".into(), variant: "default".into(), severity: Severity::Error, evidence: Evidence::MsDocumented });
    let mut prov = PROVENANCE.to_vec();
    prov.push(ProvenanceEntry { rule: "EXTRA-ERROR", variant: "default", basis: Basis::Spec { citation: "ECMA-376 §1.1", tolerated_probes: &[] } });
    let mut debt = LEGACY_DEBT.to_vec();
    debt.push(LegacyDebtEntry {
        rule: "EXTRA-ERROR",
        variant: "default",
        tracking_issue: "#8079",
        added: "2026-11-30",
        kind: LegacyDebtKind::ErrorOnSpec,
        reason: "attempt 19th Error debt entry",
    });
    let registry: EvidenceRegistry = serde_json::from_str(EVIDENCE_JSON).expect("valid corpus/evidence.json");
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let vs_cap = check_grades(
        &grades,
        &prov,
        &registry,
        EVIDENCE_MD,
        DebtTables { legacy_debt: &debt, fixture_backfill: LEGACY_FIXTURE_HASH_BACKFILL, policy: LIVE_POLICY },
        root,
    );
    assert!(vs_cap.iter().any(|v| v.invariant == "DEBT-CAP" && v.variant == "error_cap"), "{vs_cap:?}");

    let fake_grades = [GradeEntry { rule: "FAKE-RULE".into(), variant: "default".into(), severity: Severity::Error, evidence: Evidence::Observed }];
    let fake_prov = [ProvenanceEntry {
        rule: "FAKE-RULE",
        variant: "default",
        basis: Basis::Measured { probes: &["probe-adverse"], isolation: Isolation::OneFactor, spec: None },
    }];
    let fake_debt = [LegacyDebtEntry {
        rule: "FAKE-RULE",
        variant: "default",
        tracking_issue: "#8079",
        added: "2026-11-30",
        kind: LegacyDebtKind::UnqualifiedControl,
        reason: "attempt unauthorized control waiver",
    }];
    let vs_scope = run_synthetic(&fake_grades, &fake_prov, &registry_subset(&["probe-adverse"]), &fake_debt, default_policy());
    assert!(vs_scope.iter().any(|v| v.invariant == "DEBT-SCOPE"), "{vs_scope:?}");
}

// ---------------------------------------------------------------------------
// Live-tree PROVENANCE bijection (208 entries) and ratcheted LEGACY_DEBT table
// ---------------------------------------------------------------------------

/// Hard ratchet ceiling on general Error/Corrupt LEGACY_DEBT entries (exact 18 from
/// log/8079-audit.md §4A; glossary `UnqualifiedControl` waivers are accounted outside this cap and
/// strictly closed to `ALLOWED_UNQUALIFIED_CONTROL_SHAPES`).
pub(crate) const LEGACY_DEBT_ERROR_CAP: usize = 18;
/// Hard ratchet ceiling on non-Error companion LEGACY_DEBT entries
/// (2 missing-record Warning/Observed rules W1–W2 + 22 DOCTYPE Warning/ByConstruction cells W6).
pub(crate) const LEGACY_DEBT_COMPANION_CAP: usize = 24;
/// No LEGACY_DEBT or fixture-backfill entry may carry an `added` date past this PR1 cutoff.
pub(crate) const LEGACY_DEBT_CUTOFF: &str = "2026-11-30";
/// Visible constant asserting the exact number of Warning-only `Basis::Interim` entries
/// (7 unmeasured DOCTYPE matrix cells + 1 open-set `XML-DOCTYPE::unmeasured` fallback).
pub(crate) const INTERIM_COUNT: usize = 8;

/// Hard ratchet ceiling on pre-cutoff `FixtureBytes::Unavailable` records serving as sole support
/// for measured-adverse `Error/Observed` DOCTYPE cells (shrunk from 136 → 119: all 14 tolerated
/// DOCTYPE cells, 2 excluded/NJ DOCTYPE records, and the unqualified-control glossary record were
/// removed; every retained entry still has its `record_ref`, resolved `EVIDENCE.md` cell,
/// consumer, and adverse outcome verified by the checker).
pub(crate) const LEGACY_FIXTURE_HASH_BACKFILL_CAP: usize = 119;
const LEGACY_FIXTURE_HASH_BACKFILL: &[FixtureBackfillEntry] = &[
    FixtureBackfillEntry { record_id: "doctype-iso-main-document-internal-entity", tracking_issue: "#7735", added: "2026-11-30" },
    FixtureBackfillEntry { record_id: "doctype-iso-header-internal-entity", tracking_issue: "#7735", added: "2026-11-30" },
    FixtureBackfillEntry { record_id: "doctype-iso-footer-internal-entity", tracking_issue: "#7735", added: "2026-11-30" },
    FixtureBackfillEntry { record_id: "doctype-iso-footnotes-internal-entity", tracking_issue: "#7735", added: "2026-11-30" },
    FixtureBackfillEntry { record_id: "doctype-iso-endnotes-internal-entity", tracking_issue: "#7735", added: "2026-11-30" },
    FixtureBackfillEntry { record_id: "doctype-iso-comments-internal-entity", tracking_issue: "#7735", added: "2026-11-30" },
    FixtureBackfillEntry { record_id: "doctype-iso-glossary-internal-entity", tracking_issue: "#7735", added: "2026-11-30" },
    FixtureBackfillEntry { record_id: "doctype-iso-settings-internal-entity", tracking_issue: "#7735", added: "2026-11-30" },
    FixtureBackfillEntry { record_id: "doctype-iso-styles-internal-entity", tracking_issue: "#7735", added: "2026-11-30" },
    FixtureBackfillEntry { record_id: "doctype-iso-numbering-internal-entity", tracking_issue: "#7735", added: "2026-11-30" },
    FixtureBackfillEntry { record_id: "doctype-iso-font-table-internal-entity", tracking_issue: "#7735", added: "2026-11-30" },
    FixtureBackfillEntry { record_id: "doctype-iso-theme-internal-entity", tracking_issue: "#7735", added: "2026-11-30" },
    FixtureBackfillEntry { record_id: "doctype-iso-chart-internal-entity", tracking_issue: "#7735", added: "2026-11-30" },
    FixtureBackfillEntry { record_id: "doctype-iso-custom-xml-item-internal-entity", tracking_issue: "#7735", added: "2026-11-30" },
    FixtureBackfillEntry { record_id: "doctype-iso-core-properties-internal-entity", tracking_issue: "#7735", added: "2026-11-30" },
    FixtureBackfillEntry { record_id: "doctype-expa-main-document-external-system", tracking_issue: "#7735", added: "2026-11-30" },
    FixtureBackfillEntry { record_id: "doctype-iso-main-document-rels-internal-entity", tracking_issue: "#7735", added: "2026-11-30" },
    FixtureBackfillEntry { record_id: "doctype-iso-package-rels-internal-entity", tracking_issue: "#7735", added: "2026-11-30" },
    FixtureBackfillEntry { record_id: "doctype-iso-package-rels-internal-attlist", tracking_issue: "#7735", added: "2026-11-30" },
    FixtureBackfillEntry { record_id: "doctype-iso-chart-rels-internal-entity", tracking_issue: "#7735", added: "2026-11-30" },
    FixtureBackfillEntry { record_id: "doctype-iso-chart-rels-internal-attlist", tracking_issue: "#7735", added: "2026-11-30" },
    FixtureBackfillEntry { record_id: "doctype-iso-custom-xml-item-rels-internal-entity", tracking_issue: "#7735", added: "2026-11-30" },
    FixtureBackfillEntry { record_id: "doctype-iso-custom-xml-item-rels-internal-attlist", tracking_issue: "#7735", added: "2026-11-30" },
    FixtureBackfillEntry { record_id: "doctype-closure-styles-with-effects-internal-entity", tracking_issue: "#7735", added: "2026-11-30" },
    FixtureBackfillEntry { record_id: "doctype-closure-diagram-data-internal-entity", tracking_issue: "#7735", added: "2026-11-30" },
    FixtureBackfillEntry { record_id: "doctype-closure-comments-extended-internal-entity", tracking_issue: "#7735", added: "2026-11-30" },
    FixtureBackfillEntry { record_id: "doctype-closure-comments-ids-internal-entity", tracking_issue: "#7735", added: "2026-11-30" },
    FixtureBackfillEntry { record_id: "doctype-closure-people-internal-entity", tracking_issue: "#7735", added: "2026-11-30" },
    FixtureBackfillEntry { record_id: "doctype-closure-label-info-internal-entity", tracking_issue: "#7735", added: "2026-11-30" },
    FixtureBackfillEntry { record_id: "doctype-closure-web-extension-internal-entity", tracking_issue: "#7735", added: "2026-11-30" },
    FixtureBackfillEntry { record_id: "doctype-closure-header-rels-internal-entity", tracking_issue: "#7735", added: "2026-11-30" },
    FixtureBackfillEntry { record_id: "doctype-closure-footer-rels-internal-entity", tracking_issue: "#7735", added: "2026-11-30" },
    FixtureBackfillEntry { record_id: "doctype-closure-endnotes-rels-internal-entity", tracking_issue: "#7735", added: "2026-11-30" },
    FixtureBackfillEntry { record_id: "doctype-closure-comments-rels-internal-entity", tracking_issue: "#7735", added: "2026-11-30" },
    FixtureBackfillEntry { record_id: "doctype-forms-main-document-internal-attlist", tracking_issue: "#7735", added: "2026-11-30" },
    FixtureBackfillEntry { record_id: "doctype-forms-styles-internal-attlist", tracking_issue: "#7735", added: "2026-11-30" },
    FixtureBackfillEntry { record_id: "doctype-forms-styles-external-system", tracking_issue: "#7735", added: "2026-11-30" },
    FixtureBackfillEntry { record_id: "doctype-forms-settings-internal-attlist", tracking_issue: "#7735", added: "2026-11-30" },
    FixtureBackfillEntry { record_id: "doctype-forms-settings-external-system", tracking_issue: "#7735", added: "2026-11-30" },
    FixtureBackfillEntry { record_id: "doctype-forms-styles-with-effects-internal-attlist", tracking_issue: "#7735", added: "2026-11-30" },
    FixtureBackfillEntry { record_id: "doctype-forms-styles-with-effects-external-system", tracking_issue: "#7735", added: "2026-11-30" },
    FixtureBackfillEntry { record_id: "doctype-forms-font-table-internal-attlist", tracking_issue: "#7735", added: "2026-11-30" },
    FixtureBackfillEntry { record_id: "doctype-forms-font-table-external-system", tracking_issue: "#7735", added: "2026-11-30" },
    FixtureBackfillEntry { record_id: "doctype-forms-theme-internal-attlist", tracking_issue: "#7735", added: "2026-11-30" },
    FixtureBackfillEntry { record_id: "doctype-forms-theme-external-system", tracking_issue: "#7735", added: "2026-11-30" },
    FixtureBackfillEntry { record_id: "doctype-forms-numbering-internal-attlist", tracking_issue: "#7735", added: "2026-11-30" },
    FixtureBackfillEntry { record_id: "doctype-forms-numbering-external-system", tracking_issue: "#7735", added: "2026-11-30" },
    FixtureBackfillEntry { record_id: "doctype-b1-header-internal-attlist", tracking_issue: "#7735", added: "2026-11-30" },
    FixtureBackfillEntry { record_id: "doctype-b1-header-external-system", tracking_issue: "#7735", added: "2026-11-30" },
    FixtureBackfillEntry { record_id: "doctype-b1-footer-internal-attlist", tracking_issue: "#7735", added: "2026-11-30" },
    FixtureBackfillEntry { record_id: "doctype-b1-footer-external-system", tracking_issue: "#7735", added: "2026-11-30" },
    FixtureBackfillEntry { record_id: "doctype-b1-footnotes-internal-attlist", tracking_issue: "#7735", added: "2026-11-30" },
    FixtureBackfillEntry { record_id: "doctype-b1-footnotes-external-system", tracking_issue: "#7735", added: "2026-11-30" },
    FixtureBackfillEntry { record_id: "doctype-b1-endnotes-internal-attlist", tracking_issue: "#7735", added: "2026-11-30" },
    FixtureBackfillEntry { record_id: "doctype-b1-endnotes-external-system", tracking_issue: "#7735", added: "2026-11-30" },
    FixtureBackfillEntry { record_id: "doctype-b1-comments-internal-attlist", tracking_issue: "#7735", added: "2026-11-30" },
    FixtureBackfillEntry { record_id: "doctype-b1-comments-external-system", tracking_issue: "#7735", added: "2026-11-30" },
    FixtureBackfillEntry { record_id: "doctype-b1-glossary-internal-attlist", tracking_issue: "#7735", added: "2026-11-30" },
    FixtureBackfillEntry { record_id: "doctype-b1-glossary-external-system", tracking_issue: "#7735", added: "2026-11-30" },
    FixtureBackfillEntry { record_id: "doctype-b1-chart-internal-attlist", tracking_issue: "#7735", added: "2026-11-30" },
    FixtureBackfillEntry { record_id: "doctype-b1-chart-external-system", tracking_issue: "#7735", added: "2026-11-30" },
    FixtureBackfillEntry { record_id: "doctype-b1-custom-xml-item-internal-attlist", tracking_issue: "#7735", added: "2026-11-30" },
    FixtureBackfillEntry { record_id: "doctype-b1-custom-xml-item-external-system", tracking_issue: "#7735", added: "2026-11-30" },
    FixtureBackfillEntry { record_id: "doctype-b1-core-properties-internal-attlist", tracking_issue: "#7735", added: "2026-11-30" },
    FixtureBackfillEntry { record_id: "doctype-b1-core-properties-external-system", tracking_issue: "#7735", added: "2026-11-30" },
    FixtureBackfillEntry { record_id: "doctype-b2a-comments-extended-internal-attlist", tracking_issue: "#7735", added: "2026-11-30" },
    FixtureBackfillEntry { record_id: "doctype-b2a-comments-extended-external-system", tracking_issue: "#7735", added: "2026-11-30" },
    FixtureBackfillEntry { record_id: "doctype-b2a-comments-ids-internal-attlist", tracking_issue: "#7735", added: "2026-11-30" },
    FixtureBackfillEntry { record_id: "doctype-b2a-comments-ids-external-system", tracking_issue: "#7735", added: "2026-11-30" },
    FixtureBackfillEntry { record_id: "doctype-b2a-people-internal-attlist", tracking_issue: "#7735", added: "2026-11-30" },
    FixtureBackfillEntry { record_id: "doctype-b2a-people-external-system", tracking_issue: "#7735", added: "2026-11-30" },
    FixtureBackfillEntry { record_id: "doctype-b2a-label-info-internal-attlist", tracking_issue: "#7735", added: "2026-11-30" },
    FixtureBackfillEntry { record_id: "doctype-b2a-label-info-external-system", tracking_issue: "#7735", added: "2026-11-30" },
    FixtureBackfillEntry { record_id: "doctype-b2a-web-extension-internal-attlist", tracking_issue: "#7735", added: "2026-11-30" },
    FixtureBackfillEntry { record_id: "doctype-b2a-web-extension-external-system", tracking_issue: "#7735", added: "2026-11-30" },
    FixtureBackfillEntry { record_id: "doctype-b2a-header-rels-internal-attlist", tracking_issue: "#7735", added: "2026-11-30" },
    FixtureBackfillEntry { record_id: "doctype-b2a-header-rels-external-system", tracking_issue: "#7735", added: "2026-11-30" },
    FixtureBackfillEntry { record_id: "doctype-b2a-footer-rels-internal-attlist", tracking_issue: "#7735", added: "2026-11-30" },
    FixtureBackfillEntry { record_id: "doctype-b2a-footer-rels-external-system", tracking_issue: "#7735", added: "2026-11-30" },
    FixtureBackfillEntry { record_id: "doctype-b2a-endnotes-rels-internal-attlist", tracking_issue: "#7735", added: "2026-11-30" },
    FixtureBackfillEntry { record_id: "doctype-b2a-endnotes-rels-external-system", tracking_issue: "#7735", added: "2026-11-30" },
    FixtureBackfillEntry { record_id: "doctype-b2a-comments-rels-internal-attlist", tracking_issue: "#7735", added: "2026-11-30" },
    FixtureBackfillEntry { record_id: "doctype-b2a-comments-rels-external-system", tracking_issue: "#7735", added: "2026-11-30" },
    FixtureBackfillEntry { record_id: "doctype-b2a-package-rels-external-system", tracking_issue: "#7735", added: "2026-11-30" },
    FixtureBackfillEntry { record_id: "doctype-b2a-main-document-rels-external-system", tracking_issue: "#7735", added: "2026-11-30" },
    FixtureBackfillEntry { record_id: "doctype-b2a-custom-xml-item-rels-external-system", tracking_issue: "#7735", added: "2026-11-30" },
    FixtureBackfillEntry { record_id: "doctype-b2a-chart-rels-external-system", tracking_issue: "#7735", added: "2026-11-30" },
    FixtureBackfillEntry { record_id: "doctype-b2a-footnotes-rels-external-system", tracking_issue: "#7735", added: "2026-11-30" },
    FixtureBackfillEntry { record_id: "doctype-b2b-diagram-data-internal-attlist", tracking_issue: "#7735", added: "2026-11-30" },
    FixtureBackfillEntry { record_id: "doctype-b2b-diagram-data-external-system", tracking_issue: "#7735", added: "2026-11-30" },
    FixtureBackfillEntry { record_id: "doctype-b3-header-external-public", tracking_issue: "#7735", added: "2026-11-30" },
    FixtureBackfillEntry { record_id: "doctype-b3-footer-external-public", tracking_issue: "#7735", added: "2026-11-30" },
    FixtureBackfillEntry { record_id: "doctype-b3-footnotes-external-public", tracking_issue: "#7735", added: "2026-11-30" },
    FixtureBackfillEntry { record_id: "doctype-b3-endnotes-external-public", tracking_issue: "#7735", added: "2026-11-30" },
    FixtureBackfillEntry { record_id: "doctype-b3-comments-external-public", tracking_issue: "#7735", added: "2026-11-30" },
    FixtureBackfillEntry { record_id: "doctype-b3-glossary-external-public", tracking_issue: "#7735", added: "2026-11-30" },
    FixtureBackfillEntry { record_id: "doctype-b3-chart-external-public", tracking_issue: "#7735", added: "2026-11-30" },
    FixtureBackfillEntry { record_id: "doctype-b3-custom-xml-item-external-public", tracking_issue: "#7735", added: "2026-11-30" },
    FixtureBackfillEntry { record_id: "doctype-b3-core-properties-external-public", tracking_issue: "#7735", added: "2026-11-30" },
    FixtureBackfillEntry { record_id: "doctype-b3-comments-extended-external-public", tracking_issue: "#7735", added: "2026-11-30" },
    FixtureBackfillEntry { record_id: "doctype-b3-comments-ids-external-public", tracking_issue: "#7735", added: "2026-11-30" },
    FixtureBackfillEntry { record_id: "doctype-b3-people-external-public", tracking_issue: "#7735", added: "2026-11-30" },
    FixtureBackfillEntry { record_id: "doctype-b3-diagram-data-external-public", tracking_issue: "#7735", added: "2026-11-30" },
    FixtureBackfillEntry { record_id: "doctype-b3-header-rels-external-public", tracking_issue: "#7735", added: "2026-11-30" },
    FixtureBackfillEntry { record_id: "doctype-b3-footer-rels-external-public", tracking_issue: "#7735", added: "2026-11-30" },
    FixtureBackfillEntry { record_id: "doctype-b3-endnotes-rels-external-public", tracking_issue: "#7735", added: "2026-11-30" },
    FixtureBackfillEntry { record_id: "doctype-b3-comments-rels-external-public", tracking_issue: "#7735", added: "2026-11-30" },
    FixtureBackfillEntry { record_id: "doctype-b3-package-rels-external-public", tracking_issue: "#7735", added: "2026-11-30" },
    FixtureBackfillEntry { record_id: "doctype-b3-main-document-rels-external-public", tracking_issue: "#7735", added: "2026-11-30" },
    FixtureBackfillEntry { record_id: "doctype-b3-custom-xml-item-rels-external-public", tracking_issue: "#7735", added: "2026-11-30" },
    FixtureBackfillEntry { record_id: "doctype-b3-chart-rels-external-public", tracking_issue: "#7735", added: "2026-11-30" },
    FixtureBackfillEntry { record_id: "doctype-b3-footnotes-rels-external-public", tracking_issue: "#7735", added: "2026-11-30" },
    FixtureBackfillEntry { record_id: "doctype-b4-main-document-external-public", tracking_issue: "#7735", added: "2026-11-30" },
    FixtureBackfillEntry { record_id: "doctype-b4-styles-external-public", tracking_issue: "#7735", added: "2026-11-30" },
    FixtureBackfillEntry { record_id: "doctype-b4-styles-with-effects-external-public", tracking_issue: "#7735", added: "2026-11-30" },
    FixtureBackfillEntry { record_id: "doctype-b4-settings-external-public", tracking_issue: "#7735", added: "2026-11-30" },
    FixtureBackfillEntry { record_id: "doctype-b4-font-table-external-public", tracking_issue: "#7735", added: "2026-11-30" },
    FixtureBackfillEntry { record_id: "doctype-b4-theme-external-public", tracking_issue: "#7735", added: "2026-11-30" },
    FixtureBackfillEntry { record_id: "doctype-b4-numbering-external-public", tracking_issue: "#7735", added: "2026-11-30" },
];

const LIVE_POLICY: RatchetPolicy = RatchetPolicy {
    cutoff_date: LEGACY_DEBT_CUTOFF,
    error_cap: LEGACY_DEBT_ERROR_CAP,
    companion_cap: LEGACY_DEBT_COMPANION_CAP,
    fixture_backfill_cap: LEGACY_FIXTURE_HASH_BACKFILL_CAP,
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
        basis: Basis::Measured { probes: &["probe-media-drawn-jpeg"], isolation: Isolation::OneFactor, spec: None },
    },
    ProvenanceEntry {
        rule: "MEDIA-MAGIC",
        variant: "unprobed-warn",
        basis: Basis::Inferred { rationale: "unused media mismatches and unprobed usable alternate raster encodings", field_report: None },
    },
    ProvenanceEntry {
        rule: "MEDIA-MAGIC",
        variant: "unprobed-error",
        basis: Basis::Inferred {
            rationale: "drawn unusable payloads outside the measured PNG signature-stub and plain-text shapes",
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
        reason: "audit §4A #18: drawn unusable payloads outside measured PNG stub/text shapes; PR3 measure or downgrade",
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
];

#[test]
fn live_tree_evidence_grades_satisfy_all_invariants() {
    let grades = collect_live_grades();
    let registry: EvidenceRegistry = serde_json::from_str(EVIDENCE_JSON).expect("valid corpus/evidence.json");
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let violations = check_grades(&grades, PROVENANCE, &registry, EVIDENCE_MD, live_debt_tables(), root);
    assert!(violations.is_empty(), "live-tree evidence-grading violations ({}):\n{}", violations.len(), format_violations(&violations));
    assert_eq!(PROVENANCE.len(), 208);
}

#[test]
fn live_tree_excludes_historical_dtd_attlist_from_measured() {
    // Verify dtd-attlist.docx is recorded in evidence.json with RecoveryPrompt + Control::NotApplicable
    // and rejected if any provenance entry tries to claim it as Measured.
    let registry: EvidenceRegistry = serde_json::from_str(EVIDENCE_JSON).expect("valid corpus/evidence.json");
    let rec = registry
        .records
        .iter()
        .find(|r| r.id == "doctype-historical-dtd-attlist-excluded")
        .expect("historical dtd-attlist.docx exclusion must be recorded");
    assert_eq!(rec.outcome, Outcome::RecoveryPrompt);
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
    let vs = check_grades(
        &grades,
        &prov,
        &registry,
        EVIDENCE_MD,
        DebtTables { legacy_debt: &[], fixture_backfill: LEGACY_FIXTURE_HASH_BACKFILL, policy: LIVE_POLICY },
        Path::new(env!("CARGO_MANIFEST_DIR")),
    );
    assert!(vs.iter().any(|v| v.invariant == "I1b-NOT-JUDGEABLE"), "{vs:?}");
}
