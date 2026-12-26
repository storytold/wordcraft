//! Closed six-row Sol B table for `#8233` (`PKG-ZIP-VERSION-NEEDED`) and rule-scoped header-rule
//! withholding.
//!
//! Runtime performs exact full-file immutable-byte SHA-256 (plus pinned byte-length) lookup against
//! only the six `#8233` rows (`R1`–`R6`), with zero candidate search, zero runtime directory
//! decision, and zero local-header inspection. A row activates only after offline Step 0
//! certification (complete fixture byte inventory, positive directory-consumption binding on both
//! Word legs including before/at refusal, and ordinary-vs-instrumented comparison). Every uncertified
//! row and every input outside the closed table is withheld rule-by-rule with a named structured
//! record and coverage note (no finding, no Pass credit, no `checks_run` credit); non-version header
//! rules (`PKG-DUP-ENTRY`, `PKG-CASE-COLLISION`) are always withheld, even on the six rows. Callers
//! requiring ZIP-header assurance must inspect `header_withholdings` / `coverage_notes`: at 0/6
//! certified rows no `#8233` fix or Word-open assurance is claimed, and `Verdict::Pass` covers the
//! remaining structural checks only.

use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::Acc;

/// Named withholding reason when an input is outside the closed six-row `#8233` Sol B table.
pub const OUTSIDE_MEASURED_SCOPE_REASON: &str = "outside measured #8233 scope, directory unestablished";

/// Named withholding reason for non-version header rules when an input matches a Sol B row.
pub const OUTSIDE_VERSION_ONLY_SCOPE_REASON: &str = "outside measured #8233 version-only scope";

/// Named withholding reason when input size exceeds the examination byte ceiling before hashing.
pub const INPUT_EXCEEDS_LIMIT_REASON: &str = "input exceeds examination byte limit; full-file SHA-256 not computed";

/// Closed-table row identifier for the `#8233` Sol B family (`R1`–`R6`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowId {
    /// Original corpus document (`0x0314` on 29/31 entries, both copies); bytes lost.
    R1,
    /// Local-only repair of `R1` (prose refusal record only; no byte-exact identity).
    R2,
    /// Directory-only repair of `R1` (prose refusal record only; no byte-exact identity).
    R3,
    /// Constructed single-entry trigger `V1-raw-single.docx` (`[Content_Types].xml` carries `0x0314` in both copies).
    R4,
    /// Constructed both-copies-normalized control `V4-both-normalized.docx`.
    R5,
    /// Constructed uniform-45 control `V5-uniform-45.docx`.
    R6,
}

impl RowId {
    /// Stable short label (`"R1"`–`"R6"`).
    pub const fn as_str(self) -> &'static str {
        match self {
            RowId::R1 => "R1",
            RowId::R2 => "R2",
            RowId::R3 => "R3",
            RowId::R4 => "R4",
            RowId::R5 => "R5",
            RowId::R6 => "R6",
        }
    }
}

/// Certified version-rule outcome for a Sol B table row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VersionOutcome {
    /// Both Word legs refused the exact byte string due to the certified version-needed bytes.
    /// Carries the human-readable description of the certified occurrence and measurement citation.
    Refused(&'static str),
    /// Both Word legs opened and rendered the exact byte string cleanly; no version finding.
    /// Carries the measurement citation for the clean open.
    Clean(&'static str),
}

/// Offline Step 0 certification status of one closed-table row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowStatus {
    /// Passed offline Step 0 certification; yields its single version-rule outcome on exact match.
    Certified(VersionOutcome),
    /// Cannot be activated; ships withheld with the exact certification shortfall.
    Withheld(&'static str),
}

/// One pinned entry in the closed six-row `#8233` Sol B table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SolBRow {
    /// Row identifier (`R1`–`R6`).
    pub id: RowId,
    /// Exact 32-byte full-file SHA-256 digest when byte-exact identity exists.
    pub sha256: Option<[u8; 32]>,
    /// Exact full-file byte length when fixture bytes were available and inventoried.
    pub byte_len: Option<usize>,
    /// Step 0 certification state for this row.
    pub status: RowStatus,
}

/// A named header-rule withholding preserved in [`crate::Report`] even if `coverage_notes` hits its cap.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct HeaderWithholding {
    /// Withheld header rule identifier (`PKG-ZIP-VERSION-NEEDED`, `PKG-DUP-ENTRY`, or `PKG-CASE-COLLISION`).
    pub rule: &'static str,
    /// Matched Sol B row id (`"R1"`–`"R6"`), when the input matched a pinned table row.
    pub row: Option<&'static str>,
    /// Named reason why the rule was withheld.
    pub reason: &'static str,
}

