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

use crate::{Evidence, Finding, Limits, Severity, Verdict, contracts_generated};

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
            collections: "field.checks_run*1,field.coverage_notes*1,field.findings*1";
            scope: "finalized validation report";
            loss: "no additional collection or loss";
            fallback: "preserve all finalized fields";
            package_loss: "independent";
        }

        f.debug_struct("Report")
            .field("verdict", &self.verdict)
            .field("findings", &self.findings)
            .field("coverage_notes", &self.coverage_notes)
            .field("checks_run", &self.checks_run)
            .finish()
    }
}

impl Serialize for Report {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        observation_contract! {
            rules: "-";
            collections: "field.checks_run*1,field.coverage_notes*1,field.findings*1";
            scope: "finalized validation report";
            loss: "no additional collection or loss";
            fallback: "preserve all finalized fields";
            package_loss: "independent";
        }

        let mut report = serializer.serialize_struct("Report", 4)?;
        report.serialize_field("verdict", &self.verdict)?;
        report.serialize_field("findings", &self.findings)?;
        report.serialize_field("coverage_notes", &self.coverage_notes)?;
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

/// Every default-graded rule (all 60 non-`XML-DOCTYPE` rules; `XML-DOCTYPE` is 100% cell-graded
/// through [`DOCTYPE_CELLS`] and [`XML_DOCTYPE_UNMEASURED`] and has no `RuleSpec` at all).
pub(crate) const RULES: &[&RuleSpec] = &[
    &PKG_NOT_ZIP,
    &PKG_DUP_ENTRY,
    &PKG_CASE_COLLISION,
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

/// Every named part role in the 35-role × 5-form `XML-DOCTYPE` grading matrix.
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

/// The five `DOCTYPE` declaration forms in [`DOCTYPE_CELLS`].
/// `DoctypeForm::Other` (e.g. bare `<!DOCTYPE root>`, `[G G2 P]`, `[G P P2]`, `[P G]`) is outside
/// the measured matrix and routes through [`XML_DOCTYPE_UNMEASURED`].
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum DoctypeFormKey {
    InternalEntity,
    InternalAttlist,
    EntityThenParameterEntity,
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

/// Complete 35-role × 5-form `XML-DOCTYPE` matrix (175 cells: 119 measured adverse,
/// 14 measured tolerated, 42 unmeasured interim). Both runtime grading in [`crate::check_doctypes`]
/// and the evidence-grading checker consume this table directly.
///
/// The fifth form (`EntityThenParameterEntity`: one literal general entity declaration followed
/// by one literal internal parameter entity declaration, whitespace only, no external identifier)
/// is currently `UnmeasuredInterim` (`Warning` / `ByConstruction`) across all 35 roles (DESIGN-v4
/// B3/B4): `MainDocument` and `CustomXmlItem` are **Held** pending their independent per-role M1
/// matched-control grids (file-level refusal observations of s2b and s2a from
/// `WO-2026-GATING-mac` and `WO-2026-10832C-win` remain on record in `corpus/evidence.json` and
/// `corpus/EVIDENCE.md`), and the other 33 roles are unmeasured pending M3/M4. Once a role becomes
/// Active under DESIGN-v4 B2, runtime grading restricts its refusal cell to non-predefined general
/// entity names (not `amp`, `lt`, `gt`, `quot`, `apos`, A1), plain-text literals (no `<`, `&`,
/// `%`), completely read parts whose attribute values all parse through `xml::attr_value` into
/// operative XML 1.0 values (rejecting named general entity references and malformed/illegal
/// numeric references such as `&#0;`; attribute-only and mixed uses remain ungraded pending M12,
/// A2), and DESIGN-v4 A6 direct-link reachability computed once per package under complete archive
/// entry-identity and duplicate coverage (`entries_truncated`, `identity_incomplete`, and
/// `directory_truncated` all clear; `_rels/.rels` unique, non-collapsed, read in full, and
/// DOCTYPE-free holding a `TargetMode::Internal` `officeDocument` link whose unique canonical
/// archive entry matches the resolved non-collapsed main part; and for `CustomXmlItem` the main
/// part's own `.rels` unique, non-collapsed, read in full, and DOCTYPE-free holding a direct
/// `TargetMode::Internal` `customXml` relationship whose unique canonical archive entry matches
/// the graded item).
pub(crate) const DOCTYPE_CELLS: &[DoctypeCell] = &[
    // Main document (4/4 earlier forms adverse; EntityThenParameterEntity Held pending MainDocument M1 grid — s2b refused in WO-2026-GATING-mac / WO-2026-10832C-win)
    doctype_adverse(DoctypeRole::MainDocument, DoctypeFormKey::InternalEntity),
    doctype_adverse(DoctypeRole::MainDocument, DoctypeFormKey::InternalAttlist),
    doctype_unmeasured(DoctypeRole::MainDocument, DoctypeFormKey::EntityThenParameterEntity),
    doctype_adverse(DoctypeRole::MainDocument, DoctypeFormKey::ExternalSystem),
    doctype_adverse(DoctypeRole::MainDocument, DoctypeFormKey::ExternalPublic),
    // Settings (4/4 earlier forms adverse; case-insensitive content-type matching per #7736 K3/K4; EntityThenParameterEntity unmeasured)
    doctype_adverse(DoctypeRole::Settings, DoctypeFormKey::InternalEntity),
    doctype_adverse(DoctypeRole::Settings, DoctypeFormKey::InternalAttlist),
    doctype_unmeasured(DoctypeRole::Settings, DoctypeFormKey::EntityThenParameterEntity),
    doctype_adverse(DoctypeRole::Settings, DoctypeFormKey::ExternalSystem),
    doctype_adverse(DoctypeRole::Settings, DoctypeFormKey::ExternalPublic),
    // Styles (4/4 earlier forms adverse; EntityThenParameterEntity unmeasured)
    doctype_adverse(DoctypeRole::Styles, DoctypeFormKey::InternalEntity),
    doctype_adverse(DoctypeRole::Styles, DoctypeFormKey::InternalAttlist),
    doctype_unmeasured(DoctypeRole::Styles, DoctypeFormKey::EntityThenParameterEntity),
    doctype_adverse(DoctypeRole::Styles, DoctypeFormKey::ExternalSystem),
    doctype_adverse(DoctypeRole::Styles, DoctypeFormKey::ExternalPublic),
    // Styles with effects (4/4 earlier forms adverse; EntityThenParameterEntity unmeasured)
    doctype_adverse(DoctypeRole::StylesWithEffects, DoctypeFormKey::InternalEntity),
    doctype_adverse(DoctypeRole::StylesWithEffects, DoctypeFormKey::InternalAttlist),
    doctype_unmeasured(DoctypeRole::StylesWithEffects, DoctypeFormKey::EntityThenParameterEntity),
    doctype_adverse(DoctypeRole::StylesWithEffects, DoctypeFormKey::ExternalSystem),
    doctype_adverse(DoctypeRole::StylesWithEffects, DoctypeFormKey::ExternalPublic),
    // Font table (4/4 earlier forms adverse; EntityThenParameterEntity unmeasured)
    doctype_adverse(DoctypeRole::FontTable, DoctypeFormKey::InternalEntity),
    doctype_adverse(DoctypeRole::FontTable, DoctypeFormKey::InternalAttlist),
    doctype_unmeasured(DoctypeRole::FontTable, DoctypeFormKey::EntityThenParameterEntity),
    doctype_adverse(DoctypeRole::FontTable, DoctypeFormKey::ExternalSystem),
    doctype_adverse(DoctypeRole::FontTable, DoctypeFormKey::ExternalPublic),
    // Theme (4/4 earlier forms adverse; EntityThenParameterEntity unmeasured)
    doctype_adverse(DoctypeRole::Theme, DoctypeFormKey::InternalEntity),
    doctype_adverse(DoctypeRole::Theme, DoctypeFormKey::InternalAttlist),
    doctype_unmeasured(DoctypeRole::Theme, DoctypeFormKey::EntityThenParameterEntity),
    doctype_adverse(DoctypeRole::Theme, DoctypeFormKey::ExternalSystem),
    doctype_adverse(DoctypeRole::Theme, DoctypeFormKey::ExternalPublic),
    // Numbering (4/4 earlier forms adverse; EntityThenParameterEntity unmeasured)
    doctype_adverse(DoctypeRole::Numbering, DoctypeFormKey::InternalEntity),
    doctype_adverse(DoctypeRole::Numbering, DoctypeFormKey::InternalAttlist),
    doctype_unmeasured(DoctypeRole::Numbering, DoctypeFormKey::EntityThenParameterEntity),
    doctype_adverse(DoctypeRole::Numbering, DoctypeFormKey::ExternalSystem),
    doctype_adverse(DoctypeRole::Numbering, DoctypeFormKey::ExternalPublic),
    // Header (4/4 earlier forms adverse; EntityThenParameterEntity unmeasured)
    doctype_adverse(DoctypeRole::Header, DoctypeFormKey::InternalEntity),
    doctype_adverse(DoctypeRole::Header, DoctypeFormKey::InternalAttlist),
    doctype_unmeasured(DoctypeRole::Header, DoctypeFormKey::EntityThenParameterEntity),
    doctype_adverse(DoctypeRole::Header, DoctypeFormKey::ExternalSystem),
    doctype_adverse(DoctypeRole::Header, DoctypeFormKey::ExternalPublic),
    // Footer (4/4 earlier forms adverse; EntityThenParameterEntity unmeasured)
    doctype_adverse(DoctypeRole::Footer, DoctypeFormKey::InternalEntity),
    doctype_adverse(DoctypeRole::Footer, DoctypeFormKey::InternalAttlist),
    doctype_unmeasured(DoctypeRole::Footer, DoctypeFormKey::EntityThenParameterEntity),
    doctype_adverse(DoctypeRole::Footer, DoctypeFormKey::ExternalSystem),
    doctype_adverse(DoctypeRole::Footer, DoctypeFormKey::ExternalPublic),
    // Footnotes (4/4 earlier forms adverse; EntityThenParameterEntity unmeasured)
    doctype_adverse(DoctypeRole::Footnotes, DoctypeFormKey::InternalEntity),
    doctype_adverse(DoctypeRole::Footnotes, DoctypeFormKey::InternalAttlist),
    doctype_unmeasured(DoctypeRole::Footnotes, DoctypeFormKey::EntityThenParameterEntity),
    doctype_adverse(DoctypeRole::Footnotes, DoctypeFormKey::ExternalSystem),
    doctype_adverse(DoctypeRole::Footnotes, DoctypeFormKey::ExternalPublic),
    // Endnotes (4/4 earlier forms adverse; EntityThenParameterEntity unmeasured)
    doctype_adverse(DoctypeRole::Endnotes, DoctypeFormKey::InternalEntity),
    doctype_adverse(DoctypeRole::Endnotes, DoctypeFormKey::InternalAttlist),
    doctype_unmeasured(DoctypeRole::Endnotes, DoctypeFormKey::EntityThenParameterEntity),
    doctype_adverse(DoctypeRole::Endnotes, DoctypeFormKey::ExternalSystem),
    doctype_adverse(DoctypeRole::Endnotes, DoctypeFormKey::ExternalPublic),
    // Comments (4/4 earlier forms adverse; EntityThenParameterEntity unmeasured)
    doctype_adverse(DoctypeRole::Comments, DoctypeFormKey::InternalEntity),
    doctype_adverse(DoctypeRole::Comments, DoctypeFormKey::InternalAttlist),
    doctype_unmeasured(DoctypeRole::Comments, DoctypeFormKey::EntityThenParameterEntity),
    doctype_adverse(DoctypeRole::Comments, DoctypeFormKey::ExternalSystem),
    doctype_adverse(DoctypeRole::Comments, DoctypeFormKey::ExternalPublic),
    // Glossary document (4/4 earlier forms adverse; EntityThenParameterEntity unmeasured)
    doctype_adverse(DoctypeRole::Glossary, DoctypeFormKey::InternalEntity),
    doctype_adverse(DoctypeRole::Glossary, DoctypeFormKey::InternalAttlist),
    doctype_unmeasured(DoctypeRole::Glossary, DoctypeFormKey::EntityThenParameterEntity),
    doctype_adverse(DoctypeRole::Glossary, DoctypeFormKey::ExternalSystem),
    doctype_adverse(DoctypeRole::Glossary, DoctypeFormKey::ExternalPublic),
    // Chart (4/4 earlier forms adverse; EntityThenParameterEntity unmeasured)
    doctype_adverse(DoctypeRole::Chart, DoctypeFormKey::InternalEntity),
    doctype_adverse(DoctypeRole::Chart, DoctypeFormKey::InternalAttlist),
    doctype_unmeasured(DoctypeRole::Chart, DoctypeFormKey::EntityThenParameterEntity),
    doctype_adverse(DoctypeRole::Chart, DoctypeFormKey::ExternalSystem),
    doctype_adverse(DoctypeRole::Chart, DoctypeFormKey::ExternalPublic),
    // Custom XML item (4/4 earlier forms adverse; EntityThenParameterEntity Held pending CustomXmlItem M1 grid — s2a refused in WO-2026-GATING-mac / WO-2026-10832C-win)
    doctype_adverse(DoctypeRole::CustomXmlItem, DoctypeFormKey::InternalEntity),
    doctype_adverse(DoctypeRole::CustomXmlItem, DoctypeFormKey::InternalAttlist),
    doctype_unmeasured(DoctypeRole::CustomXmlItem, DoctypeFormKey::EntityThenParameterEntity),
    doctype_adverse(DoctypeRole::CustomXmlItem, DoctypeFormKey::ExternalSystem),
    doctype_adverse(DoctypeRole::CustomXmlItem, DoctypeFormKey::ExternalPublic),
    // Package core properties (4/4 earlier forms adverse; EntityThenParameterEntity unmeasured)
    doctype_adverse(DoctypeRole::CoreProperties, DoctypeFormKey::InternalEntity),
    doctype_adverse(DoctypeRole::CoreProperties, DoctypeFormKey::InternalAttlist),
    doctype_unmeasured(DoctypeRole::CoreProperties, DoctypeFormKey::EntityThenParameterEntity),
    doctype_adverse(DoctypeRole::CoreProperties, DoctypeFormKey::ExternalSystem),
    doctype_adverse(DoctypeRole::CoreProperties, DoctypeFormKey::ExternalPublic),
    // Comments extended (4/4 earlier forms adverse; EntityThenParameterEntity unmeasured)
    doctype_adverse(DoctypeRole::CommentsExtended, DoctypeFormKey::InternalEntity),
    doctype_adverse(DoctypeRole::CommentsExtended, DoctypeFormKey::InternalAttlist),
    doctype_unmeasured(DoctypeRole::CommentsExtended, DoctypeFormKey::EntityThenParameterEntity),
    doctype_adverse(DoctypeRole::CommentsExtended, DoctypeFormKey::ExternalSystem),
    doctype_adverse(DoctypeRole::CommentsExtended, DoctypeFormKey::ExternalPublic),
    // Comments IDs (4/4 earlier forms adverse; EntityThenParameterEntity unmeasured)
    doctype_adverse(DoctypeRole::CommentsIds, DoctypeFormKey::InternalEntity),
    doctype_adverse(DoctypeRole::CommentsIds, DoctypeFormKey::InternalAttlist),
    doctype_unmeasured(DoctypeRole::CommentsIds, DoctypeFormKey::EntityThenParameterEntity),
    doctype_adverse(DoctypeRole::CommentsIds, DoctypeFormKey::ExternalSystem),
    doctype_adverse(DoctypeRole::CommentsIds, DoctypeFormKey::ExternalPublic),
    // People (4/4 earlier forms adverse; EntityThenParameterEntity unmeasured)
    doctype_adverse(DoctypeRole::People, DoctypeFormKey::InternalEntity),
    doctype_adverse(DoctypeRole::People, DoctypeFormKey::InternalAttlist),
    doctype_unmeasured(DoctypeRole::People, DoctypeFormKey::EntityThenParameterEntity),
    doctype_adverse(DoctypeRole::People, DoctypeFormKey::ExternalSystem),
    doctype_adverse(DoctypeRole::People, DoctypeFormKey::ExternalPublic),
    // Diagram data (4/4 earlier forms adverse; EntityThenParameterEntity unmeasured)
    doctype_adverse(DoctypeRole::DiagramData, DoctypeFormKey::InternalEntity),
    doctype_adverse(DoctypeRole::DiagramData, DoctypeFormKey::InternalAttlist),
    doctype_unmeasured(DoctypeRole::DiagramData, DoctypeFormKey::EntityThenParameterEntity),
    doctype_adverse(DoctypeRole::DiagramData, DoctypeFormKey::ExternalSystem),
    doctype_adverse(DoctypeRole::DiagramData, DoctypeFormKey::ExternalPublic),
    // Classification labels (3 adverse; External PUBLIC tolerated on Win + Web, Mac owed; EntityThenParameterEntity unmeasured)
    doctype_adverse(DoctypeRole::LabelInfo, DoctypeFormKey::InternalEntity),
    doctype_adverse(DoctypeRole::LabelInfo, DoctypeFormKey::InternalAttlist),
    doctype_unmeasured(DoctypeRole::LabelInfo, DoctypeFormKey::EntityThenParameterEntity),
    doctype_adverse(DoctypeRole::LabelInfo, DoctypeFormKey::ExternalSystem),
    doctype_tolerated(DoctypeRole::LabelInfo, DoctypeFormKey::ExternalPublic),
    // Web extension (3 adverse; External PUBLIC tolerated on Win + Web, Mac owed; EntityThenParameterEntity unmeasured)
    doctype_adverse(DoctypeRole::WebExtension, DoctypeFormKey::InternalEntity),
    doctype_adverse(DoctypeRole::WebExtension, DoctypeFormKey::InternalAttlist),
    doctype_unmeasured(DoctypeRole::WebExtension, DoctypeFormKey::EntityThenParameterEntity),
    doctype_adverse(DoctypeRole::WebExtension, DoctypeFormKey::ExternalSystem),
    doctype_tolerated(DoctypeRole::WebExtension, DoctypeFormKey::ExternalPublic),
    // Diagram layout (Entity/ATTLIST/SYSTEM tolerated; PUBLIC and EntityThenParameterEntity unmeasured)
    doctype_tolerated(DoctypeRole::DiagramLayout, DoctypeFormKey::InternalEntity),
    doctype_tolerated(DoctypeRole::DiagramLayout, DoctypeFormKey::InternalAttlist),
    doctype_unmeasured(DoctypeRole::DiagramLayout, DoctypeFormKey::EntityThenParameterEntity),
    doctype_tolerated(DoctypeRole::DiagramLayout, DoctypeFormKey::ExternalSystem),
    doctype_unmeasured(DoctypeRole::DiagramLayout, DoctypeFormKey::ExternalPublic),
    // Diagram colors (Entity/ATTLIST/SYSTEM tolerated; PUBLIC and EntityThenParameterEntity unmeasured)
    doctype_tolerated(DoctypeRole::DiagramColors, DoctypeFormKey::InternalEntity),
    doctype_tolerated(DoctypeRole::DiagramColors, DoctypeFormKey::InternalAttlist),
    doctype_unmeasured(DoctypeRole::DiagramColors, DoctypeFormKey::EntityThenParameterEntity),
    doctype_tolerated(DoctypeRole::DiagramColors, DoctypeFormKey::ExternalSystem),
    doctype_unmeasured(DoctypeRole::DiagramColors, DoctypeFormKey::ExternalPublic),
    // Diagram quickStyle (Entity/ATTLIST/SYSTEM tolerated; PUBLIC and EntityThenParameterEntity unmeasured)
    doctype_tolerated(DoctypeRole::DiagramQuickStyle, DoctypeFormKey::InternalEntity),
    doctype_tolerated(DoctypeRole::DiagramQuickStyle, DoctypeFormKey::InternalAttlist),
    doctype_unmeasured(DoctypeRole::DiagramQuickStyle, DoctypeFormKey::EntityThenParameterEntity),
    doctype_tolerated(DoctypeRole::DiagramQuickStyle, DoctypeFormKey::ExternalSystem),
    doctype_unmeasured(DoctypeRole::DiagramQuickStyle, DoctypeFormKey::ExternalPublic),
    // XHTML altChunk (External PUBLIC tolerated on Win+Mac, Web NJ; Entity/ATTLIST/EntityThenParameterEntity/SYSTEM unmeasured)
    doctype_unmeasured(DoctypeRole::XhtmlAltChunk, DoctypeFormKey::InternalEntity),
    doctype_unmeasured(DoctypeRole::XhtmlAltChunk, DoctypeFormKey::InternalAttlist),
    doctype_unmeasured(DoctypeRole::XhtmlAltChunk, DoctypeFormKey::EntityThenParameterEntity),
    doctype_unmeasured(DoctypeRole::XhtmlAltChunk, DoctypeFormKey::ExternalSystem),
    doctype_tolerated(DoctypeRole::XhtmlAltChunk, DoctypeFormKey::ExternalPublic),
    // Package rels (_rels/.rels) (4/4 earlier forms adverse; EntityThenParameterEntity unmeasured)
    doctype_adverse(DoctypeRole::PackageRels, DoctypeFormKey::InternalEntity),
    doctype_adverse(DoctypeRole::PackageRels, DoctypeFormKey::InternalAttlist),
    doctype_unmeasured(DoctypeRole::PackageRels, DoctypeFormKey::EntityThenParameterEntity),
    doctype_adverse(DoctypeRole::PackageRels, DoctypeFormKey::ExternalSystem),
    doctype_adverse(DoctypeRole::PackageRels, DoctypeFormKey::ExternalPublic),
    // Main-document rels (Entity/SYSTEM/PUBLIC adverse; ATTLIST and EntityThenParameterEntity unmeasured)
    doctype_adverse(DoctypeRole::MainDocumentRels, DoctypeFormKey::InternalEntity),
    doctype_unmeasured(DoctypeRole::MainDocumentRels, DoctypeFormKey::InternalAttlist),
    doctype_unmeasured(DoctypeRole::MainDocumentRels, DoctypeFormKey::EntityThenParameterEntity),
    doctype_adverse(DoctypeRole::MainDocumentRels, DoctypeFormKey::ExternalSystem),
    doctype_adverse(DoctypeRole::MainDocumentRels, DoctypeFormKey::ExternalPublic),
    // Chart rels (4/4 earlier forms adverse; EntityThenParameterEntity unmeasured)
    doctype_adverse(DoctypeRole::ChartRels, DoctypeFormKey::InternalEntity),
    doctype_adverse(DoctypeRole::ChartRels, DoctypeFormKey::InternalAttlist),
    doctype_unmeasured(DoctypeRole::ChartRels, DoctypeFormKey::EntityThenParameterEntity),
    doctype_adverse(DoctypeRole::ChartRels, DoctypeFormKey::ExternalSystem),
    doctype_adverse(DoctypeRole::ChartRels, DoctypeFormKey::ExternalPublic),
    // Custom XML item rels (4/4 earlier forms adverse; EntityThenParameterEntity unmeasured)
    doctype_adverse(DoctypeRole::CustomXmlItemRels, DoctypeFormKey::InternalEntity),
    doctype_adverse(DoctypeRole::CustomXmlItemRels, DoctypeFormKey::InternalAttlist),
    doctype_unmeasured(DoctypeRole::CustomXmlItemRels, DoctypeFormKey::EntityThenParameterEntity),
    doctype_adverse(DoctypeRole::CustomXmlItemRels, DoctypeFormKey::ExternalSystem),
    doctype_adverse(DoctypeRole::CustomXmlItemRels, DoctypeFormKey::ExternalPublic),
    // Header rels (4/4 earlier forms adverse; EntityThenParameterEntity unmeasured)
    doctype_adverse(DoctypeRole::HeaderRels, DoctypeFormKey::InternalEntity),
    doctype_adverse(DoctypeRole::HeaderRels, DoctypeFormKey::InternalAttlist),
    doctype_unmeasured(DoctypeRole::HeaderRels, DoctypeFormKey::EntityThenParameterEntity),
    doctype_adverse(DoctypeRole::HeaderRels, DoctypeFormKey::ExternalSystem),
    doctype_adverse(DoctypeRole::HeaderRels, DoctypeFormKey::ExternalPublic),
    // Footer rels (4/4 earlier forms adverse; EntityThenParameterEntity unmeasured)
    doctype_adverse(DoctypeRole::FooterRels, DoctypeFormKey::InternalEntity),
    doctype_adverse(DoctypeRole::FooterRels, DoctypeFormKey::InternalAttlist),
    doctype_unmeasured(DoctypeRole::FooterRels, DoctypeFormKey::EntityThenParameterEntity),
    doctype_adverse(DoctypeRole::FooterRels, DoctypeFormKey::ExternalSystem),
    doctype_adverse(DoctypeRole::FooterRels, DoctypeFormKey::ExternalPublic),
    // Endnotes rels (4/4 earlier forms adverse; EntityThenParameterEntity unmeasured)
    doctype_adverse(DoctypeRole::EndnotesRels, DoctypeFormKey::InternalEntity),
    doctype_adverse(DoctypeRole::EndnotesRels, DoctypeFormKey::InternalAttlist),
    doctype_unmeasured(DoctypeRole::EndnotesRels, DoctypeFormKey::EntityThenParameterEntity),
    doctype_adverse(DoctypeRole::EndnotesRels, DoctypeFormKey::ExternalSystem),
    doctype_adverse(DoctypeRole::EndnotesRels, DoctypeFormKey::ExternalPublic),
    // Comments rels (4/4 earlier forms adverse; EntityThenParameterEntity unmeasured)
    doctype_adverse(DoctypeRole::CommentsRels, DoctypeFormKey::InternalEntity),
    doctype_adverse(DoctypeRole::CommentsRels, DoctypeFormKey::InternalAttlist),
    doctype_unmeasured(DoctypeRole::CommentsRels, DoctypeFormKey::EntityThenParameterEntity),
    doctype_adverse(DoctypeRole::CommentsRels, DoctypeFormKey::ExternalSystem),
    doctype_adverse(DoctypeRole::CommentsRels, DoctypeFormKey::ExternalPublic),
    // Footnotes rels (Entity/ATTLIST tolerated; SYSTEM/PUBLIC adverse; EntityThenParameterEntity unmeasured)
    doctype_tolerated(DoctypeRole::FootnotesRels, DoctypeFormKey::InternalEntity),
    doctype_tolerated(DoctypeRole::FootnotesRels, DoctypeFormKey::InternalAttlist),
    doctype_unmeasured(DoctypeRole::FootnotesRels, DoctypeFormKey::EntityThenParameterEntity),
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
            collections: "field.coverage*3";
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
        self.coverage.drain(start + 1..end);
        group.slot_count = 1;
        true
    }

    /// Mark the note budget exhausted and install (or refresh) the deterministic truncation
    /// marker in the final slot. If `COREPROP-TIMESTAMP` abstentions do not survive in an earlier
    /// slot, fold their compact summary into the marker so no abstaining value's name is lost.
    fn install_exhaustion_marker(&mut self) {
        observation_contract! {
            rules: "-";
            collections: "field.coverage*2,field.incomplete*1";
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

    /// Record a coverage note. Exhausting the note budget is itself a budget exhaustion: the run is
    /// marked incomplete so it cannot pass silently, and the last slot is replaced with a
    /// deterministic truncation marker so the INCOMPLETE is always explained (H7).
    pub(crate) fn note(&mut self, message: String) {
        observation_contract! {
            rules: "-";
            collections: "field.coverage*3";
            scope: "report accumulator and emission budgets; no input definition collection";
            loss: "per-rule findings, total findings, or coverage-note budget";
            fallback: "preserve emitted evidence and record truncation/Incomplete; never supplies definition absence";
            package_loss: "independent";
        }

        if self.notes_exhausted || (self.coverage.len() >= self.limits.notes && !self.compact_coreprop_abstains()) {
            self.install_exhaustion_marker();
            return;
        }
        if self.coverage.len() >= self.limits.notes {
            self.install_exhaustion_marker();
            return;
        }
        self.coverage.push(message);
    }

    /// Record `COREPROP-TIMESTAMP` abstention coverage notes alongside their compact single-note
    /// summary. Below the note budget every per-bucket note is emitted in order; under pressure
    /// the group collapses to `summary` (1 slot) or folds into the surviving exhaustion marker so
    /// no abstaining timestamp value's name is lost and no later truncation disclosure is displaced.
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
        if self.notes_exhausted || self.coverage.len() >= self.limits.notes {
            self.coreprop_abstains = Some(CorepropAbstainNotes { slot_start: None, slot_count: 0, summary });
            self.install_exhaustion_marker();
            return;
        }
        let start = self.coverage.len();
        if start.saturating_add(notes.len()) <= self.limits.notes {
            let slot_count = notes.len();
            self.coverage.extend(notes.iter_mut().map(std::mem::take));
            self.coreprop_abstains = Some(CorepropAbstainNotes { slot_start: Some(start), slot_count, summary });
        } else {
            self.coverage.push(summary.clone());
            self.coreprop_abstains = Some(CorepropAbstainNotes { slot_start: Some(start), slot_count: 1, summary });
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
            collections: "field.checks*1,field.coverage*1,field.findings*3,field.incomplete*1";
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
        let verdict = if failed {
            Verdict::Fail
        } else if self.incomplete {
            Verdict::Incomplete
        } else {
            Verdict::Pass
        };
        Report {
            verdict,
            findings_view: ReportFindings { findings: Findings(self.findings) },
            coverage_notes: self.coverage,
            checks_run: self.checks,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        Acc, DoctypeScanCache, EntityThenPeReachability, SelectedDoctypeGrade, check_document, classify_doctype_entry, entity_then_pe_reach_probe,
        package, resolve_doctype_cell, scan, select_doctype_grade,
    };

    /// Independently written per-role production expectations for the two M1-gated
    /// `EntityThenParameterEntity` roles (DESIGN-v4 A5 / Amendment 3(b)). Both stay Held (`false`)
    /// until their respective M1 grids clear and all B2 conditions are met; never read from
    /// [`DOCTYPE_CELLS`].
    const MAIN_DOCUMENT_CELL_EXPECTED_ACTIVE: bool = false;
    const CUSTOM_XML_ITEM_CELL_EXPECTED_ACTIVE: bool = false;

    const fn expected_entity_pe_disposition(role: DoctypeRole) -> DoctypeDisposition {
        match role {
            DoctypeRole::MainDocument if MAIN_DOCUMENT_CELL_EXPECTED_ACTIVE => DoctypeDisposition::MeasuredAdverse,
            DoctypeRole::CustomXmlItem if CUSTOM_XML_ITEM_CELL_EXPECTED_ACTIVE => DoctypeDisposition::MeasuredAdverse,
            _ => DoctypeDisposition::UnmeasuredInterim,
        }
    }

    const fn expected_entity_pe_grade(active: bool) -> (Severity, Evidence, bool) {
        if active { GRADE_ERROR } else { GRADE_WARN }
    }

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
                InternalAttlist => EntityThenParameterEntity,
                EntityThenParameterEntity => ExternalSystem,
                ExternalSystem => ExternalPublic,
                ExternalPublic => return None,
            })
        })
    }

