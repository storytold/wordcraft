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
//!
//! ## Lookahead design
//!
//! Before selecting an `mc:Fallback`, the projector verifies that no `Choice`, second
//! `Fallback`, or unresolved `Choice`/`Fallback` sibling follows before the enclosing
//! `mc:AlternateContent` closes. Rather than re-reading descendants for each nested
//! `mc:Fallback` (which would do quadratic event work and double-charge `max_events`),
//! lookahead pulls raw zero-copy events from the single underlying [`XmlReader`] into an
//! internal FIFO buffer, counting each raw XML event once against `max_events`. One
//! forward scan through an outer `mc:Fallback` to `</mc:AlternateContent>` tracks nested
//! `mc:AlternateContent` frames and precomputes the finality verdict for every inner
//! `mc:Fallback` in the same pass, so replaying buffered events decides nested Fallbacks
//! in O(1) with strictly linear total event work. Lookahead reuses the reader's
//! `NamespaceResolver` stack in place (unwinding back to the `mc:Fallback` level and
//! re-pushing only that element's own bindings on exit), so sibling Fallbacks under large
//! inherited namespace declarations never clone ancestor namespace buffers.

#[cfg(test)]
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use std::{
    borrow::Cow,
    collections::{HashMap, HashSet, VecDeque, hash_map::Entry},
    hash::{BuildHasher, Hash, Hasher},
};

use quick_xml::{
    events::{BytesStart, Event, attributes::AttrError},
    name::{NamespaceResolver, QName},
};

#[cfg(test)]
use crate::xml::{
    AttrNamespaceWork, CountingBuildHasher, HashWorkSnapshot, LONG_KEY_HASH_THRESHOLD, PayloadAllocWork, TableRetention, UriHandle,
    hash_table_capacity_bytes,
};
use crate::{
    Limits, NS_MC,
    mce_payload::LocalPayload,
    xml::{AttrResolveSite, AttrValue, AttributeNamespace, ResolvedUri, XmlReader, attr_value},
};

/// Maximum active `mc:Ignorable` strip URIs or `mc:ProcessContent` rules tracked at once.
const MAX_SCOPE_ENTRIES: usize = 4_096;

/// Immutable MCE policy classification bits computed once when a dynamic URI slot is created.
///
/// Keeps MC protection ([`Self::is_mc`]) separate from the measured [`IGNORABLE_KEPT`] set
/// ([`Self::is_ignorable_keep`]) and [`REQUIRES_SUPPORTED`] set ([`Self::is_requires_supported`]).
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct UriClass(u8);

impl UriClass {
    /// No MCE policy bits set (also used for the permanent `xml` and `xmlns` descriptors).
    pub(crate) const EMPTY: Self = Self(0);
    const MC: u8 = 1 << 0;
    const IGNORABLE_KEEP: u8 = 1 << 1;
    const REQUIRES_SUPPORTED: u8 = 1 << 2;

    pub(crate) const fn is_mc(self) -> bool {
        (self.0 & Self::MC) != 0
    }

    pub(crate) const fn is_ignorable_keep(self) -> bool {
        (self.0 & Self::IGNORABLE_KEEP) != 0
    }

    pub(crate) const fn is_requires_supported(self) -> bool {
        (self.0 & Self::REQUIRES_SUPPORTED) != 0
    }
}

/// Binding-time URI classification work counters isolated per reader/projector in tests.
#[cfg(test)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct UriClassWork {
    pub(crate) classify_calls: usize,
    pub(crate) long_classify_calls: usize,
    pub(crate) classify_table_checks: usize,
    pub(crate) classify_eq_calls: usize,
    pub(crate) classify_eq_bytes: usize,
    pub(crate) long_classify_eq_bytes: usize,
}

#[cfg(test)]
#[derive(Clone)]
pub(crate) struct UriClassCounters {
    classify_calls: Arc<AtomicUsize>,
    long_classify_calls: Arc<AtomicUsize>,
    classify_table_checks: Arc<AtomicUsize>,
    classify_eq_calls: Arc<AtomicUsize>,
    classify_eq_bytes: Arc<AtomicUsize>,
    long_classify_eq_bytes: Arc<AtomicUsize>,
}

#[cfg(test)]
impl UriClassCounters {
    pub(crate) fn new() -> Self {
        Self {
            classify_calls: Arc::new(AtomicUsize::new(0)),
            long_classify_calls: Arc::new(AtomicUsize::new(0)),
            classify_table_checks: Arc::new(AtomicUsize::new(0)),
            classify_eq_calls: Arc::new(AtomicUsize::new(0)),
            classify_eq_bytes: Arc::new(AtomicUsize::new(0)),
            long_classify_eq_bytes: Arc::new(AtomicUsize::new(0)),
        }
    }

    pub(crate) fn snapshot(&self) -> UriClassWork {
        UriClassWork {
            classify_calls: self.classify_calls.load(Ordering::Relaxed),
            long_classify_calls: self.long_classify_calls.load(Ordering::Relaxed),
            classify_table_checks: self.classify_table_checks.load(Ordering::Relaxed),
            classify_eq_calls: self.classify_eq_calls.load(Ordering::Relaxed),
            classify_eq_bytes: self.classify_eq_bytes.load(Ordering::Relaxed),
            long_classify_eq_bytes: self.long_classify_eq_bytes.load(Ordering::Relaxed),
        }
    }
}

fn eq_policy_bytes(expected: &[u8], actual: &[u8], #[cfg(test)] counters: &UriClassCounters) -> bool {
    #[cfg(test)]
    counters.classify_table_checks.fetch_add(1, Ordering::Relaxed);
    if expected.len() != actual.len() {
        return false;
    }
    #[cfg(test)]
    {
        counters.classify_eq_calls.fetch_add(1, Ordering::Relaxed);
        counters.classify_eq_bytes.fetch_add(actual.len(), Ordering::Relaxed);
        if actual.len() >= LONG_KEY_HASH_THRESHOLD {
            counters.long_classify_eq_bytes.fetch_add(actual.len(), Ordering::Relaxed);
        }
    }
    expected == actual
}

/// Pure binding-time URI classifier called on each fresh dynamic URI slot in the gated
/// namespace table. Compares lengths first against `NS_MC`, `IGNORABLE_KEPT`, and
/// `REQUIRES_SUPPORTED`.
pub(crate) fn classify_uri_bytes(uri: &[u8], #[cfg(test)] counters: &UriClassCounters) -> UriClass {
    #[cfg(test)]
    {
        counters.classify_calls.fetch_add(1, Ordering::Relaxed);
        if uri.len() >= LONG_KEY_HASH_THRESHOLD {
            counters.long_classify_calls.fetch_add(1, Ordering::Relaxed);
        }
    }
    let mut bits = 0u8;
    if eq_policy_bytes(
        NS_MC.as_bytes(),
        uri,
        #[cfg(test)]
        counters,
    ) {
        bits |= UriClass::MC;
    }
    if IGNORABLE_KEPT.iter().any(|entry| {
        eq_policy_bytes(
            entry.as_bytes(),
            uri,
            #[cfg(test)]
            counters,
        )
    }) {
        bits |= UriClass::IGNORABLE_KEEP;
    }
    if REQUIRES_SUPPORTED.iter().any(|entry| {
        eq_policy_bytes(
            entry.as_bytes(),
            uri,
            #[cfg(test)]
            counters,
        )
    }) {
        bits |= UriClass::REQUIRES_SUPPORTED;
    }
    UriClass(bits)
}

/// Phase-specific `mc:ProcessContent` storage accessor counts isolated per projector in tests.
#[cfg(test)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct PcPhaseCounters {
    pub(crate) wildcard_probes: usize,
    pub(crate) wildcard_hits: usize,
    pub(crate) wildcard_inserts: usize,
    pub(crate) wildcard_removes: usize,
    pub(crate) wildcard_table_eqs: usize,
    pub(crate) local_byte_hashes: usize,
    pub(crate) local_byte_hash_bytes: usize,
    pub(crate) long_local_byte_hash_calls: usize,
    pub(crate) long_local_byte_hash_bytes: usize,
    pub(crate) local_index_probes: usize,
    pub(crate) local_index_hits: usize,
    pub(crate) local_index_updates: usize,
    pub(crate) local_index_removes: usize,
    pub(crate) local_index_table_eqs: usize,
    pub(crate) local_index_key_eqs: usize,
    pub(crate) log_entries_visited: usize,
    pub(crate) local_eq_calls: usize,
    pub(crate) local_eq_bytes: usize,
    pub(crate) long_local_eq_bytes: usize,
    pub(crate) local_payload_copies: usize,
    pub(crate) local_payload_copied_bytes: usize,
    pub(crate) local_payload_drops: usize,
    pub(crate) local_payload_dropped_bytes: usize,
}

#[cfg(test)]
impl PcPhaseCounters {
    const fn new() -> Self {
        Self {
            wildcard_probes: 0,
            wildcard_hits: 0,
            wildcard_inserts: 0,
            wildcard_removes: 0,
            wildcard_table_eqs: 0,
            local_byte_hashes: 0,
            local_byte_hash_bytes: 0,
            long_local_byte_hash_calls: 0,
            long_local_byte_hash_bytes: 0,
            local_index_probes: 0,
            local_index_hits: 0,
            local_index_updates: 0,
            local_index_removes: 0,
            local_index_table_eqs: 0,
            local_index_key_eqs: 0,
            log_entries_visited: 0,
            local_eq_calls: 0,
            local_eq_bytes: 0,
            long_local_eq_bytes: 0,
            local_payload_copies: 0,
            local_payload_copied_bytes: 0,
            local_payload_drops: 0,
            local_payload_dropped_bytes: 0,
        }
    }
}

/// Actual URI classification and `mc:ProcessContent` rule-probe/hash/visit work observed
/// during tests, separated into container hasher totals and install/match/restore phases.
#[cfg(test)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct ScopeMatchWork {
    pub(crate) uri_class: UriClassWork,
    pub(crate) wildcard_set_hash: HashWorkSnapshot,
    pub(crate) local_index_hash: HashWorkSnapshot,
    pub(crate) local_byte_hash: HashWorkSnapshot,
    pub(crate) pc_install: PcPhaseCounters,
    pub(crate) pc_match: PcPhaseCounters,
    pub(crate) pc_restore: PcPhaseCounters,
    pub(crate) unphased_table_eqs: usize,
}

/// Exhaustive retention snapshot separating live byte payload from container metadata
/// capacities across both the namespace table and projector structures.
#[cfg(test)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct ProjectorRetention {
    pub(crate) table: TableRetention,
    pub(crate) live_pc_local_payload_bytes: usize,
    pub(crate) live_pc_local_entries: usize,
    pub(crate) live_pc_wildcard_entries: usize,
    pub(crate) pc_log_capacity_bytes: usize,
    pub(crate) pc_index_capacity_bytes: usize,
    pub(crate) pc_wildcards_capacity_bytes: usize,
    pub(crate) ignorable_capacity_bytes: usize,
    pub(crate) frames_and_buffers_capacity_bytes: usize,
    pub(crate) pc_local_payload_alloc: PayloadAllocWork,
}

#[cfg(test)]
impl ProjectorRetention {
    pub(crate) const fn total_live_payload_bytes(self) -> usize {
        self.table.live_uri_payload_bytes + self.table.live_prefix_payload_bytes + self.live_pc_local_payload_bytes
    }

    pub(crate) const fn total_pc_metadata_capacity_bytes(self) -> usize {
        self.pc_log_capacity_bytes + self.pc_index_capacity_bytes + self.pc_wildcards_capacity_bytes
    }

    pub(crate) const fn total_metadata_capacity_bytes(self) -> usize {
        self.table.uri_metadata_capacity_bytes
            + self.table.prefix_metadata_capacity_bytes
            + self.total_pc_metadata_capacity_bytes()
            + self.ignorable_capacity_bytes
            + self.frames_and_buffers_capacity_bytes
    }
}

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

/// Active `mc:Ignorable` strip status for a namespace URI or resolved attribute namespace.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum IgnorableScopeStatus {
    /// Definitely not stripped by any active `mc:Ignorable` declaration (either the
    /// namespace is kept under `mc:Ignorable` / is the MC namespace, or every in-scope
    /// `mc:Ignorable` declaration was read cleanly and none strips it).
    Kept,
    /// Definitely stripped by an active, resolved `mc:Ignorable` declaration.
    Stripped,
    /// Cannot be decided because an in-scope `mc:Ignorable` declaration could not be
    /// fully read, or because the queried namespace is itself unresolved while an active
    /// `mc:Ignorable` strip rule (known or unresolved) could match it.
    Unresolved,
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
    if REQUIRES_SUPPORTED.iter().any(|entry| entry.len() == uri.len() && entry.as_bytes() == uri) {
        RequiresSupport::Supported
    } else {
        RequiresSupport::Unsupported
    }
}

/// Classify a resolved namespace URI for `mc:Ignorable` subtree stripping.
///
/// Uses [`IGNORABLE_KEPT`] (distinct from [`REQUIRES_SUPPORTED`] because
/// `http://schemas.microsoft.com/office/drawing/2016/5/11/chartex` is kept under
/// `mc:Ignorable` despite being unsupported in `@Requires`). Any resolved URI not in
/// [`IGNORABLE_KEPT`] returns [`IgnorableAction::Strip`].
pub(crate) fn classify_ignorable(uri: &[u8]) -> IgnorableAction {
    if IGNORABLE_KEPT.iter().any(|entry| entry.len() == uri.len() && entry.as_bytes() == uri) {
        IgnorableAction::Keep
    } else {
        IgnorableAction::Strip
    }
}