/// The closed six-row `#8233` Sol B table (`R1`–`R6`).
///
/// Step 0 offline certification outcome: 0/6 rows certified, 6/6 rows ship `Withheld`.
/// - `R1`: digest known, original bytes lost (corpus copy is normalised).
/// - `R2`, `R3`: no byte-exact identity exists (prose refusal records only; constructed single-entry
///   analogues `V3` and `V2` are separate constructions and are NOT substituted).
/// - `R4` (`V1`), `R5` (`V4`), `R6` (`V5`): complete offline byte inventories pass and ordinary
///   two-leg open/refusal verdicts exist, but neither leg has an instrumented trace binding Word's
///   entry processing to the physical directory and occurrence offsets or an ordinary-vs-instrumented
///   comparison (plus no rendering-intactness capture for `R5`/`R6` and no committed raw Windows
///   verdict JSONL).
pub const SOL_B_TABLE: [SolBRow; 6] = [
    SolBRow {
        id: RowId::R1,
        // ef8618d18c2b28212d341b7954c17d925b38219fb3866c6aea3429286fb89be0
        sha256: Some([
            0xef, 0x86, 0x18, 0xd1, 0x8c, 0x2b, 0x28, 0x21, 0x2d, 0x34, 0x1b, 0x79, 0x54, 0xc1, 0x7d, 0x92, 0x5b, 0x38, 0x21, 0x9f, 0xb3, 0x86, 0x6c,
            0x6a, 0xea, 0x34, 0x29, 0x28, 0x6f, 0xb8, 0x9b, 0xe0,
        ]),
        byte_len: None,
        status: RowStatus::Withheld("original #8233 bytes lost (corpus copy normalised); offline Step 0 certification unavailable"),
    },
    SolBRow {
        id: RowId::R2,
        sha256: None,
        byte_len: None,
        status: RowStatus::Withheld(
            "no byte-exact fixture identity exists for R2 (prose refusal record only; single-entry analogue V3 not substituted)",
        ),
    },
    SolBRow {
        id: RowId::R3,
        sha256: None,
        byte_len: None,
        status: RowStatus::Withheld(
            "no byte-exact fixture identity exists for R3 (prose refusal record only; single-entry analogue V2 not substituted)",
        ),
    },
    SolBRow {
        id: RowId::R4,
        // c9209ea15fbd3771d3c3229b586df4641b159b84238c3e3c640d6fd1282c5f8d (V1-raw-single.docx)
        sha256: Some([
            0xc9, 0x20, 0x9e, 0xa1, 0x5f, 0xbd, 0x37, 0x71, 0xd3, 0xc3, 0x22, 0x9b, 0x58, 0x6d, 0xf4, 0x64, 0x1b, 0x15, 0x9b, 0x84, 0x23, 0x8c, 0x3e,
            0x3c, 0x64, 0x0d, 0x6f, 0xd1, 0x28, 0x2c, 0x5f, 0x8d,
        ]),
        byte_len: Some(1667),
        status: RowStatus::Withheld(
            "Step 0 offline certification incomplete for R4 (V1-raw-single): byte inventory and ordinary two-leg refusal exist, but no instrumented Word directory-consumption trace or ordinary-vs-instrumented comparison exists on either leg",
        ),
    },
    SolBRow {
        id: RowId::R5,
        // ecfb2f9ef7664094453e35685320037a5c8c71c2fa4bbe8b467afb1e144fad6c (V4-both-normalized.docx)
        sha256: Some([
            0xec, 0xfb, 0x2f, 0x9e, 0xf7, 0x66, 0x40, 0x94, 0x45, 0x3e, 0x35, 0x68, 0x53, 0x20, 0x03, 0x7a, 0x5c, 0x8c, 0x71, 0xc2, 0xfa, 0x4b, 0xbe,
            0x8b, 0x46, 0x7a, 0xfb, 0x1e, 0x14, 0x4f, 0xad, 0x6c,
        ]),
        byte_len: Some(1667),
        status: RowStatus::Withheld(
            "Step 0 offline certification incomplete for R5 (V4-both-normalized): byte inventory and ordinary two-leg open exist, but no instrumented Word directory-consumption trace, ordinary-vs-instrumented comparison, or rendering-intactness capture exists on either leg",
        ),
    },
    SolBRow {
        id: RowId::R6,
        // b36496226244c96bfbd89bbf14a102bda93212364bcc524c42becf5638f736d3 (V5-uniform-45.docx)
        sha256: Some([
            0xb3, 0x64, 0x96, 0x22, 0x62, 0x44, 0xc9, 0x6b, 0xfb, 0xd8, 0x9b, 0xbf, 0x14, 0xa1, 0x02, 0xbd, 0xa9, 0x32, 0x12, 0x36, 0x4b, 0xcc, 0x52,
            0x4c, 0x42, 0xbe, 0xcf, 0x56, 0x38, 0xf7, 0x36, 0xd3,
        ]),
        byte_len: Some(1667),
        status: RowStatus::Withheld(
            "Step 0 offline certification incomplete for R6 (V5-uniform-45): byte inventory and ordinary two-leg open exist, but no instrumented Word directory-consumption trace, ordinary-vs-instrumented comparison, or rendering-intactness capture exists on either leg",
        ),
    },
];