    #[test]
    fn doctype_cells_cover_every_role_and_form_once() {
        let mut seen = std::collections::HashSet::new();
        let (mut adverse, mut tolerated, mut unmeasured) = (0usize, 0usize, 0usize);
        for cell in DOCTYPE_CELLS {
            let key = (cell.role(), cell.form());
            assert!(seen.insert(key), "duplicate DOCTYPE_CELLS entry {} / {}", key.0 as u8, key.1 as u8);
            let expected = match cell.disposition() {
                DoctypeDisposition::MeasuredAdverse => {
                    adverse += 1;
                    (Severity::Error, Evidence::ByConstruction)
                }
                DoctypeDisposition::MeasuredTolerated => {
                    tolerated += 1;
                    (Severity::Warning, Evidence::ByConstruction)
                }
                DoctypeDisposition::UnmeasuredInterim => {
                    unmeasured += 1;
                    (Severity::Warning, Evidence::ByConstruction)
                }
            };
            assert_eq!((cell.severity(), cell.evidence()), expected, "{} / {}", key.0 as u8, key.1 as u8);
            if cell.form() == DoctypeFormKey::EntityThenParameterEntity {
                assert!(
                    cell.disposition() == expected_entity_pe_disposition(cell.role()),
                    "unexpected EntityThenParameterEntity disposition for role {}",
                    key.0 as u8
                );
            }
        }
        let active_entity_pe = usize::from(MAIN_DOCUMENT_CELL_EXPECTED_ACTIVE) + usize::from(CUSTOM_XML_ITEM_CELL_EXPECTED_ACTIVE);
        assert_eq!((DOCTYPE_CELLS.len(), adverse, tolerated, unmeasured), (175, 119 + active_entity_pe, 14, 42 - active_entity_pe));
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
        let mut cache = DoctypeScanCache::default();
        let main_role = classify_doctype_entry(&pkg, "word/document.xml", scan::DoctypeForm::InternalEntity, &mut cache);
        let layout_role = classify_doctype_entry(&pkg, "word/diagrams/layout1.xml", scan::DoctypeForm::InternalEntity, &mut cache);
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

        // EntityThenParameterEntity: production expectations are conditioned per role via the
        // explicit constants above, and simulated tables always set both dispositions explicitly.
        let orig_main_pe =
            resolve_doctype_cell(DOCTYPE_CELLS, Some(DoctypeRole::MainDocument), scan::DoctypeForm::EntityThenParameterEntity).unwrap();
        let orig_item_pe =
            resolve_doctype_cell(DOCTYPE_CELLS, Some(DoctypeRole::CustomXmlItem), scan::DoctypeForm::EntityThenParameterEntity).unwrap();
        let orig_layout_pe =
            resolve_doctype_cell(DOCTYPE_CELLS, Some(DoctypeRole::DiagramLayout), scan::DoctypeForm::EntityThenParameterEntity).unwrap();
        assert!(orig_main_pe.disposition() == expected_entity_pe_disposition(DoctypeRole::MainDocument));
        assert!(orig_item_pe.disposition() == expected_entity_pe_disposition(DoctypeRole::CustomXmlItem));
        assert!(orig_layout_pe.disposition() == DoctypeDisposition::UnmeasuredInterim);

        for (main_active, custom_active) in [(false, false), (true, false), (false, true), (true, true)] {
            let simulated = test_entity_pe_table(main_active, custom_active);
            let sim_main = resolve_doctype_cell(&simulated, Some(DoctypeRole::MainDocument), scan::DoctypeForm::EntityThenParameterEntity).unwrap();
            let sim_item = resolve_doctype_cell(&simulated, Some(DoctypeRole::CustomXmlItem), scan::DoctypeForm::EntityThenParameterEntity).unwrap();
            let sim_layout =
                resolve_doctype_cell(&simulated, Some(DoctypeRole::DiagramLayout), scan::DoctypeForm::EntityThenParameterEntity).unwrap();
            let want_main = if main_active { Severity::Error } else { Severity::Warning };
            let want_item = if custom_active { Severity::Error } else { Severity::Warning };
            assert_eq!((sim_main.severity(), sim_main.evidence()), (want_main, Evidence::ByConstruction));
            assert_eq!((sim_item.severity(), sim_item.evidence()), (want_item, Evidence::ByConstruction));
            assert_eq!((sim_layout.severity(), sim_layout.evidence()), (Severity::Warning, Evidence::ByConstruction));
        }
    }