/// Why an MCE construct could not be decided cleanly.
///
/// Whenever the projector encounters one of these conditions, it skips the undecided
/// subtree (never presenting undecided branch content as clean projected content) and
/// yields [`ProjectedEvent::Unresolved`].
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum UnresolvedReason {
    /// An `mc:Choice` had a missing, empty, malformed, entity-obscured, or
    /// unresolved-prefix `@Requires` attribute before any branch was selected.
    ChoiceRequires,
    /// An element named `AlternateContent` had an unresolved namespace
    /// (`ResolveResult::Unknown`), so it could not be established as either
    /// `mc:AlternateContent` or an ordinary element.
    UnresolvedAlternateContent,
    /// A direct child of `mc:AlternateContent` named `Choice` or `Fallback` had an
    /// unresolved namespace (`ResolveResult::Unknown`) before any branch was selected.
    UnresolvedBranch,
    /// An `mc:Fallback` could not be established as the final branch of its
    /// `mc:AlternateContent` (for example, a leading `mc:Fallback` followed by a
    /// `Choice`, a second `mc:Fallback`, an unresolved branch sibling, or an unclosed
    /// `mc:AlternateContent`).
    FallbackOrder,
    /// An element's `mc:Ignorable` inclusion could not be decided: either an in-scope
    /// `mc:Ignorable` (or unknown-namespace `*:Ignorable`) attribute could not be
    /// completely resolved, or the element's own namespace was unresolved
    /// (`ResolveResult::Unknown`) while an active `mc:Ignorable` strip rule could match it.
    IgnorableScope,
    /// An in-scope `mc:ProcessContent` (or unknown-namespace `*:ProcessContent`)
    /// attribute could not be completely resolved, leaving an ignorable-strip element's
    /// unwrapping undecided.
    ProcessContentScope,
    /// A namespace declaration applying to an element in a skipped subtree had a value
    /// that could not be resolved (for example a general entity reference such as
    /// `xmlns:q="&ns;"`, whose expansion the reader cannot know), so expanded-name
    /// attribute uniqueness for that element could not be established.
    NamespaceBinding,
}

impl UnresolvedReason {
    /// Short, stable description suitable for validator coverage notes.
    pub(crate) fn description(self) -> &'static str {
        match self {
            Self::ChoiceRequires => "mc:Choice/@Requires could not be resolved",
            Self::UnresolvedAlternateContent => "AlternateContent element namespace could not be resolved",
            Self::UnresolvedBranch => "Choice/Fallback branch namespace could not be resolved",
            Self::FallbackOrder => "mc:Fallback branch order could not be established",
            Self::IgnorableScope => "mc:Ignorable scope could not be resolved",
            Self::ProcessContentScope => "mc:ProcessContent scope could not be resolved",
            Self::NamespaceBinding => "namespace declaration value could not be resolved",
        }
    }
}

/// Which projector resource bound stopped streaming before EOF.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum BudgetLimit {
    /// Raw XML event budget exhausted (counts events inside skipped subtrees too).
    Events,
    /// XML element nesting depth budget exhausted.
    Depth,
    /// Active MCE scope table (`mc:Ignorable` / `mc:ProcessContent` entries) exhausted.
    Scope,
}

impl BudgetLimit {
    /// Short budget name matching validator coverage-note wording (`"event"`, `"depth"`, `"MCE scope"`).
    pub(crate) fn description(self) -> &'static str {
        match self {
            Self::Events => "event",
            Self::Depth => "depth",
            Self::Scope => "MCE scope",
        }
    }
}

/// One step yielded by [`MceProjector::next_event`].
pub(crate) enum ProjectedEvent<'a> {
    /// A projected XML event from the effective content stream (following measured Windows
    /// Word behaviour and the `#8231` Fallback-only deferral policy documented on
    /// [`MceProjector`]).
    ///
    /// `mc:AlternateContent`, `mc:Choice`, and `mc:Fallback` wrapper tags, unselected
    /// branches, stripped `mc:Ignorable` subtrees, and `mc:ProcessContent` wrapper tags
    /// are omitted; projected `Start` and `End` tags remain balanced for well-formed XML.
    Event(Event<'a>),
    /// An MCE construct whose effective content could not be decided. Its undecided
    /// subtree is skipped rather than yielded as clean projected content.
    Unresolved(UnresolvedReason),
    /// A projector resource bound was exhausted before EOF.
    BudgetExceeded(BudgetLimit),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FrameKind {
    /// Projected element whose `Start` and `End` are both yielded to the caller.
    Normal,
    /// `mc:AlternateContent` wrapper; owns the top entry of `alt_stack`.
    AlternateContent,
    /// Selected `mc:Choice` or `mc:Fallback` wrapper; omitted while children project.
    SelectedBranch,
    /// Ignorable-strip element matched by `mc:ProcessContent`; omitted while children project.
    ProcessContentUnwrap,
    /// Root or descendant of a skipped subtree (unselected branch, unresolved MCE, or stripped ignorable).
    Skipped,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum AltState {
    /// No branch selected and no Choice unresolved yet.
    Searching,
    /// Currently projecting children of the selected `Choice` or `Fallback`.
    InSelectedBranch,
    /// A selected branch has already closed; trailing siblings are skipped.
    SelectedDone,
    /// Selection could not be decided (`Unresolved` already emitted); all remaining siblings are skipped.
    Unresolved,
}

#[derive(Clone, Copy)]
struct ScopeSnapshot {
    ignorable_len: usize,
    process_content_log_len: usize,
    process_content_rule_count: usize,
    unresolved_ignorable_depth: usize,
    unresolved_process_content_depth: usize,
}

struct Frame {
    kind: FrameKind,
    scope: ScopeSnapshot,
}

#[cfg(test)]
const PC_PHASE_INSTALL: usize = 0;
#[cfg(test)]
const PC_PHASE_MATCH: usize = 1;
#[cfg(test)]
const PC_PHASE_RESTORE: usize = 2;
#[cfg(test)]
const PC_PHASE_NONE: usize = 3;
#[cfg(test)]
const PC_PHASE_FAULT_INJECT: usize = 4;

#[derive(Clone, Copy, PartialEq, Eq)]
enum PcPhase {
    Install,
    Match,
    Restore,
}

#[cfg(test)]
impl PcPhase {
    const fn slot(self) -> usize {
        match self {
            Self::Install => PC_PHASE_INSTALL,
            Self::Match => PC_PHASE_MATCH,
            Self::Restore => PC_PHASE_RESTORE,
        }
    }
}

/// Per-projector `HashMap`/`HashSet` `PartialEq` work counters routed by active [`PcPhase`].
#[cfg(test)]
struct PcTableEqState {
    active_phase: AtomicUsize,
    install_wildcard_eqs: AtomicUsize,
    match_wildcard_eqs: AtomicUsize,
    restore_wildcard_eqs: AtomicUsize,
    install_local_index_eqs: AtomicUsize,
    match_local_index_eqs: AtomicUsize,
    restore_local_index_eqs: AtomicUsize,
    unphased_eqs: AtomicUsize,
}

#[cfg(test)]
struct PcPhaseGuard {
    state: Arc<PcTableEqState>,
    prev_phase: usize,
}

#[cfg(test)]
impl Drop for PcPhaseGuard {
    fn drop(&mut self) {
        self.state.active_phase.store(self.prev_phase, Ordering::Relaxed);
    }
}

#[cfg(test)]
impl PcTableEqState {
    fn new() -> Self {
        Self {
            active_phase: AtomicUsize::new(PC_PHASE_NONE),
            install_wildcard_eqs: AtomicUsize::new(0),
            match_wildcard_eqs: AtomicUsize::new(0),
            restore_wildcard_eqs: AtomicUsize::new(0),
            install_local_index_eqs: AtomicUsize::new(0),
            match_local_index_eqs: AtomicUsize::new(0),
            restore_local_index_eqs: AtomicUsize::new(0),
            unphased_eqs: AtomicUsize::new(0),
        }
    }

    fn enter(state: &Arc<Self>, phase: PcPhase) -> PcPhaseGuard {
        let prev_phase = state.active_phase.swap(phase.slot(), Ordering::Relaxed);
        PcPhaseGuard { state: Arc::clone(state), prev_phase }
    }

    fn enter_fault_injection(state: &Arc<Self>) -> PcPhaseGuard {
        let prev_phase = state.active_phase.swap(PC_PHASE_FAULT_INJECT, Ordering::Relaxed);
        PcPhaseGuard { state: Arc::clone(state), prev_phase }
    }

    fn record_wildcard_eq(&self) {
        match self.active_phase.load(Ordering::Relaxed) {
            PC_PHASE_INSTALL => {
                self.install_wildcard_eqs.fetch_add(1, Ordering::Relaxed);
            }
            PC_PHASE_MATCH => {
                self.match_wildcard_eqs.fetch_add(1, Ordering::Relaxed);
            }
            PC_PHASE_RESTORE => {
                self.restore_wildcard_eqs.fetch_add(1, Ordering::Relaxed);
            }
            PC_PHASE_FAULT_INJECT => {}
            _ => {
                self.unphased_eqs.fetch_add(1, Ordering::Relaxed);
            }
        }
    }

    fn record_local_index_eq(&self) {
        match self.active_phase.load(Ordering::Relaxed) {
            PC_PHASE_INSTALL => {
                self.install_local_index_eqs.fetch_add(1, Ordering::Relaxed);
            }
            PC_PHASE_MATCH => {
                self.match_local_index_eqs.fetch_add(1, Ordering::Relaxed);
            }
            PC_PHASE_RESTORE => {
                self.restore_local_index_eqs.fetch_add(1, Ordering::Relaxed);
            }
            PC_PHASE_FAULT_INJECT => {}
            _ => {
                self.unphased_eqs.fetch_add(1, Ordering::Relaxed);
            }
        }
    }

    fn apply_to_phases(&self, install: &mut PcPhaseCounters, match_work: &mut PcPhaseCounters, restore: &mut PcPhaseCounters) {
        install.wildcard_table_eqs = self.install_wildcard_eqs.load(Ordering::Relaxed);
        match_work.wildcard_table_eqs = self.match_wildcard_eqs.load(Ordering::Relaxed);
        restore.wildcard_table_eqs = self.restore_wildcard_eqs.load(Ordering::Relaxed);
        install.local_index_table_eqs = self.install_local_index_eqs.load(Ordering::Relaxed);
        match_work.local_index_table_eqs = self.match_local_index_eqs.load(Ordering::Relaxed);
        restore.local_index_table_eqs = self.restore_local_index_eqs.load(Ordering::Relaxed);
    }

    fn unphased_eqs(&self) -> usize {
        self.unphased_eqs.load(Ordering::Relaxed)
    }
}

/// Fixed-size index key `(uri_id, byte_len, keyed_hash)` for local `mc:ProcessContent` rules.
/// Map growth, rebuild-after-deletion, and undo hash and move only this 24-byte scalar tuple
/// (in tests, a shared handle meters actual `HashMap` `PartialEq` calls by active [`PcPhase`]).
#[derive(Clone)]
struct LocalRuleKey {
    uri_id: u64,
    byte_len: usize,
    keyed_hash: u64,
    #[cfg(test)]
    table_eq: Arc<PcTableEqState>,
}

impl LocalRuleKey {
    fn new(uri_id: u64, byte_len: usize, keyed_hash: u64, #[cfg(test)] table_eq: &Arc<PcTableEqState>) -> Self {
        Self {
            uri_id,
            byte_len,
            keyed_hash,
            #[cfg(test)]
            table_eq: Arc::clone(table_eq),
        }
    }

    fn same_key(&self, other: &Self) -> bool {
        self.uri_id == other.uri_id && self.byte_len == other.byte_len && self.keyed_hash == other.keyed_hash
    }
}

impl PartialEq for LocalRuleKey {
    fn eq(&self, other: &Self) -> bool {
        #[cfg(test)]
        self.table_eq.record_local_index_eq();
        self.same_key(other)
    }
}

impl Eq for LocalRuleKey {}

impl Hash for LocalRuleKey {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.uri_id.hash(state);
        self.byte_len.hash(state);
        self.keyed_hash.hash(state);
    }
}

/// URI-ID key for `process_content_wildcards`, metering actual `HashSet` `PartialEq`
/// comparisons per [`PcPhase`] in tests while compiling to a bare `u64` outside tests.
#[derive(Clone)]
struct WildcardRuleKey {
    uri_id: u64,
    #[cfg(test)]
    table_eq: Arc<PcTableEqState>,
}

impl WildcardRuleKey {
    fn new(uri_id: u64, #[cfg(test)] table_eq: &Arc<PcTableEqState>) -> Self {
        Self {
            uri_id,
            #[cfg(test)]
            table_eq: Arc::clone(table_eq),
        }
    }
}

impl PartialEq for WildcardRuleKey {
    fn eq(&self, other: &Self) -> bool {
        #[cfg(test)]
        self.table_eq.record_wildcard_eq();
        self.uri_id == other.uri_id
    }
}

impl Eq for WildcardRuleKey {}

impl Hash for WildcardRuleKey {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.uri_id.hash(state);
    }
}

