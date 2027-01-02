//! Sealed grade registry and report accumulator for `wordcraft-validate`.
//!
//! `RuleSpec`, `SiteGrade`, `DoctypeCell`, `Acc`, and `Findings` all live in this private module
//! with private fields (`Acc.findings` and `Findings.0` are unreachable directly or via any
//! mutable accessor outside this module) and no grade or `Findings` constructors outside this
//! module. Neither production code nor test code outside `grades` (`lib.rs`, `ownership.rs`,
//! `package.rs`, `scan.rs`, tests, or external callers) can construct a grade value, append a
//! finding, or mutate finalized findings after [`Acc::finish`].

use std::collections::HashMap;
use std::fmt;
use std::ops::Deref;

use serde::{Serialize, ser::SerializeStruct};

use crate::{Evidence, Finding, HeaderWithholding, Limits, Severity, Verdict, contracts_generated, sol_b};

/// The result of validating one document.
///
/// Findings are available through a shared view and stay attached to their finalized report.
///
/// ```compile_fail,E0594
/// let mut report = wordcraft_validate::validate_bytes(b"not a zip");
/// let other = wordcraft_validate::validate_bytes(b"another invalid zip");
/// report.findings = other.findings.clone();
/// ```
#[derive(Clone, PartialEq, Eq)]
pub struct Report {
    pub verdict: Verdict,
    findings_view: ReportFindings,
    /// Informational notes about skipped checks and observations from completed checks,
    /// such as unattached custom XML schemas.
    pub coverage_notes: Vec<String>,
    /// Named rule-scoped header-rule withholdings preserved independently of `coverage_notes`
    /// capacity. Callers requiring ZIP-header assurance must inspect this field directly—it is
    /// the only reliable source, as `coverage_notes` may omit a withholding note after compaction
    /// under note-budget pressure. `Verdict::Pass` covers the executed structural checks only.
    pub header_withholdings: Vec<HeaderWithholding>,
    /// Every rule id that executed, in the documented order.
    pub checks_run: Vec<&'static str>,
}

/// Shared field access to a report's finalized findings.
#[derive(Clone, PartialEq, Eq)]
pub struct ReportFindings {
    /// Deterministic order: by part, then rule id, then message.
    pub findings: Findings,
}

impl Deref for Report {
    type Target = ReportFindings;

    fn deref(&self) -> &ReportFindings {
        &self.findings_view
    }
}

impl fmt::Debug for Report {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        observation_contract! {
            rules: "-";
            collections: "field.checks_run*1,field.coverage_notes*1,field.findings*1,field.header_withholdings*1";
            scope: "finalized validation report";
            loss: "no additional collection or loss";
            fallback: "preserve all finalized fields";
            package_loss: "independent";
        }

        f.debug_struct("Report")
            .field("verdict", &self.verdict)
            .field("findings", &self.findings)
            .field("coverage_notes", &self.coverage_notes)
            .field("header_withholdings", &self.header_withholdings)
            .field("checks_run", &self.checks_run)
            .finish()
    }
}

impl Serialize for Report {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        observation_contract! {
            rules: "-";
            collections: "field.checks_run*1,field.coverage_notes*1,field.findings*1,field.header_withholdings*1";
            scope: "finalized validation report";
            loss: "no additional collection or loss";
            fallback: "preserve all finalized fields";
            package_loss: "independent";
        }

        let mut report = serializer.serialize_struct("Report", 5)?;
        report.serialize_field("verdict", &self.verdict)?;
        report.serialize_field("findings", &self.findings)?;
        report.serialize_field("coverage_notes", &self.coverage_notes)?;
        report.serialize_field("header_withholdings", &self.header_withholdings)?;
        report.serialize_field("checks_run", &self.checks_run)?;
        report.end()
    }
}

/// Sealed, read-only list of finalized validation findings produced by [`Acc::finish`].
///
/// External callers and crate modules outside `grades` can inspect findings via slice methods
/// ([`Deref<Target = [Finding]>`](Deref)) or by iterating `&report.findings`, but cannot push,
/// remove, construct, or mutate finalized findings through the public API:
///
/// ```compile_fail,E0599
/// let mut report = wordcraft_validate::validate_bytes(b"not a zip");
/// let forged = report.findings[0].clone();
/// report.findings.push(forged);
/// ```
///
/// ```compile_fail,E0596
/// let mut report = wordcraft_validate::validate_bytes(b"not a zip");
/// report.findings[0].severity = wordcraft_validate::Severity::Warning;
/// ```
///
/// ```compile_fail,E0423
/// let _forged = wordcraft_validate::Findings(Vec::new());
/// ```
#[derive(Clone, PartialEq, Eq)]
pub struct Findings(Vec<Finding>);

impl Deref for Findings {
    type Target = [Finding];

    fn deref(&self) -> &[Finding] {
        &self.0
    }
}

impl<'a> IntoIterator for &'a Findings {
    type Item = &'a Finding;
    type IntoIter = std::slice::Iter<'a, Finding>;

    fn into_iter(self) -> Self::IntoIter {
        self.0.iter()
    }
}

impl fmt::Debug for Findings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl Serialize for Findings {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.0.serialize(serializer)
    }
}

/// A rule's default severity and evidence. [`crate::Acc::add`] reads the grade directly from
/// this sealed registry entry. Rules whose grade depends on the observation use
/// [`crate::Acc::add_graded`] with a sealed [`SiteGrade`].
pub(crate) struct RuleSpec {
    id: &'static str,
    severity: Severity,
    evidence: Evidence,
}

impl RuleSpec {
    pub(crate) const fn id(&self) -> &'static str {
        self.id
    }

    pub(crate) const fn severity(&self) -> Severity {
        self.severity
    }

    pub(crate) const fn evidence(&self) -> Evidence {
        self.evidence
    }
}

/// A site-specific severity and evidence grade for rules whose grade depends on the branch or
/// context at the finding site. Every [`SiteGrade`] is registered in [`SITE_GRADES`].
#[derive(PartialEq, Eq)]
pub(crate) struct SiteGrade {
    rule: &'static str,
    severity: Severity,
    evidence: Evidence,
}

impl SiteGrade {
    pub(crate) const fn rule(&self) -> &'static str {
        self.rule
    }

    pub(crate) const fn severity(&self) -> Severity {
        self.severity
    }

    pub(crate) const fn evidence(&self) -> Evidence {
        self.evidence
    }
}

/// Rule identifier for `XML-DOCTYPE` (cell-graded exclusively through [`DOCTYPE_CELLS`] and
/// [`XML_DOCTYPE_UNMEASURED`]; `XML_DOCTYPE` itself is private to this module so `Acc::add`
/// cannot emit it directly).
pub(crate) const XML_DOCTYPE_ID: &str = "XML-DOCTYPE";

/// `PKG-NOT-ZIP`: the input is not a readable zip archive.
pub(crate) const PKG_NOT_ZIP: RuleSpec = RuleSpec { id: "PKG-NOT-ZIP", severity: Severity::Corrupt, evidence: Evidence::ByConstruction };
/// `PKG-DUP-ENTRY`: the same entry name appears twice. Observed: Word web shows the view-only
/// corruption banner.
pub(crate) const PKG_DUP_ENTRY: RuleSpec = RuleSpec { id: "PKG-DUP-ENTRY", severity: Severity::Error, evidence: Evidence::ByConstruction };
/// `PKG-CASE-COLLISION`: two part names differ only by ASCII case. Observed: view-only banner.
pub(crate) const PKG_CASE_COLLISION: RuleSpec = RuleSpec { id: "PKG-CASE-COLLISION", severity: Severity::Error, evidence: Evidence::ByConstruction };
/// `PKG-ZIP-VERSION-NEEDED`: exact-byte Sol B closed-table rule for `#8233`. Only a row that
/// passes offline Step 0 certification emits this finding; every other input is withheld.
pub(crate) const PKG_ZIP_VERSION_NEEDED: RuleSpec =
    RuleSpec { id: "PKG-ZIP-VERSION-NEEDED", severity: Severity::Error, evidence: Evidence::ByConstruction };
/// `PKG-NO-CONTENT-TYPES`: `[Content_Types].xml` is missing.
pub(crate) const PKG_NO_CONTENT_TYPES: RuleSpec =
    RuleSpec { id: "PKG-NO-CONTENT-TYPES", severity: Severity::Corrupt, evidence: Evidence::ByConstruction };
/// `PKG-NO-MAIN`: no `officeDocument` relationship, or its target is absent. Observed: Word web
/// refuses.
pub(crate) const PKG_NO_MAIN: RuleSpec = RuleSpec { id: "PKG-NO-MAIN", severity: Severity::Error, evidence: Evidence::ByConstruction };
/// `CT-UNDECLARED`: a part has no effective content type. Observed: view-only corruption banner.
pub(crate) const CT_UNDECLARED: RuleSpec = RuleSpec { id: "CT-UNDECLARED", severity: Severity::Error, evidence: Evidence::ByConstruction };
/// `CT-MAIN-TYPE`: the main part's effective content type is not one of the WordprocessingML main
/// types (document, template, or a macro-enabled variant).
/// Observed: Word web refuses.
pub(crate) const CT_MAIN_TYPE: RuleSpec = RuleSpec { id: "CT-MAIN-TYPE", severity: Severity::Error, evidence: Evidence::ByConstruction };
/// `CT-DUP-DEFAULT`: two Default entries for one extension (case-insensitive), OPC §7.2.3.2.1.
pub(crate) const CT_DUP_DEFAULT: RuleSpec = RuleSpec { id: "CT-DUP-DEFAULT", severity: Severity::Error, evidence: Evidence::MsDocumented };
/// `CT-DUP-OVERRIDE`: two Override entries for one part name (case-insensitive), OPC §7.2.3.2.1.
pub(crate) const CT_DUP_OVERRIDE: RuleSpec = RuleSpec { id: "CT-DUP-OVERRIDE", severity: Severity::Error, evidence: Evidence::MsDocumented };
/// `XML-MALFORMED`: an XML part does not parse. Severity is graded per part at the finding site
/// (main part Corrupt, reachable Error, unreferenced Warning); the evidence for the unused
/// Warning case is Observed, the referenced case is Inferred, the main part ByConstruction.
pub(crate) const XML_MALFORMED: RuleSpec = RuleSpec { id: "XML-MALFORMED", severity: Severity::Corrupt, evidence: Evidence::ByConstruction };
/// `XML-UNDECLARED-PREFIX`: an element or attribute uses a prefix not in scope.
pub(crate) const XML_UNDECLARED_PREFIX: RuleSpec =
    RuleSpec { id: "XML-UNDECLARED-PREFIX", severity: Severity::Corrupt, evidence: Evidence::ByConstruction };
/// `XML-INVALID-CHAR`: a part contains a character illegal in XML 1.0, or a reference to one.
pub(crate) const XML_INVALID_CHAR: RuleSpec = RuleSpec { id: "XML-INVALID-CHAR", severity: Severity::Corrupt, evidence: Evidence::ByConstruction };
/// `REL-DUP-ID`: the same `Id` twice within one `.rels` part. Observed: view-only banner.
pub(crate) const REL_DUP_ID: RuleSpec = RuleSpec { id: "REL-DUP-ID", severity: Severity::Error, evidence: Evidence::ByConstruction };
/// `REL-DANGLING`: an internal relationship target is not in the package. Observed: Word web opens
/// in editing mode with the referenced content lost.
pub(crate) const REL_DANGLING: RuleSpec = RuleSpec { id: "REL-DANGLING", severity: Severity::Error, evidence: Evidence::ByConstruction };
/// `REL-TYPED`: a header/footer/image relationship targets the wrong content type. Observed.
pub(crate) const REL_TYPED: RuleSpec = RuleSpec { id: "REL-TYPED", severity: Severity::Error, evidence: Evidence::ByConstruction };
/// `REL-REF-MISSING`: an `r:id`/`r:embed`/`r:link` value has no relationship in the part's own
/// `.rels` (the element-side counterpart of `REL-DANGLING`).
pub(crate) const REL_REF_MISSING: RuleSpec = RuleSpec { id: "REL-REF-MISSING", severity: Severity::Error, evidence: Evidence::Inferred };
/// `CT-MISMATCH`: a part reached through a fixed-type relationship has the wrong content type.
/// Error. The pairing table is the ECMA-376 Part 1 part catalogue; findings are graded at the site.
/// `glossaryDocument` (`CT_MISMATCH_GLOSSARY`) and the three extension rows (`commentsExtended`,
/// `commentsIds`, `people`; `CT_MISMATCH_EXTENSION`) are emitted as `Error`/`ByConstruction`
/// pending reproducible consumer attestation, with historical probe results on record (Word for
/// the web, 2026-11-06 for `glossaryDocument`, and the combined A/B probe `spelling-msword.docx`
/// vs `spelling-ooxml.docx` for the three extension rows). The rest of the Part 1 catalogue is
/// emitted as `Error`/`MsDocumented`.
pub(crate) const CT_MISMATCH: RuleSpec = RuleSpec { id: "CT-MISMATCH", severity: Severity::Error, evidence: Evidence::MsDocumented };
/// `CT-DUP-MAIN`: more than one part carries the package's main-document content type. Observed:
/// the same 2026-11-06 corpus defect (a main-typed glossary part beside the real main part), which
/// Word for the web refused as corrupt.
pub(crate) const CT_DUP_MAIN: RuleSpec = RuleSpec { id: "CT-DUP-MAIN", severity: Severity::Error, evidence: Evidence::ByConstruction };
/// `ID-COMMENT-DUP`: duplicate `w:comment` ids. Observed: Word web opens in Reading View and
/// refuses editing. ECMA-376 §17.13.4.2 defines collapse semantics the web consumer does not
/// follow.
pub(crate) const ID_COMMENT_DUP: RuleSpec = RuleSpec { id: "ID-COMMENT-DUP", severity: Severity::Error, evidence: Evidence::ByConstruction };
/// `ID-COMMENT-REF`: a `w:commentReference` with no matching `w:comment`. Observed: web shows the
/// "Document corrupted" view-only banner.
pub(crate) const ID_COMMENT_REF: RuleSpec = RuleSpec { id: "ID-COMMENT-REF", severity: Severity::Error, evidence: Evidence::ByConstruction };
/// `ID-DOCPR-DUP`: duplicate `wp:docPr` ids. Conflicting observations: Word web tolerates the
/// shape (both pictures render), while desktop field reports of refusal exist (shape-dependent),
/// so it is a Warning.
pub(crate) const ID_DOCPR_DUP: RuleSpec = RuleSpec { id: "ID-DOCPR-DUP", severity: Severity::Warning, evidence: Evidence::Observed };
/// `ID-BOOKMARK-DUP`: duplicate `w:bookmarkStart` ids. Observed (web): tolerated, Warning.
pub(crate) const ID_BOOKMARK_DUP: RuleSpec = RuleSpec { id: "ID-BOOKMARK-DUP", severity: Severity::Warning, evidence: Evidence::Observed };
/// `BOOKMARK-UNPAIRED`: a `w:bookmarkStart` with no matching `w:bookmarkEnd` (same id, same part)
/// or vice versa, in any story part including comments. Inferred from field reports of bookmark
/// markup inside comments.xml silently emptying/hiding the comments (no oracle probe on record).
pub(crate) const BOOKMARK_UNPAIRED: RuleSpec = RuleSpec { id: "BOOKMARK-UNPAIRED", severity: Severity::Warning, evidence: Evidence::Inferred };
/// `COMMENT-RANGE-UNPAIRED`: a `w:commentRangeStart` with no matching `w:commentRangeEnd`
/// (same id, same part) or vice versa, in the parts where Word honours ranges — the main and
/// glossary stories, outside text boxes. MS-OI29500 Part 1 §17.13.4.4 notes (b)–(c) and
/// §17.13.4.3 notes (a)–(b).
pub(crate) const COMMENT_RANGE_UNPAIRED: RuleSpec =
    RuleSpec { id: "COMMENT-RANGE-UNPAIRED", severity: Severity::Warning, evidence: Evidence::MsDocumented };