    const TEST_W_NS: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
    const TEST_R_NS: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
    const TEST_CT_BASE: &str = concat!(
        r#"<?xml version="1.0" encoding="UTF-8"?>"#,
        r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">"#,
        r#"<Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>"#,
        r#"<Default Extension="xml" ContentType="application/xml"/>"#,
        r#"<Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>"#,
        r#"</Types>"#,
    );
    const TEST_CT_FOOTNOTES: &str = concat!(
        r#"<?xml version="1.0" encoding="UTF-8"?>"#,
        r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">"#,
        r#"<Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>"#,
        r#"<Default Extension="xml" ContentType="application/xml"/>"#,
        r#"<Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>"#,
        r#"<Override PartName="/word/footnotes.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.footnotes+xml"/>"#,
        r#"</Types>"#,
    );
    const TEST_CT_HEADER: &str = concat!(
        r#"<?xml version="1.0" encoding="UTF-8"?>"#,
        r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">"#,
        r#"<Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>"#,
        r#"<Default Extension="xml" ContentType="application/xml"/>"#,
        r#"<Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>"#,
        r#"<Override PartName="/word/header1.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.header+xml"/>"#,
        r#"</Types>"#,
    );
    const TEST_ROOT_RELS: &str = concat!(
        r#"<?xml version="1.0" encoding="UTF-8"?>"#,
        r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">"#,
        r#"<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>"#,
        r#"</Relationships>"#,
    );
    const TEST_CLEAN_MAIN: &str = r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p><w:r><w:t>hello</w:t></w:r></w:p></w:body></w:document>"#;
    const TEST_FOOTNOTES_XML: &str = r#"<w:footnotes xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"/>"#;
    const TEST_HEADER_XML: &str = r#"<w:hdr xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:p/></w:hdr>"#;
    const TEST_S3_FN_RELS: &str = concat!(
        r#"<?xml version="1.0" encoding="UTF-8"?>"#,
        r#"<!DOCTYPE Relationships [<!ENTITY txt "]]>">]>"#,
        r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">&txt;</Relationships>"#,
    );
    const TEST_CUSTOM_XML_REL: &str = r#"<Relationship Id="rC1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/customXml" Target="../customXml/item1.xml"/>"#;
    const TEST_FOOTNOTES_REL: &str =
        r#"<Relationship Id="rF1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/footnotes" Target="footnotes.xml"/>"#;
    const TEST_HEADER_REL: &str =
        r#"<Relationship Id="rH1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/header" Target="header1.xml"/>"#;

    const GRADE_ERROR: (Severity, Evidence, bool) = (Severity::Error, Evidence::ByConstruction, true);
    const GRADE_WARN: (Severity, Evidence, bool) = (Severity::Warning, Evidence::ByConstruction, false);

    /// Build a test-only copy of [`DOCTYPE_CELLS`] with BOTH `MainDocument` and `CustomXmlItem`
    /// dispositions set explicitly for `EntityThenParameterEntity` (never inheriting from
    /// [`DOCTYPE_CELLS`]). Never modifies [`DOCTYPE_CELLS`].
    fn test_entity_pe_table(main_active: bool, custom_xml_active: bool) -> Vec<DoctypeCell> {
        DOCTYPE_CELLS
            .iter()
            .map(|cell| match (cell.role, cell.form) {
                (DoctypeRole::MainDocument, DoctypeFormKey::EntityThenParameterEntity) => {
                    if main_active {
                        doctype_adverse(cell.role, cell.form)
                    } else {
                        doctype_unmeasured(cell.role, cell.form)
                    }
                }
                (DoctypeRole::CustomXmlItem, DoctypeFormKey::EntityThenParameterEntity) => {
                    if custom_xml_active {
                        doctype_adverse(cell.role, cell.form)
                    } else {
                        doctype_unmeasured(cell.role, cell.form)
                    }
                }
                _ => {
                    DoctypeCell { role: cell.role, form: cell.form, disposition: cell.disposition, severity: cell.severity, evidence: cell.evidence }
                }
            })
            .collect()
    }

    fn test_zip_pkg(files: &[(&str, &str)]) -> Vec<u8> {
        let mut buf = std::io::Cursor::new(Vec::new());
        {
            let mut z = zip::ZipWriter::new(&mut buf);
            let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
            for &(name, body) in files {
                z.start_file(name, opts).unwrap();
                std::io::Write::write_all(&mut z, body.as_bytes()).unwrap();
            }
            z.finish().unwrap();
        }
        buf.into_inner()
    }

    fn replace_same_len(data: &[u8], from: &[u8], to: &[u8]) -> Vec<u8> {
        assert_eq!(from.len(), to.len(), "replacement must preserve length");
        let mut out = Vec::with_capacity(data.len());
        let mut i = 0;
        while i < data.len() {
            if data[i..].starts_with(from) {
                out.extend_from_slice(to);
                i += from.len();
            } else {
                out.push(data[i]);
                i += 1;
            }
        }
        out
    }

    fn check_doctypes_with_test_table(table: &[DoctypeCell], pkg: &package::Package, acc: &mut Acc) {
        acc.ran(XML_DOCTYPE_ID);
        let mut cache = DoctypeScanCache::default();
        for entry in pkg.entries.iter().filter(|entry| !entry.is_dir && package::is_xml_part(pkg, &entry.name)) {
            let declared = match entry.decoded.as_deref() {
                Some(text) => scan::doctype_in_prolog(text),
                None if matches!(entry.decode_error, Some(scan::DecodeError::Malformed(_))) => {
                    entry.bytes.as_deref().and_then(scan::decoded_prefix).and_then(|text| scan::doctype_in_prolog(&text))
                }
                None => None,
            };
            if let Some(form) = declared {
                let role = classify_doctype_entry(pkg, &entry.name, form, &mut cache);
                let message = format!("{} contains a DOCTYPE declaration", entry.name);
                match select_doctype_grade(table, pkg, entry, form, role, &mut cache, acc.limits) {
                    SelectedDoctypeGrade::Cell(cell, suffix) => {
                        if !acc.absence_suppressed(XML_DOCTYPE_ID, cell.severity()) && acc.allow(XML_DOCTYPE_ID) {
                            let full_msg = if suffix { format!("{message}; see corpus/EVIDENCE.md for measured outcomes") } else { message };
                            acc.findings.push(Finding {
                                rule: XML_DOCTYPE_ID,
                                severity: cell.severity(),
                                evidence: cell.evidence(),
                                part: Some(entry.name.clone()),
                                message: full_msg,
                            });
                        }
                    }
                    SelectedDoctypeGrade::Unmeasured => {
                        acc.add_graded(&XML_DOCTYPE_UNMEASURED, Some(entry.name.clone()), message);
                    }
                }
            }
        }
    }

    fn validate_bytes_with_doctype_table(bytes: &[u8], limits: Limits, table: &[DoctypeCell]) -> Report {
        let mut acc = Acc::with_limits(limits);
        if bytes.len() > limits.input_bytes {
            acc.note(format!("the input is {} bytes, over the {}-byte examination limit; it was not examined", bytes.len(), limits.input_bytes));
            acc.set_incomplete();
            return acc.finish();
        }
        let Some(pkg) = package::load(bytes, &mut acc) else {
            return acc.finish();
        };
        check_doctypes_with_test_table(table, &pkg, &mut acc);
        check_document(&pkg, &mut acc);
        acc.finish()
    }

    fn doctype_grade_in_report(report: &Report, part: &str) -> (Severity, Evidence, bool) {
        let findings: Vec<_> = report.findings.iter().filter(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some(part)).collect();
        assert_eq!(findings.len(), 1, "expected one XML-DOCTYPE finding on {part}: {report:?}");
        let f = findings[0];
        (f.severity, f.evidence, f.message.contains("see corpus/EVIDENCE.md"))
    }