enum ProcessContentEntry {
    Wildcard(u64),
    Local(LocalRuleKey, LocalPayload, Option<usize>),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum LocalMatch {
    Matched,
    NotMatched,
    CorruptLink,
}

fn attribute_ns_as_resolved(ns: AttributeNamespace) -> ResolvedUri {
    match ns {
        AttributeNamespace::Unbound => ResolvedUri::Unbound,
        AttributeNamespace::Bound(handle) => ResolvedUri::Bound(handle),
        AttributeNamespace::Obscured => ResolvedUri::Obscured,
        AttributeNamespace::Undeclared => ResolvedUri::Undeclared,
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ChoiceEval {
    Supported,
    Unsupported,
    Unresolved,
}

#[derive(Clone, Copy)]
enum FallbackCheck {
    /// `mc:Fallback` is the final branch before `</mc:AlternateContent>` closes cleanly.
    Final,
    /// Followed by a `Choice`, a second `Fallback`, an unresolved `Choice`/`Fallback`,
    /// or EOF before `</mc:AlternateContent>` closes.
    Ambiguous,
    /// Event or depth budget exhausted during sibling lookahead.
    Budget(BudgetLimit),
}

#[derive(Clone, Copy)]
enum PendingFallback {
    /// The `mc:Fallback` that initiated the current forward lookahead scan.
    Root,
    /// An inner `mc:Fallback` buffered at this index in `MceProjector::buffered`.
    Buffered(usize),
}

enum ScanFrame {
    /// An open `mc:AlternateContent` during a forward lookahead scan.
    Alt(Option<PendingFallback>),
    /// Any other open element during a forward lookahead scan.
    Other,
}

struct BufferedEvent<'a> {
    event: Event<'a>,
    fallback_check: Option<FallbackCheck>,
}

enum ElementOutcome {
    Emit,
    Skip,
    PushFrame(FrameKind),
    Unresolved(UnresolvedReason),
    BudgetExceeded(BudgetLimit),
}

/// Streaming MCE projector over [`XmlReader`].
///
/// Yields the effective XML event stream for measured Windows Word MCE behaviour and the
/// validator's `#8231` Fallback-only deferral policy:
/// - Evaluates `mc:AlternateContent` / `mc:Choice` / `mc:Fallback` using binding-time
///   [`UriHandle`] policy bits matching [`classify_requires`]:
///   - `Choice(Unsupported)+` followed by a final `Fallback` selects the `Fallback` (measured
///     on Windows Word in the 2026-12-04 census and 2026-12-05 critic-probe U1).
///   - A closed Fallback-only `mc:AlternateContent` (a single resolved `mc:Fallback` with no
///     `Choice`, no second `Fallback`, and no unresolved branch sibling) is projected as
///     selected under the `#8231` validator deferral rule.
///   - Word's branch activation for Fallback-first orders is unmeasured (Mac Word `s2` /
///     `s2-int` refused in `crates/validate/corpus/EVIDENCE.md`; the Windows Word census
///     and U1 record cover `Choice`-then-`Fallback` only). Accordingly, ambiguous orders
///     (leading or non-final `Fallback` followed by a `Choice`, second `Fallback`, unresolved
///     branch sibling, or premature EOF) withhold as [`UnresolvedReason::FallbackOrder`].
/// - Strips `mc:Ignorable` subtrees using binding-time [`UriHandle`] policy bits matching
///   [`classify_ignorable`] (preserving the `chartex 2016/5/11` keep exception and all
///   supported namespaces).
/// - Unwraps `mc:ProcessContent` QName and `prefix:*` wildcard matches (drops only the
///   wrapper tag, projects children) using an indexed undo log keyed by
///   `(uri_id, byte_len, keyed_hash)` with local collision chains capped at `MAX_SCOPE_ENTRIES`
///   (4,096).
/// - Ignores `mc:MustUnderstand` (measured negative: never fails or withholds).
/// - Surfaces undecided MCE constructs explicitly via [`ProjectedEvent::Unresolved`] and
///   skips their undecided subtrees rather than silently passing them through.
///
/// ## Work bound
///
/// Projector identity and rule work is `O(B + P + sum(c_i * b_i))`, where `B` covers the
/// event's own declarations, attributes, tokens, names, and supplied query keys (counting a
/// re-applied declaration again on replay), `P` counts fixed-size table operations, moved or
/// undone records, and scalar candidate probes (stream-wide expected
/// `P = O(events + applied declarations + attributes + tokens + queries)` because every undo
/// is charged to one install and hash-table rebuilds are amortized; repeated caller queries
/// beyond one per attribute add to `queries`), and for each byte probe `i`, `b_i` is the
/// incoming slice length and `c_i` is its collision-chain candidate count (capped at 4,096
/// for local rules and by live bindings—`(depth + 1) * max_declarations_per_element`, up to
/// 131,328 at default depth 512 and 256 declarations/element because the reader pushes
/// declarations before the depth check and an `Event::Empty` can sit below 512 opens—for
/// reader prefix/URI tables).
///
/// Pre-existing per-tag skipped-attribute validation (`check_element_attributes` /
/// `record_obscured_local`) stores current-tag local-name slices in a default-initialized
/// `HashMap<(u64, &[u8]), usize>` (`seen_bound`) and `HashSet<&[u8]>` (`seen_obscured_locals`).
/// Growing those per-tag maps from default capacity across `n` distinct bound or obscured
/// attributes on a single skipped tag can re-hash each inserted local of length `L_i` on
/// subsequent growths (up to `O(L_i log(n + 1))` bytes per inserted name; `Omega(k L log(n / k))`
/// extra bytes when `k` leading length-`L` locals precede `n - k` later locals). Summing over
/// the tag adds up to `O(S log(n + 1))` current-tag local bytes per skipped tag for
/// `S = sum_i L_i` total inserted local bytes, plus any hash-collision comparisons among
/// current-tag locals; this per-tag work reads no inherited URI or rule local.
pub(crate) struct MceProjector<'a> {
    reader: XmlReader<'a>,
    max_events: usize,
    max_depth: usize,
    raw_events: usize,
    buffered: VecDeque<BufferedEvent<'a>>,
    open_depth: usize,
    skip_depth: usize,
    frames: Vec<Frame>,
    alt_stack: Vec<AltState>,
    ignorable_strip_set: HashSet<u64>,
    ignorable_strip_log: Vec<u64>,
    process_content_wildcard_hasher: CountingBuildHasher,
    process_content_wildcards: HashSet<WildcardRuleKey, CountingBuildHasher>,
    process_content_local_hasher: CountingBuildHasher,
    process_content_index_hasher: CountingBuildHasher,
    process_content_local_index: HashMap<LocalRuleKey, usize, CountingBuildHasher>,
    process_content_log: Vec<ProcessContentEntry>,
    process_content_rule_count: usize,
    unresolved_ignorable_depth: usize,
    unresolved_process_content_depth: usize,
    pending_empty_restore: Option<ScopeSnapshot>,
    saw_unresolved: bool,
    budget_limit: Option<BudgetLimit>,
    fused: bool,
    #[cfg(test)]
    pc_install_work: PcPhaseCounters,
    #[cfg(test)]
    pc_match_work: PcPhaseCounters,
    #[cfg(test)]
    pc_restore_work: PcPhaseCounters,
    #[cfg(test)]
    pc_local_payload_alloc: PayloadAllocWork,
    #[cfg(test)]
    pc_table_eq: Arc<PcTableEqState>,
}

impl<'a> MceProjector<'a> {
    /// Construct a projector over decoded XML `text` using default validation limits.
    pub(crate) fn new(text: &'a str) -> Self {
        let limits = Limits::default();
        Self::with_limits(text, limits.events, limits.depth)
    }

    /// Construct a projector over decoded XML `text` with explicit raw-event and nesting-depth bounds.
    pub(crate) fn with_limits(text: &'a str, max_events: usize, max_depth: usize) -> Self {
        Self::from_empty_scope_reader_with_hashers(
            XmlReader::new(text),
            max_events,
            max_depth,
            CountingBuildHasher::new(),
            CountingBuildHasher::new(),
            CountingBuildHasher::new(),
        )
    }

    /// Construct a projector forcing all reader prefix/URI hashes and local `mc:ProcessContent`
    /// byte hashes to collide into single chains (tests exact byte verification under collisions).
    #[cfg(test)]
    pub(crate) fn with_forced_hash_collisions(text: &'a str, max_events: usize, max_depth: usize) -> Self {
        let fixed = 0x5eed_cafe_1234_5678;
        Self::from_empty_scope_reader_with_hashers(
            XmlReader::with_forced_hash_collisions(text),
            max_events,
            max_depth,
            CountingBuildHasher::new(),
            CountingBuildHasher::with_forced_hash(fixed),
            CountingBuildHasher::new(),
        )
    }

    /// Construct a projector with deterministic SipHash keys for controlled distinct-hash
    /// measurement fixtures.
    #[cfg(test)]
    pub(crate) fn with_deterministic_hashes(text: &'a str, max_events: usize, max_depth: usize) -> Self {
        Self::from_empty_scope_reader_with_hashers(
            XmlReader::with_deterministic_hashes(text),
            max_events,
            max_depth,
            CountingBuildHasher::with_deterministic_hash(),
            CountingBuildHasher::with_deterministic_hash(),
            CountingBuildHasher::with_deterministic_hash(),
        )
    }

    /// Construct a projector forcing all `process_content_wildcards` and
    /// `process_content_local_index` bucket hashes to collide while keeping local byte hashes
    /// deterministic, so distinct table keys collide inside the `HashSet`/`HashMap`.
    #[cfg(test)]
    pub(crate) fn with_forced_pc_table_hash_collisions(text: &'a str, max_events: usize, max_depth: usize) -> Self {
        let fixed = 0x5eed_cafe_1234_5678;
        Self::from_empty_scope_reader_with_hashers(
            XmlReader::with_deterministic_hashes(text),
            max_events,
            max_depth,
            CountingBuildHasher::with_forced_hash(fixed),
            CountingBuildHasher::with_deterministic_hash(),
            CountingBuildHasher::with_forced_hash(fixed),
        )
    }