/// `PARAID-DUP`: the same `w14:paraId` value on two elements in one document part (MS-DOCX
/// §2.6.2.3, branch-aware across Alternate Content choices/fallback).
pub(crate) const PARAID_DUP: RuleSpec = RuleSpec { id: "PARAID-DUP", severity: Severity::Warning, evidence: Evidence::MsDocumented };
/// `PARAID-VALUE`: a `w14:paraId` or `w14:textId` value outside `(0, 0x80000000)` or a `w14:textId`
/// without a `w14:paraId` (MS-DOCX §2.6.2.3 and §2.6.2.4).
pub(crate) const PARAID_VALUE: RuleSpec = RuleSpec { id: "PARAID-VALUE", severity: Severity::Warning, evidence: Evidence::MsDocumented };
/// `ID-REVISION-DUP`: duplicate revision ids. Observed (web): tolerated, Warning.
pub(crate) const ID_REVISION_DUP: RuleSpec = RuleSpec { id: "ID-REVISION-DUP", severity: Severity::Warning, evidence: Evidence::Observed };
/// `NOTE-DUP`: duplicate footnote or endnote ids within one note part. ECMA-376 §17.11.10.
pub(crate) const NOTE_DUP: RuleSpec = RuleSpec { id: "NOTE-DUP", severity: Severity::Error, evidence: Evidence::MsDocumented };
/// `REF-NOTE`: a note reference with no note definition. Observed: Word web opens and the footnote
/// renders as a phantom — mark present, pane entry present, body empty.
pub(crate) const REF_NOTE: RuleSpec = RuleSpec { id: "REF-NOTE", severity: Severity::Error, evidence: Evidence::ByConstruction };
/// `REF-HEADER`: a header/footer reference with no matching relationship. Observed: editing refused.
pub(crate) const REF_HEADER: RuleSpec = RuleSpec { id: "REF-HEADER", severity: Severity::Error, evidence: Evidence::ByConstruction };
/// `REF-STYLE`: a style reference with no matching style. Observed (web): tolerated, Warning.
pub(crate) const REF_STYLE: RuleSpec = RuleSpec { id: "REF-STYLE", severity: Severity::Warning, evidence: Evidence::Observed };
/// `STYLE-DUP-ID`: the same styleId on two `w:style` definitions in one styles part
/// (ECMA-376 §17.7.4.17, case-folded).
pub(crate) const STYLE_DUP_ID: RuleSpec = RuleSpec { id: "STYLE-DUP-ID", severity: Severity::Warning, evidence: Evidence::Observed };
/// `STYLE-DUP-NAME`: two styles in one part whose primary names collide after Word's documented
/// trim (§17.7.4.9(c)), compared case-insensitively.
pub(crate) const STYLE_DUP_NAME: RuleSpec = RuleSpec { id: "STYLE-DUP-NAME", severity: Severity::Warning, evidence: Evidence::Observed };
/// `STYLE-RESERVED-NAME`: a style whose primary name is one of the 267 reserved built-in names
/// (MS-OI29500 §17.7.4.9(d) table) while its type differs from the reserved type or is omitted.
pub(crate) const STYLE_RESERVED_NAME: RuleSpec =
    RuleSpec { id: "STYLE-RESERVED-NAME", severity: Severity::Warning, evidence: Evidence::MsDocumented };
/// `STYLE-RESERVED-ID`: one of the three special styleIds (`NoList`, `DefaultParagraphFont`,
/// `TableNormal`; MS-OI29500 §17.7.4.17(a)) declared with a type different from its reserved type.
pub(crate) const STYLE_RESERVED_ID: RuleSpec = RuleSpec { id: "STYLE-RESERVED-ID", severity: Severity::Warning, evidence: Evidence::MsDocumented };
/// `STYLE-COUNT`: more than 4,079 styles in one styles part (MS-OI29500 §17.7.4.17(c)).
pub(crate) const STYLE_COUNT: RuleSpec = RuleSpec { id: "STYLE-COUNT", severity: Severity::Warning, evidence: Evidence::MsDocumented };
/// `STYLE-ID-LENGTH`: a styleId over 253 characters (MS-OI29500 §17.7.4.17(b)).
pub(crate) const STYLE_ID_LENGTH: RuleSpec = RuleSpec { id: "STYLE-ID-LENGTH", severity: Severity::Warning, evidence: Evidence::Inferred };
/// `FONT-DUP-NAME`: the same font name twice in one fontTable part, compared case-insensitively
/// (ECMA-376 §17.8.3.10; MS-OI29500 §17.8.3.10(b)).
pub(crate) const FONT_DUP_NAME: RuleSpec = RuleSpec { id: "FONT-DUP-NAME", severity: Severity::Warning, evidence: Evidence::Observed };
/// `PROP-DUP-NAME`: the same custom-property name twice in `docProps/custom.xml`, compared
/// case-insensitively (ECMA-376 §22.3; MS-OI29500 §22.3.2.2(g)).
pub(crate) const PROP_DUP_NAME: RuleSpec = RuleSpec { id: "PROP-DUP-NAME", severity: Severity::Error, evidence: Evidence::ByConstruction };
/// `COREPROP-TIMESTAMP`: a `dcterms:modified` or `dcterms:created` element typed
/// `dcterms:W3CDTF` in the package-relationship-selected core-properties part whose verbatim
/// (untrimmed) value falls in its carrier's measured refusal table (Windows Word, `word-com-probe2.ps1`,
/// archived in `reubgr/word-oracles` `archive/8425-boundary-artifacts` `f6bdbf7830ea7b0eaa342f45c94ef349976625f5`).
/// Values outside each carrier's measured table abstain without a finding.
pub(crate) const COREPROP_TIMESTAMP: RuleSpec = RuleSpec { id: "COREPROP-TIMESTAMP", severity: Severity::Error, evidence: Evidence::Observed };
/// `NUM-DANGLING`: a list-numbering reference or abstract-number reference with no definition, or a
/// duplicate definition. Inferred (the compare/merge residue class).
pub(crate) const NUM_DANGLING: RuleSpec = RuleSpec { id: "NUM-DANGLING", severity: Severity::Warning, evidence: Evidence::Inferred };
/// `COMMENTEX-LINK`: a comment-threading link with no counterpart.
pub(crate) const COMMENTEX_LINK: RuleSpec = RuleSpec { id: "COMMENTEX-LINK", severity: Severity::Warning, evidence: Evidence::Inferred };
/// `FLD-UNBALANCED`: unbalanced field characters within one story part. Observed: Word web refuses
/// editing.
pub(crate) const FLD_UNBALANCED: RuleSpec = RuleSpec { id: "FLD-UNBALANCED", severity: Severity::Error, evidence: Evidence::ByConstruction };
/// `STRUCT-TC-NO-P`: a table cell with no block-level content (ECMA-376 Part 1 §17.4.65).
pub(crate) const STRUCT_TC_NO_P: RuleSpec = RuleSpec { id: "STRUCT-TC-NO-P", severity: Severity::Error, evidence: Evidence::Inferred };
/// `STRUCT-END-P`: a nonempty main-part cell whose last block is a nested table rather than a
/// paragraph (ECMA-376 Part 1 §17.4.65).
pub(crate) const STRUCT_END_P: RuleSpec = RuleSpec { id: "STRUCT-END-P", severity: Severity::Error, evidence: Evidence::ByConstruction };
/// `MATH-PLACEMENT`: math elements where Word refuses them (MS-OI29500 Part 1 §22.1.2.77/78).
pub(crate) const MATH_PLACEMENT: RuleSpec = RuleSpec { id: "MATH-PLACEMENT", severity: Severity::Error, evidence: Evidence::MsDocumented };
/// `COMMENT-RANGE-COUNT`: more than 32,767 comment ranges in the document (MS-OI29500 Part 1
/// §17.13.4.4 note (a)).
pub(crate) const COMMENT_RANGE_COUNT: RuleSpec = RuleSpec { id: "COMMENT-RANGE-COUNT", severity: Severity::Error, evidence: Evidence::MsDocumented };
/// `PROTECTION-PASSWORD`: partial `AG_Password` attribute set on `w:documentProtection` or
/// `w:writeProtection` (MS-OI29500 Part 1 §17.15.1.93 note (c)).
pub(crate) const PROTECTION_PASSWORD: RuleSpec =
    RuleSpec { id: "PROTECTION-PASSWORD", severity: Severity::Warning, evidence: Evidence::MsDocumented };
/// `HEADERSOURCE-PRESENT`: `w:headerSource` under `w:mailMerge` in settings (MS-OI29500 Part 1
/// §17.14.16 note (a)).
pub(crate) const HEADERSOURCE_PRESENT: RuleSpec =
    RuleSpec { id: "HEADERSOURCE-PRESENT", severity: Severity::Error, evidence: Evidence::ByConstruction };