/// Read-only view of the closed six-row `#8233` Sol B table compiled into this build.
pub fn sol_b_table() -> &'static [SolBRow] {
    &SOL_B_TABLE
}

/// Format one header-rule withholding as a deterministic human-readable coverage note.
pub fn format_header_withholding(w: &HeaderWithholding) -> String {
    match w.row {
        Some(row) => format!("{} withheld (Sol B row {row}): {}", w.rule, w.reason),
        None => format!("{} withheld: {}", w.rule, w.reason),
    }
}

/// Whether `note` is one of the Sol B header-rule withholding notes.
pub fn is_header_withholding_note(note: &str) -> bool {
    note.starts_with("PKG-ZIP-VERSION-NEEDED withheld")
        || note.starts_with("PKG-DUP-ENTRY withheld")
        || note.starts_with("PKG-CASE-COLLISION withheld")
}

/// Exact full-file SHA-256 (plus pinned byte length) lookup against `table`.
pub(crate) fn lookup<'a>(bytes: &[u8], table: &'a [SolBRow]) -> Option<&'a SolBRow> {
    let digest: [u8; 32] = Sha256::digest(bytes).into();
    lookup_digest(bytes.len(), &digest, table)
}

/// Exact 32-byte digest and pinned byte-length match against `table`.
pub(crate) fn lookup_digest<'a>(byte_len: usize, digest: &[u8; 32], table: &'a [SolBRow]) -> Option<&'a SolBRow> {
    table
        .iter()
        .find(|row| row.sha256.is_some_and(|expected| expected == *digest) && row.byte_len.is_none_or(|expected_len| expected_len == byte_len))
}

/// Evaluate the three ZIP-header-derived rules (`PKG-ZIP-VERSION-NEEDED`, `PKG-DUP-ENTRY`,
/// `PKG-CASE-COLLISION`) purely through the closed Sol B table over the raw immutable `bytes`,
/// without candidate search or runtime directory decoding.
pub(crate) fn evaluate_header_rules(bytes: &[u8], table: &[SolBRow], acc: &mut Acc) {
    observation_contract! {
        rules: "PKG-ZIP-VERSION-NEEDED";
        collections: "-";
        scope: "closed-table full-byte SHA-256 and length lookup over immutable input bytes; no runtime candidate search or directory decoding";
        loss: "uncertified row or input outside the closed six-row #8233 table";
        fallback: "withhold uncertified or out-of-scope header rules with named structured reasons and coverage notes without findings or checks_run credit; remaining checks determine the verdict (withheld-only runs with no executed checks remain Incomplete)";
        package_loss: "independent";
    }

    match lookup(bytes, table) {
        Some(row) => {
            let row_label = row.id.as_str();
            match row.status {
                RowStatus::Certified(VersionOutcome::Refused(detail)) => {
                    acc.ran("PKG-ZIP-VERSION-NEEDED");
                    acc.add(&crate::PKG_ZIP_VERSION_NEEDED, None, format!("Sol B row {row_label}: {detail}"));
                }
                RowStatus::Certified(VersionOutcome::Clean(_)) => {
                    acc.ran("PKG-ZIP-VERSION-NEEDED");
                }
                RowStatus::Withheld(reason) => {
                    acc.withhold_header("PKG-ZIP-VERSION-NEEDED", Some(row_label), reason);
                }
            }
            // No other header grades even for the six Sol B rows.
            acc.withhold_header("PKG-DUP-ENTRY", Some(row_label), OUTSIDE_VERSION_ONLY_SCOPE_REASON);
            acc.withhold_header("PKG-CASE-COLLISION", Some(row_label), OUTSIDE_VERSION_ONLY_SCOPE_REASON);
        }
        None => {
            acc.withhold_header("PKG-ZIP-VERSION-NEEDED", None, OUTSIDE_MEASURED_SCOPE_REASON);
            acc.withhold_header("PKG-DUP-ENTRY", None, OUTSIDE_MEASURED_SCOPE_REASON);
            acc.withhold_header("PKG-CASE-COLLISION", None, OUTSIDE_MEASURED_SCOPE_REASON);
        }
    }
}

/// Record named header withholdings when an input is rejected before hashing (e.g. > 512 MiB).
pub(crate) fn withhold_unexamined_headers(acc: &mut Acc, reason: &'static str) {
    acc.withhold_header("PKG-ZIP-VERSION-NEEDED", None, reason);
    acc.withhold_header("PKG-DUP-ENTRY", None, reason);
    acc.withhold_header("PKG-CASE-COLLISION", None, reason);
}