    /// Construct a projector wrapping an existing [`XmlReader`] with explicit raw-event and depth bounds.
    ///
    /// Fails closed with [`std::io::ErrorKind::InvalidInput`] if `reader` is not proven to be
    /// synchronized with its cursor (for example after `read_raw_event`, manual resolver/scope
    /// mutations, or a failed read) or if `reader` is positioned inside an open element (after
    /// flushing any deferred scope pop from an already-closed element). Only at a synchronized
    /// element depth 0 is the active ancestor MCE scope (`mc:Ignorable`, `mc:ProcessContent`,
    /// `mc:AlternateContent` branch state, and skipped-subtree nesting) provably empty; adopting
    /// inside an open ancestor or on a desynchronized reader would discard ancestor MCE state
    /// and make projection depend on the adoption point.
    pub(crate) fn from_reader(mut reader: XmlReader<'a>, max_events: usize, max_depth: usize) -> quick_xml::Result<Self> {
        if !reader.is_synchronized() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "cannot adopt unsynchronized XmlReader: resolver state is not proven to match cursor",
            )
            .into());
        }
        // Flush any deferred scope pop from an already-closed Event::Empty / Event::End read
        // before adoption so resolver_level() equals the true count of open ancestor elements.
        reader.flush_pending_pop();
        if reader.resolver_level() > 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "cannot adopt XmlReader inside an open element: active ancestor MCE scope is unavailable",
            )
            .into());
        }
        Ok(Self::from_empty_scope_reader_with_hashers(
            reader,
            max_events,
            max_depth,
            CountingBuildHasher::new(),
            CountingBuildHasher::new(),
            CountingBuildHasher::new(),
        ))
    }

    fn from_empty_scope_reader_with_hashers(
        mut reader: XmlReader<'a>,
        max_events: usize,
        max_depth: usize,
        wildcard_hasher: CountingBuildHasher,
        local_hasher: CountingBuildHasher,
        index_hasher: CountingBuildHasher,
    ) -> Self {
        observation_contract! {
            rules: "-";
            collections: "type.HashMap*1,type.HashSet*2,type.Vec*4";
            scope: "streaming MCE projection state bounded by event, depth, and scope-entry limits (local chains capped at 4,096; live bindings up to 131,328 = (depth + 1) * 256 at default depth 512; stream-wide expected P = O(events + applied declarations + attributes + tokens + queries); pre-existing skipped-tag slice maps rehash each inserted current-tag local of length L_i up to O(L_i log(n + 1)) bytes, summing to O(S log(n + 1)) current-tag bytes per skipped tag for S total inserted local bytes across n distinct attributes plus collision comparisons among current-tag locals, without reading inherited locals)";
            loss: "malformed XML or event, depth, or MCE scope-table budget";
            fallback: "return read error or BudgetExceeded; undecided MCE branches yield Unresolved and skip";
            package_loss: "independent";
        }

        // Keep empty named prefix declarations (`xmlns:=...`) separate from the default
        // namespace throughout projection, including lookahead and replay.
        reader.set_isolate_empty_prefix(true);
        Self {
            reader,
            max_events,
            max_depth,
            raw_events: 0,
            buffered: VecDeque::new(),
            open_depth: 0,
            skip_depth: 0,
            frames: Vec::new(),
            alt_stack: Vec::new(),
            ignorable_strip_set: HashSet::new(),
            ignorable_strip_log: Vec::new(),
            process_content_wildcards: HashSet::with_hasher(wildcard_hasher.clone()),
            process_content_wildcard_hasher: wildcard_hasher,
            process_content_local_hasher: local_hasher,
            process_content_local_index: HashMap::with_hasher(index_hasher.clone()),
            process_content_index_hasher: index_hasher,
            process_content_log: Vec::new(),
            process_content_rule_count: 0,
            unresolved_ignorable_depth: 0,
            unresolved_process_content_depth: 0,
            pending_empty_restore: None,
            saw_unresolved: false,
            budget_limit: None,
            fused: false,
            #[cfg(test)]
            pc_install_work: PcPhaseCounters::new(),
            #[cfg(test)]
            pc_match_work: PcPhaseCounters::new(),
            #[cfg(test)]
            pc_restore_work: PcPhaseCounters::new(),
            #[cfg(test)]
            pc_local_payload_alloc: PayloadAllocWork::new(),
            #[cfg(test)]
            pc_table_eq: Arc::new(PcTableEqState::new()),
        }
    }

    /// Current in-scope XML namespace bindings for the most recently yielded event.
    pub(crate) fn resolver(&self) -> &NamespaceResolver {
        self.reader.resolver()
    }

    /// Total raw XML events read so far, including skipped MCE wrappers, unselected subtrees,
    /// and buffered lookahead reads (counted once per raw XML event).
    pub(crate) fn raw_events(&self) -> usize {
        self.raw_events
    }

    /// Current raw open-element nesting depth (0 at EOF for balanced XML).
    pub(crate) fn depth(&self) -> usize {
        self.open_depth
    }

    /// Whether any [`ProjectedEvent::Unresolved`] outcome has been encountered so far.
    pub(crate) fn saw_unresolved(&self) -> bool {
        self.saw_unresolved
    }

    /// The first resource bound hit by this projector, if streaming stopped early due to a limit.
    pub(crate) fn budget_exceeded(&self) -> Option<BudgetLimit> {
        self.budget_limit
    }

    #[cfg(test)]
    pub(crate) fn attr_namespace_work(&self) -> AttrNamespaceWork {
        self.reader.attr_namespace_work()
    }

    #[cfg(test)]
    pub(crate) fn scope_match_work(&self) -> ScopeMatchWork {
        let mut pc_install = self.pc_install_work;
        let mut pc_match = self.pc_match_work;
        let mut pc_restore = self.pc_restore_work;
        self.pc_table_eq.apply_to_phases(&mut pc_install, &mut pc_match, &mut pc_restore);
        ScopeMatchWork {
            uri_class: self.reader.uri_class_work(),
            wildcard_set_hash: self.process_content_wildcard_hasher.snapshot(),
            local_index_hash: self.process_content_index_hasher.snapshot(),
            local_byte_hash: self.process_content_local_hasher.snapshot(),
            pc_install,
            pc_match,
            pc_restore,
            unphased_table_eqs: self.pc_table_eq.unphased_eqs(),
        }
    }

    #[cfg(test)]
    pub(crate) fn retained_uri_bytes(&self) -> usize {
        self.reader.retained_uri_bytes()
    }

    #[cfg(test)]
    pub(crate) fn live_uri_slot(&self, slot_idx: usize) -> Option<UriHandle> {
        self.reader.live_uri_slot(slot_idx)
    }

    /// Test retention measurement over owning fields of the projector and its namespace table,
    /// separating live payload bytes from approximate container metadata capacities (excludes
    /// `quick-xml`'s `NamespaceResolver` and allocator rounding).
    #[cfg(test)]
    pub(crate) fn retention_stats(&self) -> ProjectorRetention {
        observation_contract! {
            rules: "-";
            collections: "field.alt_stack*1,field.buffered*1,field.frames*1,field.ignorable_strip_log*1,field.ignorable_strip_set*1,field.process_content_local_index*1,field.process_content_log*2,field.process_content_wildcards*1";
            scope: "test retention accounting across owning fields of MceProjector (excludes quick-xml resolver and allocator rounding)";
            loss: "none";
            fallback: "report exact live payload lengths and approximate container metadata capacities separately";
            package_loss: "independent";
        }

        let mut live_pc_local_payload_bytes = 0usize;
        let mut live_pc_local_entries = 0usize;
        let mut live_pc_wildcard_entries = 0usize;
        for entry in &self.process_content_log {
            match entry {
                ProcessContentEntry::Wildcard(_) => {
                    live_pc_wildcard_entries += 1;
                }
                ProcessContentEntry::Local(_, payload, _) => {
                    live_pc_local_payload_bytes += payload.retained_payload_bytes();
                    live_pc_local_entries += 1;
                }
            }
        }
        let pc_log_capacity_bytes = self.process_content_log.capacity().saturating_mul(std::mem::size_of::<ProcessContentEntry>());
        let pc_index_capacity_bytes = hash_table_capacity_bytes::<(LocalRuleKey, usize)>(self.process_content_local_index.capacity());
        let pc_wildcards_capacity_bytes = hash_table_capacity_bytes::<WildcardRuleKey>(self.process_content_wildcards.capacity());
        let ignorable_capacity_bytes = hash_table_capacity_bytes::<u64>(self.ignorable_strip_set.capacity())
            .saturating_add(self.ignorable_strip_log.capacity().saturating_mul(std::mem::size_of::<u64>()));
        let frames_and_buffers_capacity_bytes = self
            .frames
            .capacity()
            .saturating_mul(std::mem::size_of::<Frame>())
            .saturating_add(self.alt_stack.capacity().saturating_mul(std::mem::size_of::<AltState>()))
            .saturating_add(self.buffered.capacity().saturating_mul(std::mem::size_of::<BufferedEvent<'_>>()));
        ProjectorRetention {
            table: self.reader.table_retention(),
            live_pc_local_payload_bytes,
            live_pc_local_entries,
            live_pc_wildcard_entries,
            pc_log_capacity_bytes,
            pc_index_capacity_bytes,
            pc_wildcards_capacity_bytes,
            ignorable_capacity_bytes,
            frames_and_buffers_capacity_bytes,
            pc_local_payload_alloc: self.pc_local_payload_alloc,
        }
    }

    /// Verify invariant 6 on the live `mc:ProcessContent` undo log, local index, wildcard set,
    /// and `mc:Ignorable` strip set.
    #[cfg(test)]
    pub(crate) fn verify_scope_invariants(&self) -> Result<(), &'static str> {
        observation_contract! {
            rules: "-";
            collections: "field.ignorable_strip_log*2,field.ignorable_strip_set*2,field.process_content_local_index*1,field.process_content_log*4,field.process_content_wildcards*2";
            scope: "test invariant verification over active MCE strip set, wildcard set, and indexed ProcessContent undo log";
            loss: "none";
            fallback: "return Err naming the violated invariant";
            package_loss: "independent";
        }

        if self.ignorable_strip_set.len() != self.ignorable_strip_log.len() {
            return Err("ignorable strip set and log length mismatch");
        }
        for &id in &self.ignorable_strip_log {
            if !self.ignorable_strip_set.iter().any(|&present| present == id) {
                return Err("ignorable strip log entry missing from strip set");
            }
        }
        if self.process_content_rule_count < self.process_content_log.len() {
            return Err("process_content_rule_count below log length");
        }
        let log_len = self.process_content_log.len();
        let mut reachable_locals = 0usize;
        for (key, &head) in &self.process_content_local_index {
            let mut idx = head;
            let mut steps = 0usize;
            loop {
                if steps >= log_len {
                    return Err("local index chain cycle");
                }
                steps += 1;
                let Some(entry) = self.process_content_log.get(idx) else {
                    return Err("local index head or link out of bounds");
                };
                match entry {
                    ProcessContentEntry::Local(entry_key, _, prev) => {
                        if !entry_key.same_key(key) {
                            return Err("local index entry key mismatch");
                        }
                        reachable_locals += 1;
                        match *prev {
                            Some(prev_idx) => {
                                if prev_idx >= idx {
                                    return Err("local index link not strictly decreasing");
                                }
                                idx = prev_idx;
                            }
                            None => break,
                        }
                    }
                    ProcessContentEntry::Wildcard(_) => {
                        return Err("local index points at wildcard entry");
                    }
                }
            }
        }
        let mut log_locals = 0usize;
        let mut log_wildcards = 0usize;
        for entry in &self.process_content_log {
            match entry {
                ProcessContentEntry::Wildcard(id) => {
                    log_wildcards += 1;
                    if !self.process_content_wildcards.iter().any(|present| present.uri_id == *id) {
                        return Err("wildcard log entry missing from wildcard set");
                    }
                }
                ProcessContentEntry::Local(_, _, _) => {
                    log_locals += 1;
                }
            }
        }
        if reachable_locals != log_locals {
            return Err("local log entries unreachable from local index");
        }
        if log_wildcards != self.process_content_wildcards.len() {
            return Err("wildcard set and log count mismatch");
        }
        Ok(())
    }

    /// Test-only fault injection to exercise the broken-log-link withholding fallback.
    #[cfg(test)]
    pub(crate) fn corrupt_local_index_head_for_test(&mut self, uri_id: u64, local: &[u8], bad_idx: usize) {
        observation_contract! {
            rules: "-";
            collections: "field.process_content_local_index*1";
            scope: "test-only fault injection overwriting one ProcessContent local index head";
            loss: "none";
            fallback: "test helper only";
            package_loss: "independent";
        }

        let hash = self.process_content_local_hasher.hash_one(local);
        let key = self.local_rule_key(uri_id, local.len(), hash);
        let _fault_inject = PcTableEqState::enter_fault_injection(&self.pc_table_eq);
        self.process_content_local_index.insert(key, bad_idx);
    }

    /// Test-only fault injection creating a non-decreasing link on the top local entry.
    #[cfg(test)]
    pub(crate) fn corrupt_top_local_prev_for_test(&mut self, bad_prev: usize) {
        observation_contract! {
            rules: "-";
            collections: "field.process_content_log*1";
            scope: "test-only fault injection overwriting the top ProcessContent local entry previous link";
            loss: "none";
            fallback: "test helper only";
            package_loss: "independent";
        }

        if let Some(ProcessContentEntry::Local(_, _, prev)) = self.process_content_log.last_mut() {
            *prev = Some(bad_prev);
        }
    }

    /// Shared `mc:Ignorable` scope decision over the four canonical namespace resolution states,
    /// used identically by both element projection and [`Self::ignorable_attr_status`].
    fn scope_status(&self, resolved: ResolvedUri) -> IgnorableScopeStatus {
        observation_contract! {
            rules: "-";
            collections: "field.ignorable_strip_set*2";
            scope: "active mc:Ignorable strip set (capped at 4,096 distinct IDs) and unresolved Ignorable depth for one canonically resolved element or attribute";
            loss: "unresolved mc:Ignorable scope or obscured/undeclared prefix binding";
            fallback: "report Unresolved when an active strip rule or unresolved Ignorable scope could match; Kept when unambiguously unbound, protected, or outside active strip rules";
            package_loss: "independent";
        }

        match resolved {
            ResolvedUri::Unbound => IgnorableScopeStatus::Kept,
            ResolvedUri::Undeclared | ResolvedUri::Obscured => {
                if !self.ignorable_strip_set.is_empty() || self.unresolved_ignorable_depth > 0 {
                    IgnorableScopeStatus::Unresolved
                } else {
                    IgnorableScopeStatus::Kept
                }
            }
            ResolvedUri::Bound(handle) => {
                if self.ignorable_strip_set.contains(&handle.id()) {
                    IgnorableScopeStatus::Stripped
                } else if handle.is_mc() || handle.is_ignorable_keep() {
                    IgnorableScopeStatus::Kept
                } else if self.unresolved_ignorable_depth > 0 {
                    IgnorableScopeStatus::Unresolved
                } else {
                    IgnorableScopeStatus::Kept
                }
            }
        }
    }

    /// Query the active `mc:Ignorable` strip status for an ordinary attribute `name` on the
    /// most recently yielded `Start` or `Empty` element (skip namespace declarations before
    /// calling, and query before advancing the projector). Read-only: changes neither the
    /// stream nor [`Self::saw_unresolved`].
    pub(crate) fn ignorable_attr_status(&self, name: QName<'_>) -> IgnorableScopeStatus {
        let (attr_ns, _) = self.reader.resolve_attribute_at(name, AttrResolveSite::ConsumerQuery);
        self.scope_status(attribute_ns_as_resolved(attr_ns))
    }

    /// Test-only literal probe for an independently supplied normalized URI literal (including
    /// literals not currently bound in scope). Uses the table's read-only `probe_uri`; never
    /// call on resolver output or use to manufacture IDs.
    #[cfg(test)]
    pub(crate) fn probe_ignorable_uri_literal(&self, literal_uri: &[u8]) -> IgnorableScopeStatus {
        if let Some(handle) = self.reader.probe_uri_literal(literal_uri) {
            self.scope_status(ResolvedUri::Bound(handle))
        } else if (literal_uri.len() == NS_MC.len() && literal_uri == NS_MC.as_bytes()) || classify_ignorable(literal_uri) == IgnorableAction::Keep {
            IgnorableScopeStatus::Kept
        } else if self.unresolved_ignorable_depth > 0 {
            IgnorableScopeStatus::Unresolved
        } else {
            IgnorableScopeStatus::Kept
        }
    }

    /// Pull the next projected event, unresolved MCE notice, or budget stop.
    pub(crate) fn next_event(&mut self) -> quick_xml::Result<ProjectedEvent<'a>> {
        observation_contract! {
            rules: "-";
            collections: "field.alt_stack*2,field.frames*2";
            scope: "streaming MCE projection state bounded by event, depth, and scope-entry limits";
            loss: "malformed XML or event, depth, or MCE scope-table budget";
            fallback: "return read error or BudgetExceeded; undecided MCE branches yield Unresolved and skip";
            package_loss: "independent";
        }

        if let Some(snapshot) = self.pending_empty_restore.take() {
            self.restore_scope(snapshot);
        }
        if self.fused || self.budget_limit.is_some() {
            return Ok(ProjectedEvent::Event(Event::Eof));
        }

        loop {
            let Some(buffered) = self.read_next_raw_event()? else {
                return Ok(ProjectedEvent::BudgetExceeded(BudgetLimit::Events));
            };
            let fallback_check = buffered.fallback_check;
            match buffered.event {
                Event::Eof => {
                    if self.open_depth > 0 {
                        self.abort_stream(self.reader.resolver_level());
                        return Err(std::io::Error::new(std::io::ErrorKind::UnexpectedEof, "unclosed XML element at end of input").into());
                    }
                    self.fused = true;
                    return Ok(ProjectedEvent::Event(Event::Eof));
                }
                Event::Start(e) => {
                    if let Some(step) = self.handle_open(e, false, fallback_check)? {
                        return Ok(step);
                    }
                }
                Event::Empty(e) => {
                    if let Some(step) = self.handle_open(e, true, fallback_check)? {
                        return Ok(step);
                    }
                }
                Event::End(e) => {
                    self.open_depth = self.open_depth.saturating_sub(1);
                    let Some(frame) = self.frames.pop() else {
                        return Ok(ProjectedEvent::Event(Event::End(e)));
                    };
                    self.restore_scope(frame.scope);
                    match frame.kind {
                        FrameKind::Normal => return Ok(ProjectedEvent::Event(Event::End(e))),
                        FrameKind::AlternateContent => {
                            self.alt_stack.pop();
                        }
                        FrameKind::SelectedBranch => {
                            if let Some(state) = self.alt_stack.last_mut() {
                                *state = AltState::SelectedDone;
                            }
                        }
                        FrameKind::ProcessContentUnwrap => {}
                        FrameKind::Skipped => {
                            self.skip_depth = self.skip_depth.saturating_sub(1);
                        }
                    }
                }
                other => {
                    if self.skip_depth == 0 && !self.frames.last().is_some_and(|f| f.kind == FrameKind::AlternateContent) {
                        return Ok(ProjectedEvent::Event(other));
                    }
                }
            }
        }
    }

    fn read_next_raw_event(&mut self) -> quick_xml::Result<Option<BufferedEvent<'a>>> {
        observation_contract! {
            rules: "-";
            collections: "field.buffered*1";
            scope: "streaming MCE projection state bounded by event, depth, and scope-entry limits";
            loss: "malformed XML or event, depth, or MCE scope-table budget";
            fallback: "return read error or BudgetExceeded; undecided MCE branches yield Unresolved and skip";
            package_loss: "independent";
        }

        if let Some(buffered) = self.buffered.pop_front() {
            let pre_open_level = self.flush_pending_pop_level();
            if let Err(err) = self.reader.apply_event(&buffered.event) {
                self.abort_stream(pre_open_level);
                return Err(err);
            }
            return Ok(Some(buffered));
        }
        if self.raw_events >= self.max_events {
            self.budget_limit = Some(BudgetLimit::Events);
            return Ok(None);
        }
        self.raw_events += 1;
        let pre_open_level = self.flush_pending_pop_level();
        match self.reader.read_event() {
            Ok(event) => Ok(Some(BufferedEvent { event, fallback_check: None })),
            Err(err) => {
                self.abort_stream(pre_open_level);
                Err(err)
            }
        }
    }

    fn flush_pending_pop_level(&mut self) -> u16 {
        self.reader.flush_pending_pop();
        self.reader.resolver_level()
    }

    fn abort_stream(&mut self, resolver_level: u16) {
        observation_contract! {
            rules: "-";
            collections: "field.buffered*1";
            scope: "streaming MCE projection state bounded by event, depth, and scope-entry limits";
            loss: "malformed XML or event, depth, or MCE scope-table budget";
            fallback: "return read error or BudgetExceeded; undecided MCE branches yield Unresolved and skip";
            package_loss: "independent";
        }

        self.reader.pop_resolver_to(resolver_level);
        self.reader.set_pending_pop(false);
        self.buffered.clear();
        self.fused = true;
    }

    fn abort_open(&mut self, scope: ScopeSnapshot, pre_open_level: u16) {
        self.restore_scope(scope);
        self.abort_stream(pre_open_level);
    }

    fn snapshot(&self) -> ScopeSnapshot {
        observation_contract! {
            rules: "-";
            collections: "field.ignorable_strip_log*1,field.process_content_log*1";
            scope: "streaming MCE projection state bounded by event, depth, and scope-entry limits";
            loss: "malformed XML or event, depth, or MCE scope-table budget";
            fallback: "return read error or BudgetExceeded; undecided MCE branches yield Unresolved and skip";
            package_loss: "independent";
        }

        ScopeSnapshot {
            ignorable_len: self.ignorable_strip_log.len(),
            process_content_log_len: self.process_content_log.len(),
            process_content_rule_count: self.process_content_rule_count,
            unresolved_ignorable_depth: self.unresolved_ignorable_depth,
            unresolved_process_content_depth: self.unresolved_process_content_depth,
        }
    }

    fn restore_scope(&mut self, snapshot: ScopeSnapshot) {
        observation_contract! {
            rules: "-";
            collections: "field.ignorable_strip_log*2,field.ignorable_strip_set*1,field.process_content_local_index*1,field.process_content_log*3,field.process_content_wildcards*1";
            scope: "indexed MCE scope undo bounded by live installs (at most 4,096 strip IDs and 4,096 ProcessContent rule occurrences; restores previous local-index heads by index without reading or hashing stored local bytes)";
            loss: "none";
            fallback: "pop undo logs to snapshot lengths, restore previous local-index heads safely without corrupting unrelated entries, and restore counts and uncertainty depths";
            package_loss: "independent";
        }

        while self.ignorable_strip_log.len() > snapshot.ignorable_len {
            if let Some(id) = self.ignorable_strip_log.pop() {
                self.ignorable_strip_set.remove(&id);
            }
        }
        let restore_phase = PcPhase::Restore;
        #[cfg(test)]
        let _eq_phase = PcTableEqState::enter(&self.pc_table_eq, restore_phase);
        while self.process_content_log.len() > snapshot.process_content_log_len {
            match self.process_content_log.pop() {
                Some(ProcessContentEntry::Wildcard(id)) => {
                    let wc_key = self.wildcard_rule_key(id);
                    self.process_content_wildcards.remove(&wc_key);
                    #[cfg(test)]
                    {
                        self.pc_phase_counters_mut(restore_phase).wildcard_removes += 1;
                    }
                }
                Some(ProcessContentEntry::Local(key, payload, prev)) => {
                    let popped_idx = self.process_content_log.len();
                    self.release_local_payload(payload, restore_phase);
                    if let Entry::Occupied(mut occ) = self.process_content_local_index.entry(key)
                        && *occ.get() == popped_idx
                    {
                        match prev {
                            Some(prev_idx) => {
                                *occ.get_mut() = prev_idx;
                                #[cfg(test)]
                                {
                                    self.pc_phase_counters_mut(restore_phase).local_index_updates += 1;
                                }
                            }
                            None => {
                                occ.remove();
                                #[cfg(test)]
                                {
                                    self.pc_phase_counters_mut(restore_phase).local_index_removes += 1;
                                }
                            }
                        }
                    }
                }
                None => break,
            }
        }
        self.process_content_rule_count = snapshot.process_content_rule_count;
        self.unresolved_ignorable_depth = snapshot.unresolved_ignorable_depth;
        self.unresolved_process_content_depth = snapshot.unresolved_process_content_depth;
    }

    fn install_scope(
        &mut self,
        element: &BytesStart<'_>,
        scope: ScopeSnapshot,
        pre_open_level: u16,
    ) -> quick_xml::Result<Option<ProjectedEvent<'a>>> {
        match self.push_scope_attrs(element) {
            Ok(Ok(())) => Ok(None),
            Ok(Err(limit)) => {
                self.restore_scope(scope);
                self.budget_limit = Some(limit);
                Ok(Some(ProjectedEvent::BudgetExceeded(limit)))
            }
            Err(err) => {
                self.abort_open(scope, pre_open_level);
                Err(err)
            }
        }
    }

    fn handle_open(
        &mut self,
        element: BytesStart<'a>,
        is_empty: bool,
        fallback_check: Option<FallbackCheck>,
    ) -> quick_xml::Result<Option<ProjectedEvent<'a>>> {
        observation_contract! {
            rules: "-";
            collections: "field.frames*4";
            scope: "streaming MCE projection state bounded by event, depth, and scope-entry limits";
            loss: "malformed XML or event, depth, or MCE scope-table budget";
            fallback: "return read error or BudgetExceeded; undecided MCE branches yield Unresolved and skip";
            package_loss: "independent";
        }

        let pre_open_level = self.reader.resolver_level().saturating_sub(1);

        if self.skip_depth > 0 {
            return self.handle_skipped_open(&element, is_empty, pre_open_level);
        }

        if !is_empty && self.open_depth >= self.max_depth {
            self.budget_limit = Some(BudgetLimit::Depth);
            return Ok(Some(ProjectedEvent::BudgetExceeded(BudgetLimit::Depth)));
        }

        let scope = self.snapshot();
        let parent_is_alt = self.frames.last().is_some_and(|f| f.kind == FrameKind::AlternateContent);
        if parent_is_alt {
            if let Err(err) = check_wrapper_attributes(&element) {
                self.abort_stream(pre_open_level);
                return Err(err);
            }
        } else if let Some(budget_step) = self.install_scope(&element, scope, pre_open_level)? {
            return Ok(Some(budget_step));
        }

        let outcome = match self.classify_open(&element, is_empty, fallback_check, parent_is_alt) {
            Ok(outcome) => outcome,
            Err(err) => {
                self.abort_open(scope, pre_open_level);
                return Err(err);
            }
        };

        if parent_is_alt
            && matches!(outcome, ElementOutcome::PushFrame(FrameKind::SelectedBranch))
            && let Some(budget_step) = self.install_scope(&element, scope, pre_open_level)?
        {
            return Ok(Some(budget_step));
        }

        match outcome {
            ElementOutcome::Emit => {
                if is_empty {
                    self.pending_empty_restore = Some(scope);
                    Ok(Some(ProjectedEvent::Event(Event::Empty(element))))
                } else {
                    self.open_depth += 1;
                    self.frames.push(Frame { kind: FrameKind::Normal, scope });
                    Ok(Some(ProjectedEvent::Event(Event::Start(element))))
                }
            }
            ElementOutcome::Skip => {
                let check = match check_element_attributes(&element, &self.reader) {
                    Ok(check) => check,
                    Err(err) => {
                        self.abort_open(scope, pre_open_level);
                        return Err(err);
                    }
                };
                if is_empty {
                    self.restore_scope(scope);
                } else {
                    self.skip_depth += 1;
                    self.open_depth += 1;
                    self.frames.push(Frame { kind: FrameKind::Skipped, scope });
                }
                if check == SkippedAttrCheck::Unresolved {
                    self.saw_unresolved = true;
                    return Ok(Some(ProjectedEvent::Unresolved(UnresolvedReason::NamespaceBinding)));
                }
                Ok(None)
            }
            ElementOutcome::PushFrame(kind) => self.push_wrapper_frame(&element, kind, scope, is_empty, pre_open_level, parent_is_alt),
            ElementOutcome::Unresolved(reason) => {
                if let Err(err) = check_element_attributes(&element, &self.reader) {
                    self.abort_open(scope, pre_open_level);
                    return Err(err);
                }
                self.saw_unresolved = true;
                if is_empty {
                    self.restore_scope(scope);
                } else {
                    self.skip_depth += 1;
                    self.open_depth += 1;
                    self.frames.push(Frame { kind: FrameKind::Skipped, scope });
                }
                Ok(Some(ProjectedEvent::Unresolved(reason)))
            }
            ElementOutcome::BudgetExceeded(limit) => {
                self.restore_scope(scope);
                self.budget_limit = Some(limit);
                Ok(Some(ProjectedEvent::BudgetExceeded(limit)))
            }
        }
    }

    fn push_wrapper_frame(
        &mut self,
        element: &BytesStart<'_>,
        kind: FrameKind,
        scope: ScopeSnapshot,
        is_empty: bool,
        pre_open_level: u16,
        parent_is_alt: bool,
    ) -> quick_xml::Result<Option<ProjectedEvent<'a>>> {
        observation_contract! {
            rules: "-";
            collections: "field.alt_stack*1,field.frames*1";
            scope: "streaming MCE projection state bounded by event, depth, and scope-entry limits";
            loss: "malformed XML or event, depth, or MCE scope-table budget";
            fallback: "return read error or BudgetExceeded; undecided MCE branches yield Unresolved and skip";
            package_loss: "independent";
        }

        // Direct children of `mc:AlternateContent` (`SelectedBranch`) were already checked by
        // `check_wrapper_attributes` before branch classification; check `AlternateContent` and
        // `ProcessContentUnwrap` wrappers here so no swallowed wrapper passes a literal `<`.
        if !parent_is_alt && let Err(err) = check_wrapper_attributes(element) {
            if kind == FrameKind::AlternateContent && !is_empty {
                self.alt_stack.pop();
            }
            self.abort_open(scope, pre_open_level);
            return Err(err);
        }
        if is_empty {
            self.restore_scope(scope);
        } else {
            self.open_depth += 1;
            self.frames.push(Frame { kind, scope });
        }
        Ok(None)
    }

    /// Handle an element inside a skipped subtree: validate its attributes, track the
    /// skipped nesting, and swallow the element. When a namespace declaration applying
    /// to the element has a value that cannot be resolved, expanded-name uniqueness is
    /// unestablishable, so the element is withheld as
    /// [`UnresolvedReason::NamespaceBinding`] instead of passing clean.
    fn handle_skipped_open(
        &mut self,
        element: &BytesStart<'_>,
        is_empty: bool,
        pre_open_level: u16,
    ) -> quick_xml::Result<Option<ProjectedEvent<'a>>> {
        observation_contract! {
            rules: "-";
            collections: "field.frames*1";
            scope: "streaming MCE projection state bounded by event, depth, and scope-entry limits";
            loss: "malformed XML or event, depth, or MCE scope-table budget";
            fallback: "return read error or BudgetExceeded; undecided MCE branches yield Unresolved and skip";
            package_loss: "independent";
        }

        if !is_empty && self.open_depth >= self.max_depth {
            self.budget_limit = Some(BudgetLimit::Depth);
            return Ok(Some(ProjectedEvent::BudgetExceeded(BudgetLimit::Depth)));
        }
        let check = match check_element_attributes(element, &self.reader) {
            Ok(check) => check,
            Err(err) => {
                self.abort_stream(pre_open_level);
                return Err(err);
            }
        };
        if !is_empty {
            self.skip_depth += 1;
            self.open_depth += 1;
            let scope = self.snapshot();
            self.frames.push(Frame { kind: FrameKind::Skipped, scope });
        }
        if check == SkippedAttrCheck::Unresolved {
            self.saw_unresolved = true;
            return Ok(Some(ProjectedEvent::Unresolved(UnresolvedReason::NamespaceBinding)));
        }
        Ok(None)
    }

    fn classify_open(
        &mut self,
        element: &BytesStart<'_>,
        is_empty: bool,
        fallback_check: Option<FallbackCheck>,
        parent_is_alt: bool,
    ) -> quick_xml::Result<ElementOutcome> {
        observation_contract! {
            rules: "-";
            collections: "field.alt_stack*1";
            scope: "streaming MCE projection state bounded by event, depth, and scope-entry limits";
            loss: "malformed XML or event, depth, or MCE scope-table budget";
            fallback: "return read error or BudgetExceeded; undecided MCE branches yield Unresolved and skip";
            package_loss: "independent";
        }

        let (ns_res, local_name) = self.reader.resolve_element_id(element.name());
        let local = local_name.as_ref();
        let is_unknown = matches!(ns_res, ResolvedUri::Obscured | ResolvedUri::Undeclared);

        if parent_is_alt {
            let is_mc = (local == b"Choice" || local == b"Fallback") && matches!(ns_res, ResolvedUri::Bound(handle) if handle.is_mc());
            return self.classify_alt_child(element, is_empty, fallback_check, is_mc, is_unknown, local);
        }

        if local == b"AlternateContent" {
            if matches!(ns_res, ResolvedUri::Bound(handle) if handle.is_mc()) {
                if !is_empty {
                    self.alt_stack.push(AltState::Searching);
                }
                return Ok(ElementOutcome::PushFrame(FrameKind::AlternateContent));
            }
            if is_unknown {
                return Ok(ElementOutcome::Unresolved(UnresolvedReason::UnresolvedAlternateContent));
            }
        }

        Ok(self.classify_regular_element_id(ns_res, local))
    }

    fn classify_alt_child(
        &mut self,
        element: &BytesStart<'_>,
        is_empty: bool,
        fallback_check: Option<FallbackCheck>,
        is_mc: bool,
        is_unknown: bool,
        local: &[u8],
    ) -> quick_xml::Result<ElementOutcome> {
        observation_contract! {
            rules: "-";
            collections: "field.alt_stack*6";
            scope: "streaming MCE projection state bounded by event, depth, and scope-entry limits";
            loss: "malformed XML or event, depth, or MCE scope-table budget";
            fallback: "return read error or BudgetExceeded; undecided MCE branches yield Unresolved and skip";
            package_loss: "independent";
        }

        let state = self.alt_stack.last().copied().unwrap_or(AltState::Unresolved);
        if state != AltState::Searching {
            return Ok(ElementOutcome::Skip);
        }

        if is_mc && local == b"Choice" {
            return Ok(match eval_choice_requires(element, &self.reader) {
                ChoiceEval::Supported => {
                    if let Some(top) = self.alt_stack.last_mut() {
                        *top = if is_empty { AltState::SelectedDone } else { AltState::InSelectedBranch };
                    }
                    ElementOutcome::PushFrame(FrameKind::SelectedBranch)
                }
                ChoiceEval::Unsupported => ElementOutcome::Skip,
                ChoiceEval::Unresolved => {
                    if let Some(top) = self.alt_stack.last_mut() {
                        *top = AltState::Unresolved;
                    }
                    ElementOutcome::Unresolved(UnresolvedReason::ChoiceRequires)
                }
            });
        }

        // Select mc:Fallback only once established as the final branch before
        // </mc:AlternateContent>: measured Choice(Unsupported)+ -> Fallback and the closed
        // Fallback-only case (#8231 deferral rule) select cleanly; Fallback-first /
        // non-final / unclosed orders are unmeasured on Word and withhold as FallbackOrder.
        if is_mc && local == b"Fallback" {
            let check = match fallback_check {
                Some(precomputed) => precomputed,
                None => self.scan_fallback_is_final(element, is_empty)?,
            };
            return Ok(match check {
                FallbackCheck::Final => {
                    if let Some(top) = self.alt_stack.last_mut() {
                        *top = if is_empty { AltState::SelectedDone } else { AltState::InSelectedBranch };
                    }
                    ElementOutcome::PushFrame(FrameKind::SelectedBranch)
                }
                FallbackCheck::Ambiguous => {
                    if let Some(top) = self.alt_stack.last_mut() {
                        *top = AltState::Unresolved;
                    }
                    ElementOutcome::Unresolved(UnresolvedReason::FallbackOrder)
                }
                FallbackCheck::Budget(limit) => ElementOutcome::BudgetExceeded(limit),
            });
        }

        if is_unknown && (local == b"Choice" || local == b"Fallback") {
            if let Some(top) = self.alt_stack.last_mut() {
                *top = AltState::Unresolved;
            }
            return Ok(ElementOutcome::Unresolved(UnresolvedReason::UnresolvedBranch));
        }

        Ok(ElementOutcome::Skip)
    }

    /// Scan ahead from an `mc:Fallback` open tag to verify that no `Choice`, second
    /// `Fallback`, or unresolved `Choice`/`Fallback` sibling follows before the enclosing
    /// `mc:AlternateContent` closes.
    ///
    /// Implements the `#8231` deferral policy alongside measured `Choice`-then-`Fallback`
    /// selection: a closed Fallback-only `mc:AlternateContent` projects as selected, while
    /// Fallback-first and other ambiguous orders (unmeasured on Word; Mac `s2`/`s2-int`
    /// refused and Windows census/U1 cover `Choice`-then-`Fallback` only) withhold as
    /// [`UnresolvedReason::FallbackOrder`].
    ///
    /// Raw XML events are buffered once into `self.buffered` and counted once against
    /// `self.max_events`; nested `mc:Fallback` elements inside the scanned subtree have
    /// their finality precomputed during the same pass so replay never rescans descendants.
    /// The reader's `NamespaceResolver` is reused in place and restored on every exit path
    /// without cloning ancestor namespace bindings: `Final`, `Ambiguous`, and `Budget`
    /// restore the Fallback element's resolver level (with `pending_pop = is_empty`), while
    /// `Err` unwinds to the pre-Fallback level so `handle_open` restores the projector's MCE
    /// scope, clears buffered lookahead events, and fuses `next_event()` to `Event::Eof`.
    fn scan_fallback_is_final(&mut self, element: &BytesStart<'_>, is_empty: bool) -> quick_xml::Result<FallbackCheck> {
        let fallback_level = self.reader.resolver_level();
        let mut popped_fallback_level = false;
        let result = self.scan_fallback_loop(is_empty, fallback_level, &mut popped_fallback_level);
        self.finish_fallback_scan(element, is_empty, fallback_level, popped_fallback_level, result)
    }

    fn scan_fallback_loop(&mut self, is_empty: bool, fallback_level: u16, popped_fallback_level: &mut bool) -> quick_xml::Result<FallbackCheck> {
        observation_contract! {
            rules: "-";
            collections: "field.buffered*7,type.Vec*1";
            scope: "single-pass bounded sibling lookahead from mc:Fallback to closing mc:AlternateContent";
            loss: "malformed XML or event or depth budget during lookahead";
            fallback: "return read error, BudgetExceeded, or treat branch order as Ambiguous (Unresolved)";
            package_loss: "independent";
        }

        let mut scan_pending_pop = is_empty;
        let mut scan_stack = Vec::with_capacity(2);
        scan_stack.push(ScanFrame::Alt(Some(PendingFallback::Root)));
        if !is_empty {
            scan_stack.push(ScanFrame::Other);
        }

        loop {
            if self.raw_events >= self.max_events {
                return Ok(FallbackCheck::Budget(BudgetLimit::Events));
            }
            self.raw_events += 1;
            let event = self.reader.read_raw_event()?;
            if scan_pending_pop {
                if self.reader.resolver_level() == fallback_level {
                    *popped_fallback_level = true;
                }
                self.reader.pop_resolver_scope();
                scan_pending_pop = false;
            }
            match event {
                Event::Eof => {
                    self.buffered.push_back(BufferedEvent { event: Event::Eof, fallback_check: None });
                    return Ok(FallbackCheck::Ambiguous);
                }
                Event::Start(e) => {
                    if self.open_depth.saturating_add(scan_stack.len().saturating_sub(1)) >= self.max_depth {
                        return Ok(FallbackCheck::Budget(BudgetLimit::Depth));
                    }
                    self.reader.push_resolver_scope(&e)?;
                    let buf_idx = self.buffered.len();
                    let early = self.scan_step_open(&mut scan_stack, &e, false, buf_idx);
                    self.buffered.push_back(BufferedEvent { event: Event::Start(e), fallback_check: None });
                    if let Some(verdict) = early {
                        return Ok(verdict);
                    }
                }
                Event::Empty(e) => {
                    self.reader.push_resolver_scope(&e)?;
                    scan_pending_pop = true;
                    let buf_idx = self.buffered.len();
                    let early = self.scan_step_open(&mut scan_stack, &e, true, buf_idx);
                    self.buffered.push_back(BufferedEvent { event: Event::Empty(e), fallback_check: None });
                    if let Some(verdict) = early {
                        return Ok(verdict);
                    }
                }
                Event::End(e) => {
                    scan_pending_pop = true;
                    self.buffered.push_back(BufferedEvent { event: Event::End(e), fallback_check: None });
                    if let Some(verdict) = self.scan_step_end(&mut scan_stack) {
                        return Ok(verdict);
                    }
                }
                other => {
                    self.buffered.push_back(BufferedEvent { event: other, fallback_check: None });
                }
            }
        }
    }

    fn finish_fallback_scan(
        &mut self,
        element: &BytesStart<'_>,
        is_empty: bool,
        fallback_level: u16,
        popped_fallback_level: bool,
        result: quick_xml::Result<FallbackCheck>,
    ) -> quick_xml::Result<FallbackCheck> {
        let pre_fallback_level = fallback_level.saturating_sub(1);
        match result {
            Ok(verdict) => {
                if popped_fallback_level {
                    self.reader.pop_resolver_to(pre_fallback_level);
                    if let Err(err) = self.reader.push_resolver_scope(element) {
                        self.reader.pop_resolver_to(pre_fallback_level);
                        self.reader.set_pending_pop(false);
                        return Err(err);
                    }
                } else {
                    self.reader.pop_resolver_to(fallback_level);
                }
                self.reader.set_pending_pop(is_empty);
                Ok(verdict)
            }
            Err(err) => {
                self.reader.pop_resolver_to(pre_fallback_level);
                self.reader.set_pending_pop(false);
                Err(err)
            }
        }
    }

    fn scan_step_open(&mut self, scan_stack: &mut Vec<ScanFrame>, element: &BytesStart<'_>, is_empty: bool, buf_idx: usize) -> Option<FallbackCheck> {
        observation_contract! {
            rules: "-";
            collections: "type.Vec*1";
            scope: "single-pass bounded sibling lookahead from mc:Fallback to closing mc:AlternateContent";
            loss: "malformed XML or event or depth budget during lookahead";
            fallback: "return read error, BudgetExceeded, or treat branch order as Ambiguous (Unresolved)";
            package_loss: "independent";
        }

        let (ns_res, local_name) = self.reader.resolve_element_id(element.name());
        let local = local_name.as_ref();
        let is_unknown = matches!(ns_res, ResolvedUri::Obscured | ResolvedUri::Undeclared);
        let is_mc_local = local == b"AlternateContent" || local == b"Choice" || local == b"Fallback";
        let is_mc = is_mc_local && matches!(ns_res, ResolvedUri::Bound(handle) if handle.is_mc());

        if let Some(ScanFrame::Alt(pending_fallback)) = scan_stack.last_mut() {
            let early = if is_mc && local == b"Fallback" {
                let prev = pending_fallback.replace(PendingFallback::Buffered(buf_idx));
                prev.and_then(|p| self.mark_pending_fallback(p, FallbackCheck::Ambiguous))
            } else if (is_mc && local == b"Choice") || (is_unknown && (local == b"Choice" || local == b"Fallback")) {
                pending_fallback.take().and_then(|p| self.mark_pending_fallback(p, FallbackCheck::Ambiguous))
            } else {
                None
            };
            if !is_empty {
                scan_stack.push(ScanFrame::Other);
            }
            return early;
        }

        if !is_empty {
            if is_mc && local == b"AlternateContent" {
                scan_stack.push(ScanFrame::Alt(None));
            } else {
                scan_stack.push(ScanFrame::Other);
            }
        }
        None
    }

    fn scan_step_end(&mut self, scan_stack: &mut Vec<ScanFrame>) -> Option<FallbackCheck> {
        observation_contract! {
            rules: "-";
            collections: "type.Vec*1";
            scope: "single-pass bounded sibling lookahead from mc:Fallback to closing mc:AlternateContent";
            loss: "malformed XML or event or depth budget during lookahead";
            fallback: "return read error, BudgetExceeded, or treat branch order as Ambiguous (Unresolved)";
            package_loss: "independent";
        }

        let Some(frame) = scan_stack.pop() else {
            return Some(FallbackCheck::Final);
        };
        let verdict = match frame {
            ScanFrame::Alt(Some(pending)) => self.mark_pending_fallback(pending, FallbackCheck::Final),
            ScanFrame::Alt(None) | ScanFrame::Other => None,
        };
        verdict.or_else(|| scan_stack.is_empty().then_some(FallbackCheck::Final))
    }

    fn mark_pending_fallback(&mut self, pending: PendingFallback, verdict: FallbackCheck) -> Option<FallbackCheck> {
        observation_contract! {
            rules: "-";
            collections: "field.buffered*1";
            scope: "single-pass bounded sibling lookahead from mc:Fallback to closing mc:AlternateContent";
            loss: "malformed XML or event or depth budget during lookahead";
            fallback: "return read error, BudgetExceeded, or treat branch order as Ambiguous (Unresolved)";
            package_loss: "independent";
        }

        match pending {
            PendingFallback::Root => Some(verdict),
            PendingFallback::Buffered(idx) => {
                if let Some(entry) = self.buffered.get_mut(idx) {
                    entry.fallback_check = Some(verdict);
                }
                None
            }
        }
    }

    #[cfg(test)]
    fn pc_phase_counters_mut(&mut self, phase: PcPhase) -> &mut PcPhaseCounters {
        match phase {
            PcPhase::Install => &mut self.pc_install_work,
            PcPhase::Match => &mut self.pc_match_work,
            PcPhase::Restore => &mut self.pc_restore_work,
        }
    }

    fn local_rule_key(&self, uri_id: u64, byte_len: usize, keyed_hash: u64) -> LocalRuleKey {
        LocalRuleKey::new(
            uri_id,
            byte_len,
            keyed_hash,
            #[cfg(test)]
            &self.pc_table_eq,
        )
    }

    fn wildcard_rule_key(&self, uri_id: u64) -> WildcardRuleKey {
        WildcardRuleKey::new(
            uri_id,
            #[cfg(test)]
            &self.pc_table_eq,
        )
    }

    fn alloc_local_payload(&mut self, bytes: &[u8], phase: PcPhase) -> LocalPayload {
        #[cfg(test)]
        let counters = match phase {
            PcPhase::Install => &mut self.pc_install_work,
            PcPhase::Match => &mut self.pc_match_work,
            PcPhase::Restore => &mut self.pc_restore_work,
        };
        #[cfg(not(test))]
        let _ = phase;
        LocalPayload::new(
            bytes,
            #[cfg(test)]
            counters,
            #[cfg(test)]
            &mut self.pc_local_payload_alloc,
        )
    }

    fn release_local_payload(&mut self, payload: LocalPayload, phase: PcPhase) {
        #[cfg(test)]
        let counters = match phase {
            PcPhase::Install => &mut self.pc_install_work,
            PcPhase::Match => &mut self.pc_match_work,
            PcPhase::Restore => &mut self.pc_restore_work,
        };
        #[cfg(not(test))]
        let _ = phase;
        payload.release(
            #[cfg(test)]
            counters,
            #[cfg(test)]
            &mut self.pc_local_payload_alloc,
        );
    }

    fn hash_local_bytes(&mut self, local: &[u8], phase: PcPhase) -> u64 {
        let hash = self.process_content_local_hasher.hash_one(local);
        #[cfg(test)]
        {
            let counters = self.pc_phase_counters_mut(phase);
            counters.local_byte_hashes += 1;
            counters.local_byte_hash_bytes += local.len();
            if local.len() >= LONG_KEY_HASH_THRESHOLD {
                counters.long_local_byte_hash_calls += 1;
                counters.long_local_byte_hash_bytes += local.len();
            }
        }
        #[cfg(not(test))]
        let _ = phase;
        hash
    }

    fn find_local(&mut self, key: &LocalRuleKey, local: &[u8], phase: PcPhase) -> LocalMatch {
        observation_contract! {
            rules: "-";
            collections: "field.process_content_local_index*1,field.process_content_log*2";
            scope: "indexed local mc:ProcessContent rule lookup keyed by (uri_id, byte_len, keyed_hash), with collision chains bounded by MAX_SCOPE_ENTRIES (4,096)";
            loss: "out-of-bounds, non-decreasing, mismatched-key, or wildcard-targeted log link";
            fallback: "return CorruptLink so callers withhold with ProcessContentScope instead of silently stripping";
            package_loss: "independent";
        }

        #[cfg(test)]
        {
            self.pc_phase_counters_mut(phase).local_index_probes += 1;
        }
        #[cfg(not(test))]
        let _ = phase;
        let found_head = {
            #[cfg(test)]
            let _eq_phase = PcTableEqState::enter(&self.pc_table_eq, phase);
            self.process_content_local_index.get(key).copied()
        };
        let Some(mut idx) = found_head else {
            return LocalMatch::NotMatched;
        };
        #[cfg(test)]
        {
            self.pc_phase_counters_mut(phase).local_index_hits += 1;
        }
        let log_len = self.process_content_log.len();
        let mut steps = 0usize;
        loop {
            if steps >= log_len {
                return LocalMatch::CorruptLink;
            }
            steps += 1;
            let Some(entry) = self.process_content_log.get(idx) else {
                return LocalMatch::CorruptLink;
            };
            #[cfg(test)]
            let counters = match phase {
                PcPhase::Install => &mut self.pc_install_work,
                PcPhase::Match => &mut self.pc_match_work,
                PcPhase::Restore => &mut self.pc_restore_work,
            };
            #[cfg(test)]
            {
                counters.log_entries_visited += 1;
            }
            match entry {
                ProcessContentEntry::Local(entry_key, stored, prev) => {
                    #[cfg(test)]
                    {
                        counters.local_index_key_eqs += 1;
                    }
                    if !entry_key.same_key(key) {
                        return LocalMatch::CorruptLink;
                    }
                    if stored.eq_bytes(
                        local,
                        #[cfg(test)]
                        counters,
                    ) {
                        return LocalMatch::Matched;
                    }
                    match *prev {
                        Some(prev_idx) => {
                            if prev_idx >= idx {
                                return LocalMatch::CorruptLink;
                            }
                            idx = prev_idx;
                        }
                        None => return LocalMatch::NotMatched,
                    }
                }
                ProcessContentEntry::Wildcard(_) => {
                    return LocalMatch::CorruptLink;
                }
            }
        }
    }

    fn match_process_content(&mut self, uri_id: u64, local: &[u8]) -> LocalMatch {
        observation_contract! {
            rules: "-";
            collections: "field.process_content_local_index*1,field.process_content_wildcards*1";
            scope: "active mc:ProcessContent rule match for one stripped element (capped at 4,096 active rule occurrences; local collision chain capped at 4,096)";
            loss: "broken log link or unresolved mc:ProcessContent scope";
            fallback: "unwrap on a known wildcard or local match even at positive unresolved ProcessContent depth; on a miss withhold with ProcessContentScope if unresolved ProcessContent depth is positive and otherwise skip; independently withhold with ProcessContentScope on a broken log link";
            package_loss: "independent";
        }

        let match_phase = PcPhase::Match;
        #[cfg(test)]
        {
            self.pc_phase_counters_mut(match_phase).wildcard_probes += 1;
        }
        let wc_key = self.wildcard_rule_key(uri_id);
        let wildcard_matched = {
            #[cfg(test)]
            let _eq_phase = PcTableEqState::enter(&self.pc_table_eq, match_phase);
            self.process_content_wildcards.contains(&wc_key)
        };
        if wildcard_matched {
            #[cfg(test)]
            {
                self.pc_phase_counters_mut(match_phase).wildcard_hits += 1;
            }
            return LocalMatch::Matched;
        }
        if self.process_content_local_index.is_empty() {
            return LocalMatch::NotMatched;
        }
        let hash = self.hash_local_bytes(local, match_phase);
        let key = self.local_rule_key(uri_id, local.len(), hash);
        self.find_local(&key, local, match_phase)
    }

    fn classify_regular_element_id(&mut self, ns_res: ResolvedUri, local: &[u8]) -> ElementOutcome {
        match self.scope_status(ns_res) {
            IgnorableScopeStatus::Stripped => {
                let ResolvedUri::Bound(handle) = ns_res else {
                    return ElementOutcome::Unresolved(UnresolvedReason::IgnorableScope);
                };
                match self.match_process_content(handle.id(), local) {
                    LocalMatch::Matched => ElementOutcome::PushFrame(FrameKind::ProcessContentUnwrap),
                    LocalMatch::CorruptLink => ElementOutcome::Unresolved(UnresolvedReason::ProcessContentScope),
                    LocalMatch::NotMatched => {
                        if self.unresolved_process_content_depth > 0 {
                            ElementOutcome::Unresolved(UnresolvedReason::ProcessContentScope)
                        } else {
                            ElementOutcome::Skip
                        }
                    }
                }
            }
            IgnorableScopeStatus::Unresolved => ElementOutcome::Unresolved(UnresolvedReason::IgnorableScope),
            IgnorableScopeStatus::Kept => ElementOutcome::Emit,
        }
    }

    /// Read MCE scoping attributes (`mc:Ignorable`, `mc:ProcessContent`) from `element` into
    /// the projector's active delta stacks via the canonical attribute resolver.
    /// `mc:MustUnderstand` is explicitly ignored per measured Windows Word behaviour
    /// (critic-probes M1/M2, 2026-12-05).
    fn push_scope_attrs(&mut self, element: &BytesStart<'_>) -> quick_xml::Result<Result<(), BudgetLimit>> {
        for attr_res in element.attributes() {
            let attr = attr_res?;
            if attr.key.as_namespace_binding().is_some() {
                continue;
            }
            let (attr_ns, attr_local) = self.reader.resolve_attribute_at(attr.key, AttrResolveSite::ControlScan);
            match (attr_ns, attr_local.as_ref()) {
                (AttributeNamespace::Bound(handle), b"Ignorable") if handle.is_mc() => {
                    if let Err(limit) = self.push_ignorable_attr(&attr) {
                        return Ok(Err(limit));
                    }
                }
                (AttributeNamespace::Bound(handle), b"ProcessContent") if handle.is_mc() => {
                    if let Err(limit) = self.push_process_content_attr(&attr) {
                        return Ok(Err(limit));
                    }
                }
                (AttributeNamespace::Bound(handle), b"MustUnderstand") if handle.is_mc() => {
                    // Measured negative (critic-probes M1/M2, 2026-12-05): Windows Word does
                    // not enforce mc:MustUnderstand in this carrier.
                }
                (AttributeNamespace::Obscured | AttributeNamespace::Undeclared, b"Ignorable") => {
                    self.unresolved_ignorable_depth += 1;
                }
                (AttributeNamespace::Obscured | AttributeNamespace::Undeclared, b"ProcessContent") => {
                    self.unresolved_process_content_depth += 1;
                }
                _ => {}
            }
        }
        Ok(Ok(()))
    }

    fn push_ignorable_attr(&mut self, attr: &quick_xml::events::attributes::Attribute<'_>) -> Result<(), BudgetLimit> {
        observation_contract! {
            rules: "-";
            collections: "field.ignorable_strip_log*2,field.ignorable_strip_set*2";
            scope: "streaming MCE projection state bounded by event, depth, and scope-entry limits (at most 4,096 distinct strip IDs)";
            loss: "malformed XML or event, depth, or MCE scope-table budget";
            fallback: "return read error or BudgetExceeded; undecided MCE branches yield Unresolved and skip";
            package_loss: "independent";
        }

        // Fail closed before installing any tokens when the attribute value is malformed,
        // contains literal `<` or XML-1.0-illegal characters, or is obscured by a general entity.
        let Some(value) = attr_value(attr).and_then(AttrValue::into_operative) else {
            self.unresolved_ignorable_depth += 1;
            return Ok(());
        };
        for prefix in split_xml_whitespace(&value) {
            let Some(handle) = is_xml_ncname(prefix).then(|| self.reader.resolve_prefix_id(prefix.as_bytes())).flatten() else {
                self.unresolved_ignorable_depth += 1;
                continue;
            };
            if self.ignorable_strip_set.contains(&handle.id()) {
                continue;
            }
            // ECMA-376 Part 3 §10.1.1: the MC namespace itself is never ignorable.
            if handle.is_mc() || handle.is_ignorable_keep() {
                continue;
            }
            if self.ignorable_strip_log.len() >= MAX_SCOPE_ENTRIES {
                return Err(BudgetLimit::Scope);
            }
            if self.ignorable_strip_set.insert(handle.id()) {
                self.ignorable_strip_log.push(handle.id());
            }
        }
        Ok(())
    }

    fn push_process_content_attr(&mut self, attr: &quick_xml::events::attributes::Attribute<'_>) -> Result<(), BudgetLimit> {
        observation_contract! {
            rules: "-";
            collections: "field.process_content_local_index*1,field.process_content_log*3,field.process_content_wildcards*1";
            scope: "indexed mc:ProcessContent rule installation capped at 4,096 active rule occurrences including duplicates and wildcards";
            loss: "malformed/obscured attribute value, invalid or unresolved token, broken log link, or MCE scope-table budget";
            fallback: "increment unresolved_process_content_depth on invalid/unresolved tokens or broken log links, and return BudgetLimit::Scope on capacity exhaustion";
            package_loss: "independent";
        }

        // Fail closed before installing any rules when the attribute value is malformed,
        // contains literal `<` or XML-1.0-illegal characters, or is obscured by a general entity.
        let Some(value) = attr_value(attr).and_then(AttrValue::into_operative) else {
            self.unresolved_process_content_depth += 1;
            return Ok(());
        };
        for token in split_xml_whitespace(&value) {
            let Some((prefix, local_name)) = token.split_once(':') else {
                self.unresolved_process_content_depth += 1;
                continue;
            };
            if local_name != "*" && !is_xml_ncname(local_name) {
                self.unresolved_process_content_depth += 1;
                continue;
            }
            let Some(handle) = is_xml_ncname(prefix).then(|| self.reader.resolve_prefix_id(prefix.as_bytes())).flatten() else {
                self.unresolved_process_content_depth += 1;
                continue;
            };
            if self.process_content_rule_count >= MAX_SCOPE_ENTRIES {
                return Err(BudgetLimit::Scope);
            }
            self.process_content_rule_count += 1;
            let install_phase = PcPhase::Install;
            if local_name == "*" {
                let wc_key = self.wildcard_rule_key(handle.id());
                let inserted = {
                    #[cfg(test)]
                    let _eq_phase = PcTableEqState::enter(&self.pc_table_eq, install_phase);
                    self.process_content_wildcards.insert(wc_key)
                };
                if inserted {
                    self.process_content_log.push(ProcessContentEntry::Wildcard(handle.id()));
                    #[cfg(test)]
                    {
                        self.pc_phase_counters_mut(install_phase).wildcard_inserts += 1;
                    }
                }
            } else {
                let local_bytes = local_name.as_bytes();
                let hash = self.hash_local_bytes(local_bytes, install_phase);
                let key = self.local_rule_key(handle.id(), local_bytes.len(), hash);
                match self.find_local(&key, local_bytes, install_phase) {
                    LocalMatch::Matched => {}
                    LocalMatch::NotMatched => {
                        let new_idx = self.process_content_log.len();
                        let prev_head = {
                            #[cfg(test)]
                            let _eq_phase = PcTableEqState::enter(&self.pc_table_eq, install_phase);
                            self.process_content_local_index.insert(key.clone(), new_idx)
                        };
                        let payload = self.alloc_local_payload(local_bytes, install_phase);
                        #[cfg(test)]
                        {
                            self.pc_phase_counters_mut(install_phase).local_index_updates += 1;
                        }
                        self.process_content_log.push(ProcessContentEntry::Local(key, payload, prev_head));
                    }
                    LocalMatch::CorruptLink => {
                        self.unresolved_process_content_depth += 1;
                    }
                }
            }
        }
        Ok(())
    }
}