/// `DML-COORDINATE`: an invalid numeric literal in an integer-typed DrawingML
/// custom geometry coordinate or angle attribute (`ST_PositiveCoordinate`,
/// `ST_AdjCoordinate`, `ST_AdjAngle`).
/// Observed (#8231; anchored 2026-12-06 on Word for Windows 16.0.20625.20142 and
/// Word for Mac 16.114.4 build 26110224): both consumers refuse decimal-fraction
/// `wR`/`hR` values on `a:arcTo` in a Supported-selected Transitional branch while
/// opening the integer twin (`27-dml-integer-control.docx`) cleanly, and open
/// fractional radii inside `mc:Fallback` behind a Supported `mc:Choice`
/// (`29-dml-fallback-fractional.docx`).
/// Direct child branches of an `mc:AlternateContent` are evaluated locally in document order (a
/// later branch's capability is not its selection state). Matched integer controls (`s1-int`,
/// `s2-int`, `q1b`) show that a trailing foreign-`Requires` `Choice` and a Fallback-first
/// construction refuse independently of the radii, so neither is read as a geometry refusal.
/// An Unresolved `Choice` (or a direct-child named entity whose replacement markup was not
/// examined) before selection leaves uncertainty persisting forward through later branches, and
/// never reaches back to an earlier definitively selected Supported `Choice`. A leading
/// `mc:Fallback` (no selection established, none yet determinable) defers its geometry grading
/// until its block closes: it reaches `Error` only when the block closes containing exactly one
/// resolved `Fallback`, no `Choice`, no unresolved branch, no second resolved `Fallback` and no
/// unexamined direct-child entity (and, when nested in another pending leading `Fallback`, only
/// once every pending outer block closes the same way). Otherwise, including an unclosed or
/// budget-stopped block, the deferred findings grade `Warning` / `MsDocumented`.
///
/// Error requires ALL of: Transitional part profile (root namespace resolved to a non-Strict
/// URI), a definitively selected branch at every enclosing level (bare drawing, the first
/// Supported `mc:Choice` before any uncertainty or leading `Fallback`, or a leading `mc:Fallback`
/// in a block that closes as above; `Requires` prefixes must be valid XML 1.0 `NCName`s and are
/// evaluated against a closed exact-URI allowlist of Word MCE capabilities including `w` and
/// `wps`), and measured fractional geometry (raw XML attribute values matching
/// `[ ]*-?[0-9]+\.[0-9]+[ ]*` with an `i64`-representable whole part in `a:arcTo` `wR`/`hR` in
/// Transitional or Strict DrawingML namespace).
/// Every other invalid geometry finding is graded Warning via [`Acc::add_graded`]: using
/// [`DML_COORDINATE_OBSERVED_CONTEXT`] (`Warning` / `Observed`) for Strict parts, definitively
/// unselected enclosing `mc:AlternateContent` branches (a later `Choice` or `Fallback` after a
/// Supported `Choice` with no pending uncertainty) and unresolved part profiles alone (selection
/// established or bare content); or [`DML_COORDINATE_UNMEASURED`] (`Warning` / `MsDocumented`)
/// for unresolved `AlternateContent` selection (only in a non-Strict part with no definitively
/// unselected enclosing branch), unmeasured sibling attributes and unmeasured invalid lexical
/// classes.
pub(crate) const DML_COORDINATE: RuleSpec = RuleSpec { id: "DML-COORDINATE", severity: Severity::Error, evidence: Evidence::Observed };
/// `CONTENTPART-TYPE`: `w:contentPart` whose target content type is not `text/xml` (MS-OI29500
/// Part 1 §17.3.3.2 note (a)).
pub(crate) const CONTENTPART_TYPE: RuleSpec = RuleSpec { id: "CONTENTPART-TYPE", severity: Severity::Error, evidence: Evidence::ByConstruction };
/// `BOOKMARK-COUNT`: more than 16,380 bookmarks with `w:uiCompat97to2003` (MS-OI29500 Part 1
/// §17.13.6 note (b)).
pub(crate) const BOOKMARK_COUNT: RuleSpec = RuleSpec { id: "BOOKMARK-COUNT", severity: Severity::Warning, evidence: Evidence::MsDocumented };
/// `PERM-COUNT`: more than 32,752 range permissions with `w:uiCompat97to2003` (MS-OI29500 Part 1
/// §17.13.7.1 note (b) and §17.13.7.2 note (d)).
pub(crate) const PERM_COUNT: RuleSpec = RuleSpec { id: "PERM-COUNT", severity: Severity::Warning, evidence: Evidence::MsDocumented };
/// `MOVE-RANGE-COUNT`: more than 32,751 moveFrom/moveTo ranges with `w:uiCompat97to2003`
/// (MS-OI29500 Part 1 §17.13.5.24 note (a)).
pub(crate) const MOVE_RANGE_COUNT: RuleSpec = RuleSpec { id: "MOVE-RANGE-COUNT", severity: Severity::Error, evidence: Evidence::ByConstruction };
/// `NOTE-PR-LISTING`: a special footnote/endnote whose id no `footnotePr` / `endnotePr` lists
/// (ECMA-376 Part 1 §17.11.9).
pub(crate) const NOTE_PR_LISTING: RuleSpec = RuleSpec { id: "NOTE-PR-LISTING", severity: Severity::Error, evidence: Evidence::ByConstruction };
/// `NOTE-PR-DANGLING`: a `footnotePr` / `endnotePr` listing names an undefined note id.
pub(crate) const NOTE_PR_DANGLING: RuleSpec = RuleSpec { id: "NOTE-PR-DANGLING", severity: Severity::Warning, evidence: Evidence::Inferred };
/// `STRUCT-DELTEXT`: a `w:t` inside `w:del`, or a `w:delText` outside one.
pub(crate) const STRUCT_DELTEXT: RuleSpec = RuleSpec { id: "STRUCT-DELTEXT", severity: Severity::Warning, evidence: Evidence::Observed };
/// `STRUCT-MOVE-UNPAIRED`: unpaired move range starts/ends, mismatched move names, or duplicate
/// move range-start ids.
pub(crate) const STRUCT_MOVE_UNPAIRED: RuleSpec = RuleSpec { id: "STRUCT-MOVE-UNPAIRED", severity: Severity::Warning, evidence: Evidence::Observed };
/// `CUSTOMXML-SCHEMA`: inline `w:customXml` inside a revision or move wrapper.
pub(crate) const CUSTOMXML_SCHEMA: RuleSpec = RuleSpec { id: "CUSTOMXML-SCHEMA", severity: Severity::Error, evidence: Evidence::MsDocumented };
/// `MEDIA-MAGIC`: media payload magic bytes do not match the declared image kind. Downgraded to
/// `Inferred` until drawing target selection is one predicate over resolved relationship state.
pub(crate) const MEDIA_MAGIC: RuleSpec = RuleSpec { id: "MEDIA-MAGIC", severity: Severity::Error, evidence: Evidence::Inferred };

/// Every default-graded rule (all 61 non-`XML-DOCTYPE` rules; `XML-DOCTYPE` is 100% cell-graded
/// through [`DOCTYPE_CELLS`] and [`XML_DOCTYPE_UNMEASURED`] and has no `RuleSpec` at all).
pub(crate) const RULES: &[&RuleSpec] = &[
    &PKG_NOT_ZIP,
    &PKG_DUP_ENTRY,
    &PKG_CASE_COLLISION,
    &PKG_ZIP_VERSION_NEEDED,
    &PKG_NO_CONTENT_TYPES,
    &PKG_NO_MAIN,
    &CT_UNDECLARED,
    &CT_MAIN_TYPE,
    &CT_DUP_MAIN,
    &CT_DUP_DEFAULT,
    &CT_DUP_OVERRIDE,
    &XML_MALFORMED,
    &XML_UNDECLARED_PREFIX,
    &XML_INVALID_CHAR,
    &STRUCT_END_P,
    &MATH_PLACEMENT,
    &COMMENT_RANGE_COUNT,
    &BOOKMARK_COUNT,
    &PERM_COUNT,
    &MOVE_RANGE_COUNT,
    &NOTE_PR_LISTING,
    &NOTE_PR_DANGLING,
    &PROTECTION_PASSWORD,
    &HEADERSOURCE_PRESENT,
    &DML_COORDINATE,
    &CONTENTPART_TYPE,
    &REL_DUP_ID,
    &REL_DANGLING,
    &REL_TYPED,
    &REL_REF_MISSING,
    &CT_MISMATCH,
    &ID_COMMENT_DUP,
    &ID_COMMENT_REF,
    &ID_DOCPR_DUP,
    &ID_BOOKMARK_DUP,
    &BOOKMARK_UNPAIRED,
    &COMMENT_RANGE_UNPAIRED,
    &PARAID_DUP,
    &PARAID_VALUE,
    &ID_REVISION_DUP,
    &NOTE_DUP,
    &REF_NOTE,
    &REF_HEADER,
    &REF_STYLE,
    &STYLE_DUP_ID,
    &STYLE_DUP_NAME,
    &STYLE_RESERVED_NAME,
    &STYLE_RESERVED_ID,
    &STYLE_COUNT,
    &STYLE_ID_LENGTH,
    &FONT_DUP_NAME,
    &PROP_DUP_NAME,
    &COREPROP_TIMESTAMP,
    &NUM_DANGLING,
    &COMMENTEX_LINK,
    &FLD_UNBALANCED,
    &STRUCT_TC_NO_P,
    &STRUCT_DELTEXT,
    &STRUCT_MOVE_UNPAIRED,
    &CUSTOMXML_SCHEMA,
    &MEDIA_MAGIC,
];

// Site grades have stable addresses so the test-only fixture audit can distinguish variants
// with the same rule, severity, and evidence.
/// `XML-DOCTYPE` fallback for unmeasured part roles, `Other` declaration forms, and non-unique
/// relationships owners.
pub(crate) static XML_DOCTYPE_UNMEASURED: SiteGrade =
    SiteGrade { rule: "XML-DOCTYPE", severity: Severity::Warning, evidence: Evidence::ByConstruction };
/// `XML-MALFORMED` in a reachable non-main XML part.
pub(crate) static XML_MALFORMED_REACHABLE: SiteGrade = SiteGrade { rule: "XML-MALFORMED", severity: Severity::Error, evidence: Evidence::Inferred };
/// `XML-MALFORMED` in an unreferenced XML part (Word for the web opens clean; `09-xml-malformed-unused`).
pub(crate) static XML_MALFORMED_UNUSED: SiteGrade = SiteGrade { rule: "XML-MALFORMED", severity: Severity::Warning, evidence: Evidence::Observed };
/// `CT-MISMATCH` on the `glossaryDocument` pairing: emitted as `Error`/`ByConstruction` pending
/// attestation (historical Word for the web probe, 2026-11-06).
pub(crate) static CT_MISMATCH_GLOSSARY: SiteGrade = SiteGrade { rule: "CT-MISMATCH", severity: Severity::Error, evidence: Evidence::ByConstruction };
/// `CT-MISMATCH` on the three MS-DOCX extension pairings (`commentsExtended`, `commentsIds`, `people`):
/// emitted as `Error`/`ByConstruction` pending attestation (historical combined A/B probe
/// `spelling-msword.docx` vs `spelling-ooxml.docx`).
pub(crate) static CT_MISMATCH_EXTENSION: SiteGrade = SiteGrade { rule: "CT-MISMATCH", severity: Severity::Error, evidence: Evidence::ByConstruction };
/// `MEDIA-MAGIC` Warning branch: unused media mismatches and usable alternate raster encodings
/// (downgraded to `Inferred` until target selection is one predicate over resolved relationship
/// state).
pub(crate) static MEDIA_MAGIC_WARN: SiteGrade = SiteGrade { rule: "MEDIA-MAGIC", severity: Severity::Warning, evidence: Evidence::Inferred };
/// `MATH-PLACEMENT` Error branch for `m:oMath` / `m:oMathPara` direct child of a prohibited parent
/// (unprobed even in Batch b6; MS-OI29500 Part 1 §22.1.2.77/78).
pub(crate) static MATH_PLACEMENT_PROHIBITED_PARENT: SiteGrade =
    SiteGrade { rule: "MATH-PLACEMENT", severity: Severity::Error, evidence: Evidence::MsDocumented };
/// `MATH-PLACEMENT` Warning branch for stray math content outside any `m:oMath`.
pub(crate) static MATH_PLACEMENT_STRAY_WARN: SiteGrade =
    SiteGrade { rule: "MATH-PLACEMENT", severity: Severity::Warning, evidence: Evidence::MsDocumented };
/// `DML-COORDINATE` Warning branch for measured fractional `a:arcTo` radii in a Word-measured
/// tolerated context (Strict part or definitively unselected `mc:AlternateContent` branch;
/// anchored on `29-dml-fallback-fractional.docx`) and for an unresolved part
/// profile alone.
pub(crate) static DML_COORDINATE_OBSERVED_CONTEXT: SiteGrade =
    SiteGrade { rule: "DML-COORDINATE", severity: Severity::Warning, evidence: Evidence::Observed };
/// `DML-COORDINATE` Warning branch for unmeasured sibling attributes, unmeasured lexical classes,
/// or unresolved `mc:AlternateContent` selections.
pub(crate) static DML_COORDINATE_UNMEASURED: SiteGrade =
    SiteGrade { rule: "DML-COORDINATE", severity: Severity::Warning, evidence: Evidence::MsDocumented };

/// Every site-specific grade in the crate, paired with its provenance variant name;
/// [`Acc::add_graded`] accepts only `&'static SiteGrade`.
pub(crate) const SITE_GRADES: &[(&str, &SiteGrade)] = &[
    ("unmeasured", &XML_DOCTYPE_UNMEASURED),
    ("reachable", &XML_MALFORMED_REACHABLE),
    ("unused", &XML_MALFORMED_UNUSED),
    ("glossary", &CT_MISMATCH_GLOSSARY),
    ("extension", &CT_MISMATCH_EXTENSION),
    ("warn", &MEDIA_MAGIC_WARN),
    ("prohibited-parent", &MATH_PLACEMENT_PROHIBITED_PARENT),
    ("stray-warn", &MATH_PLACEMENT_STRAY_WARN),
    ("observed-context", &DML_COORDINATE_OBSERVED_CONTEXT),
    ("unmeasured", &DML_COORDINATE_UNMEASURED),
];

// Keeps the complete inventory live without #[cfg(test)] surface widening.
const _: usize = RULES.len() + SITE_GRADES.len();

/// Every named part role in the 35-role × 4-form `XML-DOCTYPE` grading matrix.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum DoctypeRole {
    // Non-relationships roles (26)
    MainDocument,
    Settings,
    Styles,
    StylesWithEffects,
    FontTable,
    Theme,
    Numbering,
    Header,
    Footer,
    Footnotes,
    Endnotes,
    Comments,
    Glossary,
    Chart,
    CustomXmlItem,
    CoreProperties,
    CommentsExtended,
    CommentsIds,
    People,
    DiagramData,
    LabelInfo,
    WebExtension,
    DiagramLayout,
    DiagramColors,
    DiagramQuickStyle,
    XhtmlAltChunk,
    // Relationships roles (9)
    PackageRels,
    MainDocumentRels,
    ChartRels,
    CustomXmlItemRels,
    HeaderRels,
    FooterRels,
    EndnotesRels,
    CommentsRels,
    FootnotesRels,
}

/// The four measured `DOCTYPE` declaration forms in [`DOCTYPE_CELLS`].
/// `DoctypeForm::Other` (e.g. bare `<!DOCTYPE root>`) is outside the measured matrix and routes
/// through [`XML_DOCTYPE_UNMEASURED`].
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum DoctypeFormKey {
    InternalEntity,
    InternalAttlist,
    ExternalSystem,
    ExternalPublic,
}

