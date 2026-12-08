//! Shared Markup Compatibility and Extensibility (MCE, ECMA-376 Part 3) namespace
//! classification tables and streaming projector for `wordcraft-validate`.
//!
//! All namespace classifications encode measured Windows Word behaviour from:
//! - **MCE Requires census (2026-12-04)**: Azure Windows Word oracle, probe v2
//!   (`OracleProbe` -> `word-com-probe2.ps1`), session 1 `verdicts2-run-20261204-133051.jsonl`
//!   (37 files, 0 no-verdict) and fresh session 2 refusal re-probe
//!   `verdicts2-run-20261204-133709.jsonl` (all 28 candidate refusals + positive control
//!   reproduced).
//! - **Critic-probe campaign (2026-12-05)**: Azure Windows Word oracle, probe v2, two fresh
//!   sessions per fixture, run ids `verdicts2-run-20261205-221005` / `221252` (set 1),
//!   `221654` / `221854` (set 2), `222211` / `222358` (set 3).
//!
//! `mc:Choice/@Requires` support and `mc:Ignorable` stripping are **separate** mechanisms:
//! `http://schemas.microsoft.com/office/drawing/2016/5/11/chartex` is NOT supported in
//! `mc:Choice/@Requires` (census row #20), yet KEEPS its content under `mc:Ignorable`
//! (critic-probe P2/P2c).

/// Classification of a resolved namespace URI for `mc:Choice/@Requires`.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum RequiresSupport {
    /// Measured supported by Windows Word (census 2026-12-04): an `mc:Choice` requiring
    /// only supported namespaces is selected.
    Supported,
    /// Definite-unsupported by Windows Word: either one of the 7 measured NOT-supported
    /// census rows (2026-12-04) or an unlisted URI (critic-probe U1, 2026-12-05).
    Unsupported,
}

/// Classification of a resolved namespace URI when listed in an in-scope `mc:Ignorable`.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum IgnorableAction {
    /// Content is kept even when the namespace prefix appears in `mc:Ignorable` (the 28
    /// Requires-supported namespaces plus the measured `chartex 2016/5/11` exception,
    /// critic-probe P2/P2c, 2026-12-05).
    Keep,
    /// Subtree is stripped when the namespace prefix appears in `mc:Ignorable` unless
    /// unwrapped by `mc:ProcessContent` (critic-probes N1–N6 and U2, 2026-12-05).
    Strip,
}

/// The 28 namespace URIs measured as SUPPORTED in `mc:Choice/@Requires` on Windows Word.
///
/// Provenance: MCE census 2026-12-04 (`verdicts2-run-20261204-133051.jsonl`, re-probed in
/// `verdicts2-run-20261204-133709.jsonl`). Exact URI equality only; any URI not in this
/// table is Definite-unsupported (critic-probe U1, 2026-12-05).
pub(crate) const REQUIRES_SUPPORTED: &[&str] = &[
    // Census #1–#4: core OOXML DrawingML and WordprocessingML.
    "http://schemas.openxmlformats.org/drawingml/2006/main",
    "http://schemas.openxmlformats.org/drawingml/2006/picture",
    "http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing",
    "http://schemas.openxmlformats.org/wordprocessingml/2006/main",
    // Census #5–#12: Word 2010–2016 extensions.
    "http://schemas.microsoft.com/office/word/2010/wordprocessingCanvas",
    "http://schemas.microsoft.com/office/word/2010/wordprocessingShape",
    "http://schemas.microsoft.com/office/word/2010/wordprocessingGroup",
    "http://schemas.microsoft.com/office/word/2010/wordprocessingDrawing",
    "http://schemas.microsoft.com/office/word/2010/wordml",
    "http://schemas.microsoft.com/office/word/2012/wordml",
    "http://schemas.microsoft.com/office/word/2015/wordml/symex",
    "http://schemas.microsoft.com/office/word/2016/wordml/cid",
    // Census #13–#15: Office DrawingML extensions.
    "http://schemas.microsoft.com/office/drawing/2010/slicer",
    "http://schemas.microsoft.com/office/drawing/2012/chartStyle",
    "http://schemas.microsoft.com/office/drawing/2013/main/command",
    // Census #16–#19, #21–#22: supported chartex URIs (2016/5/11 is NOT supported).
    "http://schemas.microsoft.com/office/drawing/2014/chartex",
    "http://schemas.microsoft.com/office/drawing/2015/9/8/chartex",
    "http://schemas.microsoft.com/office/drawing/2016/5/9/chartex",
    "http://schemas.microsoft.com/office/drawing/2016/5/10/chartex",
    "http://schemas.microsoft.com/office/drawing/2016/5/12/chartex",
    "http://schemas.microsoft.com/office/drawing/2016/5/13/chartex",
    // Census #26–#30: DrawingML chart/diagram/spreadsheet and OPC relationships.
    "http://schemas.openxmlformats.org/drawingml/2006/chart",
    "http://schemas.openxmlformats.org/drawingml/2006/chartDrawing",
    "http://schemas.openxmlformats.org/drawingml/2006/diagram",
    "http://schemas.openxmlformats.org/drawingml/2006/spreadsheetDrawing",
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships",
    // Census #33–#34: PowerPoint and Excel 2010 namespaces measured supported.
    "http://schemas.microsoft.com/office/powerpoint/2010/main",
    "http://schemas.microsoft.com/office/excel/2010/spreadsheetDrawing",
];