/// Whether `b` is an XML 1.0 whitespace byte (`S` = SP, HTAB, CR, LF).
fn is_xml_whitespace_byte(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\r' | b'\n')
}

/// Reject adjacent XML attributes without separating whitespace (e.g. `<x a="1"b="2"/>`),
/// which `quick-xml` 0.41's attribute iterator accepts without returning an error.
fn check_attribute_whitespace(raw: &[u8], attr: &quick_xml::events::attributes::Attribute<'_>) -> quick_xml::Result<()> {
    let Cow::Borrowed(val) = &attr.value else {
        return Ok(());
    };
    let Some(rel_start) = val.as_ptr().addr().checked_sub(raw.as_ptr().addr()) else {
        return Ok(());
    };
    // `val` is the slice inside `raw` between opening and closing quotes, so
    // `rel_start + val.len()` is the closing quote and `+ 1` is the byte immediately after it.
    // `BytesStart` strips `<` and trailing `>` / `/>`, so `None` corresponds to `>` or `/>`,
    // and any byte remaining after the closing quote must be XML whitespace (XML 1.0 §3.1).
    let after_quote = rel_start.saturating_add(val.len()).saturating_add(1);
    if raw.get(after_quote).is_some_and(|&next| !is_xml_whitespace_byte(next)) {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "missing whitespace between XML attributes").into());
    }
    Ok(())
}