/// Classification of one `(DoctypeRole, DoctypeFormKey)` cell in [`DOCTYPE_CELLS`].
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum DoctypeDisposition {
    /// Probed adverse on at least one modern Word consumer (union rule).
    MeasuredAdverse,
    /// Probed tolerated by all tested modern Word consumers (5 cells still owe a Mac leg under #7735).
    MeasuredTolerated,
    /// Not yet probed in the matrix; tracked as an expedient interim under #7735.
    UnmeasuredInterim,
}

/// One cell of the shared `XML-DOCTYPE` matrix used by both [`crate::check_doctypes`] and the
/// evidence checker. All fields are private to `grades`.
#[derive(PartialEq, Eq)]
pub(crate) struct DoctypeCell {
    role: DoctypeRole,
    form: DoctypeFormKey,
    disposition: DoctypeDisposition,
    severity: Severity,
    evidence: Evidence,
}

impl DoctypeCell {
    pub(crate) const fn role(&self) -> DoctypeRole {
        self.role
    }

    pub(crate) const fn form(&self) -> DoctypeFormKey {
        self.form
    }

    pub(crate) const fn disposition(&self) -> DoctypeDisposition {
        self.disposition
    }

    pub(crate) const fn severity(&self) -> Severity {
        self.severity
    }

    pub(crate) const fn evidence(&self) -> Evidence {
        self.evidence
    }
}

const fn doctype_adverse(role: DoctypeRole, form: DoctypeFormKey) -> DoctypeCell {
    DoctypeCell { role, form, disposition: DoctypeDisposition::MeasuredAdverse, severity: Severity::Error, evidence: Evidence::ByConstruction }
}

const fn doctype_tolerated(role: DoctypeRole, form: DoctypeFormKey) -> DoctypeCell {
    DoctypeCell { role, form, disposition: DoctypeDisposition::MeasuredTolerated, severity: Severity::Warning, evidence: Evidence::ByConstruction }
}

const fn doctype_unmeasured(role: DoctypeRole, form: DoctypeFormKey) -> DoctypeCell {
    DoctypeCell { role, form, disposition: DoctypeDisposition::UnmeasuredInterim, severity: Severity::Warning, evidence: Evidence::ByConstruction }
}

/// Complete 35-role × 4-form `XML-DOCTYPE` matrix (140 cells: 119 measured adverse,
/// 14 measured tolerated, 7 unmeasured interim). Both runtime grading in [`crate::check_doctypes`]
/// and the evidence-grading checker consume this table directly.
pub(crate) const DOCTYPE_CELLS: &[DoctypeCell] = &[
    // Main document (4/4 adverse)
    doctype_adverse(DoctypeRole::MainDocument, DoctypeFormKey::InternalEntity),
    doctype_adverse(DoctypeRole::MainDocument, DoctypeFormKey::InternalAttlist),
    doctype_adverse(DoctypeRole::MainDocument, DoctypeFormKey::ExternalSystem),
    doctype_adverse(DoctypeRole::MainDocument, DoctypeFormKey::ExternalPublic),
    // Settings (4/4 adverse; case-insensitive content-type matching per #7736 K3/K4)
    doctype_adverse(DoctypeRole::Settings, DoctypeFormKey::InternalEntity),
    doctype_adverse(DoctypeRole::Settings, DoctypeFormKey::InternalAttlist),
    doctype_adverse(DoctypeRole::Settings, DoctypeFormKey::ExternalSystem),
    doctype_adverse(DoctypeRole::Settings, DoctypeFormKey::ExternalPublic),
    // Styles (4/4 adverse)
    doctype_adverse(DoctypeRole::Styles, DoctypeFormKey::InternalEntity),
    doctype_adverse(DoctypeRole::Styles, DoctypeFormKey::InternalAttlist),
    doctype_adverse(DoctypeRole::Styles, DoctypeFormKey::ExternalSystem),
    doctype_adverse(DoctypeRole::Styles, DoctypeFormKey::ExternalPublic),
    // Styles with effects (4/4 adverse)
    doctype_adverse(DoctypeRole::StylesWithEffects, DoctypeFormKey::InternalEntity),
    doctype_adverse(DoctypeRole::StylesWithEffects, DoctypeFormKey::InternalAttlist),
    doctype_adverse(DoctypeRole::StylesWithEffects, DoctypeFormKey::ExternalSystem),
    doctype_adverse(DoctypeRole::StylesWithEffects, DoctypeFormKey::ExternalPublic),
    // Font table (4/4 adverse)
    doctype_adverse(DoctypeRole::FontTable, DoctypeFormKey::InternalEntity),
    doctype_adverse(DoctypeRole::FontTable, DoctypeFormKey::InternalAttlist),
    doctype_adverse(DoctypeRole::FontTable, DoctypeFormKey::ExternalSystem),
    doctype_adverse(DoctypeRole::FontTable, DoctypeFormKey::ExternalPublic),
    // Theme (4/4 adverse)
    doctype_adverse(DoctypeRole::Theme, DoctypeFormKey::InternalEntity),
    doctype_adverse(DoctypeRole::Theme, DoctypeFormKey::InternalAttlist),
    doctype_adverse(DoctypeRole::Theme, DoctypeFormKey::ExternalSystem),
    doctype_adverse(DoctypeRole::Theme, DoctypeFormKey::ExternalPublic),
    // Numbering (4/4 adverse)
    doctype_adverse(DoctypeRole::Numbering, DoctypeFormKey::InternalEntity),
    doctype_adverse(DoctypeRole::Numbering, DoctypeFormKey::InternalAttlist),
    doctype_adverse(DoctypeRole::Numbering, DoctypeFormKey::ExternalSystem),
    doctype_adverse(DoctypeRole::Numbering, DoctypeFormKey::ExternalPublic),
    // Header (4/4 adverse)
    doctype_adverse(DoctypeRole::Header, DoctypeFormKey::InternalEntity),
    doctype_adverse(DoctypeRole::Header, DoctypeFormKey::InternalAttlist),
    doctype_adverse(DoctypeRole::Header, DoctypeFormKey::ExternalSystem),
    doctype_adverse(DoctypeRole::Header, DoctypeFormKey::ExternalPublic),
    // Footer (4/4 adverse)
    doctype_adverse(DoctypeRole::Footer, DoctypeFormKey::InternalEntity),
    doctype_adverse(DoctypeRole::Footer, DoctypeFormKey::InternalAttlist),
    doctype_adverse(DoctypeRole::Footer, DoctypeFormKey::ExternalSystem),
    doctype_adverse(DoctypeRole::Footer, DoctypeFormKey::ExternalPublic),
    // Footnotes (4/4 adverse)
    doctype_adverse(DoctypeRole::Footnotes, DoctypeFormKey::InternalEntity),
    doctype_adverse(DoctypeRole::Footnotes, DoctypeFormKey::InternalAttlist),
    doctype_adverse(DoctypeRole::Footnotes, DoctypeFormKey::ExternalSystem),
    doctype_adverse(DoctypeRole::Footnotes, DoctypeFormKey::ExternalPublic),
    // Endnotes (4/4 adverse)
    doctype_adverse(DoctypeRole::Endnotes, DoctypeFormKey::InternalEntity),
    doctype_adverse(DoctypeRole::Endnotes, DoctypeFormKey::InternalAttlist),
    doctype_adverse(DoctypeRole::Endnotes, DoctypeFormKey::ExternalSystem),
    doctype_adverse(DoctypeRole::Endnotes, DoctypeFormKey::ExternalPublic),
    // Comments (4/4 adverse)
    doctype_adverse(DoctypeRole::Comments, DoctypeFormKey::InternalEntity),
    doctype_adverse(DoctypeRole::Comments, DoctypeFormKey::InternalAttlist),
    doctype_adverse(DoctypeRole::Comments, DoctypeFormKey::ExternalSystem),
    doctype_adverse(DoctypeRole::Comments, DoctypeFormKey::ExternalPublic),
    // Glossary document (4/4 adverse)
    doctype_adverse(DoctypeRole::Glossary, DoctypeFormKey::InternalEntity),
    doctype_adverse(DoctypeRole::Glossary, DoctypeFormKey::InternalAttlist),
    doctype_adverse(DoctypeRole::Glossary, DoctypeFormKey::ExternalSystem),
    doctype_adverse(DoctypeRole::Glossary, DoctypeFormKey::ExternalPublic),
    // Chart (4/4 adverse)
    doctype_adverse(DoctypeRole::Chart, DoctypeFormKey::InternalEntity),
    doctype_adverse(DoctypeRole::Chart, DoctypeFormKey::InternalAttlist),
    doctype_adverse(DoctypeRole::Chart, DoctypeFormKey::ExternalSystem),
    doctype_adverse(DoctypeRole::Chart, DoctypeFormKey::ExternalPublic),
    // Custom XML item (4/4 adverse)
    doctype_adverse(DoctypeRole::CustomXmlItem, DoctypeFormKey::InternalEntity),
    doctype_adverse(DoctypeRole::CustomXmlItem, DoctypeFormKey::InternalAttlist),
    doctype_adverse(DoctypeRole::CustomXmlItem, DoctypeFormKey::ExternalSystem),
    doctype_adverse(DoctypeRole::CustomXmlItem, DoctypeFormKey::ExternalPublic),
    // Package core properties (4/4 adverse)
    doctype_adverse(DoctypeRole::CoreProperties, DoctypeFormKey::InternalEntity),
    doctype_adverse(DoctypeRole::CoreProperties, DoctypeFormKey::InternalAttlist),
    doctype_adverse(DoctypeRole::CoreProperties, DoctypeFormKey::ExternalSystem),
    doctype_adverse(DoctypeRole::CoreProperties, DoctypeFormKey::ExternalPublic),
    // Comments extended (4/4 adverse)
    doctype_adverse(DoctypeRole::CommentsExtended, DoctypeFormKey::InternalEntity),
    doctype_adverse(DoctypeRole::CommentsExtended, DoctypeFormKey::InternalAttlist),
    doctype_adverse(DoctypeRole::CommentsExtended, DoctypeFormKey::ExternalSystem),
    doctype_adverse(DoctypeRole::CommentsExtended, DoctypeFormKey::ExternalPublic),
    // Comments IDs (4/4 adverse)
    doctype_adverse(DoctypeRole::CommentsIds, DoctypeFormKey::InternalEntity),
    doctype_adverse(DoctypeRole::CommentsIds, DoctypeFormKey::InternalAttlist),
    doctype_adverse(DoctypeRole::CommentsIds, DoctypeFormKey::ExternalSystem),
    doctype_adverse(DoctypeRole::CommentsIds, DoctypeFormKey::ExternalPublic),
    // People (4/4 adverse)
    doctype_adverse(DoctypeRole::People, DoctypeFormKey::InternalEntity),
    doctype_adverse(DoctypeRole::People, DoctypeFormKey::InternalAttlist),
    doctype_adverse(DoctypeRole::People, DoctypeFormKey::ExternalSystem),
    doctype_adverse(DoctypeRole::People, DoctypeFormKey::ExternalPublic),
    // Diagram data (4/4 adverse)
    doctype_adverse(DoctypeRole::DiagramData, DoctypeFormKey::InternalEntity),
    doctype_adverse(DoctypeRole::DiagramData, DoctypeFormKey::InternalAttlist),
    doctype_adverse(DoctypeRole::DiagramData, DoctypeFormKey::ExternalSystem),
    doctype_adverse(DoctypeRole::DiagramData, DoctypeFormKey::ExternalPublic),
    // Classification labels (3 adverse; External PUBLIC tolerated on Win + Web, Mac owed)
    doctype_adverse(DoctypeRole::LabelInfo, DoctypeFormKey::InternalEntity),
    doctype_adverse(DoctypeRole::LabelInfo, DoctypeFormKey::InternalAttlist),
    doctype_adverse(DoctypeRole::LabelInfo, DoctypeFormKey::ExternalSystem),
    doctype_tolerated(DoctypeRole::LabelInfo, DoctypeFormKey::ExternalPublic),
    // Web extension (3 adverse; External PUBLIC tolerated on Win + Web, Mac owed)
    doctype_adverse(DoctypeRole::WebExtension, DoctypeFormKey::InternalEntity),
    doctype_adverse(DoctypeRole::WebExtension, DoctypeFormKey::InternalAttlist),
    doctype_adverse(DoctypeRole::WebExtension, DoctypeFormKey::ExternalSystem),
    doctype_tolerated(DoctypeRole::WebExtension, DoctypeFormKey::ExternalPublic),
    // Diagram layout (Entity/ATTLIST/SYSTEM tolerated; PUBLIC unmeasured)
    doctype_tolerated(DoctypeRole::DiagramLayout, DoctypeFormKey::InternalEntity),
    doctype_tolerated(DoctypeRole::DiagramLayout, DoctypeFormKey::InternalAttlist),
    doctype_tolerated(DoctypeRole::DiagramLayout, DoctypeFormKey::ExternalSystem),
    doctype_unmeasured(DoctypeRole::DiagramLayout, DoctypeFormKey::ExternalPublic),
    // Diagram colors (Entity/ATTLIST/SYSTEM tolerated; PUBLIC unmeasured)
    doctype_tolerated(DoctypeRole::DiagramColors, DoctypeFormKey::InternalEntity),
    doctype_tolerated(DoctypeRole::DiagramColors, DoctypeFormKey::InternalAttlist),
    doctype_tolerated(DoctypeRole::DiagramColors, DoctypeFormKey::ExternalSystem),
    doctype_unmeasured(DoctypeRole::DiagramColors, DoctypeFormKey::ExternalPublic),
    // Diagram quickStyle (Entity/ATTLIST/SYSTEM tolerated; PUBLIC unmeasured)
    doctype_tolerated(DoctypeRole::DiagramQuickStyle, DoctypeFormKey::InternalEntity),
    doctype_tolerated(DoctypeRole::DiagramQuickStyle, DoctypeFormKey::InternalAttlist),
    doctype_tolerated(DoctypeRole::DiagramQuickStyle, DoctypeFormKey::ExternalSystem),
    doctype_unmeasured(DoctypeRole::DiagramQuickStyle, DoctypeFormKey::ExternalPublic),
    // XHTML altChunk (External PUBLIC tolerated on Win+Mac, Web NJ; Entity/ATTLIST/SYSTEM unmeasured)
    doctype_unmeasured(DoctypeRole::XhtmlAltChunk, DoctypeFormKey::InternalEntity),
    doctype_unmeasured(DoctypeRole::XhtmlAltChunk, DoctypeFormKey::InternalAttlist),
    doctype_unmeasured(DoctypeRole::XhtmlAltChunk, DoctypeFormKey::ExternalSystem),
    doctype_tolerated(DoctypeRole::XhtmlAltChunk, DoctypeFormKey::ExternalPublic),
    // Package rels (_rels/.rels) (4/4 adverse)
    doctype_adverse(DoctypeRole::PackageRels, DoctypeFormKey::InternalEntity),
    doctype_adverse(DoctypeRole::PackageRels, DoctypeFormKey::InternalAttlist),
    doctype_adverse(DoctypeRole::PackageRels, DoctypeFormKey::ExternalSystem),
    doctype_adverse(DoctypeRole::PackageRels, DoctypeFormKey::ExternalPublic),
    // Main-document rels (Entity/SYSTEM/PUBLIC adverse; ATTLIST unmeasured, dtd-attlist.docx excluded)
    doctype_adverse(DoctypeRole::MainDocumentRels, DoctypeFormKey::InternalEntity),
    doctype_unmeasured(DoctypeRole::MainDocumentRels, DoctypeFormKey::InternalAttlist),
    doctype_adverse(DoctypeRole::MainDocumentRels, DoctypeFormKey::ExternalSystem),
    doctype_adverse(DoctypeRole::MainDocumentRels, DoctypeFormKey::ExternalPublic),
    // Chart rels (4/4 adverse)
    doctype_adverse(DoctypeRole::ChartRels, DoctypeFormKey::InternalEntity),
    doctype_adverse(DoctypeRole::ChartRels, DoctypeFormKey::InternalAttlist),
    doctype_adverse(DoctypeRole::ChartRels, DoctypeFormKey::ExternalSystem),
    doctype_adverse(DoctypeRole::ChartRels, DoctypeFormKey::ExternalPublic),
    // Custom XML item rels (4/4 adverse)
    doctype_adverse(DoctypeRole::CustomXmlItemRels, DoctypeFormKey::InternalEntity),
    doctype_adverse(DoctypeRole::CustomXmlItemRels, DoctypeFormKey::InternalAttlist),
    doctype_adverse(DoctypeRole::CustomXmlItemRels, DoctypeFormKey::ExternalSystem),
    doctype_adverse(DoctypeRole::CustomXmlItemRels, DoctypeFormKey::ExternalPublic),
    // Header rels (4/4 adverse)
    doctype_adverse(DoctypeRole::HeaderRels, DoctypeFormKey::InternalEntity),
    doctype_adverse(DoctypeRole::HeaderRels, DoctypeFormKey::InternalAttlist),
    doctype_adverse(DoctypeRole::HeaderRels, DoctypeFormKey::ExternalSystem),
    doctype_adverse(DoctypeRole::HeaderRels, DoctypeFormKey::ExternalPublic),
    // Footer rels (4/4 adverse)
    doctype_adverse(DoctypeRole::FooterRels, DoctypeFormKey::InternalEntity),
    doctype_adverse(DoctypeRole::FooterRels, DoctypeFormKey::InternalAttlist),
    doctype_adverse(DoctypeRole::FooterRels, DoctypeFormKey::ExternalSystem),
    doctype_adverse(DoctypeRole::FooterRels, DoctypeFormKey::ExternalPublic),
    // Endnotes rels (4/4 adverse)
    doctype_adverse(DoctypeRole::EndnotesRels, DoctypeFormKey::InternalEntity),
    doctype_adverse(DoctypeRole::EndnotesRels, DoctypeFormKey::InternalAttlist),
    doctype_adverse(DoctypeRole::EndnotesRels, DoctypeFormKey::ExternalSystem),
    doctype_adverse(DoctypeRole::EndnotesRels, DoctypeFormKey::ExternalPublic),
    // Comments rels (4/4 adverse)
    doctype_adverse(DoctypeRole::CommentsRels, DoctypeFormKey::InternalEntity),
    doctype_adverse(DoctypeRole::CommentsRels, DoctypeFormKey::InternalAttlist),
    doctype_adverse(DoctypeRole::CommentsRels, DoctypeFormKey::ExternalSystem),
    doctype_adverse(DoctypeRole::CommentsRels, DoctypeFormKey::ExternalPublic),
    // Footnotes rels (Entity/ATTLIST tolerated; SYSTEM/PUBLIC adverse)
    doctype_tolerated(DoctypeRole::FootnotesRels, DoctypeFormKey::InternalEntity),
    doctype_tolerated(DoctypeRole::FootnotesRels, DoctypeFormKey::InternalAttlist),
    doctype_adverse(DoctypeRole::FootnotesRels, DoctypeFormKey::ExternalSystem),
    doctype_adverse(DoctypeRole::FootnotesRels, DoctypeFormKey::ExternalPublic),
];