    fn test_rels_xml(inner: &str) -> String {
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">{inner}</Relationships>"#
        )
    }

    fn test_main_pkg(doc_xml: &str) -> Vec<u8> {
        test_zip_pkg(&[("[Content_Types].xml", TEST_CT_BASE), ("_rels/.rels", TEST_ROOT_RELS), ("word/document.xml", doc_xml)])
    }

    fn test_custom_xml_pkg(item_xml: &str) -> Vec<u8> {
        let rels = test_rels_xml(TEST_CUSTOM_XML_REL);
        test_zip_pkg(&[
            ("[Content_Types].xml", TEST_CT_BASE),
            ("_rels/.rels", TEST_ROOT_RELS),
            ("word/document.xml", TEST_CLEAN_MAIN),
            ("word/_rels/document.xml.rels", &rels),
            ("customXml/item1.xml", item_xml),
        ])
    }

    fn grade_part_with_table(table: &[DoctypeCell], bytes: &[u8], part: &str) -> (Severity, Evidence, bool) {
        let mut acc = Acc::default();
        let pkg = package::load(bytes, &mut acc).unwrap();
        let entry = pkg.entries.iter().find(|e| e.name == part).unwrap();
        let form = scan::doctype_in_prolog(entry.decoded.as_deref().unwrap()).unwrap();
        let mut cache = DoctypeScanCache::default();
        let role = classify_doctype_entry(&pkg, &entry.name, form, &mut cache);
        match select_doctype_grade(table, &pkg, entry, form, role, &mut cache, Limits::default()) {
            SelectedDoctypeGrade::Cell(cell, suffix) => (cell.severity(), cell.evidence(), suffix),
            SelectedDoctypeGrade::Unmeasured => (XML_DOCTYPE_UNMEASURED.severity(), XML_DOCTYPE_UNMEASURED.evidence(), false),
        }
    }

    fn has_direct_custom_xml_link(rp: &package::RelsPart, target: &str) -> bool {
        rp.rels.iter().any(|r| {
            r.target_mode == package::TargetMode::Internal
                && r.role.kind() == Some("customXml")
                && r.target_abs.as_deref().is_some_and(|t| t.eq_ignore_ascii_case(target))
        })
    }

    /// DESIGN-v4 B4 / Amendment 3(b) / Build-review Minor 1: production expectations are
    /// conditioned per role, and simulated tables explicitly set both dispositions across all
    /// four combinations — verifying either role can be held independently including both unused
    /// `]]>` cases and `T6`.
    #[test]
    fn entity_then_pe_inactive_role_warns_including_t6() {
        let main_cdend_unused = r#"<!DOCTYPE w:document [<!ENTITY txt "]]>"><!ENTITY % pe "x">]><w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p><w:r><w:t>hello</w:t></w:r></w:p></w:body></w:document>"#;
        let item_cdend_unused = r#"<!DOCTYPE r [<!ENTITY txt "]]>"><!ENTITY % pe "x">]><r>hello</r>"#;
        let item_s2a = r#"<!DOCTYPE r [<!ENTITY txt "]]>"><!ENTITY % pe "x">]><r>&txt;</r>"#;
        let t6_rels = test_rels_xml(&format!("{TEST_FOOTNOTES_REL}{TEST_CUSTOM_XML_REL}"));

        let main_bytes = test_main_pkg(main_cdend_unused);
        let item_bytes = test_custom_xml_pkg(item_cdend_unused);
        let t6_bytes = test_zip_pkg(&[
            ("[Content_Types].xml", TEST_CT_FOOTNOTES),
            ("_rels/.rels", TEST_ROOT_RELS),
            ("word/document.xml", TEST_CLEAN_MAIN),
            ("word/_rels/document.xml.rels", &t6_rels),
            ("word/footnotes.xml", TEST_FOOTNOTES_XML),
            ("word/_rels/footnotes.xml.rels", TEST_S3_FN_RELS),
            ("customXml/item1.xml", item_s2a),
        ]);

        // Production table: expectations conditioned per role.
        let prod_main = expected_entity_pe_grade(MAIN_DOCUMENT_CELL_EXPECTED_ACTIVE);
        let prod_custom = expected_entity_pe_grade(CUSTOM_XML_ITEM_CELL_EXPECTED_ACTIVE);
        assert_eq!(grade_part_with_table(DOCTYPE_CELLS, &main_bytes, "word/document.xml"), prod_main);
        assert_eq!(grade_part_with_table(DOCTYPE_CELLS, &item_bytes, "customXml/item1.xml"), prod_custom);
        assert_eq!(grade_part_with_table(DOCTYPE_CELLS, &t6_bytes, "customXml/item1.xml"), prod_custom);

        // All four explicit simulated combinations.
        for (main_active, custom_active) in [(false, false), (true, false), (false, true), (true, true)] {
            let simulated = test_entity_pe_table(main_active, custom_active);
            assert_eq!(grade_part_with_table(&simulated, &main_bytes, "word/document.xml"), expected_entity_pe_grade(main_active));
            assert_eq!(grade_part_with_table(&simulated, &item_bytes, "customXml/item1.xml"), expected_entity_pe_grade(custom_active));
            assert_eq!(grade_part_with_table(&simulated, &t6_bytes, "customXml/item1.xml"), expected_entity_pe_grade(custom_active));
        }
    }

    /// DESIGN-v4 §3.3 tests 2, 4, and 6 (M1 four variants, ordinary `&gt;` in attribute, and
    /// row 43 assembled `]]>`) verified against both shipped `DOCTYPE_CELLS` (Held) and
    /// test-only per-role Active tables.
    #[test]
    fn entity_then_pe_active_table_m1_variants_predefined_attr_and_row43() {
        let main_active = test_entity_pe_table(true, false);
        let custom_active = test_entity_pe_table(false, true);

        let main_cases = [
            format!(
                r#"<!DOCTYPE w:document [<!ENTITY txt "]]>"><!ENTITY % pe "x">]><w:document xmlns:w="{TEST_W_NS}"><w:body><w:p><w:r><w:t>&txt;</w:t></w:r></w:p></w:body></w:document>"#
            ),
            format!(
                r#"<!DOCTYPE w:document [<!ENTITY txt "hello"><!ENTITY % pe "x">]><w:document xmlns:w="{TEST_W_NS}"><w:body><w:p><w:r><w:t>&txt;</w:t></w:r></w:p></w:body></w:document>"#
            ),
            format!(
                r#"<!DOCTYPE w:document [<!ENTITY txt "]]>"><!ENTITY % pe "x">]><w:document xmlns:w="{TEST_W_NS}"><w:body><w:p><w:r><w:t>hello</w:t></w:r></w:p></w:body></w:document>"#
            ),
            format!(
                r#"<!DOCTYPE w:document [<!ENTITY txt "hello"><!ENTITY % pe "x">]><w:document xmlns:w="{TEST_W_NS}"><w:body><w:p><w:r><w:t>hello</w:t></w:r></w:p></w:body></w:document>"#
            ),
            format!(
                r#"<!DOCTYPE w:document [<!ENTITY txt "hello"><!ENTITY % pe "x">]><w:document xmlns:w="{TEST_W_NS}"><w:body><w:sdt><w:sdtPr><w:tag w:val="a&gt;b&amp;&#65;"/></w:sdtPr><w:sdtContent><w:p><w:r><w:t>&txt;</w:t></w:r></w:p></w:sdtContent></w:sdt></w:body></w:document>"#
            ),
            // Row 43 (A9): assembled `]]>` inherits the role's cell.
            format!(
                r#"<!DOCTYPE w:document [<!ENTITY txt "]]"><!ENTITY % pe "x">]><w:document xmlns:w="{TEST_W_NS}"><w:body><w:p><w:r><w:t>&txt;></w:t></w:r></w:p></w:body></w:document>"#
            ),
        ];
        for xml in &main_cases {
            let bytes = test_main_pkg(xml);
            assert_eq!(
                grade_part_with_table(DOCTYPE_CELLS, &bytes, "word/document.xml"),
                expected_entity_pe_grade(MAIN_DOCUMENT_CELL_EXPECTED_ACTIVE),
                "{xml}"
            );
            assert_eq!(grade_part_with_table(&main_active, &bytes, "word/document.xml"), GRADE_ERROR, "{xml}");
            assert_eq!(grade_part_with_table(&custom_active, &bytes, "word/document.xml"), GRADE_WARN, "{xml}");
        }

        let item_cases = [
            r#"<!DOCTYPE r [<!ENTITY txt "]]>"><!ENTITY % pe "x">]><r>&txt;</r>"#,
            r#"<!DOCTYPE r [<!ENTITY txt "hello"><!ENTITY % pe "x">]><r>&txt;</r>"#,
            r#"<!DOCTYPE r [<!ENTITY txt "]]>"><!ENTITY % pe "x">]><r>hello</r>"#,
            r#"<!DOCTYPE r [<!ENTITY txt "hello"><!ENTITY % pe "x">]><r>hello</r>"#,
            r#"<!DOCTYPE r [<!ENTITY txt "hello"><!ENTITY % pe "x">]><r a="a&gt;b&amp;&#65;">&txt;</r>"#,
            // Row 43 (A9): assembled `]]>` inherits the role's cell.
            r#"<!DOCTYPE r [<!ENTITY txt "]]"><!ENTITY % pe "x">]><r>&txt;></r>"#,
        ];
        for xml in item_cases {
            let bytes = test_custom_xml_pkg(xml);
            assert_eq!(
                grade_part_with_table(DOCTYPE_CELLS, &bytes, "customXml/item1.xml"),
                expected_entity_pe_grade(CUSTOM_XML_ITEM_CELL_EXPECTED_ACTIVE),
                "{xml}"
            );
            assert_eq!(grade_part_with_table(&custom_active, &bytes, "customXml/item1.xml"), GRADE_ERROR, "{xml}");
            assert_eq!(grade_part_with_table(&main_active, &bytes, "customXml/item1.xml"), GRADE_WARN, "{xml}");
        }
    }

    /// DESIGN-v4 §3.3 test 3 + A1: excluded subset forms, attribute-only/mixed uses, and
    /// predefined-name declarations all keep `Warning` even when both roles are Active in the
    /// test-only table.
    #[test]
    fn entity_then_pe_active_table_withholds_excluded_forms_uses_and_predefined_names() {
        let both_active = test_entity_pe_table(true, true);

        let excluded_subsets = [
            (r#"[<!ENTITY txt "]]>"><!ENTITY g2 "y"><!ENTITY % pe "x">]"#, "&txt;"),
            (r#"[<!ENTITY txt "]]>"><!ENTITY % pe "x"><!ENTITY % pe2 "y">]"#, "&txt;"),
            (r#"[<!ENTITY % pe "x"><!ENTITY txt "]]>">]"#, "&txt;"),
            (r#"[<!ENTITY txt "]]>"><!ENTITY % pe "x"><!ENTITY g2 "y">]"#, "&txt;"),
            (r#"[<!ENTITY txt "]]>"><!ENTITY % pe "x">%pe;]"#, "&txt;"),
            (r#"[<!ENTITY txt "]]>"><!-- note --><!ENTITY % pe "x">]"#, "&txt;"),
            (r#"[<!ENTITY txt "%pe;"><!ENTITY % pe "x">]"#, "&txt;"),
            (r#"[<!ENTITY txt "<x/>"><!ENTITY % pe "x">]"#, "hello"),
            (r#"[<!ENTITY txt "&#65;"><!ENTITY % pe "x">]"#, "hello"),
        ];
        for (subset, text) in excluded_subsets {
            let main_xml = format!(
                r#"<!DOCTYPE w:document {subset}><w:document xmlns:w="{TEST_W_NS}"><w:body><w:p><w:r><w:t>{text}</w:t></w:r></w:p></w:body></w:document>"#
            );
            let item_xml = format!(r#"<!DOCTYPE r {subset}><r>{text}</r>"#);
            assert_eq!(grade_part_with_table(&both_active, &test_main_pkg(&main_xml), "word/document.xml"), GRADE_WARN, "main {subset}");
            assert_eq!(grade_part_with_table(&both_active, &test_custom_xml_pkg(&item_xml), "customXml/item1.xml"), GRADE_WARN, "item {subset}");
        }

        // Attribute-only and mixed uses (both reading orders, both plain texts).
        for lit in ["hello", "]]>"] {
            let main_attr = [
                format!(
                    r#"<!DOCTYPE w:document [<!ENTITY txt "{lit}"><!ENTITY % pe "x">]><w:document xmlns:w="{TEST_W_NS}"><w:body><w:sdt><w:sdtPr><w:tag w:val="&txt;"/></w:sdtPr><w:sdtContent><w:p><w:r><w:t>hello</w:t></w:r></w:p></w:sdtContent></w:sdt></w:body></w:document>"#
                ),
                format!(
                    r#"<!DOCTYPE w:document [<!ENTITY txt "{lit}"><!ENTITY % pe "x">]><w:document xmlns:w="{TEST_W_NS}"><w:body><w:sdt><w:sdtPr><w:tag w:val="&txt;"/></w:sdtPr><w:sdtContent><w:p><w:r><w:t>&txt;</w:t></w:r></w:p></w:sdtContent></w:sdt></w:body></w:document>"#
                ),
                format!(
                    r#"<!DOCTYPE w:document [<!ENTITY txt "{lit}"><!ENTITY % pe "x">]><w:document xmlns:w="{TEST_W_NS}"><w:body><w:p><w:r><w:t>&txt;</w:t></w:r></w:p><w:sdt><w:sdtPr><w:tag w:val="&txt;"/></w:sdtPr><w:sdtContent><w:p><w:r><w:t>ok</w:t></w:r></w:p></w:sdtContent></w:sdt></w:body></w:document>"#
                ),
            ];
            for xml in &main_attr {
                assert_eq!(grade_part_with_table(&both_active, &test_main_pkg(xml), "word/document.xml"), GRADE_WARN, "main attr {lit}");
            }
            let item_attr = [
                format!(r#"<!DOCTYPE r [<!ENTITY txt "{lit}"><!ENTITY % pe "x">]><r a="&txt;">hello</r>"#),
                format!(r#"<!DOCTYPE r [<!ENTITY txt "{lit}"><!ENTITY % pe "x">]><r a="&txt;">&txt;</r>"#),
                format!(r#"<!DOCTYPE r [<!ENTITY txt "{lit}"><!ENTITY % pe "x">]><r>&txt;<c a="&txt;"/></r>"#),
            ];
            for xml in &item_attr {
                assert_eq!(grade_part_with_table(&both_active, &test_custom_xml_pkg(xml), "customXml/item1.xml"), GRADE_WARN, "item attr {lit}");
            }
        }

        // A1: predefined general entity names stay Warning in both roles (attr, content, unused).
        for name in ["amp", "lt", "gt", "quot", "apos"] {
            let main_pre = [
                format!(
                    r#"<!DOCTYPE w:document [<!ENTITY {name} "hello"><!ENTITY % pe "x">]><w:document xmlns:w="{TEST_W_NS}"><w:body><w:sdt><w:sdtPr><w:tag w:val="&{name};"/></w:sdtPr><w:sdtContent><w:p><w:r><w:t>hello</w:t></w:r></w:p></w:sdtContent></w:sdt></w:body></w:document>"#
                ),
                format!(
                    r#"<!DOCTYPE w:document [<!ENTITY {name} "hello"><!ENTITY % pe "x">]><w:document xmlns:w="{TEST_W_NS}"><w:body><w:p><w:r><w:t>&{name};</w:t></w:r></w:p></w:body></w:document>"#
                ),
                format!(
                    r#"<!DOCTYPE w:document [<!ENTITY {name} "hello"><!ENTITY % pe "x">]><w:document xmlns:w="{TEST_W_NS}"><w:body><w:p><w:r><w:t>hello</w:t></w:r></w:p></w:body></w:document>"#
                ),
            ];
            for xml in &main_pre {
                assert_eq!(grade_part_with_table(&both_active, &test_main_pkg(xml), "word/document.xml"), GRADE_WARN, "main predefined {name}");
            }
            let item_pre = [
                format!(r#"<!DOCTYPE r [<!ENTITY {name} "hello"><!ENTITY % pe "x">]><r a="&{name};">hello</r>"#),
                format!(r#"<!DOCTYPE r [<!ENTITY {name} "hello"><!ENTITY % pe "x">]><r>&{name};</r>"#),
                format!(r#"<!DOCTYPE r [<!ENTITY {name} "hello"><!ENTITY % pe "x">]><r>hello</r>"#),
            ];
            for xml in &item_pre {
                assert_eq!(
                    grade_part_with_table(&both_active, &test_custom_xml_pkg(xml), "customXml/item1.xml"),
                    GRADE_WARN,
                    "item predefined {name}"
                );
            }
        }
    }

    /// DESIGN-v4 A6 + §3.3 test 5: only a direct internal `customXml` link from the main part's
    /// own clean `.rels` qualifies `CustomXmlItem` when Active; T3, T7, T9 (clean footnotes),
    /// T11 (package root), and T14 (clean linked header) stay `Warning`, while T10 (T9 + direct
    /// link), T6, and T6-main grade `Error` under their role's test-only Active table.
    #[test]
    fn entity_then_pe_active_table_a6_direct_link_sources() {
        let custom_active = test_entity_pe_table(false, true);
        let main_active = test_entity_pe_table(true, false);
        let item_gp = r#"<!DOCTYPE r [<!ENTITY txt "]]>"><!ENTITY % pe "x">]><r>&txt;</r>"#;
        let main_gp = format!(
            r#"<!DOCTYPE w:document [<!ENTITY txt "]]>"><!ENTITY % pe "x">]><w:document xmlns:w="{TEST_W_NS}"><w:body><w:p><w:r><w:t>&txt;</w:t></w:r></w:p></w:body></w:document>"#
        );
        let doc_rels_fn = test_rels_xml(TEST_FOOTNOTES_REL);
        let doc_rels_fn_and_custom = test_rels_xml(&format!("{TEST_FOOTNOTES_REL}{TEST_CUSTOM_XML_REL}"));
        let doc_rels_hdr = test_rels_xml(TEST_HEADER_REL);
        let clean_item_rels = test_rels_xml(TEST_CUSTOM_XML_REL);

        // T3: unreached owner .rels -> Warning even with CustomXmlItem Active.
        let t3 = test_zip_pkg(&[
            ("[Content_Types].xml", TEST_CT_FOOTNOTES),
            ("_rels/.rels", TEST_ROOT_RELS),
            ("word/document.xml", TEST_CLEAN_MAIN),
            ("word/_rels/document.xml.rels", &doc_rels_fn),
            ("word/footnotes.xml", TEST_FOOTNOTES_XML),
            ("word/_rels/footnotes.xml.rels", TEST_S3_FN_RELS),
            ("word/unreached.xml", "<u/>"),
            ("word/_rels/unreached.xml.rels", &clean_item_rels),
            ("customXml/item1.xml", item_gp),
        ]);
        assert_eq!(grade_part_with_table(&custom_active, &t3, "customXml/item1.xml"), GRADE_WARN);

        // T7: item linked only from s3's DOCTYPE-bearing footnotes.xml.rels -> Warning.
        for text in ["]]>", "hello"] {
            let fn_rels = format!(
                r#"<?xml version="1.0" encoding="UTF-8"?><!DOCTYPE Relationships [<!ENTITY txt "{text}">]><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">&txt;{TEST_CUSTOM_XML_REL}</Relationships>"#
            );
            let t7 = test_zip_pkg(&[
                ("[Content_Types].xml", TEST_CT_FOOTNOTES),
                ("_rels/.rels", TEST_ROOT_RELS),
                ("word/document.xml", TEST_CLEAN_MAIN),
                ("word/_rels/document.xml.rels", &doc_rels_fn),
                ("word/footnotes.xml", TEST_FOOTNOTES_XML),
                ("word/_rels/footnotes.xml.rels", &fn_rels),
                ("customXml/item1.xml", item_gp),
            ]);
            assert_eq!(grade_part_with_table(&custom_active, &t7, "customXml/item1.xml"), GRADE_WARN);
        }

        // T9: item linked only from clean, complete footnotes.xml.rels -> Warning (A6).
        let t9 = test_zip_pkg(&[
            ("[Content_Types].xml", TEST_CT_FOOTNOTES),
            ("_rels/.rels", TEST_ROOT_RELS),
            ("word/document.xml", TEST_CLEAN_MAIN),
            ("word/_rels/document.xml.rels", &doc_rels_fn),
            ("word/footnotes.xml", TEST_FOOTNOTES_XML),
            ("word/_rels/footnotes.xml.rels", &clean_item_rels),
            ("customXml/item1.xml", item_gp),
        ]);
        assert_eq!(grade_part_with_table(&custom_active, &t9, "customXml/item1.xml"), GRADE_WARN);

        // T10: T9 plus the direct link from word/_rels/document.xml.rels -> Error when Active, Warning when Held.
        let t10 = test_zip_pkg(&[
            ("[Content_Types].xml", TEST_CT_FOOTNOTES),
            ("_rels/.rels", TEST_ROOT_RELS),
            ("word/document.xml", TEST_CLEAN_MAIN),
            ("word/_rels/document.xml.rels", &doc_rels_fn_and_custom),
            ("word/footnotes.xml", TEST_FOOTNOTES_XML),
            ("word/_rels/footnotes.xml.rels", &clean_item_rels),
            ("customXml/item1.xml", item_gp),
        ]);
        assert_eq!(grade_part_with_table(DOCTYPE_CELLS, &t10, "customXml/item1.xml"), expected_entity_pe_grade(CUSTOM_XML_ITEM_CELL_EXPECTED_ACTIVE));
        assert_eq!(grade_part_with_table(&custom_active, &t10, "customXml/item1.xml"), GRADE_ERROR);

        // T11: item linked only from _rels/.rels -> Warning (A6).
        let root_with_custom = test_rels_xml(&format!(
            r#"<Relationship Id="rId1" Type="{TEST_R_NS}/officeDocument" Target="word/document.xml"/><Relationship Id="rC1" Type="{TEST_R_NS}/customXml" Target="customXml/item1.xml"/>"#
        ));
        let t11 = test_zip_pkg(&[
            ("[Content_Types].xml", TEST_CT_BASE),
            ("_rels/.rels", &root_with_custom),
            ("word/document.xml", TEST_CLEAN_MAIN),
            ("customXml/item1.xml", item_gp),
        ]);
        assert_eq!(grade_part_with_table(&custom_active, &t11, "customXml/item1.xml"), GRADE_WARN);

        // T14: item linked only from a linked header's clean .rels -> Warning (A6).
        let t14 = test_zip_pkg(&[
            ("[Content_Types].xml", TEST_CT_HEADER),
            ("_rels/.rels", TEST_ROOT_RELS),
            ("word/document.xml", TEST_CLEAN_MAIN),
            ("word/_rels/document.xml.rels", &doc_rels_hdr),
            ("word/header1.xml", TEST_HEADER_XML),
            ("word/_rels/header1.xml.rels", &clean_item_rels),
            ("customXml/item1.xml", item_gp),
        ]);
        assert_eq!(grade_part_with_table(&custom_active, &t14, "customXml/item1.xml"), GRADE_WARN);

        // T6-main: s3 + main [G P] -> Error when MainDocument Active, Warning when Held.
        let t6_main = test_zip_pkg(&[
            ("[Content_Types].xml", TEST_CT_FOOTNOTES),
            ("_rels/.rels", TEST_ROOT_RELS),
            ("word/document.xml", &main_gp),
            ("word/_rels/document.xml.rels", &doc_rels_fn),
            ("word/footnotes.xml", TEST_FOOTNOTES_XML),
            ("word/_rels/footnotes.xml.rels", TEST_S3_FN_RELS),
        ]);
        assert_eq!(grade_part_with_table(DOCTYPE_CELLS, &t6_main, "word/document.xml"), expected_entity_pe_grade(MAIN_DOCUMENT_CELL_EXPECTED_ACTIVE));
        assert_eq!(grade_part_with_table(&main_active, &t6_main, "word/document.xml"), GRADE_ERROR);
    }

    /// DESIGN-v4 A8 + §3.3 test 5 + REVIEW-DELTA-V4 Minor 2: isolate DOCTYPE and completeness
    /// checks on BOTH `word/_rels/document.xml.rels` (T8, T12 vs s2a) and `_rels/.rels` (T13,
    /// T13-on-s2a, and DOCTYPE-free incomplete root for both roles), asserting the setup invariants
    /// (`pkg.main` resolved, `inventory_complete`/`incomplete`, and retained direct item link).
    #[test]
    fn entity_then_pe_active_table_a8_clean_list_isolation_for_main_and_root_rels() {
        let custom_active = test_entity_pe_table(false, true);
        let main_active = test_entity_pe_table(true, false);
        let item_gp = r#"<!DOCTYPE r [<!ENTITY txt "]]>"><!ENTITY % pe "x">]><r>&txt;</r>"#;
        let main_gp = format!(
            r#"<!DOCTYPE w:document [<!ENTITY txt "]]>"><!ENTITY % pe "x">]><w:document xmlns:w="{TEST_W_NS}"><w:body><w:p><w:r><w:t>&txt;</w:t></w:r></w:p></w:body></w:document>"#
        );
        let clean_main_rels = test_rels_xml(TEST_CUSTOM_XML_REL);

        // Clean counterparts (s2a and s2b) grade Error when their role is Active.
        let s2a = test_custom_xml_pkg(item_gp);
        let s2b = test_main_pkg(&main_gp);
        assert_eq!(grade_part_with_table(&custom_active, &s2a, "customXml/item1.xml"), GRADE_ERROR);
        assert_eq!(grade_part_with_table(&main_active, &s2b, "word/document.xml"), GRADE_ERROR);

        // T8 (A8): main's .rels is complete and holds the direct link, with an unused [G] DOCTYPE.
        let t8_rels = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?><!DOCTYPE Relationships [<!ENTITY note "hello">]><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">{TEST_CUSTOM_XML_REL}</Relationships>"#
        );
        let t8 = test_zip_pkg(&[
            ("[Content_Types].xml", TEST_CT_BASE),
            ("_rels/.rels", TEST_ROOT_RELS),
            ("word/document.xml", TEST_CLEAN_MAIN),
            ("word/_rels/document.xml.rels", &t8_rels),
            ("customXml/item1.xml", item_gp),
        ]);
        let mut acc = Acc::default();
        let t8_pkg = package::load(&t8, &mut acc).unwrap();
        let t8_rp = package::rels_part(&t8_pkg, "word/_rels/document.xml.rels").unwrap();
        assert!(t8_rp.inventory_complete && !t8_rp.incomplete, "T8 main .rels must be read in full");
        assert!(has_direct_custom_xml_link(t8_rp, "customXml/item1.xml"), "T8 must retain direct customXml link");
        assert_eq!(grade_part_with_table(&custom_active, &t8, "customXml/item1.xml"), GRADE_WARN);

        // T12 (A8 + Minor 2): DOCTYPE-free main .rels with literal `]]>` AFTER the link.
        let t12_rels = test_rels_xml(&format!("{TEST_CUSTOM_XML_REL}]]>"));
        let t12 = test_zip_pkg(&[
            ("[Content_Types].xml", TEST_CT_BASE),
            ("_rels/.rels", TEST_ROOT_RELS),
            ("word/document.xml", TEST_CLEAN_MAIN),
            ("word/_rels/document.xml.rels", &t12_rels),
            ("customXml/item1.xml", item_gp),
        ]);
        let mut acc = Acc::default();
        let t12_pkg = package::load(&t12, &mut acc).unwrap();
        let t12_rp = package::rels_part(&t12_pkg, "word/_rels/document.xml.rels").unwrap();
        assert!(!t12_rp.inventory_complete && !t12_rp.incomplete, "T12 main .rels must have incomplete inventory");
        assert!(has_direct_custom_xml_link(t12_rp, "customXml/item1.xml"), "T12 must still retain direct customXml link");
        assert_eq!(grade_part_with_table(&custom_active, &t12, "customXml/item1.xml"), GRADE_WARN);

        // T13 (main) and T13-on-s2a (customXml, Minor 2): complete _rels/.rels with unused [G] DOCTYPE.
        let dtd_root_rels = concat!(
            r#"<?xml version="1.0" encoding="UTF-8"?>"#,
            r#"<!DOCTYPE Relationships [<!ENTITY note "hello">]>"#,
            r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">"#,
            r#"<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>"#,
            r#"</Relationships>"#,
        );
        let t13_main = test_zip_pkg(&[("[Content_Types].xml", TEST_CT_BASE), ("_rels/.rels", dtd_root_rels), ("word/document.xml", &main_gp)]);
        let t13_item = test_zip_pkg(&[
            ("[Content_Types].xml", TEST_CT_BASE),
            ("_rels/.rels", dtd_root_rels),
            ("word/document.xml", TEST_CLEAN_MAIN),
            ("word/_rels/document.xml.rels", &clean_main_rels),
            ("customXml/item1.xml", item_gp),
        ]);
        let mut acc = Acc::default();
        let t13_pkg = package::load(&t13_item, &mut acc).unwrap();
        assert!(matches!(&t13_pkg.main, crate::Resolution::One(m) if m == "word/document.xml"));
        let t13_root = package::rels_part(&t13_pkg, "_rels/.rels").unwrap();
        let t13_main_rp = package::rels_part(&t13_pkg, "word/_rels/document.xml.rels").unwrap();
        assert!(t13_root.inventory_complete && !t13_root.incomplete);
        assert!(t13_main_rp.inventory_complete && !t13_main_rp.incomplete && has_direct_custom_xml_link(t13_main_rp, "customXml/item1.xml"));
        assert_eq!(grade_part_with_table(&main_active, &t13_main, "word/document.xml"), GRADE_WARN);
        assert_eq!(grade_part_with_table(&custom_active, &t13_item, "customXml/item1.xml"), GRADE_WARN);

        // DOCTYPE-free incomplete _rels/.rels (Minor 2): literal `]]>` after officeDocument rel.
        let incomplete_root_rels =
            test_rels_xml(&format!(r#"<Relationship Id="rId1" Type="{TEST_R_NS}/officeDocument" Target="word/document.xml"/>]]>"#));
        let inc_root_main =
            test_zip_pkg(&[("[Content_Types].xml", TEST_CT_BASE), ("_rels/.rels", &incomplete_root_rels), ("word/document.xml", &main_gp)]);
        let inc_root_item = test_zip_pkg(&[
            ("[Content_Types].xml", TEST_CT_BASE),
            ("_rels/.rels", &incomplete_root_rels),
            ("word/document.xml", TEST_CLEAN_MAIN),
            ("word/_rels/document.xml.rels", &clean_main_rels),
            ("customXml/item1.xml", item_gp),
        ]);
        let mut acc = Acc::default();
        let inc_pkg = package::load(&inc_root_item, &mut acc).unwrap();
        assert!(matches!(&inc_pkg.main, crate::Resolution::One(m) if m == "word/document.xml"), "incomplete root must still resolve main");
        let inc_root_rp = package::rels_part(&inc_pkg, "_rels/.rels").unwrap();
        let inc_main_rp = package::rels_part(&inc_pkg, "word/_rels/document.xml.rels").unwrap();
        assert!(!inc_root_rp.inventory_complete && !inc_root_rp.incomplete);
        assert!(inc_main_rp.inventory_complete && !inc_main_rp.incomplete && has_direct_custom_xml_link(inc_main_rp, "customXml/item1.xml"));
        assert_eq!(grade_part_with_table(&main_active, &inc_root_main, "word/document.xml"), GRADE_WARN);
        assert_eq!(grade_part_with_table(&custom_active, &inc_root_item, "customXml/item1.xml"), GRADE_WARN);
    }

    /// Build-review Major 1 (item a): hidden central-directory duplicates past the directory
    /// budget (`directory_truncated = true`) and entry-count caps (`entries_truncated = true`,
    /// including `item%201.xml` vs `item 1.xml`) must withhold `EntityThenParameterEntity` even
    /// when `CustomXmlItem` is Active, while T6 (only unrelated `footnotes.xml.rels` lost) stays
    /// positive and complete-directory unrelated duplicates remain eligible.
    #[test]
    fn entity_then_pe_withholds_on_hidden_duplicates_and_truncated_archive_discovery() {
        let custom_active = test_entity_pe_table(false, true);
        let item_gp = r#"<!DOCTYPE r [<!ENTITY txt "]]>"><!ENTITY % pe "x">]><r>&txt;</r>"#;
        let linking_rels = test_rels_xml(TEST_CUSTOM_XML_REL);
        let empty_rels = test_rels_xml("");

        // Hidden duplicate of `word/_rels/document.xml.rels` past a 5-record directory cap
        // (`zip.len() == 5 == limits.entries`, `dir.total == 6`, so `directory_truncated == true`
        // while `entries_truncated == false` and `identity_incomplete == false`), in both orders.
        for swap in [false, true] {
            let (first, second) = if swap { (&empty_rels, &linking_rels) } else { (&linking_rels, &empty_rels) };
            let zip = replace_same_len(
                &test_zip_pkg(&[
                    ("[Content_Types].xml", TEST_CT_BASE),
                    ("_rels/.rels", TEST_ROOT_RELS),
                    ("word/document.xml", TEST_CLEAN_MAIN),
                    ("word/_rels/document.xml.rels", first),
                    ("customXml/item1.xml", item_gp),
                    ("word/_rels/xocument.xml.rels", second),
                ]),
                b"word/_rels/xocument.xml.rels",
                b"word/_rels/document.xml.rels",
            );
            let limits = Limits { entries: 5, ..Limits::default() };
            let mut acc = Acc::with_limits(limits);
            let pkg = package::load(&zip, &mut acc).unwrap();
            assert!(pkg.directory_truncated && !pkg.entries_truncated && !pkg.identity_incomplete, "swap={swap}");
            let report = validate_bytes_with_doctype_table(&zip, limits, &custom_active);
            assert!(
                report.coverage_notes.iter().any(|n| n.contains("duplicate entry checking stopped early")),
                "swap={swap}: {:?}",
                report.coverage_notes
            );
            assert_eq!(doctype_grade_in_report(&report, "customXml/item1.xml"), GRADE_WARN, "swap={swap}: {report:?}");

            // Full directory discovery sees the duplicate `document.xml.rels` and still withholds.
            let full_dup = validate_bytes_with_doctype_table(&zip, Limits::default(), &custom_active);
            assert_eq!(doctype_grade_in_report(&full_dup, "customXml/item1.xml"), GRADE_WARN, "full dup swap={swap}: {full_dup:?}");
        }

        // Complete-directory control with an unrelated duplicate (`word/pad.xml`): directory
        // coverage is complete and the chain parts are unique -> Error when Active.
        let unrelated_dup_zip = replace_same_len(
            &test_zip_pkg(&[
                ("[Content_Types].xml", TEST_CT_BASE),
                ("_rels/.rels", TEST_ROOT_RELS),
                ("word/document.xml", TEST_CLEAN_MAIN),
                ("word/_rels/document.xml.rels", &linking_rels),
                ("customXml/item1.xml", item_gp),
                ("word/pad.xml", "<pad/>"),
                ("word/xad.xml", "<pad/>"),
            ]),
            b"word/xad.xml",
            b"word/pad.xml",
        );
        let full_unrelated = validate_bytes_with_doctype_table(&unrelated_dup_zip, Limits::default(), &custom_active);
        assert_eq!(doctype_grade_in_report(&full_unrelated, "customXml/item1.xml"), GRADE_ERROR);

        // Hidden duplicate of `customXml/item1.xml` past a 5-record directory cap (the retained
        // second copy carries `[G P]`, while the first clean copy is collapsed) -> Warning.
        let hidden_dup_item = replace_same_len(
            &test_zip_pkg(&[
                ("[Content_Types].xml", TEST_CT_BASE),
                ("_rels/.rels", TEST_ROOT_RELS),
                ("word/document.xml", TEST_CLEAN_MAIN),
                ("word/_rels/document.xml.rels", &linking_rels),
                ("customXml/item1.xml", "<r>clean</r>"),
                ("customXml/xtem1.xml", item_gp),
            ]),
            b"customXml/xtem1.xml",
            b"customXml/item1.xml",
        );
        let hidden_item_rep = validate_bytes_with_doctype_table(&hidden_dup_item, Limits { entries: 5, ..Limits::default() }, &custom_active);
        assert_eq!(doctype_grade_in_report(&hidden_item_rep, "customXml/item1.xml"), GRADE_WARN);

        // Entry-cap + percent-20 mismatch (`item%201.xml` target vs `item 1.xml` visible entry):
        // full discovery keeps them distinct (Warning), and entry-capped discovery also withholds
        // (Warning) rather than grading the space-named entry via an unaligned decoded target.
        let pct20_rels = test_rels_xml(&format!(r#"<Relationship Id="rC1" Type="{TEST_R_NS}/customXml" Target="../customXml/item%201.xml"/>"#));
        let pct20_mismatch_zip = test_zip_pkg(&[
            ("[Content_Types].xml", TEST_CT_BASE),
            ("_rels/.rels", TEST_ROOT_RELS),
            ("word/document.xml", TEST_CLEAN_MAIN),
            ("word/_rels/document.xml.rels", &pct20_rels),
            ("customXml/item 1.xml", item_gp),
            ("word/extra.xml", "<e/>"),
        ]);
        let capped_pct20 = validate_bytes_with_doctype_table(&pct20_mismatch_zip, Limits { entries: 5, ..Limits::default() }, &custom_active);
        assert_eq!(doctype_grade_in_report(&capped_pct20, "customXml/item 1.xml"), GRADE_WARN);
        let full_pct20 = validate_bytes_with_doctype_table(&pct20_mismatch_zip, Limits::default(), &custom_active);
        assert_eq!(doctype_grade_in_report(&full_pct20, "customXml/item 1.xml"), GRADE_WARN);

        // Exact-spelling control: entry literally named `customXml/item%201.xml` under full discovery
        // matches and grades Error when Active, while entry-capped discovery still withholds.
        let pct20_exact_zip = test_zip_pkg(&[
            ("[Content_Types].xml", TEST_CT_BASE),
            ("_rels/.rels", TEST_ROOT_RELS),
            ("word/document.xml", TEST_CLEAN_MAIN),
            ("word/_rels/document.xml.rels", &pct20_rels),
            ("customXml/item%201.xml", item_gp),
            ("word/extra.xml", "<e/>"),
        ]);
        let full_exact = validate_bytes_with_doctype_table(&pct20_exact_zip, Limits::default(), &custom_active);
        assert_eq!(doctype_grade_in_report(&full_exact, "customXml/item%201.xml"), GRADE_ERROR);
        let capped_exact = validate_bytes_with_doctype_table(&pct20_exact_zip, Limits { entries: 5, ..Limits::default() }, &custom_active);
        assert_eq!(doctype_grade_in_report(&capped_exact, "customXml/item%201.xml"), GRADE_WARN);
    }

    /// Build-review Major 1 (item a): final-name identity check rejects collapsed or case-colliding
    /// target entries for both `MainDocument` and `CustomXmlItem`, and `identity_incomplete = true`
    /// withholds both roles even when Active.
    #[test]
    fn entity_then_pe_final_name_identity_rejects_disputed_and_identity_incomplete_entries() {
        let both_active = test_entity_pe_table(true, true);
        let item_gp = r#"<!DOCTYPE r [<!ENTITY txt "]]>"><!ENTITY % pe "x">]><r>&txt;</r>"#;
        let main_gp = format!(
            r#"<!DOCTYPE w:document [<!ENTITY txt "]]>"><!ENTITY % pe "x">]><w:document xmlns:w="{TEST_W_NS}"><w:body><w:p><w:r><w:t>&txt;</w:t></w:r></w:p></w:body></w:document>"#
        );
        let linking_rels = test_rels_xml(TEST_CUSTOM_XML_REL);

        // Case-colliding customXml items (`customXml/item1.xml` + `customXml/ITEM1.XML`): neither
        // copy has a unique archive identity -> Warning on both.
        let case_item_zip = test_zip_pkg(&[
            ("[Content_Types].xml", TEST_CT_BASE),
            ("_rels/.rels", TEST_ROOT_RELS),
            ("word/document.xml", TEST_CLEAN_MAIN),
            ("word/_rels/document.xml.rels", &linking_rels),
            ("customXml/item1.xml", item_gp),
            ("customXml/ITEM1.XML", item_gp),
        ]);
        let rep = validate_bytes_with_doctype_table(&case_item_zip, Limits::default(), &both_active);
        assert_eq!(doctype_grade_in_report(&rep, "customXml/item1.xml"), GRADE_WARN);
        assert_eq!(doctype_grade_in_report(&rep, "customXml/ITEM1.XML"), GRADE_WARN);

        // Case-colliding main document entries (`word/document.xml` + `word/DOCUMENT.XML`) ->
        // Warning on both main entries AND on a customXml item linked from main's .rels.
        let case_main_zip = test_zip_pkg(&[
            ("[Content_Types].xml", TEST_CT_BASE),
            ("_rels/.rels", TEST_ROOT_RELS),
            ("word/document.xml", &main_gp),
            ("word/DOCUMENT.XML", TEST_CLEAN_MAIN),
            ("word/_rels/document.xml.rels", &linking_rels),
            ("customXml/item1.xml", item_gp),
        ]);
        let rep = validate_bytes_with_doctype_table(&case_main_zip, Limits::default(), &both_active);
        assert_eq!(doctype_grade_in_report(&rep, "word/document.xml"), GRADE_WARN);
        assert_eq!(doctype_grade_in_report(&rep, "customXml/item1.xml"), GRADE_WARN);

        // Visible collapsed duplicate of `customXml/item1.xml` (retained second copy carries `[G P]`) ->
        // Warning even under full directory discovery.
        let collapsed_item_zip = replace_same_len(
            &test_zip_pkg(&[
                ("[Content_Types].xml", TEST_CT_BASE),
                ("_rels/.rels", TEST_ROOT_RELS),
                ("word/document.xml", TEST_CLEAN_MAIN),
                ("word/_rels/document.xml.rels", &linking_rels),
                ("customXml/item1.xml", "<r>clean</r>"),
                ("customXml/xtem1.xml", item_gp),
            ]),
            b"customXml/xtem1.xml",
            b"customXml/item1.xml",
        );
        let rep = validate_bytes_with_doctype_table(&collapsed_item_zip, Limits::default(), &both_active);
        assert_eq!(doctype_grade_in_report(&rep, "customXml/item1.xml"), GRADE_WARN);

        // Explicit `identity_incomplete = true` check for both MainDocument and CustomXmlItem.
        for (bytes, part) in [(test_main_pkg(&main_gp), "word/document.xml"), (test_custom_xml_pkg(item_gp), "customXml/item1.xml")] {
            let mut acc = Acc::default();
            let mut pkg = package::load(&bytes, &mut acc).unwrap();
            pkg.identity_incomplete = true;
            let mut check_acc = Acc::default();
            check_doctypes_with_test_table(&both_active, &pkg, &mut check_acc);
            let report = check_acc.finish();
            assert_eq!(doctype_grade_in_report(&report, part), GRADE_WARN, "identity_incomplete on {part}");
        }
    }

    /// Build-review Major 2 (item b): `TargetMode::Internal` is required on every edge of the A6
    /// direct-link rule (root `officeDocument` link and direct main-to-item `customXml` link). A
    /// sole invalid `TargetMode` edge (`"unknown"`, `"internal"`, `""`) at either position stays
    /// Warning even when Active, while a valid alternate `TargetMode::Internal` edge alongside it
    /// qualifies.
    #[test]
    fn entity_then_pe_requires_internal_target_mode_with_valid_alternate() {
        let both_active = test_entity_pe_table(true, true);
        let item_gp = r#"<!DOCTYPE r [<!ENTITY txt "]]>"><!ENTITY % pe "x">]><r>&txt;</r>"#;
        let main_gp = format!(
            r#"<!DOCTYPE w:document [<!ENTITY txt "]]>"><!ENTITY % pe "x">]><w:document xmlns:w="{TEST_W_NS}"><w:body><w:p><w:r><w:t>&txt;</w:t></w:r></w:p></w:body></w:document>"#
        );
        let clean_item_rels = test_rels_xml(TEST_CUSTOM_XML_REL);

        // Position 1: sole invalid TargetMode on root `officeDocument` link -> Warning for BOTH roles.
        for bad_mode in ["unknown", "internal", ""] {
            let bad_root = test_rels_xml(&format!(
                r#"<Relationship Id="rId1" Type="{TEST_R_NS}/officeDocument" Target="word/document.xml" TargetMode="{bad_mode}"/>"#
            ));
            let main_zip = test_zip_pkg(&[("[Content_Types].xml", TEST_CT_BASE), ("_rels/.rels", &bad_root), ("word/document.xml", &main_gp)]);
            let item_zip = test_zip_pkg(&[
                ("[Content_Types].xml", TEST_CT_BASE),
                ("_rels/.rels", &bad_root),
                ("word/document.xml", TEST_CLEAN_MAIN),
                ("word/_rels/document.xml.rels", &clean_item_rels),
                ("customXml/item1.xml", item_gp),
            ]);
            // Confirm `pkg.main` still resolved via legacy `!external`, proving `TargetMode::Internal` is what withholds.
            let mut acc = Acc::default();
            let pkg = package::load(&item_zip, &mut acc).unwrap();
            assert!(matches!(&pkg.main, crate::Resolution::One(m) if m == "word/document.xml"), "mode={bad_mode}");
            assert_eq!(
                doctype_grade_in_report(&validate_bytes_with_doctype_table(&main_zip, Limits::default(), &both_active), "word/document.xml"),
                GRADE_WARN,
                "sole invalid root TargetMode={bad_mode} (main)"
            );
            assert_eq!(
                doctype_grade_in_report(&validate_bytes_with_doctype_table(&item_zip, Limits::default(), &both_active), "customXml/item1.xml"),
                GRADE_WARN,
                "sole invalid root TargetMode={bad_mode} (item)"
            );
        }

        // Valid alternate `TargetMode::Internal` root edge (omitted or explicit `"Internal"`) alongside
        // an invalid-TargetMode root edge -> qualifies for BOTH roles when Active.
        for alt_attr in ["", r#" TargetMode="Internal""#] {
            let alt_root = test_rels_xml(&format!(
                r#"<Relationship Id="rId1" Type="{TEST_R_NS}/officeDocument" Target="word/document.xml" TargetMode="unknown"/><Relationship Id="rId2" Type="{TEST_R_NS}/officeDocument" Target="word/document.xml"{alt_attr}/>"#
            ));
            let main_zip = test_zip_pkg(&[("[Content_Types].xml", TEST_CT_BASE), ("_rels/.rels", &alt_root), ("word/document.xml", &main_gp)]);
            let item_zip = test_zip_pkg(&[
                ("[Content_Types].xml", TEST_CT_BASE),
                ("_rels/.rels", &alt_root),
                ("word/document.xml", TEST_CLEAN_MAIN),
                ("word/_rels/document.xml.rels", &clean_item_rels),
                ("customXml/item1.xml", item_gp),
            ]);
            assert_eq!(
                doctype_grade_in_report(&validate_bytes_with_doctype_table(&main_zip, Limits::default(), &both_active), "word/document.xml"),
                GRADE_ERROR
            );
            assert_eq!(
                doctype_grade_in_report(&validate_bytes_with_doctype_table(&item_zip, Limits::default(), &both_active), "customXml/item1.xml"),
                GRADE_ERROR
            );
        }

        // Position 2: sole invalid TargetMode on direct `customXml` link -> Warning when Active.
        for bad_mode in ["unknown", "internal", ""] {
            let bad_item_rels = test_rels_xml(&format!(
                r#"<Relationship Id="rC1" Type="{TEST_R_NS}/customXml" Target="../customXml/item1.xml" TargetMode="{bad_mode}"/>"#
            ));
            let zip = test_zip_pkg(&[
                ("[Content_Types].xml", TEST_CT_BASE),
                ("_rels/.rels", TEST_ROOT_RELS),
                ("word/document.xml", TEST_CLEAN_MAIN),
                ("word/_rels/document.xml.rels", &bad_item_rels),
                ("customXml/item1.xml", item_gp),
            ]);
            assert_eq!(
                doctype_grade_in_report(&validate_bytes_with_doctype_table(&zip, Limits::default(), &both_active), "customXml/item1.xml"),
                GRADE_WARN,
                "sole invalid customXml TargetMode={bad_mode}"
            );
        }

        // Valid alternate `TargetMode::Internal` direct customXml edge alongside an invalid edge -> Error when Active.
        for alt_attr in ["", r#" TargetMode="Internal""#] {
            let alt_item_rels = test_rels_xml(&format!(
                r#"<Relationship Id="rC1" Type="{TEST_R_NS}/customXml" Target="../customXml/item1.xml" TargetMode="unknown"/><Relationship Id="rC2" Type="{TEST_R_NS}/customXml" Target="../customXml/item1.xml"{alt_attr}/>"#
            ));
            let zip = test_zip_pkg(&[
                ("[Content_Types].xml", TEST_CT_BASE),
                ("_rels/.rels", TEST_ROOT_RELS),
                ("word/document.xml", TEST_CLEAN_MAIN),
                ("word/_rels/document.xml.rels", &alt_item_rels),
                ("customXml/item1.xml", item_gp),
            ]);
            assert_eq!(
                doctype_grade_in_report(&validate_bytes_with_doctype_table(&zip, Limits::default(), &both_active), "customXml/item1.xml"),
                GRADE_ERROR
            );
        }

        // An unrelated invalid-TargetMode footnotes edge alongside a valid direct customXml link
        // still qualifies, while a footnotes-only path stays excluded under A6.
        let fn_invalid_plus_direct = test_rels_xml(&format!(
            r#"<Relationship Id="rF1" Type="{TEST_R_NS}/footnotes" Target="footnotes.xml" TargetMode="unknown"/>{TEST_CUSTOM_XML_REL}"#
        ));
        let zip = test_zip_pkg(&[
            ("[Content_Types].xml", TEST_CT_FOOTNOTES),
            ("_rels/.rels", TEST_ROOT_RELS),
            ("word/document.xml", TEST_CLEAN_MAIN),
            ("word/_rels/document.xml.rels", &fn_invalid_plus_direct),
            ("word/footnotes.xml", TEST_FOOTNOTES_XML),
            ("customXml/item1.xml", item_gp),
        ]);
        assert_eq!(
            doctype_grade_in_report(&validate_bytes_with_doctype_table(&zip, Limits::default(), &both_active), "customXml/item1.xml"),
            GRADE_ERROR
        );
    }

    /// Build-review Major 3 (item c) + Invariant 2: ordinary and percent-encoded target spellings
    /// (such as `/%2FcustomXml/item1.xml` and `/%2Fword/document.xml`) share one canonical target
    /// identity between role assignment and positive reachability for `EntityThenParameterEntity`
    /// only, matching at both finding and verdict level while preserving existing forms' behavior
    /// and internal-form diagram precedence.
    #[test]
    fn entity_then_pe_canonical_target_identity_matches_ordinary_and_encoded_spellings() {
        let both_active = test_entity_pe_table(true, true);
        let both_held = test_entity_pe_table(false, false);
        let item_gp = r#"<!DOCTYPE r [<!ENTITY txt "]]>"><!ENTITY % pe "x">]><r>&txt;</r>"#;
        let main_gp = format!(
            r#"<!DOCTYPE w:document [<!ENTITY txt "]]>"><!ENTITY % pe "x">]><w:document xmlns:w="{TEST_W_NS}"><w:body><w:p><w:r><w:t>&txt;</w:t></w:r></w:p></w:body></w:document>"#
        );

        let build_item_pkg = |root_target: &str, item_target: &str, xml: &str| {
            let root = test_rels_xml(&format!(r#"<Relationship Id="rId1" Type="{TEST_R_NS}/officeDocument" Target="{root_target}"/>"#));
            let doc_rels = test_rels_xml(&format!(r#"<Relationship Id="rC1" Type="{TEST_R_NS}/customXml" Target="{item_target}"/>"#));
            test_zip_pkg(&[
                ("[Content_Types].xml", TEST_CT_BASE),
                ("_rels/.rels", &root),
                ("word/document.xml", TEST_CLEAN_MAIN),
                ("word/_rels/document.xml.rels", &doc_rels),
                ("customXml/item1.xml", xml),
            ])
        };

        // CustomXmlItem: ordinary vs encoded item target, encoded root target, and both encoded.
        let ordinary_item = build_item_pkg("word/document.xml", "../customXml/item1.xml", item_gp);
        let encoded_variants = [
            ("encoded item", build_item_pkg("word/document.xml", "/%2FcustomXml/item1.xml", item_gp)),
            ("encoded root", build_item_pkg("/%2Fword/document.xml", "../customXml/item1.xml", item_gp)),
            ("encoded root+item", build_item_pkg("/%2Fword/document.xml", "/%2FcustomXml/item1.xml", item_gp)),
        ];
        let ord_active_rep = validate_bytes_with_doctype_table(&ordinary_item, Limits::default(), &both_active);
        let ord_held_rep = validate_bytes_with_doctype_table(&ordinary_item, Limits::default(), &both_held);
        assert_eq!(ord_active_rep.verdict, Verdict::Fail);
        assert_eq!(doctype_grade_in_report(&ord_active_rep, "customXml/item1.xml"), GRADE_ERROR);
        assert_eq!(ord_held_rep.verdict, Verdict::Pass);
        assert_eq!(doctype_grade_in_report(&ord_held_rep, "customXml/item1.xml"), GRADE_WARN);
        for (label, encoded_bytes) in &encoded_variants {
            let enc_active_rep = validate_bytes_with_doctype_table(encoded_bytes, Limits::default(), &both_active);
            let enc_held_rep = validate_bytes_with_doctype_table(encoded_bytes, Limits::default(), &both_held);
            assert_eq!(enc_active_rep.verdict, ord_active_rep.verdict, "{label} active verdict");
            assert_eq!(
                doctype_grade_in_report(&enc_active_rep, "customXml/item1.xml"),
                doctype_grade_in_report(&ord_active_rep, "customXml/item1.xml"),
                "{label} active finding"
            );
            assert_eq!(enc_held_rep.verdict, ord_held_rep.verdict, "{label} held verdict");
            assert_eq!(
                doctype_grade_in_report(&enc_held_rep, "customXml/item1.xml"),
                doctype_grade_in_report(&ord_held_rep, "customXml/item1.xml"),
                "{label} held finding"
            );
        }

        // MainDocument: ordinary vs encoded root target match at both finding and verdict level.
        let ordinary_main = test_main_pkg(&main_gp);
        let encoded_root = test_rels_xml(&format!(r#"<Relationship Id="rId1" Type="{TEST_R_NS}/officeDocument" Target="/%2Fword/document.xml"/>"#));
        let encoded_main = test_zip_pkg(&[("[Content_Types].xml", TEST_CT_BASE), ("_rels/.rels", &encoded_root), ("word/document.xml", &main_gp)]);
        for (label, table, want_verdict, want_grade) in
            [("active", &both_active, Verdict::Fail, GRADE_ERROR), ("held", &both_held, Verdict::Pass, GRADE_WARN)]
        {
            let ord = validate_bytes_with_doctype_table(&ordinary_main, Limits::default(), table);
            let enc = validate_bytes_with_doctype_table(&encoded_main, Limits::default(), table);
            assert_eq!(ord.verdict, want_verdict, "ordinary main {label}");
            assert_eq!(enc.verdict, ord.verdict, "encoded main {label} verdict");
            assert_eq!(doctype_grade_in_report(&ord, "word/document.xml"), want_grade, "ordinary main {label}");
            assert_eq!(doctype_grade_in_report(&enc, "word/document.xml"), want_grade, "encoded main {label}");
        }

        // Internal-form precedence preserved: diagram layout targeted via encoded customXml stays DiagramLayout (Warning).
        let diag_rels = test_rels_xml(&format!(r#"<Relationship Id="rC1" Type="{TEST_R_NS}/customXml" Target="/%2Fword/diagrams/layout1.xml"/>"#));
        let diag_zip = test_zip_pkg(&[
            ("[Content_Types].xml", TEST_CT_BASE),
            ("_rels/.rels", TEST_ROOT_RELS),
            ("word/document.xml", TEST_CLEAN_MAIN),
            ("word/_rels/document.xml.rels", &diag_rels),
            ("word/diagrams/layout1.xml", r#"<!DOCTYPE dgm [<!ENTITY txt "hello"><!ENTITY % pe "x">]><dgm>&txt;</dgm>"#),
        ]);
        let diag_rep = validate_bytes_with_doctype_table(&diag_zip, Limits::default(), &both_active);
        assert_eq!(diag_rep.verdict, Verdict::Pass);
        assert_eq!(doctype_grade_in_report(&diag_rep, "word/diagrams/layout1.xml"), GRADE_WARN);

        // Invariant 2: existing InternalEntity `[G]` keeps its prior role lookup unchanged for encoded customXml.
        let item_g = r#"<!DOCTYPE r [<!ENTITY txt "hello">]><r>&txt;</r>"#;
        let g_ordinary = build_item_pkg("word/document.xml", "../customXml/item1.xml", item_g);
        let g_encoded = build_item_pkg("word/document.xml", "/%2FcustomXml/item1.xml", item_g);
        let g_ord_rep = validate_bytes_with_doctype_table(&g_ordinary, Limits::default(), DOCTYPE_CELLS);
        let g_enc_rep = validate_bytes_with_doctype_table(&g_encoded, Limits::default(), DOCTYPE_CELLS);
        assert_eq!(g_ord_rep.verdict, Verdict::Fail);
        assert_eq!(doctype_grade_in_report(&g_ord_rep, "customXml/item1.xml"), GRADE_ERROR);
        assert_eq!(g_enc_rep.verdict, Verdict::Pass);
        assert_eq!(doctype_grade_in_report(&g_enc_rep, "customXml/item1.xml"), GRADE_WARN);
    }

    /// Build-review Minor 3 (item f): malformed / illegal numeric character references (`&#0;`,
    /// `&#x0;`, `&#xD800;`, `&#xFFFE;`, `&#11;`) fail `xml::attr_value` and withhold the
    /// `EntityThenParameterEntity` grade to Warning independently of `XML-INVALID-CHAR`, while
    /// valid numeric references (`&#65;`) remain operative.
    #[test]
    fn entity_then_pe_malformed_numeric_attr_refs_withhold_independently_of_invalid_char() {
        let both_active = test_entity_pe_table(true, true);

        for bad_ref in ["&#0;", "&#x0;", "&#11;", "&#xD800;", "&#xFFFE;"] {
            let item_xml = format!(r#"<!DOCTYPE r [<!ENTITY txt "hello"><!ENTITY % pe "x">]><r a="{bad_ref}">hello</r>"#);
            let item_rep = validate_bytes_with_doctype_table(&test_custom_xml_pkg(&item_xml), Limits::default(), &both_active);
            assert_eq!(item_rep.verdict, Verdict::Fail, "item {bad_ref}: {item_rep:?}");
            assert!(
                item_rep.findings.iter().any(|f| f.rule == "XML-INVALID-CHAR" && f.severity == Severity::Corrupt),
                "item {bad_ref} should emit XML-INVALID-CHAR: {item_rep:?}"
            );
            assert_eq!(doctype_grade_in_report(&item_rep, "customXml/item1.xml"), GRADE_WARN, "item {bad_ref} DOCTYPE must stay Warning");

            let main_xml = format!(
                r#"<!DOCTYPE w:document [<!ENTITY txt "hello"><!ENTITY % pe "x">]><w:document xmlns:w="{TEST_W_NS}"><w:body><w:sdt><w:sdtPr><w:tag w:val="{bad_ref}"/></w:sdtPr><w:sdtContent><w:p><w:r><w:t>hello</w:t></w:r></w:p></w:sdtContent></w:sdt></w:body></w:document>"#
            );
            let main_rep = validate_bytes_with_doctype_table(&test_main_pkg(&main_xml), Limits::default(), &both_active);
            assert_eq!(main_rep.verdict, Verdict::Fail, "main {bad_ref}: {main_rep:?}");
            assert!(
                main_rep.findings.iter().any(|f| f.rule == "XML-INVALID-CHAR" && f.severity == Severity::Corrupt),
                "main {bad_ref} should emit XML-INVALID-CHAR: {main_rep:?}"
            );
            assert_eq!(doctype_grade_in_report(&main_rep, "word/document.xml"), GRADE_WARN, "main {bad_ref} DOCTYPE must stay Warning");
        }

        // Control: legal numeric character reference `&#65;` parses as operative and grades Error when Active.
        let ok_item = r#"<!DOCTYPE r [<!ENTITY txt "hello"><!ENTITY % pe "x">]><r a="&#65;">hello</r>"#;
        let ok_item_rep = validate_bytes_with_doctype_table(&test_custom_xml_pkg(ok_item), Limits::default(), &both_active);
        assert_eq!(doctype_grade_in_report(&ok_item_rep, "customXml/item1.xml"), GRADE_ERROR);
    }

    /// Build-review Minor 4 + delta Minor 1 (item c): count actual `EntityThenPeReachability::compute`
    /// invocations across classification and Active selection — zero for all four earlier forms and
    /// strictly one for `MainDocument` plus 120 directly linked customXml items (ordinary and encoded)
    /// alongside non-direct items; an unconditional recomputation fails the test.
    #[test]
    fn entity_then_pe_grades_many_direct_custom_xml_items_from_single_set() {
        let both_active = test_entity_pe_table(true, true);
        let item_gp = r#"<!DOCTYPE r [<!ENTITY txt "hello"><!ENTITY % pe "x">]><r>&txt;</r>"#;
        let main_gp = format!(
            r#"<!DOCTYPE w:document [<!ENTITY txt "hello"><!ENTITY % pe "x">]><w:document xmlns:w="{TEST_W_NS}"><w:body><w:p><w:r><w:t>&txt;</w:t></w:r></w:p></w:body></w:document>"#
        );

        // Zero computations for all four earlier DOCTYPE forms under the Active table.
        let earlier_rels = test_rels_xml(&format!(
            r#"<Relationship Id="rC1" Type="{TEST_R_NS}/customXml" Target="../customXml/item1.xml"/><Relationship Id="rC2" Type="{TEST_R_NS}/customXml" Target="../customXml/item2.xml"/><Relationship Id="rC3" Type="{TEST_R_NS}/customXml" Target="../customXml/item3.xml"/>"#
        ));
        let earlier_main = format!(
            r#"<!DOCTYPE w:document [<!ENTITY txt "hello">]><w:document xmlns:w="{TEST_W_NS}"><w:body><w:p><w:r><w:t>&txt;</w:t></w:r></w:p></w:body></w:document>"#
        );
        let earlier_zip = test_zip_pkg(&[
            ("[Content_Types].xml", TEST_CT_BASE),
            ("_rels/.rels", TEST_ROOT_RELS),
            ("word/document.xml", &earlier_main),
            ("word/_rels/document.xml.rels", &earlier_rels),
            ("customXml/item1.xml", r#"<!DOCTYPE r [<!ATTLIST r a CDATA "v">]><r/>"#),
            ("customXml/item2.xml", r#"<!DOCTYPE r SYSTEM "ext.dtd"><r/>"#),
            ("customXml/item3.xml", r#"<!DOCTYPE r PUBLIC "-//X//Y//EN" "ext.dtd"><r/>"#),
        ]);
        let (earlier_rep, earlier_computes) =
            entity_then_pe_reach_probe::count(|| validate_bytes_with_doctype_table(&earlier_zip, Limits::default(), &both_active));
        assert_eq!(earlier_computes, 0, "earlier forms must perform zero EntityThenPeReachability computations");
        assert_eq!(doctype_grade_in_report(&earlier_rep, "word/document.xml"), GRADE_ERROR);

        let count = 120usize;
        let mut rel_entries = String::from(TEST_FOOTNOTES_REL);
        let mut part_names: Vec<String> = Vec::with_capacity(count);
        for i in 1..=count {
            let target = if i % 2 == 0 { format!("/%2FcustomXml/item{i}.xml") } else { format!("../customXml/item{i}.xml") };
            rel_entries.push_str(&format!(r#"<Relationship Id="rC{i}" Type="{TEST_R_NS}/customXml" Target="{target}"/>"#));
            part_names.push(format!("customXml/item{i}.xml"));
        }
        let doc_rels = test_rels_xml(&rel_entries);
        let fn_rels = test_rels_xml(&format!(r#"<Relationship Id="rFnC" Type="{TEST_R_NS}/customXml" Target="../customXml/fn_only.xml"/>"#));
        let mut files: Vec<(&str, &str)> = vec![
            ("[Content_Types].xml", TEST_CT_FOOTNOTES),
            ("_rels/.rels", TEST_ROOT_RELS),
            ("word/document.xml", &main_gp),
            ("word/_rels/document.xml.rels", &doc_rels),
            ("word/footnotes.xml", TEST_FOOTNOTES_XML),
            ("word/_rels/footnotes.xml.rels", &fn_rels),
            ("customXml/fn_only.xml", item_gp),
            ("customXml/unlinked.xml", item_gp),
        ];
        for name in &part_names {
            files.push((name.as_str(), item_gp));
        }
        let zip = test_zip_pkg(&files);

        // Full Active pipeline: strictly one EntityThenPeReachability computation across MainDocument
        // and all 120 CustomXmlItem entries (classification + Active eligibility selection).
        let (rep, pipeline_computes) = entity_then_pe_reach_probe::count(|| validate_bytes_with_doctype_table(&zip, Limits::default(), &both_active));
        assert_eq!(pipeline_computes, 1, "full Active pipeline must compute EntityThenPeReachability exactly once");
        assert_eq!(rep.verdict, Verdict::Fail);
        assert_eq!(doctype_grade_in_report(&rep, "word/document.xml"), GRADE_ERROR);
        for name in &part_names {
            assert_eq!(doctype_grade_in_report(&rep, name), GRADE_ERROR, "direct item {name}");
        }
        assert_eq!(doctype_grade_in_report(&rep, "customXml/fn_only.xml"), GRADE_WARN);
        assert_eq!(doctype_grade_in_report(&rep, "customXml/unlinked.xml"), GRADE_WARN);

        // Direct classification + Active selection loop on one DoctypeScanCache: also strictly 1.
        let mut acc = Acc::default();
        let pkg = package::load(&zip, &mut acc).unwrap();
        let (_, direct_computes) = entity_then_pe_reach_probe::count(|| {
            let mut cache = DoctypeScanCache::default();
            for entry in pkg.entries.iter().filter(|e| !e.is_dir && package::is_xml_part(&pkg, &e.name)) {
                if let Some(form) = entry.decoded.as_deref().and_then(scan::doctype_in_prolog) {
                    let role = classify_doctype_entry(&pkg, &entry.name, form, &mut cache);
                    let _ = select_doctype_grade(&both_active, &pkg, entry, form, role, &mut cache, Limits::default());
                }
            }
        });
        assert_eq!(direct_computes, 1, "classification + Active selection with one cache must compute exactly once");

        // Production `validate_bytes` (shipped Held table) must also compute 0 times on earlier forms
        // and strictly 1 time across all 122 customXml items in `zip`.
        let (_, prod_earlier_computes) = entity_then_pe_reach_probe::count(|| crate::validate_bytes(&earlier_zip));
        assert_eq!(prod_earlier_computes, 0, "production check_doctypes must perform zero reachability computations for earlier forms");
        let (_, prod_computes) = entity_then_pe_reach_probe::count(|| crate::validate_bytes(&zip));
        assert_eq!(prod_computes, 1, "production check_doctypes must compute EntityThenPeReachability once per package");

        // Self-check the probe: direct recomputation increments the count.
        let (_, probe_check) = entity_then_pe_reach_probe::count(|| {
            let _ = EntityThenPeReachability::compute(&pkg);
        });
        assert_eq!(probe_check, 1, "probe must observe an actual recomputation");
    }

    fn manifest_with_defaults_and_override(extra_defaults: usize, part_override: Option<(&str, &str)>) -> String {
        let mut extra = String::from(r#"<Default Extension="jpg" ContentType="image/jpeg"/><Default Extension="png" ContentType="image/png"/>"#);
        for i in 0..extra_defaults {
            use std::fmt::Write;
            let _ = write!(&mut extra, r#"<Default Extension="e{i}" ContentType="application/octet-stream"/>"#);
        }
        if let Some((part, ct)) = part_override {
            extra.push_str(&format!(r#"<Override PartName="{part}" ContentType="{ct}"/>"#));
        }
        TEST_CT_BASE.replace("</Types>", &format!("{extra}</Types>"))
    }

    fn assert_complete_archive_and_direct_item_link(pkg: &package::Package, label: &str) {
        assert!(!pkg.entries_truncated && !pkg.identity_incomplete && !pkg.directory_truncated, "{label}: archive identity must be complete");
        assert_eq!(pkg.entries.len(), 5, "{label}: expected five-entry base package");
        assert!(package::is_xml_part(pkg, "customXml/item1.xml"), "{label}: customXml/item1.xml must stay XML-classified");
        let rp = package::rels_part(pkg, "word/_rels/document.xml.rels").expect("main rels");
        assert!(rp.inventory_complete && !rp.incomplete, "{label}: main rels must be completely read");
        let has_link = rp.rels.iter().any(|r| {
            r.target_mode == package::TargetMode::Internal
                && r.role.kind() == Some("customXml")
                && r.target_abs
                    .as_deref()
                    .is_some_and(|t| matches!(package::canonical_entry(pkg, t), crate::Resolution::One(s) if s == "customXml/item1.xml"))
        });
        assert!(has_link, "{label}: direct customXml link to customXml/item1.xml must be retained");
    }

    fn assert_manifest_truncation_repro_pair(
        ct: &str,
        item_gp: &str,
        custom_active: &[DoctypeCell],
        complete_limit: usize,
        capped_limit: usize,
        target: &str,
        label: &str,
    ) {
        let doc_rels = test_rels_xml(&format!(r#"<Relationship Id="rC1" Type="{TEST_R_NS}/customXml" Target="{target}"/>"#));
        let zip = test_zip_pkg(&[
            ("[Content_Types].xml", ct),
            ("_rels/.rels", TEST_ROOT_RELS),
            ("word/document.xml", TEST_CLEAN_MAIN),
            ("word/_rels/document.xml.rels", &doc_rels),
            ("customXml/item1.xml", item_gp),
        ]);

        // Higher limit: complete manifest resolves Header override -> XML-DOCTYPE Warning (CT-MISMATCH drives Fail).
        let lim_complete = Limits { entries: complete_limit, ..Limits::default() };
        let mut acc_complete = Acc::with_limits(lim_complete);
        let pkg_complete = package::load(&zip, &mut acc_complete).unwrap();
        assert_complete_archive_and_direct_item_link(&pkg_complete, &format!("{label} lim={complete_limit}"));
        assert!(pkg_complete.content_types_present && !pkg_complete.content_types.incomplete, "{label} lim={complete_limit}: manifest complete");
        assert_eq!(pkg_complete.content_types.of("customXml/item1.xml"), Some(package::HEADER_CONTENT_TYPE));
        let rep_complete = validate_bytes_with_doctype_table(&zip, lim_complete, custom_active);
        assert_eq!(doctype_grade_in_report(&rep_complete, "customXml/item1.xml"), GRADE_WARN, "{label} lim={complete_limit}: {rep_complete:?}");
        assert!(
            rep_complete
                .findings
                .iter()
                .any(|f| f.rule == "CT-MISMATCH" && f.severity == Severity::Error && f.part.as_deref() == Some("customXml/item1.xml")),
            "{label} lim={complete_limit}: expected CT-MISMATCH Error: {rep_complete:?}"
        );

        // Lower limit: manifest cap drops the Header override -> archive stays complete, direct link stays retained,
        // manifest is incomplete, and XML-DOCTYPE withholds to Warning (no refusal created by manifest truncation).
        let lim_capped = Limits { entries: capped_limit, ..Limits::default() };
        let mut acc_capped = Acc::with_limits(lim_capped);
        let pkg_capped = package::load(&zip, &mut acc_capped).unwrap();
        assert_complete_archive_and_direct_item_link(&pkg_capped, &format!("{label} lim={capped_limit}"));
        assert!(pkg_capped.content_types_present && pkg_capped.content_types.incomplete, "{label} lim={capped_limit}: manifest incomplete");
        assert!(pkg_capped.content_types.of("customXml/item1.xml").is_none(), "{label} lim={capped_limit}: effective content type unknown");
        let rep_capped = validate_bytes_with_doctype_table(&zip, lim_capped, custom_active);
        assert_eq!(doctype_grade_in_report(&rep_capped, "customXml/item1.xml"), GRADE_WARN, "{label} lim={capped_limit}: {rep_capped:?}");
        assert_eq!(rep_capped.verdict, Verdict::Incomplete, "{label} lim={capped_limit}: must not fail from XML-DOCTYPE alone: {rep_capped:?}");
        assert!(
            !rep_capped.findings.iter().any(|f| matches!(f.severity, Severity::Error | Severity::Corrupt)),
            "{label} lim={capped_limit}: no Error/Corrupt finding allowed: {rep_capped:?}"
        );
        let rep_capped_shipped = crate::validate_bytes_limited(&zip, lim_capped);
        assert_eq!(doctype_grade_in_report(&rep_capped_shipped, "customXml/item1.xml"), GRADE_WARN, "{label} shipped lim={capped_limit}");
        assert_eq!(rep_capped_shipped.verdict, Verdict::Incomplete, "{label} shipped lim={capped_limit}");
    }

    /// Delta Major 1 (items a & b): incomplete `[Content_Types].xml` manifest coverage must not
    /// hide a higher-priority role override (`Header`) and promote `EntityThenParameterEntity` into
    /// an Active `CustomXmlItem` refusal — tested at both small (6 vs 5) and production (20,001 vs
    /// 20,000) limits and both target spellings, with a complete ordinary item as positive control.
    #[test]
    fn entity_then_pe_withholds_when_manifest_truncation_hides_higher_priority_role() {
        let custom_active = test_entity_pe_table(false, true);
        let item_gp = r#"<!DOCTYPE r [<!ENTITY txt "hello"><!ENTITY % pe "x">]><r>&txt;</r>"#;
        let targets = ["../customXml/item1.xml", "/%2FcustomXml/item1.xml"];

        let ct_small = manifest_with_defaults_and_override(0, Some(("/customXml/item1.xml", package::HEADER_CONTENT_TYPE)));
        let ct_prod = manifest_with_defaults_and_override(19_995, Some(("/customXml/item1.xml", package::HEADER_CONTENT_TYPE)));
        assert_eq!(Limits::default().entries, 20_000, "production entry limit must match 20,000");

        for target in targets {
            assert_manifest_truncation_repro_pair(&ct_small, item_gp, &custom_active, 6, 5, target, &format!("small target={target}"));
            assert_manifest_truncation_repro_pair(&ct_prod, item_gp, &custom_active, 20_001, 20_000, target, &format!("prod target={target}"));

            // Positive control: complete five-entry manifest for an ordinary customXml item (no Header override)
            // grades Error when CustomXmlItem is Active and stays Warning under shipped Held DOCTYPE_CELLS.
            let ct_ordinary = manifest_with_defaults_and_override(0, None);
            let doc_rels = test_rels_xml(&format!(r#"<Relationship Id="rC1" Type="{TEST_R_NS}/customXml" Target="{target}"/>"#));
            let ordinary_zip = test_zip_pkg(&[
                ("[Content_Types].xml", &ct_ordinary),
                ("_rels/.rels", TEST_ROOT_RELS),
                ("word/document.xml", TEST_CLEAN_MAIN),
                ("word/_rels/document.xml.rels", &doc_rels),
                ("customXml/item1.xml", item_gp),
            ]);
            for limit_entries in [5usize, Limits::default().entries] {
                let lim = Limits { entries: limit_entries, ..Limits::default() };
                let mut acc = Acc::with_limits(lim);
                let pkg = package::load(&ordinary_zip, &mut acc).unwrap();
                assert_complete_archive_and_direct_item_link(&pkg, &format!("ordinary target={target} lim={limit_entries}"));
                assert!(pkg.content_types_present && !pkg.content_types.incomplete);
                assert_eq!(pkg.content_types.of("customXml/item1.xml"), Some(package::XML_CONTENT_TYPE));
                let active_rep = validate_bytes_with_doctype_table(&ordinary_zip, lim, &custom_active);
                assert_eq!(active_rep.verdict, Verdict::Fail, "ordinary target={target} lim={limit_entries}");
                assert_eq!(doctype_grade_in_report(&active_rep, "customXml/item1.xml"), GRADE_ERROR);
                let held_rep = validate_bytes_with_doctype_table(&ordinary_zip, lim, DOCTYPE_CELLS);
                assert_eq!(held_rep.verdict, Verdict::Pass, "ordinary held target={target} lim={limit_entries}");
                assert_eq!(doctype_grade_in_report(&held_rep, "customXml/item1.xml"), expected_entity_pe_grade(CUSTOM_XML_ITEM_CELL_EXPECTED_ACTIVE));
            }
        }
    }

    /// Delta Major 1 companion checks: truncated/duplicated/case-colliding/DOCTYPE-bearing/conflicting
    /// manifests also withhold `EntityThenParameterEntity` for `MainDocument` and `CustomXmlItem` even
    /// when Active, while earlier forms (`InternalEntity`) preserve their existing behavior (Invariant 2).
    #[test]
    fn entity_then_pe_withholds_on_incomplete_or_conflicting_manifest_for_both_roles() {
        let both_active = test_entity_pe_table(true, true);
        let item_gp = r#"<!DOCTYPE r [<!ENTITY txt "hello"><!ENTITY % pe "x">]><r>&txt;</r>"#;
        let main_gp = format!(
            r#"<!DOCTYPE w:document [<!ENTITY txt "hello"><!ENTITY % pe "x">]><w:document xmlns:w="{TEST_W_NS}"><w:body><w:p><w:r><w:t>&txt;</w:t></w:r></w:p></w:body></w:document>"#
        );
        let doc_rels = test_rels_xml(TEST_CUSTOM_XML_REL);

        // MainDocument with 6th manifest entry overriding `/word/document.xml` as Header:
        // complete (limit 6) selects Header -> Warning; capped (limit 5) must also stay Warning.
        let ct_main_repro = manifest_with_defaults_and_override(0, Some(("/word/document.xml", package::HEADER_CONTENT_TYPE)));
        let main_repro_zip =
            test_zip_pkg(&[("[Content_Types].xml", &ct_main_repro), ("_rels/.rels", TEST_ROOT_RELS), ("word/document.xml", &main_gp)]);
        for limit_entries in [6usize, 5usize] {
            let rep = validate_bytes_with_doctype_table(&main_repro_zip, Limits { entries: limit_entries, ..Limits::default() }, &both_active);
            assert_eq!(doctype_grade_in_report(&rep, "word/document.xml"), GRADE_WARN, "main repro lim={limit_entries}: {rep:?}");
        }
        assert_eq!(
            doctype_grade_in_report(
                &validate_bytes_with_doctype_table(&test_main_pkg(&main_gp), Limits::default(), &both_active),
                "word/document.xml"
            ),
            GRADE_ERROR
        );

        // Case-colliding `[CONTENT_TYPES].XML`, collapsed duplicate `[Content_Types].xml`, DOCTYPE-bearing
        // manifest, and conflicting Override values all withhold both roles even when Active.
        let ct_header_item = manifest_with_defaults_and_override(0, Some(("/customXml/item1.xml", package::HEADER_CONTENT_TYPE)));
        let case_ct_zip = test_zip_pkg(&[
            ("[Content_Types].xml", TEST_CT_BASE),
            ("[CONTENT_TYPES].XML", &ct_header_item),
            ("_rels/.rels", TEST_ROOT_RELS),
            ("word/document.xml", &main_gp),
            ("word/_rels/document.xml.rels", &doc_rels),
            ("customXml/item1.xml", item_gp),
        ]);
        let case_rep = validate_bytes_with_doctype_table(&case_ct_zip, Limits::default(), &both_active);
        assert_eq!(doctype_grade_in_report(&case_rep, "word/document.xml"), GRADE_WARN);
        assert_eq!(doctype_grade_in_report(&case_rep, "customXml/item1.xml"), GRADE_WARN);

        let collapsed_ct_zip = replace_same_len(
            &test_zip_pkg(&[
                ("[Content_Types].xml", TEST_CT_BASE),
                ("[Xontent_Types].xml", &ct_header_item),
                ("_rels/.rels", TEST_ROOT_RELS),
                ("word/document.xml", &main_gp),
                ("word/_rels/document.xml.rels", &doc_rels),
                ("customXml/item1.xml", item_gp),
            ]),
            b"[Xontent_Types].xml",
            b"[Content_Types].xml",
        );
        let collapsed_rep = validate_bytes_with_doctype_table(&collapsed_ct_zip, Limits::default(), &both_active);
        assert_eq!(doctype_grade_in_report(&collapsed_rep, "word/document.xml"), GRADE_WARN);
        assert_eq!(doctype_grade_in_report(&collapsed_rep, "customXml/item1.xml"), GRADE_WARN);

        let dtd_ct = TEST_CT_BASE.replace("<Types ", r#"<!DOCTYPE Types [<!ENTITY note "ok">]><Types "#);
        let dtd_ct_zip = test_zip_pkg(&[
            ("[Content_Types].xml", &dtd_ct),
            ("_rels/.rels", TEST_ROOT_RELS),
            ("word/document.xml", &main_gp),
            ("word/_rels/document.xml.rels", &doc_rels),
            ("customXml/item1.xml", item_gp),
        ]);
        let dtd_ct_rep = validate_bytes_with_doctype_table(&dtd_ct_zip, Limits::default(), &both_active);
        assert_eq!(doctype_grade_in_report(&dtd_ct_rep, "word/document.xml"), GRADE_WARN);
        assert_eq!(doctype_grade_in_report(&dtd_ct_rep, "customXml/item1.xml"), GRADE_WARN);

        let conflict_ct = TEST_CT_BASE.replace(
            "</Types>",
            &format!(
                r#"<Override PartName="/customXml/item1.xml" ContentType="{}"/><Override PartName="/customXml/item1.xml" ContentType="{}"/></Types>"#,
                package::HEADER_CONTENT_TYPE,
                package::XML_CONTENT_TYPE
            ),
        );
        let conflict_zip = test_zip_pkg(&[
            ("[Content_Types].xml", &conflict_ct),
            ("_rels/.rels", TEST_ROOT_RELS),
            ("word/document.xml", TEST_CLEAN_MAIN),
            ("word/_rels/document.xml.rels", &doc_rels),
            ("customXml/item1.xml", item_gp),
        ]);
        let conflict_rep = validate_bytes_with_doctype_table(&conflict_zip, Limits::default(), &both_active);
        assert_eq!(doctype_grade_in_report(&conflict_rep, "customXml/item1.xml"), GRADE_WARN);

        // Invariant 2: earlier InternalEntity `[G]` keeps its prior behavior unchanged on the capped reproducer.
        let item_g = r#"<!DOCTYPE r [<!ENTITY txt "hello">]><r>&txt;</r>"#;
        let earlier_repro = test_zip_pkg(&[
            ("[Content_Types].xml", &ct_header_item),
            ("_rels/.rels", TEST_ROOT_RELS),
            ("word/document.xml", TEST_CLEAN_MAIN),
            ("word/_rels/document.xml.rels", &doc_rels),
            ("customXml/item1.xml", item_g),
        ]);
        for limit_entries in [6usize, 5usize] {
            let rep = validate_bytes_with_doctype_table(&earlier_repro, Limits { entries: limit_entries, ..Limits::default() }, DOCTYPE_CELLS);
            assert_eq!(doctype_grade_in_report(&rep, "customXml/item1.xml"), GRADE_ERROR, "earlier [G] lim={limit_entries}");
        }
    }

    /// P3 (ship-delta Minor 1): a syntactically malformed `[Content_Types].xml` declaration dropped
    /// by the loader without setting `content_types.incomplete` (adjacent attributes, bare `Broken`
    /// attribute, or disqualified paired Override) must withhold `EntityThenParameterEntity` in BOTH
    /// `MainDocument` and `CustomXmlItem` even when Active, while preserving independent diagnostics
    /// (`XML-MALFORMED`), valid siblings, and earlier DOCTYPE forms' behavior.
    #[test]
    fn entity_then_pe_withholds_on_malformed_manifest_declaration_for_both_roles() {
        let both_active = test_entity_pe_table(true, true);
        let item_gp = r#"<!DOCTYPE r [<!ENTITY txt "hello"><!ENTITY % pe "x">]><r>&txt;</r>"#;
        let main_gp = format!(
            r#"<!DOCTYPE w:document [<!ENTITY txt "hello"><!ENTITY % pe "x">]><w:document xmlns:w="{TEST_W_NS}"><w:body><w:p><w:r><w:t>&txt;</w:t></w:r></w:p></w:body></w:document>"#
        );
        let doc_rels = test_rels_xml(TEST_CUSTOM_XML_REL);

        for (role_label, part, part_override, main_xml, item_xml) in [
            ("MainDocument", "word/document.xml", "/word/document.xml", main_gp.as_str(), "<r>clean</r>"),
            ("CustomXmlItem", "customXml/item1.xml", "/customXml/item1.xml", TEST_CLEAN_MAIN, item_gp),
        ] {
            let make_pkg = |ct: &str| {
                test_zip_pkg(&[
                    ("[Content_Types].xml", ct),
                    ("_rels/.rels", TEST_ROOT_RELS),
                    ("word/document.xml", main_xml),
                    ("word/_rels/document.xml.rels", &doc_rels),
                    ("customXml/item1.xml", item_xml),
                ])
            };

            // Positive control: clean manifest with no Header override grades Error/Fail under Active table.
            let clean_rep = validate_bytes_with_doctype_table(&make_pkg(TEST_CT_BASE), Limits::default(), &both_active);
            assert_eq!(clean_rep.verdict, Verdict::Fail, "{role_label} clean control: {clean_rep:?}");
            assert_eq!(doctype_grade_in_report(&clean_rep, part), GRADE_ERROR, "{role_label} clean control");

            // Intact Header override: target resolves to Header (unmeasured) -> XML-DOCTYPE Warning.
            let intact_ct = TEST_CT_BASE
                .replace("</Types>", &format!(r#"<Override PartName="{part_override}" ContentType="{}"/></Types>"#, package::HEADER_CONTENT_TYPE));
            let intact_rep = validate_bytes_with_doctype_table(&make_pkg(&intact_ct), Limits::default(), &both_active);
            assert_eq!(doctype_grade_in_report(&intact_rep, part), GRADE_WARN, "{role_label} intact Header override");

            // Adjacent-attribute Header override (`PartName="..."ContentType="..."`): dropped without
            // setting `content_types.incomplete`, must clear `inventory_complete` and withhold to Warning/Pass.
            let adjacent_ct = TEST_CT_BASE
                .replace("</Types>", &format!(r#"<Override PartName="{part_override}"ContentType="{}"/></Types>"#, package::HEADER_CONTENT_TYPE));
            let adjacent_zip = make_pkg(&adjacent_ct);
            let mut acc = Acc::default();
            let adj_pkg = package::load(&adjacent_zip, &mut acc).unwrap();
            assert!(!adj_pkg.content_types.incomplete && !adj_pkg.content_types.inventory_complete, "{role_label} adjacent ct flags");
            let adj_rep = validate_bytes_with_doctype_table(&adjacent_zip, Limits::default(), &both_active);
            assert_eq!(adj_rep.verdict, Verdict::Pass, "{role_label} adjacent ct must not fail: {adj_rep:?}");
            assert_eq!(doctype_grade_in_report(&adj_rep, part), GRADE_WARN, "{role_label} adjacent ct");

            // Bare `Broken` attribute on Header override: emits independent `XML-MALFORMED` on
            // `[Content_Types].xml`, while `XML-DOCTYPE` on the target stays Warning.
            let broken_ct = TEST_CT_BASE.replace(
                "</Types>",
                &format!(r#"<Override PartName="{part_override}" ContentType="{}" Broken/></Types>"#, package::HEADER_CONTENT_TYPE),
            );
            let broken_rep = validate_bytes_with_doctype_table(&make_pkg(&broken_ct), Limits::default(), &both_active);
            assert!(
                broken_rep.findings.iter().any(|f| f.rule == "XML-MALFORMED" && f.part.as_deref() == Some("[Content_Types].xml")),
                "{role_label} broken ct should preserve XML-MALFORMED: {broken_rep:?}"
            );
            assert_eq!(doctype_grade_in_report(&broken_rep, part), GRADE_WARN, "{role_label} broken ct");

            // Disqualified paired Header override with non-whitespace text: dropped without setting
            // `content_types.incomplete`, must withhold to Warning/Pass.
            let paired_bad_ct = TEST_CT_BASE.replace(
                "</Types>",
                &format!(r#"<Override PartName="{part_override}" ContentType="{}">bad</Override></Types>"#, package::HEADER_CONTENT_TYPE),
            );
            let paired_rep = validate_bytes_with_doctype_table(&make_pkg(&paired_bad_ct), Limits::default(), &both_active);
            assert_eq!(paired_rep.verdict, Verdict::Pass, "{role_label} paired bad ct: {paired_rep:?}");
            assert_eq!(doctype_grade_in_report(&paired_rep, part), GRADE_WARN, "{role_label} paired bad ct");
        }

        // Earlier InternalEntity `[G]` form keeps its prior behavior unchanged on the malformed-override manifest.
        let adjacent_item_ct = TEST_CT_BASE
            .replace("</Types>", &format!(r#"<Override PartName="/customXml/item1.xml"ContentType="{}"/></Types>"#, package::HEADER_CONTENT_TYPE));
        let earlier_zip = test_zip_pkg(&[
            ("[Content_Types].xml", &adjacent_item_ct),
            ("_rels/.rels", TEST_ROOT_RELS),
            ("word/document.xml", TEST_CLEAN_MAIN),
            ("word/_rels/document.xml.rels", &doc_rels),
            ("customXml/item1.xml", r#"<!DOCTYPE r [<!ENTITY txt "hello">]><r>&txt;</r>"#),
        ]);
        let earlier_rep = validate_bytes_with_doctype_table(&earlier_zip, Limits::default(), DOCTYPE_CELLS);
        assert_eq!(earlier_rep.verdict, Verdict::Fail, "earlier [G] unchanged: {earlier_rep:?}");
        assert_eq!(doctype_grade_in_report(&earlier_rep, "customXml/item1.xml"), GRADE_ERROR, "earlier [G] unchanged");
    }

    /// P4 (ship-delta Minor 2 + PR #12688 review): adjacent attributes (`a="x"b="y"`), duplicate
    /// expanded attribute names, and misplaced or malformed XML declarations must withhold
    /// `EntityThenParameterEntity` in BOTH `MainDocument` and `CustomXmlItem` even when Active,
    /// while preserving independent diagnostics (`XML-MALFORMED`), clean controls, and earlier
    /// DOCTYPE forms' behavior.
    #[test]
    fn entity_then_pe_withholds_on_malformed_attrs_and_misplaced_decl_for_both_roles() {
        let both_active = test_entity_pe_table(true, true);
        let main_doc = |prefix: &str, root_attrs: &str, body_extra: &str| {
            format!(
                r#"{prefix}<!DOCTYPE w:document [<!ENTITY txt "hello"><!ENTITY % pe "x">]><w:document xmlns:w="{TEST_W_NS}"{root_attrs}><w:body>{body_extra}<w:p><w:r><w:t>&txt;</w:t></w:r></w:p></w:body></w:document>"#
            )
        };
        let item_doc = |prefix: &str, root_attrs: &str, body_extra: &str| {
            format!(r#"{prefix}<!DOCTYPE r [<!ENTITY txt "hello"><!ENTITY % pe "x">]><r{root_attrs}>{body_extra}&txt;</r>"#)
        };

        // Clean controls: whitespace-separated attributes, distinct expanded names, and valid prolog XML decl.
        for (label, main_xml, item_xml) in [
            ("spaced attrs", main_doc("", r#" a="x" b="y""#, ""), item_doc("", r#" a="x" b="y""#, "")),
            (
                "distinct expanded attrs",
                main_doc("", r#" xmlns:a="urn:x" xmlns:b="urn:x" a:v="1" b:w="2""#, ""),
                item_doc("", r#" xmlns:a="urn:x" xmlns:b="urn:x" a:v="1" b:w="2""#, ""),
            ),
            (
                "valid prolog xml decl",
                main_doc(r#"<?xml version="1.0" encoding="UTF-8"?>"#, "", ""),
                item_doc(r#"<?xml version="1.0" encoding="UTF-8"?>"#, "", ""),
            ),
        ] {
            let main_rep = validate_bytes_with_doctype_table(&test_main_pkg(&main_xml), Limits::default(), &both_active);
            assert_eq!(main_rep.verdict, Verdict::Fail, "main {label}: {main_rep:?}");
            assert_eq!(doctype_grade_in_report(&main_rep, "word/document.xml"), GRADE_ERROR, "main {label}");

            let item_rep = validate_bytes_with_doctype_table(&test_custom_xml_pkg(&item_xml), Limits::default(), &both_active);
            assert_eq!(item_rep.verdict, Verdict::Fail, "item {label}: {item_rep:?}");
            assert_eq!(doctype_grade_in_report(&item_rep, "customXml/item1.xml"), GRADE_ERROR, "item {label}");
        }

        // Adjacent attributes and duplicate expanded attribute names withhold without inventing errors.
        for (label, root_attrs) in
            [("adjacent attrs", r#" a="x"b="y""#), ("duplicate expanded attrs", r#" xmlns:a="urn:x" xmlns:b="urn:x" a:v="1" b:v="2""#)]
        {
            let main_rep = validate_bytes_with_doctype_table(&test_main_pkg(&main_doc("", root_attrs, "")), Limits::default(), &both_active);
            assert_eq!(main_rep.verdict, Verdict::Pass, "main {label}: {main_rep:?}");
            assert_eq!(doctype_grade_in_report(&main_rep, "word/document.xml"), GRADE_WARN, "main {label}");

            let item_rep = validate_bytes_with_doctype_table(&test_custom_xml_pkg(&item_doc("", root_attrs, "")), Limits::default(), &both_active);
            assert_eq!(item_rep.verdict, Verdict::Pass, "item {label}: {item_rep:?}");
            assert_eq!(doctype_grade_in_report(&item_rep, "customXml/item1.xml"), GRADE_WARN, "item {label}");
        }

        // Misplaced XML declaration inside root and malformed XML declaration at start withhold
        // XML-DOCTYPE to Warning while preserving the independent XML-MALFORMED diagnostic.
        for (label, prefix, body_extra) in [
            ("misplaced decl inside root", "", r#"<?xml version="1.0"?>"#),
            ("malformed decl at start", r#"<?xml version="1.0"encoding="UTF-8"?>"#, ""),
        ] {
            let main_rep = validate_bytes_with_doctype_table(&test_main_pkg(&main_doc(prefix, "", body_extra)), Limits::default(), &both_active);
            assert!(
                main_rep.findings.iter().any(|f| f.rule == "XML-MALFORMED" && f.part.as_deref() == Some("word/document.xml")),
                "main {label} should preserve XML-MALFORMED: {main_rep:?}"
            );
            assert_eq!(doctype_grade_in_report(&main_rep, "word/document.xml"), GRADE_WARN, "main {label}");

            let item_rep =
                validate_bytes_with_doctype_table(&test_custom_xml_pkg(&item_doc(prefix, "", body_extra)), Limits::default(), &both_active);
            assert!(
                item_rep.findings.iter().any(|f| f.rule == "XML-MALFORMED" && f.part.as_deref() == Some("customXml/item1.xml")),
                "item {label} should preserve XML-MALFORMED: {item_rep:?}"
            );
            assert_eq!(doctype_grade_in_report(&item_rep, "customXml/item1.xml"), GRADE_WARN, "item {label}");
        }

        // Earlier InternalEntity `[G]` form keeps its prior behavior unchanged on adjacent attributes.
        let earlier_item = r#"<!DOCTYPE r [<!ENTITY txt "hello">]><r a="x"b="y">&txt;</r>"#;
        let earlier_rep = validate_bytes_with_doctype_table(&test_custom_xml_pkg(earlier_item), Limits::default(), DOCTYPE_CELLS);
        assert_eq!(earlier_rep.verdict, Verdict::Fail, "earlier [G] adjacent attrs unchanged: {earlier_rep:?}");
        assert_eq!(doctype_grade_in_report(&earlier_rep, "customXml/item1.xml"), GRADE_ERROR, "earlier [G] adjacent attrs unchanged");
    }
}