/// Reject raw literal `<` bytes in an XML attribute value (XML 1.0 §3.1 `AttValue` forbids
/// literal `<` under either quote style; escaped forms such as `&lt;`, `&#60;`, and `&#x3C;`
/// contain no raw `b'<'` byte).
fn check_attribute_literal_lt(attr: &quick_xml::events::attributes::Attribute<'_>) -> quick_xml::Result<()> {
    for &b in attr.value.as_ref() {
        if b == b'<' {
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "literal '<' in XML attribute value").into());
        }
    }
    Ok(())
}

/// Validate attribute syntax and reject literal `<` in attribute values on non-emitted MCE
/// wrappers (`mc:AlternateContent`, selected `mc:Choice` / `mc:Fallback`, and
/// `mc:ProcessContent`-unwrapped elements) whose opening tags are swallowed by the projector.
/// Skipped and withheld opening tags also run the stricter whitespace and expanded-name checks
/// in [`check_element_attributes`].
fn check_wrapper_attributes(element: &BytesStart<'_>) -> quick_xml::Result<()> {
    for attr_res in element.attributes() {
        let attr = attr_res?;
        check_attribute_literal_lt(&attr)?;
    }
    Ok(())
}

/// Outcome of [`check_element_attributes`] for one element in a skipped subtree.
#[derive(Clone, Copy, PartialEq, Eq)]
enum SkippedAttrCheck {
    /// Attribute syntax is valid and expanded-name uniqueness is established.
    Clean,
    /// A namespace declaration applying to the element has a value that cannot be
    /// resolved (for example a general entity reference), so expanded-name uniqueness
    /// cannot be established.
    Unresolved,
}

