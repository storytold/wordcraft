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

/// One emission from a part scan, recorded in emission order so a cached fragment can be replayed
/// through any package accumulator's budgets identically to a fresh scan.
#[derive(Clone)]
pub(crate) enum Emission {
    /// A coverage note.
    Note(String),
    /// A default-graded finding from a sealed [`RuleSpec`].
    Add(&'static RuleSpec, Option<String>, String),
    /// A site-graded finding from a sealed [`SiteGrade`].
    AddGraded(&'static SiteGrade, Option<String>, String),
    /// A proven default-graded finding from a sealed [`RuleSpec`].
    AddProven(&'static RuleSpec, Option<String>, String),
    /// An `XML-DOCTYPE` finding from a sealed [`DoctypeCell`].
    AddDoctypeCell(&'static DoctypeCell, Option<String>, String),
    /// Records that custom geometry was reached (`DML-COORDINATE` added to `checks_run` once).
    RanDmlCoordinate,
    /// A measured `DML-COORDINATE` Error finding within the `findings_per_rule + 1` emission cap.
    DmlCoordinateError(String, String),
}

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
    /// When `Some`, records emissions in order for fragment caching instead of mutating
    /// `findings`/`coverage`.
    journal: Option<Vec<Emission>>,
    /// Number of `Emission::Note` calls recorded in `journal` (bounded to `limits.notes + 1`
    /// using saturating arithmetic mirroring [`Acc::allow`]).
    journal_notes: usize,
    /// Additional measured `DML-COORDINATE` errors counted past `findings_per_rule + 1` while journaling.
    journal_dml_extra: usize,
    /// H1 guard: set if an unjournalable `Acc` method (`ran`, `note_once`, or
    /// `note_coreprop_abstains`) is invoked on a journaling accumulator, causing `take_journal`
    /// to return `None` so the caller scans the part directly instead of caching it.
    journal_unsupported: bool,
}

impl Acc {
    /// Create a new accumulator initialized with the specified resource limits.
    pub(crate) fn with_limits(limits: Limits) -> Acc {
        Acc { limits, ..Acc::default() }
    }

    /// Guard H1 on journaling accumulators: methods that a fragment recorder cannot faithfully
    /// replay (`ran`, `note_once`, `note_coreprop_abstains`) disqualify the fragment so
    /// `fragment_of` returns `None` and the caller falls back to a direct scan.
    fn reject_if_journaling(&mut self) -> bool {
        observation_contract! {
            rules: "-";
            collections: "field.journal*1";
            scope: "H1 guard on Acc methods that fragment journaling cannot replay";
            loss: "none; disqualifies fragment so caller falls back to a direct scan";
            fallback: "sets journal_unsupported so fragment_of returns None";
            package_loss: "independent";
        }

        if self.journal.is_some() {
            self.journal_unsupported = true;
            return true;
        }
        false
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

        if self.reject_if_journaling() {
            return;
        }
        self.checks.push(rule);
    }

    /// Record that a custom geometry scope was reached, once per package.
    pub(crate) fn ran_dml_coordinate(&mut self) {
        observation_contract! {
            rules: "DML-COORDINATE";
            collections: "field.journal*1";
            scope: "report applicability for custom geometry";
            loss: "custom geometry may be absent from the scanned XML prefix";
            fallback: "record the rule once when the scanner reaches custom geometry";
            package_loss: "independent";
        }
        if !self.dml_coordinate_checked {
            self.dml_coordinate_checked = true;
            if let Some(journal) = &mut self.journal {
                journal.push(Emission::RanDmlCoordinate);
            } else {
                self.ran(DML_COORDINATE.id());
            }
        }
    }

    /// Count a measured `DML-COORDINATE` Error across the whole document and emit it via
    /// [`Acc::add`] at most `findings_per_rule + 1` times so repeated overflow Errors cannot
    /// append duplicate truncation coverage notes.
    pub(crate) fn add_dml_coordinate_error(&mut self, part: String, message: String) {
        observation_contract! {
            rules: "DML-COORDINATE";
            collections: "field.journal*1";
            scope: "document-wide measured DML-COORDINATE error count and capped emission";
            loss: "per-rule finding cap";
            fallback: "count every measured error across all XML parts and emit at most cap + 1 times so truncation is noted once";
            package_loss: "independent";
        }
        self.dml_coordinate_errors = self.dml_coordinate_errors.saturating_add(1);
        if let Some(journal) = &mut self.journal {
            if self.dml_coordinate_errors <= self.limits.findings_per_rule.saturating_add(1) {
                journal.push(Emission::DmlCoordinateError(part, message));
            } else {
                self.journal_dml_extra = self.journal_dml_extra.saturating_add(1);
            }
            return;
        }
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

    /// Snapshot the unknown-entry suppression flag for fragment cache keying (`FragKey`).
    pub(crate) fn unknown_unreadable_seed(&self) -> bool {
        self.unknown_unreadable
    }

    /// Construct a journaling fragment accumulator seeded with `seed_unknown` for [`crate::PartCache`].
    pub(crate) fn with_fragment_journal(limits: Limits, seed_unknown: bool) -> Acc {
        observation_contract! {
            rules: "-";
            collections: "field.journal*1,type.Vec*1";
            scope: "isolated journaling accumulator constructor for PartCache fragment scanning";
            loss: "same per-part scan budgets as Acc::with_limits";
            fallback: "replays all emissions into the package accumulator at merge time";
            package_loss: "independent";
        }

        let mut acc = Acc::with_limits(limits);
        if seed_unknown {
            acc.set_unknown_unreadable();
        }
        acc.journal = Some(Vec::new());
        acc
    }

    /// Extract the recorded journal, incomplete flag, and extra `DML-COORDINATE` error count
    /// after a part scan finishes. Returns `None` if an unsupported method (`ran`, `note_once`,
    /// or `note_coreprop_abstains`) was invoked on the recorder (H1 guard).
    pub(crate) fn take_journal(&mut self) -> Option<(Vec<Emission>, bool, usize)> {
        observation_contract! {
            rules: "-";
            collections: "field.incomplete*1,field.journal*1,type.Vec*1";
            scope: "extracts recorded fragment emissions from a journaling Acc";
            loss: "returns None if an unjournalable Acc method tripped the H1 guard";
            fallback: "caller drops the fragment claim and scans the part directly";
            package_loss: "independent";
        }

        let journal = self.journal.take().unwrap_or_default();
        if self.journal_unsupported {
            return None;
        }
        Some((journal, self.incomplete, self.journal_dml_extra))
    }

    /// Record a finding into the fragment journal, keeping the first `cap + 1` calls per rule
    /// (mirroring [`Acc::allow`]'s counter and saturating arithmetic) so replay makes every budget
    /// decision through [`Acc::allow`].
    fn record_journal_finding(&mut self, rule: &'static str, emission: Emission) {
        observation_contract! {
            rules: "-";
            collections: "field.journal*1,field.rule_counts*1";
            scope: "fragment emission journal; keeps the first cap + 1 calls per rule";
            loss: "drops only calls past cap + 1 for a rule that Acc::allow is proven to ignore";
            fallback: "replays retained calls verbatim through Acc::allow at merge time";
            package_loss: "independent";
        }

        let cap = self.limits.findings_per_rule;
        let count = self.rule_counts.entry(rule).or_insert(0);
        let keep = if *count < cap {
            *count += 1;
            true
        } else if *count == cap {
            *count = cap.saturating_add(1);
            true
        } else {
            false
        };
        if keep && let Some(journal) = &mut self.journal {
            journal.push(emission);
        }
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
            collections: "field.findings*1,field.journal*1";
            scope: "report accumulator and emission budgets; no input definition collection";
            loss: "per-rule findings, total findings, or coverage-note budget";
            fallback: "preserve emitted evidence and record truncation/Incomplete; never supplies definition absence";
            package_loss: "independent";
        }

        if self.absence_suppressed(spec.id(), spec.severity()) {
            return;
        }
        if self.journal.is_some() {
            self.record_journal_finding(spec.id(), Emission::Add(spec, part, message));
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
            collections: "field.findings*1,field.journal*1";
            scope: "report accumulator and emission budgets; no input definition collection";
            loss: "per-rule findings, total findings, or coverage-note budget";
            fallback: "preserve emitted evidence and record truncation/Incomplete; never supplies definition absence";
            package_loss: "independent";
        }

        if self.absence_suppressed(grade.rule(), grade.severity()) {
            return;
        }
        if self.journal.is_some() {
            self.record_journal_finding(grade.rule(), Emission::AddGraded(grade, part, message));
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
            collections: "field.findings*1,field.journal*1";
            scope: "report accumulator and emission budgets; no input definition collection";
            loss: "per-rule findings, total findings, or coverage-note budget";
            fallback: "preserve emitted evidence and record truncation/Incomplete; never supplies definition absence";
            package_loss: "independent";
        }

        if self.journal.is_some() {
            self.record_journal_finding(spec.id(), Emission::AddProven(spec, part, message));
            return;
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
            collections: "field.findings*1,field.journal*1";
            scope: "report accumulator and emission budgets; no input definition collection";
            loss: "per-rule findings, total findings, or coverage-note budget";
            fallback: "preserve emitted evidence and record truncation/Incomplete; never supplies definition absence";
            package_loss: "independent";
        }

        if self.absence_suppressed(XML_DOCTYPE_ID, cell.severity()) {
            return;
        }
        if self.journal.is_some() {
            self.record_journal_finding(XML_DOCTYPE_ID, Emission::AddDoctypeCell(cell, part, message));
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
            collections: "field.coverage*3,field.journal*1";
            scope: "report accumulator and emission budgets; no input definition collection";
            loss: "per-rule findings, total findings, or coverage-note budget";
            fallback: "preserve emitted evidence and record truncation/Incomplete; never supplies definition absence";
            package_loss: "independent";
        }

        if let Some(journal) = &mut self.journal {
            let limit = self.limits.notes;
            if self.journal_notes < limit {
                self.journal_notes += 1;
                journal.push(Emission::Note(message));
            } else if self.journal_notes == limit {
                self.journal_notes = limit.saturating_add(1);
                journal.push(Emission::Note(message));
            }
            return;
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

    /// Replay a cached fragment's ordered emission journal through this accumulator's budgets.
    pub(crate) fn absorb_fragment(&mut self, frag: &crate::cache::Fragment) {
        observation_contract! {
            rules: "-";
            collections: "field.incomplete*1,field.journal*1";
            scope: "replays cached per-part emissions through the package accumulator";
            loss: "per-rule finding cap or coverage-note budget";
            fallback: "applies identical budget decisions as a fresh scan";
            package_loss: "independent";
        }

        self.replay(frag.journal.iter().cloned(), frag.incomplete, frag.dml_coordinate_extra);
    }

    /// Replay one emission stream through this accumulator's budgets, then merge its incomplete bit
    /// and any extra `DML-COORDINATE` error count past the emission cap.
    pub(crate) fn replay(&mut self, journal: impl IntoIterator<Item = Emission>, incomplete: bool, dml_coordinate_extra: usize) {
        observation_contract! {
            rules: "-";
            collections: "field.incomplete*1";
            scope: "replays ordered emissions through sealed Acc entry points";
            loss: "per-rule finding cap or coverage-note budget";
            fallback: "applies identical budget decisions as a fresh scan";
            package_loss: "independent";
        }

        self.incomplete |= incomplete;
        for emission in journal {
            match emission {
                Emission::Note(note) => self.note(note),
                Emission::Add(spec, part, message) => self.add(spec, part, message),
                Emission::AddGraded(grade, part, message) => self.add_graded(grade, part, message),
                Emission::AddProven(spec, part, message) => self.add_proven(spec, part, message),
                Emission::AddDoctypeCell(cell, part, message) => self.add_doctype_cell(cell, part, message),
                Emission::RanDmlCoordinate => self.ran_dml_coordinate(),
                Emission::DmlCoordinateError(part, message) => self.add_dml_coordinate_error(part, message),
            }
        }
        self.dml_coordinate_errors = self.dml_coordinate_errors.saturating_add(dml_coordinate_extra);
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

        if self.reject_if_journaling() {
            return;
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

        if self.reject_if_journaling() {
            return;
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
        let pkg = package::load(&bytes, &mut acc, None).unwrap();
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

    /// Snapshot of every I2 accumulator field that can influence later checks or the final report.
    #[derive(Debug, PartialEq, Eq)]
    struct AccStateSnapshot {
        findings: Vec<(&'static str, Severity, Evidence, Option<String>, String)>,
        coverage: Vec<String>,
        checks: Vec<&'static str>,
        incomplete: bool,
        notes_exhausted: bool,
        coreprop_abstains: Option<(Option<usize>, usize, String)>,
        rule_counts: Vec<(&'static str, usize)>,
        dml_coordinate_checked: bool,
        dml_coordinate_errors: usize,
        reachability_sources_noted: bool,
        unknown_unreadable: bool,
    }

    impl AccStateSnapshot {
        fn of(acc: &Acc) -> Self {
            let mut rule_counts: Vec<(&'static str, usize)> = acc.rule_counts.iter().map(|(&k, &v)| (k, v)).collect();
            rule_counts.sort_unstable_by_key(|&(k, _)| k);
            Self {
                findings: acc.findings.iter().map(|f| (f.rule, f.severity, f.evidence, f.part.clone(), f.message.clone())).collect(),
                coverage: acc.coverage.clone(),
                checks: acc.checks.clone(),
                incomplete: acc.incomplete,
                notes_exhausted: acc.notes_exhausted,
                coreprop_abstains: acc.coreprop_abstains.as_ref().map(|g| (g.slot_start, g.slot_count, g.summary.clone())),
                rule_counts,
                dml_coordinate_checked: acc.dml_coordinate_checked,
                dml_coordinate_errors: acc.dml_coordinate_errors,
                reachability_sources_noted: acc.reachability_sources_noted,
                unknown_unreadable: acc.unknown_unreadable,
            }
        }
    }

    /// One scanner-callable operation on `Acc`, used to compare direct execution against
    /// record-and-replay from identical starting states.
    #[derive(Clone)]
    enum ScanOp {
        Note(&'static str),
        Add(&'static RuleSpec, &'static str, &'static str),
        AddGraded(&'static SiteGrade, &'static str, &'static str),
        AddProven(&'static RuleSpec, &'static str, &'static str),
        AddDoctypeCell(&'static DoctypeCell, &'static str, &'static str),
        RanDmlCoordinate,
        DmlCoordinateError(&'static str, &'static str),
        SetIncomplete,
    }

    fn apply_scan_ops(acc: &mut Acc, ops: &[ScanOp]) {
        for op in ops {
            match *op {
                ScanOp::Note(m) => acc.note(m.to_string()),
                ScanOp::Add(spec, p, m) => acc.add(spec, Some(p.to_string()), m.to_string()),
                ScanOp::AddGraded(grade, p, m) => acc.add_graded(grade, Some(p.to_string()), m.to_string()),
                ScanOp::AddProven(spec, p, m) => acc.add_proven(spec, Some(p.to_string()), m.to_string()),
                ScanOp::AddDoctypeCell(cell, p, m) => acc.add_doctype_cell(cell, Some(p.to_string()), m.to_string()),
                ScanOp::RanDmlCoordinate => acc.ran_dml_coordinate(),
                ScanOp::DmlCoordinateError(p, m) => acc.add_dml_coordinate_error(p.to_string(), m.to_string()),
                ScanOp::SetIncomplete => acc.set_incomplete(),
            }
        }
    }

    fn record_and_replay_eq(
        label: &str,
        limits: Limits,
        seed_unknown: bool,
        setup: impl Fn(&mut Acc),
        fragments: &[&[ScanOp]],
        after: impl Fn(&mut Acc),
    ) -> (Acc, Acc) {
        let mut direct = Acc::with_limits(limits);
        let mut replayed = Acc::with_limits(limits);
        if seed_unknown {
            direct.set_unknown_unreadable();
            replayed.set_unknown_unreadable();
        }
        setup(&mut direct);
        setup(&mut replayed);
        assert_eq!(AccStateSnapshot::of(&direct), AccStateSnapshot::of(&replayed), "{label}: setup diverged");

        for (i, ops) in fragments.iter().enumerate() {
            apply_scan_ops(&mut direct, ops);
            let mut recorder = Acc::with_fragment_journal(limits, seed_unknown);
            apply_scan_ops(&mut recorder, ops);
            let (journal, incomplete, dml_extra) = recorder.take_journal().expect("supported scan ops must journal");
            replayed.replay(journal, incomplete, dml_extra);
            assert_eq!(AccStateSnapshot::of(&direct), AccStateSnapshot::of(&replayed), "{label}: I2 state diverged after fragment {i}");
        }

        after(&mut direct);
        after(&mut replayed);
        assert_eq!(AccStateSnapshot::of(&direct), AccStateSnapshot::of(&replayed), "{label}: I2 state diverged after post-replay calls");
        (direct, replayed)
    }

    #[test]
    fn fragment_journal_replay_matches_direct_acc_state() {
        let coreprop_post = |acc: &mut Acc| {
            let mut notes = vec!["coreprop bucket a".to_string(), "coreprop bucket b".to_string()];
            acc.note_coreprop_abstains(&mut notes, "coreprop summary ab".to_string());
        };

        // B1: N=3, part emits 5 notes -> notes_exhausted MUST be true immediately after replay.
        let (_, b1) = record_and_replay_eq(
            "B1",
            Limits { notes: 3, findings_per_rule: 2, ..Limits::default() },
            false,
            |_| {},
            &[&[ScanOp::Note("n0"), ScanOp::Note("n1"), ScanOp::Note("n2"), ScanOp::Note("n3"), ScanOp::Note("n4")]],
            coreprop_post,
        );
        assert!(b1.notes_exhausted);

        // B2: N=3, part emits exactly 3 notes -> not exhausted after replay, exhausted by post coreprops.
        let (_, b2) = record_and_replay_eq(
            "B2",
            Limits { notes: 3, findings_per_rule: 2, ..Limits::default() },
            false,
            |_| {},
            &[&[ScanOp::Note("n0"), ScanOp::Note("n1"), ScanOp::Note("n2")]],
            |acc| {
                assert!(!acc.notes_exhausted, "B2 must not exhaust on exactly N notes");
                coreprop_post(acc);
            },
        );
        assert!(b2.notes_exhausted);

        // B3: N=3, 2 prior notes + 2 fragment notes -> exhausts on 2nd fragment note.
        let (_, b3) = record_and_replay_eq(
            "B3",
            Limits { notes: 3, findings_per_rule: 2, ..Limits::default() },
            false,
            |acc| {
                acc.note("p0".into());
                acc.note("p1".into());
            },
            &[&[ScanOp::Note("f0"), ScanOp::Note("f1")]],
            |_| {},
        );
        assert!(b3.notes_exhausted);

        // B4 (1-slot summary) & multi-slot compaction (Review Minor 3):
        // Three slots filled by two distinct abstention buckets and one ordinary note; the next
        // note compacts in place and fits without exhaustion, and the following note installs the
        // exhaustion marker while preserving the earlier summary.
        let (_, multi) = record_and_replay_eq(
            "B4-multi-slot-compaction",
            Limits { notes: 3, findings_per_rule: 2, ..Limits::default() },
            false,
            |acc| {
                let mut notes = vec!["bucket 1 abstained".to_string(), "bucket 2 abstained".to_string()];
                acc.note_coreprop_abstains(&mut notes, "compact abstention summary".to_string());
                acc.note("ordinary note".into());
                assert_eq!(acc.coverage.len(), 3);
                assert!(!acc.notes_exhausted);
                assert_eq!(acc.coreprop_abstains.as_ref().map(|g| g.slot_count), Some(2));
            },
            &[&[ScanOp::Note("compacting note")], &[ScanOp::Note("exhausting note"), ScanOp::Note("extra ignored note")]],
            |_| {},
        );
        assert!(multi.notes_exhausted);
        assert_eq!(multi.coverage.len(), 3);
        assert_eq!(multi.coverage[0], "compact abstention summary");
        assert_eq!(multi.coverage[1], "ordinary note");
        assert!(multi.coverage[2].contains("coverage-note budget exhausted"));

        // Verify intermediate state after only the first (compacting) fragment: no exhaustion yet.
        let (_, mid) = record_and_replay_eq(
            "B4-multi-slot-mid",
            Limits { notes: 3, findings_per_rule: 2, ..Limits::default() },
            false,
            |acc| {
                let mut notes = vec!["bucket 1 abstained".to_string(), "bucket 2 abstained".to_string()];
                acc.note_coreprop_abstains(&mut notes, "compact abstention summary".to_string());
                acc.note("ordinary note".into());
            },
            &[&[ScanOp::Note("compacting note")]],
            |_| {},
        );
        assert!(!mid.notes_exhausted, "compaction must free a slot without exhausting");
        assert_eq!(mid.coverage, vec!["compact abstention summary", "ordinary note", "compacting note"]);
        assert_eq!(mid.coreprop_abstains.as_ref().map(|g| (g.slot_start, g.slot_count)), Some((Some(0), 1)));

        // B4 with 1-slot group: N=1, 1-slot summary overwritten by marker preserves summary suffix.
        let (_, b4_one) = record_and_replay_eq(
            "B4-one-slot",
            Limits { notes: 1, findings_per_rule: 2, ..Limits::default() },
            false,
            |acc| {
                let mut notes = vec!["b1".to_string(), "b2".to_string(), "b3".to_string()];
                acc.note_coreprop_abstains(&mut notes, "three-value summary".to_string());
            },
            &[&[ScanOp::Note("f0"), ScanOp::Note("f1")]],
            |_| {},
        );
        assert!(b4_one.notes_exhausted);
        assert!(b4_one.coverage[0].ends_with("three-value summary"), "{:?}", b4_one.coverage);

        // B5: N=0 -> notes_exhausted=true, incomplete=true, empty coverage.
        let (_, b5) = record_and_replay_eq(
            "B5",
            Limits { notes: 0, findings_per_rule: 1, ..Limits::default() },
            false,
            |_| {},
            &[&[ScanOp::Note("n0"), ScanOp::Add(&STRUCT_TC_NO_P, "word/document.xml", "a"), ScanOp::Add(&STRUCT_TC_NO_P, "word/document.xml", "b")]],
            coreprop_post,
        );
        assert!(b5.notes_exhausted && b5.incomplete && b5.coverage.is_empty());

        // C1, C2, C3, C4, C5, cap=0, mixed entry points, DML extra count, and absence suppression.
        let c1_ops = [
            ScanOp::Add(&STRUCT_TC_NO_P, "p1", "a1"),
            ScanOp::Add(&STRUCT_TC_NO_P, "p1", "a2"),
            ScanOp::Add(&STRUCT_TC_NO_P, "p1", "a3"),
            ScanOp::Add(&STRUCT_TC_NO_P, "p1", "a4"),
            ScanOp::Add(&STRUCT_TC_NO_P, "p1", "a5"),
            ScanOp::Add(&STRUCT_DELTEXT, "p1", "b1"),
            ScanOp::Add(&STRUCT_DELTEXT, "p1", "b2"),
            ScanOp::Add(&STRUCT_DELTEXT, "p1", "b3"),
        ];
        let (_, c1) = record_and_replay_eq("C1", Limits { notes: 3, findings_per_rule: 2, ..Limits::default() }, false, |_| {}, &[&c1_ops], |_| {});
        assert_eq!(c1.rule_counts.get(STRUCT_DELTEXT.id()).copied(), Some(3));

        let c2_p2 = [ScanOp::Note("later part note"), ScanOp::Add(&STRUCT_DELTEXT, "p2", "b4")];
        record_and_replay_eq("C2", Limits { notes: 4, findings_per_rule: 2, ..Limits::default() }, false, |_| {}, &[&c1_ops, &c2_p2], |_| {});

        let c3_ops = [
            ScanOp::Add(&STRUCT_TC_NO_P, "p1", "a1"),
            ScanOp::Add(&STRUCT_TC_NO_P, "p1", "a2"),
            ScanOp::Add(&STRUCT_DELTEXT, "p1", "b1"),
            ScanOp::Add(&STRUCT_DELTEXT, "p1", "b2"),
        ];
        let (_, c3) = record_and_replay_eq("C3", Limits { notes: 1, findings_per_rule: 1, ..Limits::default() }, false, |_| {}, &[&c3_ops], |_| {});
        assert!(c3.notes_exhausted);

        record_and_replay_eq(
            "C4",
            Limits { notes: 2, findings_per_rule: 1, ..Limits::default() },
            false,
            |acc| {
                acc.note("p0".into());
                acc.note("p1".into());
            },
            &[&[ScanOp::Add(&STRUCT_TC_NO_P, "p1", "a1"), ScanOp::Add(&STRUCT_TC_NO_P, "p1", "a2"), ScanOp::Add(&STRUCT_TC_NO_P, "p1", "a3")]],
            coreprop_post,
        );

        record_and_replay_eq(
            "C5",
            Limits { notes: 4, findings_per_rule: 3, ..Limits::default() },
            false,
            |acc| {
                acc.add(&STRUCT_TC_NO_P, Some("p0".into()), "pre1".into());
                acc.add(&STRUCT_TC_NO_P, Some("p0".into()), "pre2".into());
            },
            &[&[ScanOp::Add(&STRUCT_TC_NO_P, "p1", "a1"), ScanOp::Add(&STRUCT_TC_NO_P, "p1", "a2"), ScanOp::Add(&STRUCT_TC_NO_P, "p1", "a3")]],
            |_| {},
        );

        let mixed_ops = [
            ScanOp::RanDmlCoordinate,
            ScanOp::RanDmlCoordinate,
            ScanOp::DmlCoordinateError("p1", "d1"),
            ScanOp::DmlCoordinateError("p1", "d2"),
            ScanOp::DmlCoordinateError("p1", "d3"),
            ScanOp::DmlCoordinateError("p1", "d4"),
            ScanOp::AddGraded(&DML_COORDINATE_UNMEASURED, "p1", "w1"),
            ScanOp::AddProven(&PKG_NO_MAIN, "p1", "proven"),
            ScanOp::AddDoctypeCell(&DOCTYPE_CELLS[0], "p1", "dt"),
            ScanOp::Add(&REF_NOTE, "p1", "absence-class"),
            ScanOp::SetIncomplete,
        ];
        for seed_unknown in [false, true] {
            for (notes, cap) in [(0, 0), (2, 1), (4, 2)] {
                let label = format!("mixed(seed={seed_unknown},N={notes},cap={cap})");
                record_and_replay_eq(
                    &label,
                    Limits { notes, findings_per_rule: cap, ..Limits::default() },
                    seed_unknown,
                    |_| {},
                    &[&mixed_ops, &mixed_ops],
                    coreprop_post,
                );
            }
        }

        // Extreme limits (Review Low 1): usize::MAX must never overflow arithmetic in recorder or replay.
        record_and_replay_eq(
            "extreme-usize-max",
            Limits { notes: usize::MAX, findings_per_rule: usize::MAX, ..Limits::default() },
            false,
            |_| {},
            &[&mixed_ops],
            |_| {},
        );
    }

    #[test]
    fn fragment_journal_h1_guard_rejects_unjournalable_calls() {
        let limits = Limits::default();

        let mut rec_ran = Acc::with_fragment_journal(limits, false);
        rec_ran.ran("XML-MALFORMED");
        assert!(rec_ran.checks.is_empty(), "H1 guard must not mutate checks on recorder");
        assert!(rec_ran.take_journal().is_none(), "calling ran() on recorder must disqualify fragment");

        let mut rec_note_once = Acc::with_fragment_journal(limits, false);
        rec_note_once.note_once("deduped note".to_string());
        assert!(rec_note_once.coverage.is_empty(), "H1 guard must not mutate coverage on recorder");
        assert!(rec_note_once.take_journal().is_none(), "calling note_once() on recorder must disqualify fragment");

        let mut rec_coreprop = Acc::with_fragment_journal(limits, false);
        let mut notes = vec!["bucket".to_string()];
        rec_coreprop.note_coreprop_abstains(&mut notes, "summary".to_string());
        assert!(rec_coreprop.coverage.is_empty() && !rec_coreprop.incomplete, "H1 guard must not mutate recorder state");
        assert!(rec_coreprop.take_journal().is_none(), "calling note_coreprop_abstains() on recorder must disqualify fragment");
    }
}