/// The 7 candidate namespace URIs measured as NOT supported in `mc:Choice/@Requires` on
/// Windows Word (recorded explicitly for auditability and exhaustive census tests).
///
/// Provenance: MCE census 2026-12-04 (`verdicts2-run-20261204-133051.jsonl`, rows #20,
/// #23–#25, #31–#32, #35). Unlisted URIs are also Definite-unsupported.
pub(crate) const REQUIRES_UNSUPPORTED_MEASURED: &[&str] = &[
    // Census #20: unsupported in Requires, but KEPT under mc:Ignorable (P2/P2c).
    "http://schemas.microsoft.com/office/drawing/2016/5/11/chartex",
    // Census #23–#25: unsupported chartex and wordml12 namespaces.
    "http://schemas.microsoft.com/office/drawing/2017/3/21/chartex",
    "http://schemas.microsoft.com/office/drawing/2008/1/11/chartex",
    "http://schemas.microsoft.com/office/word/2006/wordml12",
    // Census #31–#32: Mac Word namespaces.
    "http://schemas.microsoft.com/office/mac/word/2011/1",
    "http://schemas.microsoft.com/office/mac/word/2012/1",
    // Census #35: negative control URI.
    "urn:example.com/definitely-not-a-word-namespace",
];

/// The 29 namespace URIs whose content is KEPT when listed in `mc:Ignorable` on Windows Word.
///
/// Separate table from [`REQUIRES_SUPPORTED`]: contains the 28 Requires-supported URIs
/// (census 2026-12-04) PLUS `http://schemas.microsoft.com/office/drawing/2016/5/11/chartex`,
/// which is unsupported in `@Requires` (census #20) yet keeps its content under
/// `mc:Ignorable` (critic-probe P2/P2c, 2026-12-05, `verdicts2-run-20261205-221005` /
/// `221252`, `221654` / `221854`, `222211` / `222358`). Any URI outside this table is
/// stripped under `mc:Ignorable` (critic-probes N1–N6 and U2, 2026-12-05).
pub(crate) const IGNORABLE_KEPT: &[&str] = &[
    // The 28 Requires-supported namespaces (census 2026-12-04).
    "http://schemas.openxmlformats.org/drawingml/2006/main",
    "http://schemas.openxmlformats.org/drawingml/2006/picture",
    "http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing",
    "http://schemas.openxmlformats.org/wordprocessingml/2006/main",
    "http://schemas.microsoft.com/office/word/2010/wordprocessingCanvas",
    "http://schemas.microsoft.com/office/word/2010/wordprocessingShape",
    "http://schemas.microsoft.com/office/word/2010/wordprocessingGroup",
    "http://schemas.microsoft.com/office/word/2010/wordprocessingDrawing",
    "http://schemas.microsoft.com/office/word/2010/wordml",
    "http://schemas.microsoft.com/office/word/2012/wordml",
    "http://schemas.microsoft.com/office/word/2015/wordml/symex",
    "http://schemas.microsoft.com/office/word/2016/wordml/cid",
    "http://schemas.microsoft.com/office/drawing/2010/slicer",
    "http://schemas.microsoft.com/office/drawing/2012/chartStyle",
    "http://schemas.microsoft.com/office/drawing/2013/main/command",
    "http://schemas.microsoft.com/office/drawing/2014/chartex",
    "http://schemas.microsoft.com/office/drawing/2015/9/8/chartex",
    "http://schemas.microsoft.com/office/drawing/2016/5/9/chartex",
    "http://schemas.microsoft.com/office/drawing/2016/5/10/chartex",
    // Critic-probe P2/P2c exception (2026-12-05): unsupported in @Requires, KEPT in mc:Ignorable.
    "http://schemas.microsoft.com/office/drawing/2016/5/11/chartex",
    "http://schemas.microsoft.com/office/drawing/2016/5/12/chartex",
    "http://schemas.microsoft.com/office/drawing/2016/5/13/chartex",
    "http://schemas.openxmlformats.org/drawingml/2006/chart",
    "http://schemas.openxmlformats.org/drawingml/2006/chartDrawing",
    "http://schemas.openxmlformats.org/drawingml/2006/diagram",
    "http://schemas.openxmlformats.org/drawingml/2006/spreadsheetDrawing",
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships",
    "http://schemas.microsoft.com/office/powerpoint/2010/main",
    "http://schemas.microsoft.com/office/excel/2010/spreadsheetDrawing",
];