/// Record an obscured-prefix attribute's `local` name on one skipped element; returns
/// `true` if another obscured-prefix attribute on the same element already had `local`.
fn record_obscured_local<'a>(local: &'a [u8], first_obscured: &mut Option<&'a [u8]>, seen_obscured: &mut Option<HashSet<&'a [u8]>>) -> bool {
    observation_contract! {
        rules: "-";
        collections: "type.HashSet*2";
        scope: "local-name set for obscured-prefix attributes on one element in a skipped MCE subtree (grows from default capacity across n distinct obscured attributes per tag; rehashes each inserted current-tag local of length L_i up to O(L_i log(n + 1)) bytes, summing to O(S log(n + 1)) current-tag bytes per skipped tag for S total inserted local bytes plus collision comparisons among current-tag locals, reading no inherited local)";
        loss: "namespace declaration that failed normalization";
        fallback: "report Unresolved when two prefixed attributes share a local name and cannot be compared";
        package_loss: "independent";
    }

    let Some(first_local) = *first_obscured else {
        *first_obscured = Some(local);
        return false;
    };
    if first_local == local {
        return true;
    }
    let set = seen_obscured.get_or_insert_with(|| {
        let mut seen = HashSet::new();
        seen.insert(first_local);
        seen
    });
    !set.insert(local)
}