/// Tracks `COREPROP-TIMESTAMP` abstention coverage notes emitted into [`Acc::coverage`] so
/// multi-bucket notes compact in place under note-budget pressure and any unpreserved summary
/// folds into the surviving truncation marker instead of silently dropping an abstention name.
struct CorepropAbstainNotes {
    slot_start: Option<usize>,
    slot_count: usize,
    summary: String,
}

/// Sealed report accumulator. All mutable collections (`findings`, `coverage`, `checks`,
/// `incomplete`, `rule_counts`, `unknown_unreadable`) are private to `grades`, and no accessor
/// exposes `findings` outside this module. Findings can enter `findings` exclusively through
/// [`Acc::add`], [`Acc::add_graded`], [`Acc::add_proven`], and [`Acc::add_doctype_cell`].
#[derive(Default)]
pub(crate) struct Acc {
    findings: Vec<Finding>,
    coverage: Vec<String>,
    header_withholdings: Vec<HeaderWithholding>,
    checks: Vec<&'static str>,
    dml_coordinate_checked: bool,
    /// Whether the reachability incomplete-source list summary has already been noted.
    reachability_sources_noted: bool,
    /// Document-wide count of measured `DML-COORDINATE` Error findings seen across all XML parts.
    dml_coordinate_errors: usize,
    incomplete: bool,
    /// Whether `coverage` has already overflowed `limits.notes` and installed the exhaustion
    /// marker in its final slot.
    notes_exhausted: bool,
    /// Active `COREPROP-TIMESTAMP` abstention note group for on-demand compaction and marker
    /// preservation under note-budget pressure.
    coreprop_abstains: Option<CorepropAbstainNotes>,
    /// Sorted slot indices in `coverage` currently holding duplicate header-withholding notes,
    /// tracked for on-demand compaction under note-budget pressure (the structured records stay in
    /// `header_withholdings`).
    header_withholding_notes: Vec<usize>,
    pub(crate) limits: Limits,
    rule_counts: HashMap<&'static str, usize>,
    /// An entry was found whose identity could not be recovered. It could be any part, so no
    /// absence conclusion is established while this is set (see [`contracts_generated::PACKAGE_ABSENCE_RULES`]).
    unknown_unreadable: bool,
}

impl Acc {
    /// Create a new accumulator initialized with the specified resource limits.
    pub(crate) fn with_limits(limits: Limits) -> Acc {
        Acc { limits, ..Acc::default() }
    }

    /// Record that a validation rule was executed.
    pub(crate) fn ran(&mut self, rule: &'static str) {
        observation_contract! {
            rules: "-";
            collections: "field.checks*1";
            scope: "report accumulator and emission budgets; no input definition collection";
            loss: "per-rule findings, total findings, or coverage-note budget";
            fallback: "preserve emitted evidence and record truncation/Incomplete; never supplies definition absence";
            package_loss: "independent";
        }

        self.checks.push(rule);
    }

    /// Record that a custom geometry scope was reached, once per package.
    pub(crate) fn ran_dml_coordinate(&mut self) {
        observation_contract! {
            rules: "DML-COORDINATE";
            collections: "-";
            scope: "report applicability for custom geometry";
            loss: "custom geometry may be absent from the scanned XML prefix";
            fallback: "record the rule once when the scanner reaches custom geometry";
            package_loss: "independent";
        }
        if !self.dml_coordinate_checked {
            self.ran(DML_COORDINATE.id());
            self.dml_coordinate_checked = true;
        }
    }

    /// Count a measured `DML-COORDINATE` Error across the whole document and emit it via
    /// [`Acc::add`] at most `findings_per_rule + 1` times so repeated overflow Errors cannot
    /// append duplicate truncation coverage notes.
    pub(crate) fn add_dml_coordinate_error(&mut self, part: String, message: String) {
        observation_contract! {
            rules: "DML-COORDINATE";
            collections: "-";
            scope: "document-wide measured DML-COORDINATE error count and capped emission";
            loss: "per-rule finding cap";
            fallback: "count every measured error across all XML parts and emit at most cap + 1 times so truncation is noted once";
            package_loss: "independent";
        }
        self.dml_coordinate_errors = self.dml_coordinate_errors.saturating_add(1);
        if self.dml_coordinate_errors <= self.limits.findings_per_rule.saturating_add(1) {
            self.add(&DML_COORDINATE, Some(part), message);
        }
    }

    /// Document-wide count of measured `DML-COORDINATE` Error findings seen across all XML parts.
    pub(crate) fn dml_coordinate_errors(&self) -> usize {
        self.dml_coordinate_errors
    }

    /// Whether the reachability incomplete-source list summary has already been noted.
    pub(crate) fn reachability_sources_noted(&self) -> bool {
        self.reachability_sources_noted
    }

    /// Record that the reachability incomplete-source list summary has been noted.
    pub(crate) fn mark_reachability_sources_noted(&mut self) {
        self.reachability_sources_noted = true;
    }

    /// Record that the archive holds an entry whose identity could not be recovered. Absence
    /// conclusions are suppressed from here on (see [`contracts_generated::PACKAGE_ABSENCE_RULES`]).
    pub(crate) fn set_unknown_unreadable(&mut self) {
        self.unknown_unreadable = true;
    }

    /// Whether an absence-class finding must be suppressed because an entry of unknown identity
    /// exists: absence is not established. Suppression happens at emission, so no count is spent and
    /// no per-rule budget is touched.
    pub(crate) fn absence_suppressed(&self, rule: &str, severity: Severity) -> bool {
        self.unknown_unreadable
            && matches!(severity, Severity::Corrupt | Severity::Error)
            && contracts_generated::PACKAGE_ABSENCE_RULES.contains(&rule)
    }

    /// Whether another finding for `rule` may be recorded; once the per-rule budget is spent the
    /// run is marked incomplete and further findings of that rule are dropped.
    fn allow(&mut self, rule: &'static str) -> bool {
        observation_contract! {
            rules: "-";
            collections: "field.coverage*3,field.incomplete*1,field.rule_counts*1";
            scope: "report accumulator and emission budgets; no input definition collection";
            loss: "per-rule findings, total findings, or coverage-note budget";
            fallback: "preserve emitted evidence and record truncation/Incomplete; never supplies definition absence";
            package_loss: "independent";
        }

        let cap = self.limits.findings_per_rule;
        let count = self.rule_counts.entry(rule).or_insert(0);
        if *count >= cap {
            if *count == cap {
                *count = cap.saturating_add(1);
                self.incomplete = true;
                let msg = format!("more than {cap} {rule} findings were found; further ones were not recorded");
                if self.coverage.len() < self.limits.notes {
                    self.coverage.push(msg);
                } else if !self.notes_exhausted && !self.coverage.iter().any(|n| n == &msg) {
                    self.note(msg);
                }
            }
            return false;
        }
        *count += 1;
        true
    }

    /// Record a finding graded from a sealed [`RuleSpec`] in [`RULES`].
    pub(crate) fn add(&mut self, spec: &'static RuleSpec, part: Option<String>, message: String) {
        observation_contract! {
            rules: "-";
            collections: "field.findings*1";
            scope: "report accumulator and emission budgets; no input definition collection";
            loss: "per-rule findings, total findings, or coverage-note budget";
            fallback: "preserve emitted evidence and record truncation/Incomplete; never supplies definition absence";
            package_loss: "independent";
        }

        if self.absence_suppressed(spec.id(), spec.severity()) {
            return;
        }
        if !self.allow(spec.id()) {
            return;
        }
        self.findings.push(Finding { rule: spec.id(), severity: spec.severity(), evidence: spec.evidence(), part, message });
        #[cfg(test)]
        crate::evidence_audit_tests::record_default_shape(spec);
    }