/// The 6 measured census-unsupported namespace URIs confirmed STRIPPED under `mc:Ignorable`
/// on Windows Word (recorded explicitly for auditability and tests).
///
/// Provenance: critic-probe campaign 2026-12-05 (probes N1–N6, `verdicts2-run-20261205-221005` /
/// `221252`, `221654` / `221854`, `222211` / `222358`). Unlisted URIs are also stripped (U2).
pub(crate) const IGNORABLE_STRIP_MEASURED: &[&str] = &[
    // N1
    "http://schemas.microsoft.com/office/drawing/2017/3/21/chartex",
    // N2
    "http://schemas.microsoft.com/office/drawing/2008/1/11/chartex",
    // N3
    "http://schemas.microsoft.com/office/word/2006/wordml12",
    // N4
    "http://schemas.microsoft.com/office/mac/word/2011/1",
    // N5
    "http://schemas.microsoft.com/office/mac/word/2012/1",
    // N6
    "urn:example.com/definitely-not-a-word-namespace",
];

/// Classify a resolved namespace URI for `mc:Choice/@Requires` evaluation.
///
/// Returns [`RequiresSupport::Supported`] iff `uri` matches an exact entry in
/// [`REQUIRES_SUPPORTED`]; any other resolved URI (measured unsupported or unlisted)
/// returns [`RequiresSupport::Unsupported`].
pub(crate) fn classify_requires(uri: &[u8]) -> RequiresSupport {
    if REQUIRES_SUPPORTED.iter().any(|entry| entry.as_bytes() == uri) { RequiresSupport::Supported } else { RequiresSupport::Unsupported }
}

/// Classify a resolved namespace URI for `mc:Ignorable` subtree stripping.
///
/// Uses [`IGNORABLE_KEPT`] (distinct from [`REQUIRES_SUPPORTED`] because
/// `http://schemas.microsoft.com/office/drawing/2016/5/11/chartex` is kept under
/// `mc:Ignorable` despite being unsupported in `@Requires`). Any resolved URI not in
/// [`IGNORABLE_KEPT`] returns [`IgnorableAction::Strip`].
pub(crate) fn classify_ignorable(uri: &[u8]) -> IgnorableAction {
    if IGNORABLE_KEPT.iter().any(|entry| entry.as_bytes() == uri) { IgnorableAction::Keep } else { IgnorableAction::Strip }
}