/// Validate attribute syntax, whitespace separation, and uniqueness (both raw QName and
/// namespace-expanded `(uri, local)` for bound ordinary attributes) on an element in a
/// skipped subtree, after its namespace bindings are applied to `reader`. Projected
/// elements are not checked here: their attributes are iterated by `push_scope_attrs`
/// exactly as before, preserving base error precedence (scope budget before duplicates).
///
/// Bound prefixes resolve through [`XmlReader::resolve_attribute`] to canonical URI IDs
/// assigned at binding time, so this check keys its `HashMap` by `(uri_id, local)` with
/// no per-element URI scanning, hashing, or pairwise URI byte comparisons.
///
/// When a prefixed attribute's active `xmlns:prefix` binding failed value normalization
/// (local or inherited, e.g. an unexpanded general entity or malformed character reference)
/// and shares a local name with another bound or obscured prefixed attribute on the same
/// element, expanded-name uniqueness cannot be established and the check reports
/// [`SkippedAttrCheck::Unresolved`]. Definitive errors (syntax, whitespace, duplicates
/// among resolvable names) still return `Err` and take precedence.
fn check_element_attributes(element: &BytesStart<'_>, reader: &XmlReader<'_>) -> quick_xml::Result<SkippedAttrCheck> {
    observation_contract! {
        rules: "-";
        collections: "type.HashMap*2,type.HashSet*1";
        scope: "expanded-name duplicate attribute check for one element in a skipped MCE subtree (per-tag slice-keyed seen_bound/seen_obscured_locals grow from default capacity across n distinct bound/obscured attributes; rehashes re-hash each inserted current-tag local of length L_i up to O(L_i log(n + 1)) bytes, summing to O(S log(n + 1)) current-tag bytes per skipped tag for S total inserted local bytes plus collision comparisons among current-tag locals, reading no inherited URI or rule local)";
        loss: "malformed or duplicate XML attribute, or namespace declaration that failed normalization";
        fallback: "return read error and abort streaming; report Unresolved when a failed namespace binding prevents an expanded-name comparison";
        package_loss: "independent";
    }

    let raw = element.as_ref();
    let mut first_bound: Option<(u64, &[u8], usize)> = None;
    let mut seen_bound: Option<HashMap<(u64, &[u8]), usize>> = None;
    let mut first_obscured_local: Option<&[u8]> = None;
    let mut seen_obscured_locals: Option<HashSet<&[u8]>> = None;
    let mut binding_obscured = false;
    for attr_res in element.attributes() {
        let attr = attr_res?;
        check_attribute_whitespace(raw, &attr)?;
        check_attribute_literal_lt(&attr)?;
        if attr.key.as_namespace_binding().is_some() {
            continue;
        }
        let (attr_ns, local) = reader.resolve_attribute_at(attr.key, AttrResolveSite::SkippedCheck);
        let local_bytes = local.into_inner();
        match attr_ns {
            AttributeNamespace::Unbound | AttributeNamespace::Undeclared => continue,
            AttributeNamespace::Obscured => {
                if record_obscured_local(local_bytes, &mut first_obscured_local, &mut seen_obscured_locals) {
                    binding_obscured = true;
                }
            }
            AttributeNamespace::Bound(handle) => {
                let uri_id = handle.id();
                let key_pos = attr.key.as_ref().as_ptr().addr().saturating_sub(raw.as_ptr().addr());
                if let Some(map) = seen_bound.as_mut() {
                    if let Some(prev_pos) = map.insert((uri_id, local_bytes), key_pos) {
                        return Err(AttrError::Duplicated(key_pos, prev_pos).into());
                    }
                } else if let Some((first_uri_id, first_local, first_pos)) = first_bound {
                    if first_uri_id == uri_id && first_local == local_bytes {
                        return Err(AttrError::Duplicated(key_pos, first_pos).into());
                    }
                    let mut map = HashMap::new();
                    map.insert((first_uri_id, first_local), first_pos);
                    map.insert((uri_id, local_bytes), key_pos);
                    seen_bound = Some(map);
                } else {
                    first_bound = Some((uri_id, local_bytes, key_pos));
                }
            }
        }
    }
    if !binding_obscured
        && let Some(only_obscured) = first_obscured_local
        && let Some((_, first_local, _)) = first_bound
    {
        binding_obscured = match (&seen_bound, &seen_obscured_locals) {
            (Some(map), Some(obscured_set)) => map.keys().any(|&(_, local)| obscured_set.get(local).is_some()),
            (Some(map), None) => map.keys().any(|&(_, local)| local == only_obscured),
            (None, Some(obscured_set)) => obscured_set.get(first_local).is_some(),
            (None, None) => first_local == only_obscured,
        };
    }
    Ok(if binding_obscured { SkippedAttrCheck::Unresolved } else { SkippedAttrCheck::Clean })
}

/// Split an XML attribute value on XML 1.0 whitespace (`S` = SP, HTAB, CR, LF).
fn split_xml_whitespace(value: &str) -> impl Iterator<Item = &str> {
    value.split([' ', '\t', '\r', '\n']).filter(|token| !token.is_empty())
}

/// Whether `c` is a legal XML 1.0 (5th ed.) `NCNameStartChar` (`NameStartChar` without `':'`).
fn is_ncname_start_char(c: char) -> bool {
    let u = c as u32;
    matches!(
        u,
        0x0041..=0x005A
            | 0x005F
            | 0x0061..=0x007A
            | 0x00C0..=0x00D6
            | 0x00D8..=0x00F6
            | 0x00F8..=0x02FF
            | 0x0370..=0x037D
            | 0x037F..=0x1FFF
            | 0x200C..=0x200D
            | 0x2070..=0x218F
            | 0x2C00..=0x2FEF
            | 0x3001..=0xD7FF
            | 0xF900..=0xFDCF
            | 0xFDF0..=0xFFFD
            | 0x10000..=0xEFFFF
    )
}

/// Whether `c` is a legal XML 1.0 (5th ed.) `NCNameChar` (`NameChar` without `':'`).
fn is_ncname_char(c: char) -> bool {
    if is_ncname_start_char(c) {
        return true;
    }
    let u = c as u32;
    matches!(u, 0x002D | 0x002E | 0x0030..=0x0039 | 0x00B7 | 0x0300..=0x036F | 0x203F..=0x2040)
}

/// Whether `s` is a valid XML 1.0 Namespaces `NCName` (`NCNameStartChar NCNameChar*`).
fn is_xml_ncname(s: &str) -> bool {
    let mut chars = s.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    is_ncname_start_char(first) && chars.all(is_ncname_char)
}

/// Evaluate `mc:Choice/@Requires` in the current namespace scope.
///
/// - Missing, empty, whitespace-only, malformed, XML-1.0-illegal, literal-`<`, or
///   entity-obscured `@Requires` returns [`ChoiceEval::Unresolved`] (conservative: missing
///   `@Requires` is not measured on Windows Word, and general-entity-obscured `@Requires`
///   must not silently pass through).
/// - If any listed prefix is undeclared, malformed, or bound via an entity-obscured
///   `xmlns:prefix` declaration, returns [`ChoiceEval::Unresolved`].
/// - Otherwise every listed prefix resolves to a canonical URI handle: returns
///   [`ChoiceEval::Supported`] iff ALL URIs classify as [`RequiresSupport::Supported`],
///   and [`ChoiceEval::Unsupported`] if any URI classifies as [`RequiresSupport::Unsupported`].
fn eval_choice_requires(element: &BytesStart<'_>, reader: &XmlReader<'_>) -> ChoiceEval {
    let mut found = None;
    for attr_res in element.attributes() {
        let Ok(attr) = attr_res else { return ChoiceEval::Unresolved };
        if attr.key.as_ref() == b"Requires" {
            found = Some(attr);
            break;
        }
    }
    let Some(attr) = found else {
        return ChoiceEval::Unresolved;
    };
    let Some(value) = attr_value(&attr).and_then(AttrValue::into_operative) else {
        return ChoiceEval::Unresolved;
    };
    let mut saw_prefix = false;
    let mut any_unsupported = false;
    for prefix in split_xml_whitespace(&value) {
        saw_prefix = true;
        let Some(handle) = is_xml_ncname(prefix).then(|| reader.resolve_prefix_id(prefix.as_bytes())).flatten() else {
            return ChoiceEval::Unresolved;
        };
        if !handle.is_requires_supported() {
            any_unsupported = true;
        }
    }
    if !saw_prefix {
        ChoiceEval::Unresolved
    } else if any_unsupported {
        ChoiceEval::Unsupported
    } else {
        ChoiceEval::Supported
    }
}