    /// Record a finding with a sealed [`SiteGrade`] from [`SITE_GRADES`], for rules whose grade
    /// depends on the branch or context at the finding site.
    pub(crate) fn add_graded(&mut self, grade: &'static SiteGrade, part: Option<String>, message: String) {
        observation_contract! {
            rules: "-";
            collections: "field.findings*1";
            scope: "report accumulator and emission budgets; no input definition collection";
            loss: "per-rule findings, total findings, or coverage-note budget";
            fallback: "preserve emitted evidence and record truncation/Incomplete; never supplies definition absence";
            package_loss: "independent";
        }

        if self.absence_suppressed(grade.rule(), grade.severity()) {
            return;
        }
        if !self.allow(grade.rule()) {
            return;
        }
        self.findings.push(Finding { rule: grade.rule(), severity: grade.severity(), evidence: grade.evidence(), part, message });
        #[cfg(test)]
        crate::evidence_audit_tests::record_site_shape(grade);
    }

    /// Record a proven finding from a sealed [`RuleSpec`], bypassing package-identity absence suppression.
    pub(crate) fn add_proven(&mut self, spec: &'static RuleSpec, part: Option<String>, message: String) {
        observation_contract! {
            rules: "-";
            collections: "field.findings*1";
            scope: "report accumulator and emission budgets; no input definition collection";
            loss: "per-rule findings, total findings, or coverage-note budget";
            fallback: "preserve emitted evidence and record truncation/Incomplete; never supplies definition absence";
            package_loss: "independent";
        }

        if !self.allow(spec.id()) {
            return;
        }
        self.findings.push(Finding { rule: spec.id(), severity: spec.severity(), evidence: spec.evidence(), part, message });
        #[cfg(test)]
        crate::evidence_audit_tests::record_default_shape(spec);
    }

    /// Record an `XML-DOCTYPE` finding graded directly from a cell in [`DOCTYPE_CELLS`].
    pub(crate) fn add_doctype_cell(&mut self, cell: &'static DoctypeCell, part: Option<String>, message: String) {
        observation_contract! {
            rules: "-";
            collections: "field.findings*1";
            scope: "report accumulator and emission budgets; no input definition collection";
            loss: "per-rule findings, total findings, or coverage-note budget";
            fallback: "preserve emitted evidence and record truncation/Incomplete; never supplies definition absence";
            package_loss: "independent";
        }

        if self.absence_suppressed(XML_DOCTYPE_ID, cell.severity()) {
            return;
        }
        if !self.allow(XML_DOCTYPE_ID) {
            return;
        }
        self.findings.push(Finding { rule: XML_DOCTYPE_ID, severity: cell.severity(), evidence: cell.evidence(), part, message });
        #[cfg(test)]
        crate::evidence_audit_tests::record_doctype_shape(cell);
    }

    /// Compact multi-slot `COREPROP-TIMESTAMP` abstention bucket notes in place into a single
    /// combined summary note so extra bucket notes cannot displace other disclosures under
    /// note-budget pressure. Returns `true` when at least one slot was freed.
    fn compact_coreprop_abstains(&mut self) -> bool {
        observation_contract! {
            rules: "-";
            collections: "field.coverage*3,field.header_withholding_notes*1";
            scope: "report accumulator and emission budgets; no input definition collection";
            loss: "per-rule findings, total findings, or coverage-note budget";
            fallback: "preserve emitted evidence and record truncation/Incomplete; never supplies definition absence";
            package_loss: "independent";
        }

        let Some(group) = self.coreprop_abstains.as_mut() else {
            return false;
        };
        let Some(start) = group.slot_start else {
            return false;
        };
        if group.slot_count <= 1 {
            return false;
        }
        let end = start.saturating_add(group.slot_count);
        if end > self.coverage.len() {
            return false;
        }
        if let Some(slot) = self.coverage.get_mut(start) {
            *slot = group.summary.clone();
        }
        let removed = group.slot_count - 1;
        self.coverage.drain(start + 1..end);
        group.slot_count = 1;
        for slot in &mut self.header_withholding_notes {
            if *slot >= end {
                *slot = slot.saturating_sub(removed);
            }
        }
        true
    }

    /// Reclaim one duplicate header-withholding coverage-note slot (oldest first) from
    /// [`Acc::coverage`] when a note arrives at a full note budget and no multi-bucket abstain
    /// compaction remains. Every withheld rule remains preserved in [`Acc::header_withholdings`]
    /// (serialized in JSON and emitted as a `note:` line by the CLI renderer when absent from
    /// `coverage_notes`), so freeing the duplicate slot preserves all disclosures within
    /// `limits.notes` while retaining any remaining withholding notes as long as budget permits.
    /// Returns `true` when a slot was freed.
    fn compact_header_withholdings(&mut self) -> bool {
        observation_contract! {
            rules: "-";
            collections: "field.coverage*2,field.header_withholding_notes*3,field.header_withholdings*1";
            scope: "report accumulator and emission budgets; no input definition collection";
            loss: "per-rule findings, total findings, or coverage-note budget";
            fallback: "preserve emitted evidence and record truncation/Incomplete; never supplies definition absence";
            package_loss: "independent";
        }

        if self.header_withholdings.is_empty() {
            return false;
        }
        let &[slot, ..] = self.header_withholding_notes.as_slice() else {
            return false;
        };
        if slot >= self.coverage.len() {
            return false;
        }
        self.header_withholding_notes.remove(0);
        self.coverage.remove(slot);
        for tracked in &mut self.header_withholding_notes {
            if *tracked > slot {
                *tracked = tracked.saturating_sub(1);
            }
        }
        if let Some(abstains) = self.coreprop_abstains.as_mut()
            && let Some(start) = abstains.slot_start
            && start > slot
        {
            abstains.slot_start = Some(start.saturating_sub(1));
        }
        true
    }

    /// Mark the note budget exhausted and install (or refresh) the deterministic truncation
    /// marker in the final slot. If `COREPROP-TIMESTAMP` abstentions do not survive in an earlier
    /// slot, fold their compact summary into the marker so no abstaining value's name is lost.
    fn install_exhaustion_marker(&mut self) {
        observation_contract! {
            rules: "-";
            collections: "field.coverage*2,field.header_withholding_notes*1,field.incomplete*1";
            scope: "report accumulator and emission budgets; no input definition collection";
            loss: "per-rule findings, total findings, or coverage-note budget";
            fallback: "preserve emitted evidence and record truncation/Incomplete; never supplies definition absence";
            package_loss: "independent";
        }

        const MARKER: &str = "coverage-note budget exhausted; additional explanations omitted";
        self.incomplete = true;
        self.notes_exhausted = true;
        if self.limits.notes == 0 {
            return;
        }
        let Some(last) = self.coverage.len().checked_sub(1) else {
            return;
        };
        self.header_withholding_notes.retain(|&slot| slot != last);
        let suffix = match self.coreprop_abstains.as_mut() {
            Some(group) => {
                if let Some(start) = group.slot_start
                    && last >= start
                    && last < start.saturating_add(group.slot_count)
                {
                    group.slot_start = None;
                    group.slot_count = 0;
                }
                if group.slot_start.is_none() { Some(group.summary.as_str()) } else { None }
            }
            None => None,
        };
        if let Some(slot) = self.coverage.get_mut(last) {
            match suffix {
                Some(summary) => {
                    let expected_len = MARKER.len() + 2 + summary.len();
                    if slot.len() != expected_len || !slot.starts_with(MARKER) || !slot.ends_with(summary) {
                        *slot = format!("{MARKER}; {summary}");
                    }
                }
                None => {
                    if slot != MARKER {
                        *slot = MARKER.to_string();
                    }
                }
            }
        }
    }

    /// Append a coverage note when budget permits (compacting multi-bucket `COREPROP-TIMESTAMP`
    /// abstentions first, then duplicate header-withholding notes on demand), returning the
    /// assigned slot index, or install the deterministic truncation marker and return `None`.
    fn push_note(&mut self, message: String) -> Option<usize> {
        observation_contract! {
            rules: "-";
            collections: "field.coverage*4";
            scope: "report accumulator and emission budgets; no input definition collection";
            loss: "per-rule findings, total findings, or coverage-note budget";
            fallback: "preserve emitted evidence and record truncation/Incomplete; never supplies definition absence";
            package_loss: "independent";
        }

        if self.notes_exhausted
            || (self.coverage.len() >= self.limits.notes && !self.compact_coreprop_abstains() && !self.compact_header_withholdings())
        {
            self.install_exhaustion_marker();
            return None;
        }
        if self.coverage.len() >= self.limits.notes {
            self.install_exhaustion_marker();
            return None;
        }
        let slot = self.coverage.len();
        self.coverage.push(message);
        Some(slot)
    }

    /// Record a coverage note. Exhausting the note budget is itself a budget exhaustion: the run is
    /// marked incomplete so it cannot pass silently, and the last slot is replaced with a
    /// deterministic truncation marker so the INCOMPLETE is always explained (H7).
    pub(crate) fn note(&mut self, message: String) {
        let _ = self.push_note(message);
    }

    /// Record `COREPROP-TIMESTAMP` abstention coverage notes alongside their compact single-note
    /// summary. Below the note budget every per-bucket note is emitted in order; under pressure
    /// duplicate header-withholding notes are reclaimed on demand before declaring budget
    /// exhaustion, and the group collapses to `summary` (1 slot) or folds into the surviving
    /// exhaustion marker so no abstaining timestamp value's name is lost and no later truncation
    /// disclosure is displaced.
    pub(crate) fn note_coreprop_abstains(&mut self, notes: &mut [String], summary: String) {
        observation_contract! {
            rules: "-";
            collections: "field.coverage*4,field.incomplete*1";
            scope: "report accumulator and emission budgets; no input definition collection";
            loss: "per-rule findings, total findings, or coverage-note budget";
            fallback: "preserve emitted evidence and record truncation/Incomplete; never supplies definition absence";
            package_loss: "independent";
        }

        if notes.is_empty() {
            return;
        }
        self.incomplete = true;
        let exhausted = self.notes_exhausted || (self.coverage.len() >= self.limits.notes && !self.compact_header_withholdings());
        let start = self.coverage.len();
        if exhausted || start >= self.limits.notes {
            self.coreprop_abstains = Some(CorepropAbstainNotes { slot_start: None, slot_count: 0, summary });
            self.install_exhaustion_marker();
            return;
        }
        if start.saturating_add(notes.len()) <= self.limits.notes {
            let slot_count = notes.len();
            self.coverage.extend(notes.iter_mut().map(std::mem::take));
            self.coreprop_abstains = Some(CorepropAbstainNotes { slot_start: Some(start), slot_count, summary });
        } else {
            self.coverage.push(summary.clone());
            self.coreprop_abstains = Some(CorepropAbstainNotes { slot_start: Some(start), slot_count: 1, summary });
        }
    }

    /// Record a rule-scoped header-rule withholding, keeping its structured reason even if the
    /// coverage-note budget fills up. Withholding an uncertified or out-of-scope header rule does
    /// not by itself mark the run incomplete; remaining checks determine the verdict, while
    /// note-budget overflow in [`Self::note`] and a withheld-only run with no executed checks in
    /// [`Self::finish`] still land [`Verdict::Incomplete`].
    pub(crate) fn withhold_header(&mut self, rule: &'static str, row: Option<&'static str>, reason: &'static str) {
        observation_contract! {
            rules: "-";
            collections: "field.header_withholding_notes*1,field.header_withholdings*1";
            scope: "report accumulator and emission budgets; no input definition collection";
            loss: "per-rule findings, total findings, or coverage-note budget";
            fallback: "preserve emitted evidence and record truncation/Incomplete; never supplies definition absence";
            package_loss: "independent";
        }

        let entry = HeaderWithholding { rule, row, reason };
        let note = sol_b::format_header_withholding(&entry);
        self.header_withholdings.push(entry);
        if let Some(slot) = self.push_note(note) {
            self.header_withholding_notes.push(slot);
        }
    }

    /// Record a coverage note only if an identical note has not already been recorded.
    pub(crate) fn note_once(&mut self, message: String) {
        observation_contract! {
            rules: "-";
            collections: "field.coverage*1";
            scope: "report accumulator and emission budgets; no input definition collection";
            loss: "per-rule findings, total findings, or coverage-note budget";
            fallback: "preserve emitted evidence and record truncation/Incomplete; never supplies definition absence";
            package_loss: "independent";
        }

        if !self.coverage.contains(&message) {
            self.note(message);
        }
    }

    /// Mark the validation outcome as incomplete due to an unreadable part or resource exhaustion.
    pub(crate) fn set_incomplete(&mut self) {
        observation_contract! {
            rules: "-";
            collections: "field.incomplete*1";
            scope: "report accumulator and emission budgets; no input definition collection";
            loss: "per-rule findings, total findings, or coverage-note budget";
            fallback: "preserve emitted evidence and record truncation/Incomplete; never supplies definition absence";
            package_loss: "independent";
        }

        self.incomplete = true;
    }

    /// Sort findings deterministically and produce the final validation [`Report`].
    pub(crate) fn finish(mut self) -> Report {
        observation_contract! {
            rules: "-";
            collections: "field.checks*2,field.coverage*1,field.findings*3,field.header_withholdings*2,field.incomplete*1";
            scope: "report accumulator and emission budgets; no input definition collection";
            loss: "per-rule findings, total findings, or coverage-note budget";
            fallback: "preserve emitted evidence and record truncation/Incomplete; never supplies definition absence";
            package_loss: "independent";
        }

        self.findings.sort_by(|a, b| {
            let ka = (a.part.as_deref().unwrap_or(""), a.rule, a.message.as_str());
            let kb = (b.part.as_deref().unwrap_or(""), b.rule, b.message.as_str());
            ka.cmp(&kb)
        });
        let failed = self.findings.iter().any(|f| matches!(f.severity, Severity::Corrupt | Severity::Error));
        let withheld_only = self.checks.is_empty() && !self.header_withholdings.is_empty();
        let verdict = if failed {
            Verdict::Fail
        } else if self.incomplete || withheld_only {
            Verdict::Incomplete
        } else {
            Verdict::Pass
        };
        Report {
            verdict,
            findings_view: ReportFindings { findings: Findings(self.findings) },
            coverage_notes: self.coverage,
            header_withholdings: self.header_withholdings,
            checks_run: self.checks,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Acc, classify_doctype_entry, package, resolve_doctype_cell, scan};

    #[test]
    fn repeated_overflow_leaves_room_for_other_rules_and_later_notes() {
        let mut acc = Acc::with_limits(Limits { findings_per_rule: 1, notes: 3, ..Limits::default() });
        let rules = [&ID_DOCPR_DUP, &STYLE_DUP_ID];
        for rule in rules {
            for i in 0..4 {
                acc.add(rule, None, format!("duplicate {i}"));
            }
        }
        let later = "A later part could not be checked";
        acc.note(later.into());
        let report = acc.finish();
        assert_eq!(report.verdict, Verdict::Incomplete);
        for rule in rules {
            assert_eq!(report.findings.iter().filter(|f| f.rule == rule.id()).count(), 1);
            assert_eq!(report.coverage_notes.iter().filter(|n| n.contains(rule.id())).count(), 1);
        }
        assert!(report.coverage_notes.iter().any(|n| n == later));
    }

    #[test]
    fn ordinary_notes_reclaim_duplicate_header_withholding_note_before_exhausting_budget() {
        // 1. Exact budget boundary: withholding recorded first, ordinary notes then fill
        //    limits.notes exactly -> duplicate withholding note is reclaimed, no exhaustion
        //    marker, verdict stays Pass, ordinary notes and structured withholding survive.
        let mut acc = Acc::with_limits(Limits { notes: 2, ..Limits::default() });
        acc.ran("PKG-NOT-ZIP");
        acc.withhold_header("PKG-ZIP-VERSION-NEEDED", None, sol_b::OUTSIDE_MEASURED_SCOPE_REASON);
        acc.note("ordinary note 1".into());
        acc.note("ordinary note 2".into());
        let report = acc.finish();
        assert_eq!(report.verdict, Verdict::Pass, "{report:?}");
        assert!(!report.coverage_notes.iter().any(|n| n.contains("coverage-note budget exhausted")), "{report:?}");
        assert_eq!(report.coverage_notes, ["ordinary note 1", "ordinary note 2"]);
        assert_eq!(report.header_withholdings.len(), 1, "{report:?}");
        assert_eq!(report.header_withholdings[0].rule, "PKG-ZIP-VERSION-NEEDED");
        assert_eq!(report.header_withholdings[0].row, None);
        assert_eq!(report.header_withholdings[0].reason, sol_b::OUTSIDE_MEASURED_SCOPE_REASON);

        // 2. One ordinary note beyond the reclaimed capacity still installs the exhaustion marker
        //    and marks the run Incomplete while preserving the structured header withholding.
        let mut over = Acc::with_limits(Limits { notes: 2, ..Limits::default() });
        over.ran("PKG-NOT-ZIP");
        over.withhold_header("PKG-ZIP-VERSION-NEEDED", None, sol_b::OUTSIDE_MEASURED_SCOPE_REASON);
        over.note("ordinary note 1".into());
        over.note("ordinary note 2".into());
        over.note("ordinary note 3".into());
        let over_report = over.finish();
        assert_eq!(over_report.verdict, Verdict::Incomplete, "{over_report:?}");
        assert_eq!(over_report.coverage_notes, ["ordinary note 1", "coverage-note budget exhausted; additional explanations omitted"]);
        assert_eq!(over_report.header_withholdings.len(), 1, "{over_report:?}");
        assert_eq!(over_report.header_withholdings[0].rule, "PKG-ZIP-VERSION-NEEDED");

        // 3. Compaction order matches Acc::allow: multi-bucket COREPROP-TIMESTAMP abstains compact
        //    first (leaving the withholding note intact), then header-withholding compaction runs
        //    on the next note before any exhaustion marker is installed.
        let build_with_abstains = |extra_notes: usize| {
            let mut a = Acc::with_limits(Limits { notes: 3, ..Limits::default() });
            a.ran("PKG-NOT-ZIP");
            a.withhold_header("PKG-ZIP-VERSION-NEEDED", None, sol_b::OUTSIDE_MEASURED_SCOPE_REASON);
            let mut abstain_notes = ["abstain bucket 1".to_string(), "abstain bucket 2".to_string()];
            a.note_coreprop_abstains(&mut abstain_notes, "abstain combined summary".into());
            for i in 1..=extra_notes {
                a.note(format!("ordinary {i}"));
            }
            a.finish()
        };
        let after_first = build_with_abstains(1);
        assert_eq!(after_first.coverage_notes.len(), 3, "{after_first:?}");
        assert!(sol_b::is_header_withholding_note(&after_first.coverage_notes[0]), "{after_first:?}");
        assert_eq!(&after_first.coverage_notes[1..], ["abstain combined summary", "ordinary 1"]);
        assert!(!after_first.coverage_notes.iter().any(|n| n.contains("coverage-note budget exhausted")), "{after_first:?}");
        assert_eq!(after_first.header_withholdings.len(), 1);

        let after_second = build_with_abstains(2);
        assert_eq!(after_second.coverage_notes, ["abstain combined summary", "ordinary 1", "ordinary 2"]);
        assert!(!after_second.coverage_notes.iter().any(|n| n.contains("coverage-note budget exhausted")), "{after_second:?}");
        assert_eq!(after_second.header_withholdings.len(), 1);

        let after_third = build_with_abstains(3);
        assert_eq!(
            after_third.coverage_notes,
            ["abstain combined summary", "ordinary 1", "coverage-note budget exhausted; additional explanations omitted"]
        );
        assert_eq!(after_third.header_withholdings.len(), 1);

        // 4. withhold_header bookkeeping when push_note drains an earlier withholding-note group:
        //    the newly inserted withholding note is tracked so a subsequent ordinary note can still
        //    reclaim it without triggering exhaustion, and both structured records survive.
        let mut chained = Acc::with_limits(Limits { notes: 2, ..Limits::default() });
        chained.ran("PKG-NOT-ZIP");
        chained.withhold_header("PKG-ZIP-VERSION-NEEDED", Some("R4"), "first withholding reason");
        chained.note("ordinary 1".into());
        chained.withhold_header("PKG-ZIP-VERSION-NEEDED", Some("R5"), "second withholding reason");
        chained.note("ordinary 2".into());
        let chained_report = chained.finish();
        assert_eq!(chained_report.verdict, Verdict::Pass, "{chained_report:?}");
        assert!(!chained_report.coverage_notes.iter().any(|n| n.contains("coverage-note budget exhausted")), "{chained_report:?}");
        assert_eq!(chained_report.coverage_notes, ["ordinary 1", "ordinary 2"]);
        assert_eq!(chained_report.header_withholdings.len(), 2, "{chained_report:?}");
        assert_eq!(chained_report.header_withholdings[0].row, Some("R4"));
        assert_eq!(chained_report.header_withholdings[1].row, Some("R5"));
    }

    #[test]
    fn note_coreprop_abstains_reclaims_duplicate_header_withholding_note_before_exhausting_budget() {
        // 1. Single-bucket abstain at full budget with a duplicate header-withholding note:
        //    reclaims the withholding slot instead of installing the exhaustion marker and
        //    overwriting the surviving ordinary note, while preserving the structured withholding.
        let mut single = Acc::with_limits(Limits { notes: 2, ..Limits::default() });
        single.ran("PKG-NOT-ZIP");
        single.withhold_header("PKG-ZIP-VERSION-NEEDED", None, sol_b::OUTSIDE_MEASURED_SCOPE_REASON);
        single.note("ordinary note 1".into());
        let mut one_abstain = ["abstain bucket 1".to_string()];
        single.note_coreprop_abstains(&mut one_abstain, "abstain bucket 1".into());
        let single_report = single.finish();
        assert_eq!(single_report.verdict, Verdict::Incomplete, "{single_report:?}");
        assert!(!single_report.coverage_notes.iter().any(|n| n.contains("coverage-note budget exhausted")), "{single_report:?}");
        assert_eq!(single_report.coverage_notes, ["ordinary note 1", "abstain bucket 1"]);
        assert_eq!(single_report.header_withholdings.len(), 1, "{single_report:?}");
        assert_eq!(single_report.header_withholdings[0].rule, "PKG-ZIP-VERSION-NEEDED");
        assert_eq!(single_report.header_withholdings[0].row, None);
        assert_eq!(single_report.header_withholdings[0].reason, sol_b::OUTSIDE_MEASURED_SCOPE_REASON);

        // 2. Multi-bucket abstain at full budget with a duplicate header-withholding note:
        //    reclaims the withholding slot and fits the combined summary without exhaustion; a
        //    subsequent ordinary note then installs the exhaustion marker with the folded summary.
        let build_multi = |extra_ordinary: bool| {
            let mut a = Acc::with_limits(Limits { notes: 2, ..Limits::default() });
            a.ran("PKG-NOT-ZIP");
            a.withhold_header("PKG-ZIP-VERSION-NEEDED", None, sol_b::OUTSIDE_MEASURED_SCOPE_REASON);
            a.note("ordinary note 1".into());
            let mut two_abstains = ["abstain bucket 1".to_string(), "abstain bucket 2".to_string()];
            a.note_coreprop_abstains(&mut two_abstains, "abstain combined summary".into());
            if extra_ordinary {
                a.note("ordinary note 2".into());
            }
            a.finish()
        };
        let multi_fit = build_multi(false);
        assert_eq!(multi_fit.verdict, Verdict::Incomplete, "{multi_fit:?}");
        assert!(!multi_fit.coverage_notes.iter().any(|n| n.contains("coverage-note budget exhausted")), "{multi_fit:?}");
        assert_eq!(multi_fit.coverage_notes, ["ordinary note 1", "abstain combined summary"]);
        assert_eq!(multi_fit.header_withholdings.len(), 1, "{multi_fit:?}");

        let multi_over = build_multi(true);
        assert_eq!(multi_over.verdict, Verdict::Incomplete, "{multi_over:?}");
        assert_eq!(
            multi_over.coverage_notes,
            ["ordinary note 1", "coverage-note budget exhausted; additional explanations omitted; abstain combined summary"]
        );
        assert_eq!(multi_over.header_withholdings.len(), 1, "{multi_over:?}");

        // 3. Full budget without a reclaimable withholding note still installs the exhaustion
        //    marker with the folded summary, and zero note capacity keeps the structured record.
        let mut no_withholding = Acc::with_limits(Limits { notes: 2, ..Limits::default() });
        no_withholding.ran("PKG-NOT-ZIP");
        no_withholding.note("ordinary note 1".into());
        no_withholding.note("ordinary note 2".into());
        let mut abstain = ["abstain bucket 1".to_string()];
        no_withholding.note_coreprop_abstains(&mut abstain, "abstain bucket 1".into());
        let no_withholding_report = no_withholding.finish();
        assert_eq!(no_withholding_report.verdict, Verdict::Incomplete, "{no_withholding_report:?}");
        assert_eq!(
            no_withholding_report.coverage_notes,
            ["ordinary note 1", "coverage-note budget exhausted; additional explanations omitted; abstain bucket 1"]
        );

        let mut zero_cap = Acc::with_limits(Limits { notes: 0, ..Limits::default() });
        zero_cap.ran("PKG-NOT-ZIP");
        zero_cap.withhold_header("PKG-ZIP-VERSION-NEEDED", Some("R4"), "first withholding reason");
        let mut zero_abstain = ["abstain bucket 1".to_string()];
        zero_cap.note_coreprop_abstains(&mut zero_abstain, "abstain bucket 1".into());
        let zero_report = zero_cap.finish();
        assert_eq!(zero_report.verdict, Verdict::Incomplete, "{zero_report:?}");
        assert!(zero_report.coverage_notes.is_empty(), "{zero_report:?}");
        assert_eq!(zero_report.header_withholdings.len(), 1, "{zero_report:?}");
        assert_eq!(zero_report.header_withholdings[0].row, Some("R4"));

        // 4. Once notes_exhausted is already set, note_coreprop_abstains does not resurrect and
        //    folds its summary into the surviving exhaustion marker while keeping withholdings.
        let mut already_exhausted = Acc::with_limits(Limits { notes: 2, ..Limits::default() });
        already_exhausted.ran("PKG-NOT-ZIP");
        already_exhausted.note("ordinary note 1".into());
        already_exhausted.note("ordinary note 2".into());
        already_exhausted.note("ordinary note 3".into());
        already_exhausted.withhold_header("PKG-ZIP-VERSION-NEEDED", Some("R4"), "first withholding reason");
        let mut late_abstain = ["abstain bucket 1".to_string()];
        already_exhausted.note_coreprop_abstains(&mut late_abstain, "abstain bucket 1".into());
        let exhausted_report = already_exhausted.finish();
        assert_eq!(exhausted_report.verdict, Verdict::Incomplete, "{exhausted_report:?}");
        assert_eq!(
            exhausted_report.coverage_notes,
            ["ordinary note 1", "coverage-note budget exhausted; additional explanations omitted; abstain bucket 1"]
        );
        assert_eq!(exhausted_report.header_withholdings.len(), 1, "{exhausted_report:?}");
        assert_eq!(exhausted_report.header_withholdings[0].row, Some("R4"));

        // 5. With two tracked withholding notes and a 2-bucket abstain at full budget, reclaiming
        //    only the oldest withholding note fits the combined summary while keeping the second
        //    withholding note tracked for a subsequent ordinary note.
        let r5_note = sol_b::format_header_withholding(&HeaderWithholding {
            rule: "PKG-ZIP-VERSION-NEEDED",
            row: Some("R5"),
            reason: "second withholding reason",
        });
        let build_two_withholdings = |extra_ordinary: bool| {
            let mut a = Acc::with_limits(Limits { notes: 3, ..Limits::default() });
            a.ran("PKG-NOT-ZIP");
            a.withhold_header("PKG-ZIP-VERSION-NEEDED", Some("R4"), "first withholding reason");
            a.withhold_header("PKG-ZIP-VERSION-NEEDED", Some("R5"), "second withholding reason");
            a.note("ordinary note 1".into());
            let mut abstains = ["abstain bucket 1".to_string(), "abstain bucket 2".to_string()];
            a.note_coreprop_abstains(&mut abstains, "abstain combined summary".into());
            if extra_ordinary {
                a.note("ordinary note 2".into());
            }
            a.finish()
        };
        let keep_second = build_two_withholdings(false);
        assert_eq!(keep_second.coverage_notes, [r5_note.as_str(), "ordinary note 1", "abstain combined summary"]);
        assert_eq!(keep_second.header_withholdings.len(), 2, "{keep_second:?}");
        let reclaim_second = build_two_withholdings(true);
        assert_eq!(reclaim_second.coverage_notes, ["ordinary note 1", "abstain combined summary", "ordinary note 2"]);
        assert!(!reclaim_second.coverage_notes.iter().any(|n| n.contains("coverage-note budget exhausted")), "{reclaim_second:?}");
        assert_eq!(reclaim_second.header_withholdings.len(), 2, "{reclaim_second:?}");
    }

    #[test]
    fn non_contiguous_header_withholding_notes_stay_tracked_for_compaction() {
        let r4_note = sol_b::format_header_withholding(&HeaderWithholding {
            rule: "PKG-ZIP-VERSION-NEEDED",
            row: Some("R4"),
            reason: "first withholding reason",
        });
        let r5_note = sol_b::format_header_withholding(&HeaderWithholding {
            rule: "PKG-ZIP-VERSION-NEEDED",
            row: Some("R5"),
            reason: "second withholding reason",
        });

        // 1. Non-contiguous withholding notes (R4 at slot 0, ordinary at slot 1, R5 at slot 2)
        //    both stay tracked and reclaim oldest-first as ordinary notes arrive.
        let build_non_contiguous = |extra_notes: usize| {
            let mut a = Acc::with_limits(Limits { notes: 3, ..Limits::default() });
            a.ran("PKG-NOT-ZIP");
            a.withhold_header("PKG-ZIP-VERSION-NEEDED", Some("R4"), "first withholding reason");
            a.note("ordinary 1".into());
            a.withhold_header("PKG-ZIP-VERSION-NEEDED", Some("R5"), "second withholding reason");
            for i in 2..2 + extra_notes {
                a.note(format!("ordinary {i}"));
            }
            a.finish()
        };

        let after_one = build_non_contiguous(1);
        assert_eq!(after_one.verdict, Verdict::Pass, "{after_one:?}");
        assert_eq!(after_one.coverage_notes, ["ordinary 1", r5_note.as_str(), "ordinary 2"]);
        assert_eq!(after_one.header_withholdings.len(), 2, "{after_one:?}");

        let after_two = build_non_contiguous(2);
        assert_eq!(after_two.verdict, Verdict::Pass, "{after_two:?}");
        assert!(!after_two.coverage_notes.iter().any(|n| n.contains("coverage-note budget exhausted")), "{after_two:?}");
        assert_eq!(after_two.coverage_notes, ["ordinary 1", "ordinary 2", "ordinary 3"]);
        assert_eq!(after_two.header_withholdings.len(), 2, "{after_two:?}");
        assert_eq!(after_two.header_withholdings[0].row, Some("R4"));
        assert_eq!(after_two.header_withholdings[1].row, Some("R5"));

        let after_three = build_non_contiguous(3);
        assert_eq!(after_three.verdict, Verdict::Incomplete, "{after_three:?}");
        assert_eq!(after_three.coverage_notes, ["ordinary 1", "ordinary 2", "coverage-note budget exhausted; additional explanations omitted"]);
        assert_eq!(after_three.header_withholdings.len(), 2, "{after_three:?}");

        // 2. Non-contiguous withholding notes bracketing multi-bucket COREPROP-TIMESTAMP abstains
        //    keep indices synchronized across abstain compaction, FIFO withholding reclaim, and
        //    eventual exhaustion-marker installation.
        let build_bracketed = |extra_notes: usize| {
            let mut a = Acc::with_limits(Limits { notes: 4, ..Limits::default() });
            a.ran("PKG-NOT-ZIP");
            a.withhold_header("PKG-ZIP-VERSION-NEEDED", Some("R4"), "first withholding reason");
            let mut abstain_notes = ["abstain bucket 1".to_string(), "abstain bucket 2".to_string()];
            a.note_coreprop_abstains(&mut abstain_notes, "abstain combined summary".into());
            a.withhold_header("PKG-ZIP-VERSION-NEEDED", Some("R5"), "second withholding reason");
            for i in 1..=extra_notes {
                a.note(format!("ordinary {i}"));
            }
            a.finish()
        };

        let b1 = build_bracketed(1);
        assert_eq!(b1.coverage_notes, [r4_note.as_str(), "abstain combined summary", r5_note.as_str(), "ordinary 1"]);
        assert_eq!(b1.header_withholdings.len(), 2, "{b1:?}");

        let b2 = build_bracketed(2);
        assert_eq!(b2.coverage_notes, ["abstain combined summary", r5_note.as_str(), "ordinary 1", "ordinary 2"]);
        assert_eq!(b2.header_withholdings.len(), 2, "{b2:?}");

        let b3 = build_bracketed(3);
        assert_eq!(b3.coverage_notes, ["abstain combined summary", "ordinary 1", "ordinary 2", "ordinary 3"]);
        assert!(!b3.coverage_notes.iter().any(|n| n.contains("coverage-note budget exhausted")), "{b3:?}");
        assert_eq!(b3.header_withholdings.len(), 2, "{b3:?}");

        let b4 = build_bracketed(4);
        assert_eq!(
            b4.coverage_notes,
            ["abstain combined summary", "ordinary 1", "ordinary 2", "coverage-note budget exhausted; additional explanations omitted"]
        );
        assert_eq!(b4.header_withholdings.len(), 2, "{b4:?}");
    }

    fn doctype_roles() -> impl Iterator<Item = DoctypeRole> {
        use DoctypeRole::*;
        std::iter::successors(Some(MainDocument), |key| {
            Some(match key {
                MainDocument => Settings,
                Settings => Styles,
                Styles => StylesWithEffects,
                StylesWithEffects => FontTable,
                FontTable => Theme,
                Theme => Numbering,
                Numbering => Header,
                Header => Footer,
                Footer => Footnotes,
                Footnotes => Endnotes,
                Endnotes => Comments,
                Comments => Glossary,
                Glossary => Chart,
                Chart => CustomXmlItem,
                CustomXmlItem => CoreProperties,
                CoreProperties => CommentsExtended,
                CommentsExtended => CommentsIds,
                CommentsIds => People,
                People => DiagramData,
                DiagramData => LabelInfo,
                LabelInfo => WebExtension,
                WebExtension => DiagramLayout,
                DiagramLayout => DiagramColors,
                DiagramColors => DiagramQuickStyle,
                DiagramQuickStyle => XhtmlAltChunk,
                XhtmlAltChunk => PackageRels,
                PackageRels => MainDocumentRels,
                MainDocumentRels => ChartRels,
                ChartRels => CustomXmlItemRels,
                CustomXmlItemRels => HeaderRels,
                HeaderRels => FooterRels,
                FooterRels => EndnotesRels,
                EndnotesRels => CommentsRels,
                CommentsRels => FootnotesRels,
                FootnotesRels => return None,
            })
        })
    }

    fn doctype_forms() -> impl Iterator<Item = DoctypeFormKey> {
        use DoctypeFormKey::*;
        std::iter::successors(Some(InternalEntity), |key| {
            Some(match key {
                InternalEntity => InternalAttlist,
                InternalAttlist => ExternalSystem,
                ExternalSystem => ExternalPublic,
                ExternalPublic => return None,
            })
        })
    }

    #[test]
    fn doctype_cells_cover_every_role_and_form_once() {
        let mut seen = std::collections::HashSet::new();
        for cell in DOCTYPE_CELLS {
            let key = (cell.role(), cell.form());
            assert!(seen.insert(key), "duplicate DOCTYPE_CELLS entry {} / {}", key.0 as u8, key.1 as u8);
            let expected = match cell.disposition() {
                DoctypeDisposition::MeasuredAdverse => (Severity::Error, Evidence::ByConstruction),
                DoctypeDisposition::MeasuredTolerated | DoctypeDisposition::UnmeasuredInterim => (Severity::Warning, Evidence::ByConstruction),
            };
            assert_eq!((cell.severity(), cell.evidence()), expected, "{} / {}", key.0 as u8, key.1 as u8);
        }
        for role in doctype_roles() {
            for form in doctype_forms() {
                assert!(seen.contains(&(role, form)), "missing DOCTYPE_CELLS entry {} / {}", role as u8, form as u8);
            }
        }
    }

    #[test]
    fn doctype_runtime_resolution_obeys_transplanted_table() {
        let mut buf = std::io::Cursor::new(Vec::new());
        {
            let mut z = zip::ZipWriter::new(&mut buf);
            let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
            let files: &[(&str, &str)] = &[
                (
                    "[Content_Types].xml",
                    concat!(
                        r#"<?xml version="1.0" encoding="UTF-8"?>"#,
                        r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">"#,
                        r#"<Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>"#,
                        r#"<Default Extension="xml" ContentType="application/xml"/>"#,
                        r#"<Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>"#,
                        r#"<Override PartName="/word/diagrams/layout1.xml" ContentType="application/vnd.openxmlformats-officedocument.drawingml.diagramLayout+xml"/>"#,
                        r#"</Types>"#,
                    ),
                ),
                (
                    "_rels/.rels",
                    concat!(
                        r#"<?xml version="1.0" encoding="UTF-8"?>"#,
                        r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">"#,
                        r#"<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>"#,
                        r#"</Relationships>"#,
                    ),
                ),
                (
                    "word/document.xml",
                    r#"<?xml version="1.0" encoding="UTF-8"?><w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p/></w:body></w:document>"#,
                ),
                (
                    "word/diagrams/layout1.xml",
                    r#"<?xml version="1.0" encoding="UTF-8"?><dgm:layoutDef xmlns:dgm="http://schemas.openxmlformats.org/drawingml/2006/diagram"/>"#,
                ),
            ];
            for (name, body) in files {
                z.start_file(*name, opts).unwrap();
                std::io::Write::write_all(&mut z, body.as_bytes()).unwrap();
            }
            z.finish().unwrap();
        }
        let bytes = buf.into_inner();
        let mut acc = Acc::default();
        let pkg = package::load(&bytes, &mut acc).unwrap();
        let mut roles = None;
        let mut alt_chunk = None;
        let mut custom_xml = None;
        let main_role =
            classify_doctype_entry(&pkg, "word/document.xml", scan::DoctypeForm::InternalEntity, &mut roles, &mut alt_chunk, &mut custom_xml);
        let layout_role =
            classify_doctype_entry(&pkg, "word/diagrams/layout1.xml", scan::DoctypeForm::InternalEntity, &mut roles, &mut alt_chunk, &mut custom_xml);
        assert!(main_role == Some(DoctypeRole::MainDocument));
        assert!(layout_role == Some(DoctypeRole::DiagramLayout));

        let orig_main = resolve_doctype_cell(DOCTYPE_CELLS, main_role, scan::DoctypeForm::InternalEntity).unwrap();
        let orig_layout = resolve_doctype_cell(DOCTYPE_CELLS, layout_role, scan::DoctypeForm::InternalEntity).unwrap();
        assert_eq!((orig_main.severity(), orig_main.evidence()), (Severity::Error, Evidence::ByConstruction));
        assert_eq!((orig_layout.severity(), orig_layout.evidence()), (Severity::Warning, Evidence::ByConstruction));

        let transplanted: Vec<DoctypeCell> = DOCTYPE_CELLS
            .iter()
            .map(|cell| {
                if cell.role == DoctypeRole::MainDocument && cell.form == DoctypeFormKey::InternalEntity {
                    doctype_tolerated(cell.role, cell.form)
                } else if cell.role == DoctypeRole::DiagramLayout && cell.form == DoctypeFormKey::InternalEntity {
                    doctype_adverse(cell.role, cell.form)
                } else {
                    DoctypeCell { role: cell.role, form: cell.form, disposition: cell.disposition, severity: cell.severity, evidence: cell.evidence }
                }
            })
            .collect();
        let flipped_main = resolve_doctype_cell(&transplanted, main_role, scan::DoctypeForm::InternalEntity).unwrap();
        let flipped_layout = resolve_doctype_cell(&transplanted, layout_role, scan::DoctypeForm::InternalEntity).unwrap();
        assert_eq!((flipped_main.severity(), flipped_main.evidence()), (Severity::Warning, Evidence::ByConstruction));
        assert_eq!((flipped_layout.severity(), flipped_layout.evidence()), (Severity::Error, Evidence::ByConstruction));
        assert!(resolve_doctype_cell(&transplanted, main_role, scan::DoctypeForm::Other).is_none());
    }
}
