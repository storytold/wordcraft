//! Grammar engine: ECMA-376 content-model checks over the generated tables in
//! [`crate::model`].
//!
//! All five grammar rules ship at [`crate::Severity::Warning`] and never move a
//! document's [`crate::Verdict`] (they never produce an `Error` and never call
//! `set_incomplete()`).
//!
//! Evaluation runs against the **Strict** model first. Where a Transitional
//! override exists for the selected type, it acts as a veto only: a clause
//! that the override does not also violate is suppressed, and a child the
//! override requires is never itself required (Word writes Transitional, so a
//! Strict-only offence may be an artefact of the profile, never the reverse).
//! Transitional-only *element names* are unmodelled; they can appear as
//! children only where a parent's override lists them, and where no override
//! exists the parent model is identical in both profiles, so a membership
//! offence against it is an offence under Transitional too.
//!
//! Model selection is by parent context: an element with several type variants
//! takes the variant whose expanded parent contexts contain the parent frame's
//! selected type. Where no variant can be selected, the element instance runs
//! in **fallback mode**: membership is judged against the union of its
//! variants, and the cardinality clauses — required children and
//! max-occurrences — are not judged at all. A fallback is a scope fact
//! recorded as an informational coverage note, never an incompleteness.
//! Fallback is per element instance: a fallback element's children select
//! independently — a single-variant child is still selected and judged, and a
//! multi-variant child falls back in its turn.
//!
//! Choice groups are evaluated by summing the observed counts of their member
//! names, membership taken from the tables' `choice_group` tags: a choice may
//! offer a whole group as one branch (the chart label types choose between a
//! bare `c:delete` and the `Group_DLbls` sequence), the extractor flattens
//! that branch into the group, and the presence of any of its members
//! satisfies the branch; a branch that can match empty content (an optional
//! single element, or a group branch whose members are all optional) makes the
//! whole choice nullable, so a group containing one never fires.
//!
//! Every grammar finding carries its own 1-based element occurrence path from
//! the part root (for example `w:document/w:body[1]/w:tbl[1]`) directly in its
//! message, leaving the shared [`crate::Finding`] struct and every pre-existing
//! rule's output untouched.

use std::borrow::{Borrow, Cow};
use std::collections::hash_map::{DefaultHasher, RandomState};
use std::collections::{HashMap, HashSet};
use std::hash::{BuildHasher, Hasher};
use std::sync::Arc;

use crate::grades::{GRAMMAR_CHILD_NOT_ALLOWED, GRAMMAR_CHILD_TOO_MANY, GRAMMAR_NUMFMT_VALUE, GRAMMAR_ORDER, GRAMMAR_REQUIRED_CHILD};
use crate::model::{ChildSpec, Compositor, MaxOccurs, NUM_FMT_VALUES, TypeModel, Variant, element_model, transitional_type_model, type_model};
use crate::{Acc, NS_A, NS_B, NS_C, NS_C15, NS_M, NS_PIC, NS_W, NS_WP};

/// DTD-taint state for one grammar-scoped XML part, driven solely by the
/// part's own `Event::DocType` prolog event.
#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum DtdTaint {
    /// No DOCTYPE internal subset was present in this part.
    #[default]
    None,
    /// A DOCTYPE with an internal subset was present, without `<!ATTLIST` or
    /// parameter-entity/unparseable constructs that could synthesize attribute
    /// or namespace defaults. Required-child absence/shortfall claims are
    /// suppressed and all sibling ordinals and TOO-MANY counts are lower bounds.
    InternalSubset,
    /// A DOCTYPE with an internal subset containing `<!ATTLIST` (or a parameter
    /// entity / unterminated / unparseable subset where `ATTLIST` cannot be
    /// ruled out). Because `ATTLIST` can synthesize attribute defaults and
    /// override `xmlns`/`xmlns:*` bindings on any element, all grammar checks
    /// (including attribute-value and structural claims) are suppressed in this
    /// part.
    InternalSubsetWithAttlist,
}

/// Which modelled vocabularies a part enables. Conflicting declarations from
/// content types and relationships never pick a scope by traversal order.
#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum GrammarScope {
    /// Grammar does not run in this part (package-level parts, custom XML).
    #[default]
    None,
    /// A WordprocessingML part: the `w`, `m`, `b`, `wp` and `pic` models.
    Wml,
    /// A chart part: the `c` models, plus `a` (a chart's `c:spPr` is `a`-typed).
    Chart,
    /// A theme part: the `a` models.
    Theme,
    /// Two or more incompatible scopes were declared for this part; grammar is skipped.
    Conflicting,
}

impl GrammarScope {
    /// Combine two scope declarations without letting order pick a winner.
    pub(crate) fn merge(self, other: Self) -> Self {
        if self == Self::None {
            other
        } else if other == Self::None || self == other {
            self
        } else {
            Self::Conflicting
        }
    }

    /// Whether grammar checks run in a part with this scope.
    pub(crate) fn is_active(self) -> bool {
        !matches!(self, Self::None | Self::Conflicting)
    }

    /// Whether this scope models elements with the given table prefix.
    pub(crate) fn allows(self, prefix: &str) -> bool {
        match self {
            GrammarScope::None | GrammarScope::Conflicting => false,
            GrammarScope::Wml => matches!(prefix, "w" | "m" | "b" | "wp" | "pic"),
            GrammarScope::Chart => matches!(prefix, "c" | "a"),
            GrammarScope::Theme => prefix == "a",
        }
    }
}

/// The table prefix for a namespace URI, covering exactly the modelled
/// vocabularies. An element whose namespace has no prefix here is unmodelled.
pub(crate) fn prefix_for(ns: Option<&[u8]>) -> Option<&'static str> {
    let uri = ns?;
    if uri == NS_W.as_bytes() {
        Some("w")
    } else if uri == NS_M.as_bytes() {
        Some("m")
    } else if uri == NS_B.as_bytes() {
        Some("b")
    } else if uri == NS_WP.as_bytes() {
        Some("wp")
    } else if uri == NS_PIC.as_bytes() {
        Some("pic")
    } else if uri == NS_A.as_bytes() {
        Some("a")
    } else if uri == NS_C.as_bytes() {
        Some("c")
    } else {
        None
    }
}

/// Compact, copyable namespace identity for one element within a [`GrammarWalk`].
/// Keeps modelled vocabularies, concrete foreign URIs, no-namespace, and
/// unknown/unresolved namespaces strictly distinct without storing URI text per
/// element or per child-count entry.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum NsId {
    /// Element has no namespace (`ns == None && !ns_unknown`).
    None,
    /// Element's namespace could not be resolved or its prefix is undeclared
    /// (`ns_unknown == true`); renders as `{?}local` and never collides with
    /// [`NsId::None`] or a concrete URI.
    Unknown,
    /// One of the modelled ECMA-376 vocabularies (`w`, `m`, `b`, `wp`, `pic`,
    /// `a`, `c`), storing only its static table prefix.
    Modelled(&'static str),
    /// A concrete non-modelled namespace URI interned once in [`NsInterner`].
    Interned(usize),
}

/// Fixed-chunk streaming hasher backed by [`RandomState`]'s [`DefaultHasher`].
/// Feeds bytes in fixed 64-byte blocks followed by the total byte length so
/// any two slice partitionings of the same logical byte stream issue the exact
/// same sequence of [`Hasher::write`] calls and produce the exact same hash.
#[derive(Clone)]
struct ChunkHasher {
    hasher: DefaultHasher,
    buf: [u8; 64],
    fill: usize,
    total_len: u64,
}

impl ChunkHasher {
    fn new(state: &RandomState) -> Self {
        Self { hasher: state.build_hasher(), buf: [0u8; 64], fill: 0, total_len: 0 }
    }

    fn write_bytes(&mut self, mut data: &[u8]) {
        self.total_len = self.total_len.wrapping_add(data.len() as u64);
        if self.fill > 0 {
            let take = (self.buf.len() - self.fill).min(data.len());
            self.buf[self.fill..self.fill + take].copy_from_slice(&data[..take]);
            self.fill += take;
            data = &data[take..];
            if self.fill == self.buf.len() {
                self.hasher.write(&self.buf);
                self.fill = 0;
            }
        }
        while data.len() >= self.buf.len() {
            let (chunk, rest) = data.split_at(self.buf.len());
            self.hasher.write(chunk);
            data = rest;
        }
        if !data.is_empty() {
            self.buf[..data.len()].copy_from_slice(data);
            self.fill = data.len();
        }
    }

    fn finish(mut self) -> u64 {
        if self.fill > 0 {
            self.hasher.write(&self.buf[..self.fill]);
        }
        self.hasher.write_u64(self.total_len);
        self.hasher.finish()
    }
}

/// One interned non-modelled namespace URI plus its pre-fed `"{" + text + "}"`
/// hash prefix so per-element rendered-key hashing touches only the local name.
struct InternedUri {
    text: Arc<str>,
    prefix_hasher: ChunkHasher,
}

/// Lookup key for raw namespace URI bytes in [`NsInterner::by_uri`]. Valid
/// UTF-8 URIs share the canonical [`Arc<str>`] stored in [`NsInterner::uris`]
/// (zero duplicate storage); distinct invalid-UTF-8 raw byte sequences are
/// stored once in `Box<[u8]>` so repeated lookups hit on raw bytes before any
/// UTF-8 scan while preserving lossy UTF-8 equivalence.
enum RawUriKey {
    Utf8(Arc<str>),
    Invalid(Box<[u8]>),
}

impl RawUriKey {
    fn as_bytes(&self) -> &[u8] {
        match self {
            RawUriKey::Utf8(s) => s.as_bytes(),
            RawUriKey::Invalid(b) => b,
        }
    }
}

impl Borrow<[u8]> for RawUriKey {
    fn borrow(&self) -> &[u8] {
        self.as_bytes()
    }
}

impl PartialEq for RawUriKey {
    fn eq(&self, other: &Self) -> bool {
        self.as_bytes() == other.as_bytes()
    }
}

impl Eq for RawUriKey {}

impl std::hash::Hash for RawUriKey {
    fn hash<H: Hasher>(&self, state: &mut H) {
        std::hash::Hash::hash(self.as_bytes(), state);
    }
}

/// Per-part namespace URI interner. Looks up raw URI bytes first so cache hits
/// avoid any UTF-8 validation pass, prepares lossy UTF-8 text only on a miss,
/// and shares each distinct canonical UTF-8 URI via one `Arc<str>` between the
/// lookup map and the indexed table so retained memory never scales with
/// `(child names * URI length)` or `(element depth * URI length)`.
#[derive(Default)]
struct NsInterner {
    hash_state: RandomState,
    by_uri: HashMap<RawUriKey, usize>,
    uris: Vec<InternedUri>,
}

impl NsInterner {
    /// Intern `uri`, looking up raw bytes before any UTF-8 pass and preparing
    /// lossy UTF-8 text only on a miss while preserving lossy equivalence for
    /// invalid byte sequences.
    fn intern(&mut self, uri: &[u8]) -> usize {
        observation_contract! {
            rules: "-";
            collections: "field.by_uri*4,field.uris*2";
            scope: "per-part namespace URI intern table mapping each distinct non-modelled URI to one stable id";
            loss: "none within one XML part; distinct raw and canonical URIs are bounded by the part's decoded input bytes";
            fallback: "looks up raw bytes first without UTF-8 scanning, stores each distinct valid UTF-8 URI once in Arc<str> (and each distinct invalid-UTF-8 raw sequence once in Box<[u8]> aliased to its canonical lossy Arc<str> id), and reuses its id across all frames and elements in the part";
            package_loss: "independent";
        }

        if let Some(&id) = self.by_uri.get(uri) {
            return id;
        }
        let lossy = String::from_utf8_lossy(uri);
        let is_invalid = matches!(lossy, Cow::Owned(_));
        let id = if is_invalid && let Some(&existing) = self.by_uri.get(lossy.as_bytes()) {
            existing
        } else {
            let id = self.uris.len();
            let shared: Arc<str> = Arc::from(lossy.as_ref());
            let mut prefix_hasher = ChunkHasher::new(&self.hash_state);
            prefix_hasher.write_bytes(b"{");
            prefix_hasher.write_bytes(shared.as_bytes());
            prefix_hasher.write_bytes(b"}");
            self.uris.push(InternedUri { text: Arc::clone(&shared), prefix_hasher });
            self.by_uri.insert(RawUriKey::Utf8(shared), id);
            id
        };
        if is_invalid {
            self.by_uri.insert(RawUriKey::Invalid(Box::from(uri)), id);
        }
        id
    }

    /// Look up the lossy UTF-8 text of one previously interned URI by id.
    fn get(&self, id: usize) -> &str {
        observation_contract! {
            rules: "-";
            collections: "field.uris*1";
            scope: "lookup of one previously interned namespace URI text slice by id";
            loss: "none for valid ids issued by this interner";
            fallback: "returns empty slice on out-of-range id instead of panicking";
            package_loss: "independent";
        }

        self.uris.get(id).map_or("", |u| u.text.as_ref())
    }

    /// Hash the legacy rendered `display_name` byte stream for `(ns, local)`
    /// without materializing rendered `{uri}local` text or rescanning interned
    /// URI bytes.
    fn hash_rendered(&self, ns: NsId, local: &str) -> u64 {
        observation_contract! {
            rules: "-";
            collections: "field.uris*1";
            scope: "hash of one element's legacy rendered display_name using precomputed interned URI prefix state";
            loss: "none for valid ids issued by this interner";
            fallback: "falls back to empty URI prefix on out-of-range id instead of panicking";
            package_loss: "independent";
        }

        let mut h = match ns {
            NsId::None => ChunkHasher::new(&self.hash_state),
            NsId::Unknown => {
                let mut h = ChunkHasher::new(&self.hash_state);
                h.write_bytes(b"{?}");
                h
            }
            NsId::Modelled(prefix) => {
                let mut h = ChunkHasher::new(&self.hash_state);
                h.write_bytes(prefix.as_bytes());
                h.write_bytes(b":");
                h
            }
            NsId::Interned(id) => self.uris.get(id).map_or_else(
                || {
                    let mut h = ChunkHasher::new(&self.hash_state);
                    h.write_bytes(b"{}");
                    h
                },
                |u| u.prefix_hasher.clone(),
            ),
        };
        h.write_bytes(local.as_bytes());
        h.finish()
    }
}

/// Rendered UTF-8 byte length of `(ns, local)` matching the legacy
/// `display_name(ns, local, ns_unknown)` string without allocating.
fn rendered_len(ns: NsId, local: &str, interner: &NsInterner) -> usize {
    match ns {
        NsId::None => local.len(),
        NsId::Unknown => 3usize.saturating_add(local.len()),
        NsId::Modelled(prefix) => prefix.len().saturating_add(1).saturating_add(local.len()),
        NsId::Interned(id) => 2usize.saturating_add(interner.get(id).len()).saturating_add(local.len()),
    }
}

/// Up to four contiguous byte slices whose concatenation equals the legacy
/// `display_name(ns, local, ns_unknown)` UTF-8 string.
fn rendered_parts<'a>(ns: NsId, local: &'a str, interner: &'a NsInterner) -> [&'a [u8]; 4] {
    match ns {
        NsId::None => [local.as_bytes(), b"", b"", b""],
        NsId::Unknown => [b"{?}", local.as_bytes(), b"", b""],
        NsId::Modelled(prefix) => [prefix.as_bytes(), b":", local.as_bytes(), b""],
        NsId::Interned(id) => [b"{", interner.get(id).as_bytes(), b"}", local.as_bytes()],
    }
}

/// Compare two slice arrays as concatenated byte streams without allocating.
fn slice_arrays_eq(a: [&[u8]; 4], b: [&[u8]; 4]) -> bool {
    let (mut ai, mut ao) = (0usize, 0usize);
    let (mut bi, mut bo) = (0usize, 0usize);
    loop {
        while ai < a.len() && ao == a[ai].len() {
            ai += 1;
            ao = 0;
        }
        while bi < b.len() && bo == b[bi].len() {
            bi += 1;
            bo = 0;
        }
        if ai == a.len() || bi == b.len() {
            return ai == a.len() && bi == b.len();
        }
        let a_rem = &a[ai][ao..];
        let b_rem = &b[bi][bo..];
        let step = a_rem.len().min(b_rem.len());
        if a_rem[..step] != b_rem[..step] {
            return false;
        }
        ao += step;
        bo += step;
    }
}

/// Whether `(ns_a, local_a)` and `(ns_b, local_b)` render to the exact same
/// legacy `display_name` string, without allocating or copying interned URIs.
/// Preserves the legacy equivalence classes for cap accounting (such as
/// `NsId::Unknown` and literal URI `"?"` both rendering `{?}local`).
fn rendered_eq(ns_a: NsId, local_a: &str, ns_b: NsId, local_b: &str, interner: &NsInterner) -> bool {
    if ns_a == ns_b {
        return local_a == local_b;
    }
    if let (NsId::Interned(a), NsId::Interned(b)) = (ns_a, ns_b)
        && interner.get(a).len() == interner.get(b).len()
    {
        return false;
    }
    if rendered_len(ns_a, local_a, interner) != rendered_len(ns_b, local_b, interner) {
        return false;
    }
    slice_arrays_eq(rendered_parts(ns_a, local_a, interner), rendered_parts(ns_b, local_b, interner))
}

/// Whether `prefixed` equals `"{prefix}:{local}"`, without allocating.
fn matches_prefixed(prefixed: &str, prefix: &str, local: &str) -> bool {
    prefixed.strip_prefix(prefix).and_then(|rest| rest.strip_prefix(':')) == Some(local)
}

/// Structured child/element identity key: `(namespace id, local name)`.
/// Never retains rendered `{uri}local` strings.
#[derive(Clone, PartialEq, Eq, Hash)]
pub(crate) struct ChildKey {
    ns: NsId,
    local: String,
}

impl ChildKey {
    fn new(ns: NsId, local: &str) -> Self {
        Self { ns, local: local.to_string() }
    }

    #[cfg(test)]
    fn matches(&self, ns: NsId, local: &str) -> bool {
        self.ns == ns && self.local == local
    }

    fn matches_prefixed(&self, prefixed: &str) -> bool {
        match self.ns {
            NsId::Modelled(prefix) => matches_prefixed(prefixed, prefix, &self.local),
            NsId::None => self.local == prefixed,
            NsId::Unknown | NsId::Interned(_) => false,
        }
    }
}

/// Ordinal suffix for one occurrence-path segment.
#[derive(Clone, Copy, PartialEq, Eq)]
enum SegmentOrdinal {
    /// Part root: rendered without `[...]`.
    Root,
    /// Exact 1-based sibling ordinal `[n]`.
    Exact(u32),
    /// Lower-bound 1-based sibling ordinal `[>=n]`.
    LowerBound(u32),
    /// Unknown, uncapped, or overflowed ordinal `[?]`.
    Unknown,
}

/// Structured occurrence-path segment for one open element. Rendered to text
/// only when a finding or coverage note actually emits an occurrence path.
struct PathSegment {
    key: ChildKey,
    ordinal: SegmentOrdinal,
}

impl PathSegment {
    fn empty() -> Self {
        Self { key: ChildKey { ns: NsId::None, local: String::new() }, ordinal: SegmentOrdinal::Root }
    }
}

/// How an element's parent context presents itself to model selection.
pub(crate) enum Parent<'a> {
    /// The element is the part's root: the canonical variant is used.
    Root,
    /// The parent frame selected this type key.
    Modelled(&'a str),
    /// The parent element is unmodelled or in fallback mode: only a
    /// single-variant element can be selected.
    Unmodelled,
}

/// Distinct unmodelled child names retained per element to bound memory.
/// Tripping this bound never sets `Incomplete`; modelled children and total
/// child counts continue to be tracked normally.
const UNKNOWN_CAP: u32 = 32;

/// Distinct sibling display names tracked per parent for occurrence-path
/// ordinals, bounding memory on adversarial inputs with huge distinct tag sets.
const PATH_ORDINAL_CAP: usize = 1024;

/// Maximum byte length of a rendered occurrence path in a grammar finding or
/// coverage note. Paths that fit keep their exact full form; longer paths are
/// truncated with [`PATH_TRUNCATION_MARKER`] so rendered paths stay bounded.
const MAX_RENDERED_PATH_LEN: usize = 4096;

/// Explicit suffix appended when a rendered occurrence path exceeds
/// [`MAX_RENDERED_PATH_LEN`].
const PATH_TRUNCATION_MARKER: &str = "/...(truncated)";

/// Return the longest UTF-8 prefix of `s` that is at most `max_bytes` bytes.
fn truncate_utf8(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

/// Tight lower bound on the rendered UTF-8 byte length of `seg`.
/// Never reads the interned URI bytes.
fn min_segment_len(seg: &PathSegment, interner: &NsInterner) -> usize {
    let name_len = rendered_len(seg.key.ns, &seg.key.local, interner);
    let ord_len = match seg.ordinal {
        SegmentOrdinal::Root => 0,
        SegmentOrdinal::Exact(_) | SegmentOrdinal::Unknown => 3,
        SegmentOrdinal::LowerBound(_) => 5,
    };
    name_len.saturating_add(ord_len)
}

/// Render one occurrence-path segment in full. Callers check [`min_segment_len`]
/// against the path budget first so oversized interned URIs are never copied.
fn render_segment_full(seg: &PathSegment, interner: &NsInterner) -> String {
    let mut out = String::new();
    match seg.key.ns {
        NsId::None => out.push_str(&seg.key.local),
        NsId::Unknown => {
            out.push_str("{?}");
            out.push_str(&seg.key.local);
        }
        NsId::Modelled(prefix) => {
            out.push_str(prefix);
            out.push(':');
            out.push_str(&seg.key.local);
        }
        NsId::Interned(id) => {
            out.push('{');
            out.push_str(interner.get(id));
            out.push('}');
            out.push_str(&seg.key.local);
        }
    }
    match seg.ordinal {
        SegmentOrdinal::Root => {}
        SegmentOrdinal::Exact(n) => out.push_str(&format!("[{n}]")),
        SegmentOrdinal::LowerBound(n) => out.push_str(&format!("[>={n}]")),
        SegmentOrdinal::Unknown => out.push_str("[?]"),
    }
    out
}

/// Append as much of `piece` as fits inside `budget` bytes from `start`,
/// setting `*done = true` if `piece` had to be truncated.
fn push_bounded_piece(out: &mut String, done: &mut bool, start: usize, budget: usize, piece: &str) {
    if *done {
        return;
    }
    let rem = budget.saturating_sub(out.len().saturating_sub(start));
    let prefix = truncate_utf8(piece, rem);
    out.push_str(prefix);
    if prefix.len() < piece.len() {
        *done = true;
    }
}

/// Append the longest UTF-8 prefix of `seg`'s rendered text that fits within
/// `budget` bytes, matching `truncate_utf8(full_rendered, budget)` without
/// materializing an oversized interned URI.
fn push_segment_prefix(out: &mut String, seg: &PathSegment, interner: &NsInterner, budget: usize) {
    let start = out.len();
    let mut done = false;
    match seg.key.ns {
        NsId::None => push_bounded_piece(out, &mut done, start, budget, &seg.key.local),
        NsId::Unknown => {
            push_bounded_piece(out, &mut done, start, budget, "{?}");
            push_bounded_piece(out, &mut done, start, budget, &seg.key.local);
        }
        NsId::Modelled(prefix) => {
            push_bounded_piece(out, &mut done, start, budget, prefix);
            push_bounded_piece(out, &mut done, start, budget, ":");
            push_bounded_piece(out, &mut done, start, budget, &seg.key.local);
        }
        NsId::Interned(id) => {
            push_bounded_piece(out, &mut done, start, budget, "{");
            push_bounded_piece(out, &mut done, start, budget, interner.get(id));
            push_bounded_piece(out, &mut done, start, budget, "}");
            push_bounded_piece(out, &mut done, start, budget, &seg.key.local);
        }
    }
    if !done {
        match seg.ordinal {
            SegmentOrdinal::Root => {}
            SegmentOrdinal::Exact(n) => push_bounded_piece(out, &mut done, start, budget, &format!("[{n}]")),
            SegmentOrdinal::LowerBound(n) => push_bounded_piece(out, &mut done, start, budget, &format!("[>={n}]")),
            SegmentOrdinal::Unknown => push_bounded_piece(out, &mut done, start, budget, "[?]"),
        }
    }
}

/// Join structured path segments with `'/'`, capping the rendered byte length
/// at `max_len` and appending [`PATH_TRUNCATION_MARKER`] whenever truncated.
/// Never copies an oversized interned URI past `max_len`.
fn render_path_segments<'a>(interner: &NsInterner, segments: impl Iterator<Item = &'a PathSegment>, max_len: usize) -> String {
    let mut out = String::new();
    let mut first = true;
    for seg in segments {
        let sep_len = usize::from(!first);
        let min_needed = out.len().saturating_add(sep_len).saturating_add(min_segment_len(seg, interner));
        if min_needed > max_len {
            let budget = max_len.saturating_sub(PATH_TRUNCATION_MARKER.len());
            if out.is_empty() {
                push_segment_prefix(&mut out, seg, interner, budget);
            } else if out.len() > budget {
                let end = truncate_utf8(&out, budget).len();
                out.truncate(end);
            }
            out.push_str(PATH_TRUNCATION_MARKER);
            return out;
        }
        let rendered = render_segment_full(seg, interner);
        let needed = out.len().saturating_add(sep_len).saturating_add(rendered.len());
        if needed > max_len {
            let budget = max_len.saturating_sub(PATH_TRUNCATION_MARKER.len());
            if out.is_empty() {
                out.push_str(truncate_utf8(&rendered, budget));
            } else if out.len() > budget {
                let end = truncate_utf8(&out, budget).len();
                out.truncate(end);
            }
            out.push_str(PATH_TRUNCATION_MARKER);
            return out;
        }
        if !first {
            out.push('/');
        }
        out.push_str(&rendered);
        first = false;
    }
    out
}

/// Render an occurrence path from open `ancestors` followed by `leaf`.
fn render_path(interner: &NsInterner, ancestors: &[WalkFrame], leaf: &PathSegment) -> String {
    render_path_segments(interner, ancestors.iter().map(|f| &f.segment).chain(std::iter::once(leaf)), MAX_RENDERED_PATH_LEN)
}

/// Grammar state for one open element.
pub(crate) struct GFrame {
    /// The element's prefixed name, as recorded in the tables.
    name: &'static str,
    /// The selected type key (the canonical variant's key in fallback mode;
    /// a fallback frame passes no key to child selection).
    type_key: &'static str,
    /// The selected Strict model; `None` in fallback mode.
    model: Option<&'static TypeModel>,
    /// Fallback mode: cardinality clauses are not judged for this element.
    fallback: bool,
    /// Observed direct-child counts by `(NsId, local)` key paired with its
    /// precomputed rendered-name hash (modelled names plus up to [`UNKNOWN_CAP`]
    /// distinct unmodelled ones).
    counts: Vec<(ChildKey, u64, u32)>,
    /// Total direct children observed, of any name.
    total: u32,
    /// Distinct unmodelled child names recorded so far.
    unknown: u32,
    /// The unmodelled-name cap tripped: later unknown names are not retained.
    capped: bool,
    /// A direct child was skipped (`mc:AlternateContent`) or had an unresolved
    /// namespace; required-child absence cannot be proven for this element.
    child_set_incomplete: bool,
    /// A modelled ordinary-series `c:tx/c:strRef` carried a child-free,
    /// non-empty `c:extLst/c:ext/c15:formulaRef/c15:sqref` extension supplying
    /// its formula; suppresses only the `c:f` required-child clause on this
    /// `c:strRef` frame.
    formula_ref_supplied: bool,
    /// Order state (`GRAMMAR-ORDER`): the maximum slot position seen so far
    /// among this element's children.
    last_position: Option<u16>,
    /// Order state: the maximum slot position seen so far among this
    /// element's children that sit in a `Sequence` compositor. Only
    /// sequence-backed positions can ground a `GRAMMAR-ORDER` finding;
    /// positions inside a `Choice` group carry no ordering constraint.
    seq_position: Option<u16>,
    /// Order state: an order finding was already emitted for this element.
    order_reported: bool,
}

impl GFrame {
    /// The selected type key, for child model selection.
    pub(crate) fn type_key(&self) -> &str {
        self.type_key
    }

    /// The element's prefixed name.
    pub(crate) fn name(&self) -> &'static str {
        self.name
    }

    /// Whether this frame is in fallback mode (no cardinality checks).
    pub(crate) fn is_fallback(&self) -> bool {
        self.fallback
    }

    /// Whether the unmodelled-name retention cap has tripped on this frame.
    #[cfg(test)]
    pub(crate) fn capped(&self) -> bool {
        self.capped
    }

    /// Whether `name` is declared as a child of this frame's selected Strict
    /// model or its Transitional override.
    pub(crate) fn is_known_child(&self, name: &str) -> bool {
        self.model.is_some_and(|m| {
            m.children.iter().any(|c| c.name == name) || transitional_type_model(m.key).is_some_and(|o| o.children.iter().any(|c| c.name == name))
        })
    }

    /// Whether `(ns, local)` is declared as a child of this frame's selected
    /// Strict model or its Transitional override, without allocating.
    fn is_known_child_key(&self, ns: NsId, local: &str) -> bool {
        match ns {
            NsId::Modelled(prefix) => self.model.is_some_and(|m| {
                m.children.iter().any(|c| matches_prefixed(c.name, prefix, local))
                    || transitional_type_model(m.key).is_some_and(|o| o.children.iter().any(|c| matches_prefixed(c.name, prefix, local)))
            }),
            NsId::None => self.is_known_child(local),
            NsId::Unknown | NsId::Interned(_) => false,
        }
    }

    /// Record one direct child, merging keys whose legacy rendered `display_name`
    /// strings coincide (so e.g. `NsId::Unknown` and literal URI `"?"` share one
    /// cap-accounting equivalence class). `rendered_hash` must be
    /// `interner.hash_rendered(ns, local)` and filters candidates before exact
    /// [`rendered_eq`] comparison. Returns `true` the first time this frame trips
    /// the unmodelled-name retention cap.
    fn observe(&mut self, ns: NsId, local: &str, rendered_hash: u64, interner: &NsInterner) -> bool {
        observation_contract! {
            rules: "-";
            collections: "field.counts*2";
            scope: "direct-child counts within one open modelled element";
            loss: "distinct unmodelled child names capped at 32 per element to bound memory";
            fallback: "modelled children and total counts stay exact; tripping the cap never sets Incomplete";
            package_loss: "independent";
        }

        self.total = self.total.saturating_add(1);
        if let Some((_, _, n)) = self.counts.iter_mut().find(|(k, h, _)| *h == rendered_hash && rendered_eq(k.ns, &k.local, ns, local, interner)) {
            *n = n.saturating_add(1);
            return false;
        }
        let known = self.is_known_child_key(ns, local);
        if !known {
            if self.unknown >= UNKNOWN_CAP {
                let was = self.capped;
                self.capped = true;
                return !was;
            }
            self.unknown += 1;
        }
        self.counts.push((ChildKey::new(ns, local), rendered_hash, 1));
        false
    }

    /// Observed count of one modelled child name (`prefix:local`).
    pub(crate) fn count(&self, name: &str) -> u32 {
        observation_contract! {
            rules: "-";
            collections: "field.counts*1";
            scope: "direct-child counts within one open modelled element";
            loss: "distinct unmodelled child names capped at 32 per element";
            fallback: "returns exact count for all modelled children and 0 for unretained unmodelled names";
            package_loss: "independent";
        }

        self.counts.iter().find(|(k, _, _)| k.matches_prefixed(name)).map_or(0, |(_, _, n)| *n)
    }
}

/// The outcome of opening an element: its grammar frame, if any, and whether
/// the frame is a fallback the caller should note once per part and name.
pub(crate) struct Opened {
    /// The element's grammar frame (`None`: unmodelled in this scope).
    pub frame: Option<GFrame>,
    /// The element fell back to union membership and at least one candidate variant
    /// carries a surviving cardinality check (a required clause or finite named limit
    /// that its Transitional override does not veto), so the caller should note it.
    pub fallback: bool,
}

/// Whether a static [`Variant`] from [`crate::model`] lists `key` among its
/// expanded parent type contexts. Isolated so the observation gate's check on
/// `PackageRegistryContext::contexts` stays fail-closed everywhere else.
fn variant_has_parent(v: &Variant, key: &str) -> bool {
    observation_contract! {
        rules: "-";
        collections: "field.contexts*1";
        scope: "static ECMA-376 Variant parent-context slice in model.rs (not PackageRegistryContext)";
        loss: "none";
        fallback: "returns whether parent type key matches this static schema variant";
        package_loss: "independent";
    }

    v.contexts.contains(&key)
}

/// Select the model for an element opening under `parent` in a part with the
/// given scope, and build its grammar frame.
pub(crate) fn child_frame(parent: &Parent<'_>, ns: Option<&[u8]>, local: &str, scope: GrammarScope) -> Opened {
    observation_contract! {
        rules: "-";
        collections: "field.first*3,type.Vec*4";
        scope: "static ECMA-376 content-model variant selection for one XML element";
        loss: "ambiguous or unmodelled parent context prevents single-variant selection";
        fallback: "enter per-element fallback mode (union membership only, no cardinality checks)";
        package_loss: "independent";
    }

    let unmodelled = Opened { frame: None, fallback: false };
    let Some(prefix) = prefix_for(ns) else { return unmodelled };
    if !scope.allows(prefix) {
        return unmodelled;
    }
    let name = format!("{prefix}:{local}");
    let Some(elem) = element_model(&name) else { return unmodelled };
    let candidates: Vec<(&'static str, &'static TypeModel)> =
        elem.variants.iter().filter_map(|v| type_model(v.type_key).map(|m| (v.type_key, m))).collect();
    if candidates.is_empty() {
        return unmodelled;
    }
    let selected = if candidates.len() == 1 {
        candidates.first().copied()
    } else {
        match parent {
            Parent::Root => candidates.iter().find(|(k, _)| *k == elem.canonical).copied().or_else(|| candidates.first().copied()),
            Parent::Modelled(key) => {
                let hits: Vec<(&'static str, &'static TypeModel)> = candidates
                    .iter()
                    .filter(|(k, _)| elem.variants.iter().any(|v| v.type_key == *k && variant_has_parent(v, key)))
                    .copied()
                    .collect();
                if hits.len() == 1 { hits.first().copied() } else { None }
            }
            Parent::Unmodelled => None,
        }
    };
    match selected {
        Some((key, model)) => Opened {
            frame: Some(GFrame {
                name: elem.name,
                type_key: key,
                model: Some(model),
                fallback: false,
                counts: Vec::new(),
                total: 0,
                unknown: 0,
                capped: false,
                child_set_incomplete: false,
                formula_ref_supplied: false,
                last_position: None,
                seq_position: None,
                order_reported: false,
            }),
            fallback: false,
        },
        // Invariant: emit the "cardinality not checked" coverage note iff at least one
        // candidate variant can actually emit a cardinality finding (`GRAMMAR-REQUIRED-CHILD`
        // or `GRAMMAR-CHILD-TOO-MANY`) after the Transitional veto. Childless elements and
        // elements whose every candidate slot is min-0/unbounded remain in union-fallback mode
        // (`GFrame.fallback == true`) without emitting a misleading note.
        None => Opened {
            fallback: candidates.iter().any(|(k, m)| has_surviving_cardinality(m, transitional_type_model(k))),
            frame: Some(GFrame {
                name: elem.name,
                type_key: elem.canonical,
                model: None,
                fallback: true,
                counts: Vec::new(),
                total: 0,
                unknown: 0,
                capped: false,
                child_set_incomplete: false,
                formula_ref_supplied: false,
                last_position: None,
                seq_position: None,
                order_reported: false,
            }),
        },
    }
}

/// One required-occurrence clause a closed element violates. Tuple variants
/// keep pattern matching inside the closed observation syntax grammar.
#[derive(PartialEq, Eq)]
enum Violation {
    /// A named child below its minimum occurrence count: `(child, observed, min)`.
    Missing(&'static str, u32, u16),
    /// A choice group whose member sum is below its required minimum: `(group, members, observed, min)`.
    MissingChoice(&'static str, Vec<&'static str>, u32, u16),
}

/// The required-occurrence violations of `model` against the counts a closed
/// element accumulated. Pure: shared by Strict evaluation and Transitional veto.
fn required_violations(model: &TypeModel, frame: &GFrame) -> Vec<Violation> {
    observation_contract! {
        rules: "-";
        collections: "type.Vec*5";
        scope: "static ECMA-376 required-child clauses over one closed element's direct children";
        loss: "none within a complete closed element; incomplete/fallback frames are filtered by the caller";
        fallback: "nullable choice branches never fire; returns exact missing clauses with observed counts for Transitional veto";
        package_loss: "independent";
    }

    let mut out = Vec::new();
    // (group, members, requirement, has-sequence-branch, sequence-branch-is-all-optional, has-optional-single-branch)
    let mut groups: Vec<(&'static str, Vec<&'static str>, u16, bool, bool, bool)> = Vec::new();
    for c in model.children {
        if let Some(g) = c.choice_group {
            let is_seq = c.compositor == Compositor::Sequence;
            match groups.iter_mut().find(|(id, _, _, _, _, _)| *id == g) {
                Some((_, members, min, has_seq, seq_optional, single_optional)) => {
                    members.push(c.name);
                    *min = (*min).max(c.min);
                    *has_seq = *has_seq || is_seq;
                    *seq_optional = *seq_optional && !(is_seq && c.min >= 1);
                    *single_optional = *single_optional || (!is_seq && c.min == 0);
                }
                None => groups.push((g, vec![c.name], c.min, is_seq, !(is_seq && c.min >= 1), !is_seq && c.min == 0)),
            }
            continue;
        }
        if c.min < 1 {
            continue;
        }
        let observed = if c.name == "<any>" { frame.total } else { frame.count(c.name) };
        if observed < u32::from(c.min) {
            out.push(Violation::Missing(c.name, observed, c.min));
        }
    }
    for (group, members, min, has_seq, seq_optional, single_optional) in groups {
        if min < 1 || single_optional || (has_seq && seq_optional) {
            continue;
        }
        let sum: u32 = members.iter().map(|m| if *m == "<any>" { frame.total } else { frame.count(m) }).sum();
        if sum < u32::from(min) {
            out.push(Violation::MissingChoice(group, members, sum, min));
        }
    }
    out
}

impl Violation {
    /// Whether two violations represent the same clause across Strict and
    /// Transitional profiles. Choice violations are keyed by `(group, min)`,
    /// not member list, so a Transitional widening (e.g. `w:CT_NumPicBullet`)
    /// still matches when both profiles fail on an empty element.
    fn same_clause(&self, other: &Violation) -> bool {
        match (self, other) {
            (Violation::Missing(a, _, x), Violation::Missing(b, _, y)) => a == b && x == y,
            (Violation::MissingChoice(a, _, _, x), Violation::MissingChoice(b, _, _, y)) => a == b && x == y,
            _ => false,
        }
    }
}

/// The required-child violations that survive the Transitional veto.
fn judge(model: &TypeModel, over: Option<&TypeModel>, frame: &GFrame) -> Vec<Violation> {
    observation_contract! {
        rules: "-";
        collections: "type.Vec*1";
        scope: "Strict required-child clauses vetoed by any Transitional override";
        loss: "none";
        fallback: "override only vetoes Strict clauses and never introduces override-only requirements";
        package_loss: "independent";
    }

    let mut violations = required_violations(model, frame);
    if violations.is_empty() {
        return violations;
    }
    if let Some(over) = over {
        let over_violations = required_violations(over, frame);
        violations.retain_mut(|v| {
            let Some(o) = over_violations.iter().find(|o| v.same_clause(o)) else {
                return false;
            };
            if let (Violation::MissingChoice(_, members, observed, _), Violation::MissingChoice(_, om, oo, _)) = (v, o)
                && (*oo > *observed || (*oo == *observed && om.len() > members.len()))
            {
                *members = om.clone();
                *observed = *oo;
            }
            true
        });
    }
    violations
}

/// Judge a closed element's required children (`GRAMMAR-REQUIRED-CHILD`).
/// Runs at element close (prefix-established for the closed element). Fallback
/// frames and frames whose direct-child set is incomplete (`mc:AlternateContent`,
/// skipped non-modelled subtree in `mc:ProcessContent` scope, unresolved-namespace
/// direct child, or unexpanded entity reference in element content) are skipped so
/// required-child absence is never inferred from partial child evidence.
///
/// For a modelled ordinary chart series `c:tx/c:strRef` (`c:CT_SerTx` /
/// `c:CT_StrRef`) carrying a child-free, non-empty
/// `c:extLst/c:ext/c15:formulaRef/c15:sqref` extension, only the `c:f`
/// required-child clause is suppressed (Word for Mac 16.118 accepts this shape
/// cleanly without `c:f`; `reubgr/word-oracles` commit
/// `126e8ee93f8fd8893d87445ab6037a505ef93165`,
/// `measurements/8015-formularef/RESULTS-mac.md`).
pub(crate) fn close(frame: &GFrame, part: &str, path: impl FnOnce() -> String, acc: &mut Acc) {
    observation_contract! {
        rules: "GRAMMAR-REQUIRED-CHILD";
        collections: "-";
        scope: "closed modelled element's direct children in a non-DTD-tainted grammar-scoped XML part";
        loss: "DTD internal subset (part-level DTD taint), fallback selection, skipped mc:AlternateContent child, skipped non-modelled subtree in mc:ProcessContent scope, unresolved-namespace direct child, or unexpanded entity reference in element content";
        fallback: "skip required-child check when the part is DTD-tainted or the element's child set is incomplete; suppress only the c:f clause on a modelled ordinary-series c:tx/c:strRef carrying a child-free, non-empty c:extLst/c:ext/c15:formulaRef/c15:sqref extension (Word for Mac 16.118, reubgr/word-oracles commit 126e8ee93f8fd8893d87445ab6037a505ef93165, measurements/8015-formularef/RESULTS-mac.md); emit Warning only and never set Incomplete";
        package_loss: "independent";
    }

    if frame.fallback || frame.child_set_incomplete {
        return;
    }
    let Some(model) = frame.model else { return };
    let mut violations = judge(model, transitional_type_model(model.key), frame);
    // Measured exception (Word for Mac 16.118, reubgr/word-oracles commit
    // 126e8ee93f8fd8893d87445ab6037a505ef93165, measurements/8015-formularef/RESULTS-mac.md):
    // suppress only the `c:f` required-child clause on a modelled `c:strRef` whose
    // ordinary-series `c:tx/c:strRef/c:extLst/c:ext/c15:formulaRef/c15:sqref` payload
    // was child-free and non-empty. All other clauses and reference types keep their warnings.
    if frame.formula_ref_supplied && frame.name == "c:strRef" {
        violations.retain(|v| !matches!(v, Violation::Missing("c:f", _, _)));
    }
    if violations.is_empty() {
        return;
    }
    let path = path();
    for v in violations {
        let message = match &v {
            Violation::Missing(child, observed, min) => {
                let need = if *min == 1 { "at least one".to_string() } else { format!("at least {min}") };
                let short = u32::from(*min).saturating_sub(*observed);
                if *child == "<any>" {
                    if *observed == 0 {
                        format!("{} at {path} in {part} has no child elements; {} requires {need}", frame.name, model.key)
                    } else {
                        let noun = if *observed == 1 { "child element" } else { "child elements" };
                        format!("{} at {path} in {part} has {observed} {noun} (short by {short}); {} requires {need}", frame.name, model.key)
                    }
                } else if *observed == 0 {
                    format!("{} at {path} in {part} has no {child} element; {} requires {need}", frame.name, model.key)
                } else {
                    let noun = if *observed == 1 { "element" } else { "elements" };
                    format!("{} at {path} in {part} has {observed} {child} {noun} (short by {short}); {} requires {need}", frame.name, model.key)
                }
            }
            Violation::MissingChoice(_, members, observed, min) => {
                let need = if *min == 1 { "at least one of them".to_string() } else { format!("at least {min} of them") };
                let short = u32::from(*min).saturating_sub(*observed);
                if *observed == 0 {
                    format!("{} at {path} in {part} has none of {}; {} requires {need}", frame.name, members.join(", "), model.key)
                } else {
                    format!(
                        "{} at {path} in {part} has {observed} of {} (short by {short}); {} requires {need}",
                        frame.name,
                        members.join(", "),
                        model.key
                    )
                }
            }
        };
        acc.add_grammar(&GRAMMAR_REQUIRED_CHILD, Some(part.to_string()), message);
    }
}

/// Whether `child` is a permitted child under `model`: it names a slot, or the
/// model carries an `<any>` wildcard slot.
fn member_of(model: &TypeModel, child: &str) -> bool {
    model.children.iter().any(|c| c.name == child || c.name == "<any>")
}

/// The first slot named `child` in `model`, if any.
fn slot_of<'m>(model: &'m TypeModel, child: &str) -> Option<&'m ChildSpec> {
    model.children.iter().find(|c| c.name == child)
}

/// The combined maximum occurrences allowed for `child` across all slots named
/// `child` in `model` (`None` if `child` has no explicit slot).
fn max_occurs_of(model: &TypeModel, child: &str) -> Option<MaxOccurs> {
    let mut found = false;
    let mut total: u16 = 0;
    for slot in model.children {
        if slot.name != child {
            continue;
        }
        found = true;
        match slot.max {
            MaxOccurs::Unbounded => return Some(MaxOccurs::Unbounded),
            MaxOccurs::Limited(m) => total = total.saturating_add(m),
        }
    }
    if found { Some(MaxOccurs::Limited(total)) } else { None }
}

/// Minimum required occurrences for `group` in `model`, matching [`required_violations`]:
/// returns `None` when the group is absent, has minimum 0, or has any nullable branch
/// (an optional single-element branch or an all-optional sequence branch).
fn choice_group_required_min(model: &TypeModel, group: &str) -> Option<u16> {
    let mut min: u16 = 0;
    let mut has_seq = false;
    let mut seq_optional = true;
    let mut single_optional = false;
    for c in model.children {
        if c.choice_group != Some(group) {
            continue;
        }
        let is_seq = c.compositor == Compositor::Sequence;
        min = min.max(c.min);
        has_seq = has_seq || is_seq;
        seq_optional = seq_optional && !(is_seq && c.min >= 1);
        single_optional = single_optional || (!is_seq && c.min == 0);
    }
    if min < 1 || single_optional || (has_seq && seq_optional) { None } else { Some(min) }
}

/// Whether a Transitional override vetoes a Strict finite limit of `strict_max` on `child`
/// at the crossing count `strict_max + 1`: true when the override makes `child` unbounded,
/// widens its combined finite limit above `strict_max`, or drops its explicit slot while
/// still permitting `child` via `<any>`.
fn max_limit_vetoed(over: Option<&TypeModel>, child: &str, strict_max: u16) -> bool {
    let n = u32::from(strict_max) + 1;
    over.is_some_and(|o| match max_occurs_of(o, child) {
        Some(MaxOccurs::Unbounded) => true,
        Some(MaxOccurs::Limited(tm)) => n <= u32::from(tm),
        // No slot of this name in the override: permitted via `<any>`, which carries no per-name cap.
        None => member_of(o, child),
    })
}

/// Whether `model` (as vetoed by its Transitional override `over`, if any) can emit a
/// cardinality finding (`GRAMMAR-REQUIRED-CHILD` or `GRAMMAR-CHILD-TOO-MANY`):
///
/// - a Strict required clause (non-choice slot with `min >= 1`, or non-nullable choice
///   group with `min >= 1`) survives [`judge`]'s Transitional veto, OR
/// - a named Strict child slot (`name != "<any>"`) has a combined finite limit via
///   [`max_occurs_of`] that [`max_limit_vetoed`] does not widen away.
///
/// Transitional overrides act only as vetoes and never introduce standalone cardinality
/// checks, so an override alone cannot make this true.
fn has_surviving_cardinality(model: &TypeModel, over: Option<&TypeModel>) -> bool {
    for c in model.children {
        if let Some(group) = c.choice_group {
            if let Some(min) = choice_group_required_min(model, group)
                && over.is_none_or(|o| choice_group_required_min(o, group) == Some(min))
            {
                return true;
            }
        } else if c.min >= 1 && over.is_none_or(|o| o.children.iter().any(|oc| oc.choice_group.is_none() && oc.name == c.name && oc.min == c.min)) {
            return true;
        }
        if c.name != "<any>"
            && let Some(MaxOccurs::Limited(max)) = max_occurs_of(model, c.name)
            && !max_limit_vetoed(over, c.name, max)
        {
            return true;
        }
    }
    false
}

/// Whether any candidate model for a fallback element permits `child`: the
/// union of every variant's slots, in both Strict and Transitional profiles.
fn union_member(frame: &GFrame, child: &str) -> bool {
    let Some(elem) = element_model(frame.name) else { return false };
    elem.variants.iter().any(|v| {
        type_model(v.type_key).is_some_and(|m| member_of(m, child)) || transitional_type_model(v.type_key).is_some_and(|m| member_of(m, child))
    })
}

/// Whether the tables hold a model for the named element at all. A child the
/// tables do not model (such as MS-OI29500 extensions like `w:uiCompat97to2003`)
/// is unmodelled content, not a membership finding.
pub(crate) fn is_modelled(name: &str) -> bool {
    element_model(name).is_some()
}

/// Judge one observed child of an open element (`GRAMMAR-CHILD-NOT-ALLOWED`,
/// `GRAMMAR-CHILD-TOO-MANY`, and sequence-backed `GRAMMAR-ORDER` inside `w:rPr`).
/// `GRAMMAR-CHILD-TOO-MANY` fires once at the crossing occurrence (`max + 1`)
/// and always reports a lower bound (`has at least {n}`) because additional
/// siblings may follow in the stream (or earlier uncertain siblings may precede
/// it), while `child_path` distinguishes exact `[n]` from lower-bound `[>=n]`.
pub(crate) fn judge_child(frame: &mut GFrame, child: &str, part: &str, child_path: impl Fn() -> String, acc: &mut Acc) {
    observation_contract! {
        rules: "GRAMMAR-CHILD-NOT-ALLOWED,GRAMMAR-CHILD-TOO-MANY";
        collections: "-";
        scope: "direct modelled child (or explicitly declared cross-namespace child slot) of an open modelled element in a grammar-scoped XML part (suppressed in ATTLIST-tainted parts)";
        loss: "DTD internal subset (taint forces lower-bound ordinals, and ATTLIST suppresses structural checks because xmlns defaults can alter element identities), fallback parents have no single model, Transitional overrides veto Strict-only offences, prior unexpanded entity, skipped mc:AlternateContent, skipped non-modelled subtree in mc:ProcessContent scope, or matching-local unresolved-namespace sibling in parent makes occurrence ordinals a lower bound";
        fallback: "fallback parents check union membership only and skip cardinality/order; GRAMMAR-CHILD-TOO-MANY always reports at least N at the crossing occurrence without claiming a final total; emits Warning only";
        package_loss: "independent";
    }

    if frame.fallback {
        if !union_member(frame, child) {
            let path = child_path();
            acc.add_grammar(
                &GRAMMAR_CHILD_NOT_ALLOWED,
                Some(part.to_string()),
                format!("{child} at {path} in {part} is not a permitted child of {}; no candidate model for {} allows it", frame.name, frame.name),
            );
        }
        return;
    }
    let Some(model) = frame.model else { return };
    let over = transitional_type_model(model.key);
    if !member_of(model, child) {
        if over.is_some_and(|o| member_of(o, child)) {
            return;
        }
        let path = child_path();
        acc.add_grammar(
            &GRAMMAR_CHILD_NOT_ALLOWED,
            Some(part.to_string()),
            format!("{child} at {path} in {part} is not a permitted child of {}; {} does not allow it", frame.name, model.key),
        );
        return;
    }
    if frame.name == "w:rPr" {
        judge_order(frame, model, child, part, &child_path, acc);
    }
    if let Some(MaxOccurs::Limited(max)) = max_occurs_of(model, child) {
        let n = frame.count(child);
        if n == u32::from(max) + 1 && !max_limit_vetoed(over, child, max) {
            let path = child_path();
            acc.add_grammar(
                &GRAMMAR_CHILD_TOO_MANY,
                Some(part.to_string()),
                format!("{} at {path} in {part} has at least {n} {child} elements; {} allows at most {max}", frame.name, model.key),
            );
        }
    }
}

/// Judge one child's position inside a `w:rPr` (`GRAMMAR-ORDER`).
///
/// Only actual sequence constraints in the XSDs ground a finding. The
/// `EG_RPrBase` members of the run-properties types all sit in one
/// unbounded `Choice` (`EG_RPrBase`, repeated zero or more times via
/// `EG_RPrContent`, in both the Strict and Transitional `wml.xsd`), so
/// their relative order is legal in either direction and is never
/// judged. The sequence-backed constraints are the `Sequence` slots of
/// the selected type: the leading track-change slots (`w:ins`, `w:del`,
/// `w:moveFrom`, `w:moveTo`) in `CT_ParaRPr`/`CT_ParaRPrOriginal`, and
/// the trailing `w:rPrChange` slot in `CT_RPr`/`CT_ParaRPr`, which the
/// schema places after the repeated choice group: a choice-group
/// member appearing after it, or a sequence slot appearing before a
/// sibling the sequence places after it, is out of order.
fn judge_order(frame: &mut GFrame, model: &TypeModel, child: &str, part: &str, child_path: impl FnOnce() -> String, acc: &mut Acc) {
    observation_contract! {
        rules: "GRAMMAR-ORDER";
        collections: "-";
        scope: "direct child sequence order inside w:rPr (the Sequence slots of the selected run-properties type: the CT_ParaRPr/CT_ParaRPrOriginal leading track-change slots and the trailing w:rPrChange slot in CT_RPr/CT_ParaRPr, each placed outside the EG_RPrBase choice group; ordering inside the choice group is not judged)";
        loss: "none";
        fallback: "fires at most once per w:rPr element at the first sequence inversion; Warning only";
        package_loss: "independent";
    }

    let Some(slot) = slot_of(model, child) else { return };
    let pos = slot.position;
    let sequence_inversion = (slot.compositor == Compositor::Sequence && frame.last_position.is_some_and(|last| pos < last))
        || frame.seq_position.is_some_and(|seq| pos < seq);
    if sequence_inversion && !frame.order_reported {
        frame.order_reported = true;
        let earlier_pos = if slot.compositor == Compositor::Sequence { frame.last_position } else { frame.seq_position };
        let earlier = earlier_pos.and_then(|p| model.children.iter().find(|c| c.position == p)).map_or("?", |c| c.name);
        let path = child_path();
        acc.add_grammar(
            &GRAMMAR_ORDER,
            Some(part.to_string()),
            format!(
                "{child} at {path} in {part} is out of order in {}: it appears after {earlier}, but the sequence in {} places {earlier} after {child}",
                frame.name, model.key
            ),
        );
    }
    if frame.last_position.is_none_or(|l| pos > l) {
        frame.last_position = Some(pos);
    }
    if slot.compositor == Compositor::Sequence && frame.seq_position.is_none_or(|s| pos > s) {
        frame.seq_position = Some(pos);
    }
}

/// Outcome of reading one XML attribute for grammar evaluation, keeping
/// uncertain attribute identity separate from uncertain value delivery.
#[derive(PartialEq, Eq)]
pub(crate) enum GrammarAttrValue {
    /// No target attribute (and no unresolved-prefix attribute with the same
    /// local name) is present on this element.
    Missing,
    /// The target namespaced attribute is present and its XML-delivered value
    /// was resolved.
    Present(String),
    /// The target namespaced attribute is present, but its XML-delivered value
    /// could not be resolved (nested/markup entity, unresolvable DOCTYPE subset,
    /// or grammar output bound).
    ValueUnreadable,
    /// No bound target attribute is present, but an attribute with the same
    /// local name has an unresolved namespace prefix, so whether it identifies
    /// the target attribute cannot be established.
    IdentityUnresolved,
}

/// Why `GRAMMAR-NUMFMT-VALUE` could not evaluate a `w:numFmt` element.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum NumFmtSkip {
    /// `w:numFmt/@w:val` is present, but its delivered value could not be read.
    ValueUnreadable,
    /// `w:numFmt` carries a `val` attribute whose namespace prefix is unresolved,
    /// so whether it is `w:val` could not be established.
    IdentityUnresolved,
}

/// Judge one `w:numFmt` format value (`GRAMMAR-NUMFMT-VALUE`). Returns
/// `Some(NumFmtSkip)` when checking was skipped due to an undeliverable value
/// or an unresolved attribute namespace identity.
pub(crate) fn judge_num_fmt(val: &GrammarAttrValue, part: &str, path: impl FnOnce() -> String, acc: &mut Acc) -> Option<NumFmtSkip> {
    observation_contract! {
        rules: "GRAMMAR-NUMFMT-VALUE";
        collections: "-";
        scope: "w:numFmt/@w:val in Wml-scope parts (excluding ATTLIST-tainted parts) against the 63-value ST_NumberFormat table";
        loss: "ATTLIST-tainted DOCTYPE subset suppresses grammar attribute claims for the part; missing w:val attribute carries no value; bound w:val exceeding 8192 delivered bytes or with undeliverable value (ValueUnreadable) cannot be read; unresolved-prefix val attribute (IdentityUnresolved) has uncertain namespace identity";
        fallback: "exact case-sensitive membership check on delivered values up to 8192 bytes; missing attribute stays silent; ValueUnreadable and IdentityUnresolved skip NUMFMT and return distinct skip reasons for truthful grammar coverage disclosure without Incomplete";
        package_loss: "independent";
    }

    match val {
        GrammarAttrValue::Missing => None,
        GrammarAttrValue::Present(v) => {
            if !NUM_FMT_VALUES.contains(&v.as_str()) {
                let path = path();
                acc.add_grammar(
                    &GRAMMAR_NUMFMT_VALUE,
                    Some(part.to_string()),
                    format!("numFmt format \"{v}\" at {path} in {part} is not an ST_NumberFormat value"),
                );
            }
            None
        }
        GrammarAttrValue::ValueUnreadable => Some(NumFmtSkip::ValueUnreadable),
        GrammarAttrValue::IdentityUnresolved => Some(NumFmtSkip::IdentityUnresolved),
    }
}

/// Inputs describing one XML start or empty element for [`GrammarWalk`].
pub(crate) struct ElementEvent<'a> {
    pub ns: Option<&'a [u8]>,
    pub local: &'a str,
    pub is_alt: bool,
    pub unresolved: bool,
    pub ns_unknown: bool,
    pub suppressed: bool,
    pub numfmt_val: &'a GrammarAttrValue,
    pub mc_process_active: bool,
}

/// Per-candidate content state for an open `c15:sqref` directly under
/// [`FormulaRefStep::FormulaRef`]. Tracks direct non-whitespace text and direct
/// child elements (`Event::Start` and `Event::Empty`); commits
/// `formula_ref_supplied` on the enclosing `c:strRef` only when closing with
/// direct text and zero child elements.
#[derive(Clone, Copy, PartialEq, Eq)]
struct SqrefCandidate {
    has_direct_text: bool,
    child_elements: u32,
}

impl SqrefCandidate {
    const fn empty() -> Self {
        Self { has_direct_text: false, child_elements: 0 }
    }

    fn record_direct_text(&mut self) {
        self.has_direct_text = true;
    }

    fn record_child_element(&mut self) {
        self.child_elements = self.child_elements.saturating_add(1);
    }

    const fn is_valid_formula(&self) -> bool {
        self.has_direct_text && self.child_elements == 0
    }
}

/// Position along the measured chart `c15:formulaRef` extension path
/// (`c:tx[c:CT_SerTx] / c:strRef / c:extLst / c:ext / c15:formulaRef / c15:sqref`).
#[derive(Clone, Copy, PartialEq, Eq)]
enum FormulaRefStep {
    /// Outside the measured `c15:formulaRef` extension path.
    None,
    /// Open `c15:formulaRef` directly under an ordinary series
    /// `c:tx / c:strRef / c:extLst / c:ext`.
    FormulaRef,
    /// Open `c15:sqref` candidate directly under [`FormulaRefStep::FormulaRef`].
    Sqref(SqrefCandidate),
}

/// One hash bucket in `WalkFrame::child_counts`: stores the common single
/// entry inline without an extra heap allocation, spilling to `Vec` only on
/// a 64-bit hash collision.
enum CountBucket {
    One(ChildKey, Option<u32>),
    Many(Vec<(ChildKey, Option<u32>)>),
}

impl CountBucket {
    fn find_mut(&mut self, ns: NsId, local: &str, interner: &NsInterner) -> Option<&mut Option<u32>> {
        match self {
            CountBucket::One(k, count) => rendered_eq(k.ns, &k.local, ns, local, interner).then_some(count),
            CountBucket::Many(entries) => entries.iter_mut().find(|(k, _)| rendered_eq(k.ns, &k.local, ns, local, interner)).map(|(_, count)| count),
        }
    }

    fn push(&mut self, key: ChildKey, count: Option<u32>) {
        match self {
            CountBucket::One(existing_key, existing_count) => {
                let prev_key = std::mem::replace(existing_key, ChildKey { ns: NsId::None, local: String::new() });
                let prev_count = *existing_count;
                *self = CountBucket::Many(vec![(prev_key, prev_count), (key, count)]);
            }
            CountBucket::Many(entries) => entries.push((key, count)),
        }
    }

    #[cfg(test)]
    fn get(&self, ns: NsId, local: &str, interner: &NsInterner) -> Option<Option<u32>> {
        match self {
            CountBucket::One(k, count) => rendered_eq(k.ns, &k.local, ns, local, interner).then_some(*count),
            CountBucket::Many(entries) => entries.iter().find(|(k, _)| rendered_eq(k.ns, &k.local, ns, local, interner)).map(|(_, count)| *count),
        }
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        match self {
            CountBucket::One(_, _) => 1,
            CountBucket::Many(entries) => entries.len(),
        }
    }

    #[cfg(test)]
    fn all_locals_shorter_than(&self, limit: usize) -> bool {
        match self {
            CountBucket::One(k, _) => k.local.len() < limit,
            CountBucket::Many(entries) => entries.iter().all(|(k, _)| k.local.len() < limit),
        }
    }
}

/// One open XML element tracked by [`GrammarWalk`].
struct WalkFrame {
    /// This element's own structured segment in the occurrence path; rendered
    /// lazily from the open frame stack only when a finding or coverage note
    /// is emitted.
    segment: PathSegment,
    /// Sibling occurrence counts keyed by the hash of the legacy rendered
    /// `display_name` string, with bucket entries verified by exact
    /// [`rendered_eq`] against `GrammarWalk::ns_interner`.
    child_counts: HashMap<u64, CountBucket>,
    unmodelled_path_names: usize,
    all_ordinals_lower_bound: bool,
    uncertain_locals: HashSet<String>,
    grammar: Option<GFrame>,
    suppressed: bool,
    /// Whether an `mc:ProcessContent` attribute with at least one token (or
    /// an unreadable/unresolved value) is active in this element's scope.
    mce_process_active: bool,
    /// Position along the measured chart `c15:formulaRef` extension path.
    formula_ref_step: FormulaRefStep,
}

/// Whether `frame` is an unsuppressed, non-fallback modelled frame with the
/// given element `name` and selected schema `type_key`.
fn is_modelled_walk_frame(frame: &WalkFrame, name: &str, type_key: &str) -> bool {
    !frame.suppressed && frame.grammar.as_ref().is_some_and(|g| !g.is_fallback() && g.name == name && g.type_key == type_key)
}

impl WalkFrame {
    /// Record a direct child element (`Event::Start` or `Event::Empty`) on
    /// this frame; when this frame is an open `c15:sqref` candidate, any child
    /// element permanently invalidates the candidate against mixed content.
    fn record_formula_ref_child(&mut self) {
        if let FormulaRefStep::Sqref(candidate) = &mut self.formula_ref_step {
            candidate.record_child_element();
        }
    }

    /// Whether sibling ordinals and direct-child counts for elements with local
    /// name `local` under this parent are only lower bounds (due to a prior
    /// unexpanded entity, skipped `mc:AlternateContent`, or unresolved-namespace
    /// direct child with the same local name).
    fn is_child_count_lower_bound(&self, local: &str) -> bool {
        observation_contract! {
            rules: "-";
            collections: "field.uncertain_locals*1";
            scope: "direct-child lower-bound uncertainty state on one open WalkFrame";
            loss: "distinct unresolved-namespace local names capped at 1024 per parent frame, promoting to all_ordinals_lower_bound";
            fallback: "conservatively returns true for all local names once promoted; never claims exactness after loss";
            package_loss: "independent";
        }

        self.all_ordinals_lower_bound || self.uncertain_locals.contains(local)
    }

    /// Record that a direct child with an unresolved namespace had local name
    /// `local`, making subsequent counts and ordinals for `local` lower bounds
    /// (promoting to `all_ordinals_lower_bound` past [`PATH_ORDINAL_CAP`]).
    fn mark_local_uncertain(&mut self, local: &str) {
        observation_contract! {
            rules: "-";
            collections: "field.uncertain_locals*4";
            scope: "direct-child unresolved-namespace local-name set on one open WalkFrame";
            loss: "distinct unresolved-namespace local names capped at 1024 per parent frame";
            fallback: "past 1024 distinct unresolved local names, clears the set and promotes to all_ordinals_lower_bound so no uncertainty is dropped";
            package_loss: "independent";
        }

        if self.all_ordinals_lower_bound || self.uncertain_locals.contains(local) {
            return;
        }
        if self.uncertain_locals.len() < PATH_ORDINAL_CAP {
            self.uncertain_locals.insert(local.to_string());
        } else {
            self.all_ordinals_lower_bound = true;
            self.uncertain_locals.clear();
        }
    }
}

/// The outcome of entering one element: its structured path segment, its
/// grammar frame, whether its subtree is suppressed in [`GrammarWalk`], and
/// whether `mc:ProcessContent` scope is active for its children.
struct Entered {
    segment: PathSegment,
    grammar: Option<GFrame>,
    suppressed: bool,
    mce_process_active: bool,
    formula_ref_step: FormulaRefStep,
}

/// Per-part streaming grammar walk, inactive (zero work) when the part has no
/// active [`GrammarScope`].
pub(crate) struct GrammarWalk {
    scope: GrammarScope,
    dtd_taint: DtdTaint,
    dtd_taint_noted: bool,
    ns_interner: NsInterner,
    frames: Vec<WalkFrame>,
    fallback_noted: HashSet<String>,
    cap_noted: bool,
    unreadable_attr_noted: bool,
    unresolved_attr_noted: bool,
    mce_noted: bool,
}

impl GrammarWalk {
    /// Start a grammar walk for one part under `scope`.
    pub(crate) fn new(scope: GrammarScope) -> Self {
        observation_contract! {
            rules: "-";
            collections: "type.HashSet*1,type.Vec*1";
            scope: "per-part streaming grammar element stack, DTD-taint state, and deduplication sets";
            loss: "inactive or conflicting part scope disables grammar checks for this part";
            fallback: "zero-cost no-op when scope is inactive; never sets Incomplete";
            package_loss: "independent";
        }

        Self {
            scope,
            dtd_taint: DtdTaint::None,
            dtd_taint_noted: false,
            ns_interner: NsInterner::default(),
            frames: Vec::new(),
            fallback_noted: HashSet::new(),
            cap_noted: false,
            unreadable_attr_noted: false,
            unresolved_attr_noted: false,
            mce_noted: false,
        }
    }

    /// Resolve one element's namespace into a compact [`NsId`], interning each
    /// distinct non-modelled URI once per part walk.
    fn resolve_ns(&mut self, ns: Option<&[u8]>, ns_unknown: bool, prefix: Option<&'static str>) -> NsId {
        if ns_unknown {
            return NsId::Unknown;
        }
        match prefix {
            Some(p) => NsId::Modelled(p),
            None => match ns {
                Some(uri) => NsId::Interned(self.ns_interner.intern(uri)),
                None => NsId::None,
            },
        }
    }

    /// Record DTD-taint state observed from the part's own `Event::DocType`
    /// prolog event and disclose the taint once per grammar-scoped part on the
    /// grammar note channel.
    pub(crate) fn note_doctype(&mut self, taint: DtdTaint, part: &str, acc: &mut Acc) {
        if !self.scope.is_active() || taint == DtdTaint::None {
            return;
        }
        self.dtd_taint = match (self.dtd_taint, taint) {
            (DtdTaint::InternalSubsetWithAttlist, _) | (_, DtdTaint::InternalSubsetWithAttlist) => DtdTaint::InternalSubsetWithAttlist,
            (DtdTaint::InternalSubset, _) | (_, DtdTaint::InternalSubset) => DtdTaint::InternalSubset,
            (DtdTaint::None, DtdTaint::None) => DtdTaint::None,
        };
        if !self.dtd_taint_noted {
            self.dtd_taint_noted = true;
            let msg = match self.dtd_taint {
                DtdTaint::InternalSubset => format!("DTD present in {part}; grammar checks are incomplete here"),
                DtdTaint::InternalSubsetWithAttlist => {
                    format!("DTD present in {part} (with ATTLIST); grammar checks are incomplete here")
                }
                DtdTaint::None => return,
            };
            acc.note_grammar(msg);
        }
    }

    /// Whether the part carries a DOCTYPE internal subset (tainted for grammar).
    fn is_dtd_tainted(&self) -> bool {
        self.dtd_taint != DtdTaint::None
    }

    /// Whether the part's DOCTYPE internal subset contains `<!ATTLIST` (or
    /// unparseable / parameter-entity constructs where `ATTLIST` cannot be
    /// ruled out), suppressing all grammar attribute and structural claims.
    pub(crate) fn is_attlist_tainted(&self) -> bool {
        self.dtd_taint == DtdTaint::InternalSubsetWithAttlist
    }

    /// Mark the currently open element's direct-child stream as incomplete (for
    /// example, after an unexpanded entity reference in element content):
    /// suppresses required-child absence on a modelled parent and marks all
    /// subsequent sibling ordinals and child counts under this element as lower
    /// bounds.
    pub(crate) fn mark_child_set_incomplete(&mut self) {
        observation_contract! {
            rules: "-";
            collections: "field.frames*1";
            scope: "currently open element in a grammar-scoped XML part (modelled or unmodelled)";
            loss: "unexpanded entity reference in element content, driven directly by grammar's own event stream";
            fallback: "suppresses GRAMMAR-REQUIRED-CHILD on the affected open modelled element and marks subsequent sibling ordinals and child counts under this element as lower bounds; unaffected elements stay exact unless the part is DTD-tainted; never sets Incomplete";
            package_loss: "independent";
        }

        if !self.scope.is_active() || self.is_attlist_tainted() {
            return;
        }
        if let Some(frame) = self.frames.last_mut()
            && !frame.suppressed
        {
            frame.all_ordinals_lower_bound = true;
            if let Some(pg) = &mut frame.grammar {
                pg.child_set_incomplete = true;
            }
        }
    }

    /// Compute this element's own structured occurrence-path segment under the
    /// current top frame (rendered lazily only when emitting a finding or note,
    /// bounded by [`MAX_RENDERED_PATH_LEN`]). Elements whose namespace is
    /// unknown/unresolved render `{?}local[?]` (or `{?}local` at root).
    /// Known-namespace elements retain exact 1-based `[n]` ordinals while the
    /// part is not DTD-tainted and no child-stream loss occurred in the parent;
    /// in a DTD-tainted part or after parent loss they render lower-bound
    /// `[>=n]`; unmodelled names past [`PATH_ORDINAL_CAP`] or overflowing `u32`
    /// render `[?]`.
    fn next_segment(&mut self, ns: NsId, local: &str, ns_unknown: bool) -> (PathSegment, u64) {
        observation_contract! {
            rules: "-";
            collections: "field.child_counts*3,field.frames*1";
            scope: "1-based sibling occurrence-path segment for one element in a grammar walk";
            loss: "DTD internal subset (part-level DTD taint); distinct unmodelled sibling names capped at 1024 per parent frame; u32 ordinal overflow; unknown/unresolved element namespace; prior unexpanded entity, skipped mc:AlternateContent, skipped non-modelled subtree in mc:ProcessContent scope, or matching-local unresolved-namespace sibling in parent frame";
            fallback: "modelled sibling names are never capped and retain exact [n] ordinals when not DTD-tainted and no parent child-stream loss occurred; when DTD-tainted or after parent loss, known-namespace siblings render lower-bound [>=n]; elements with unknown/unresolved namespaces render {?}local[?] (or {?}local at root) instead of bare no-namespace names; unmodelled names past the cap or overflowing u32 render [?]; full paths render lazily and cap at 4096 bytes with explicit truncation marker";
            package_loss: "independent";
        }

        let key = ChildKey::new(ns, local);
        let dtd_tainted = self.is_dtd_tainted();
        let hash = self.ns_interner.hash_rendered(ns, local);
        let interner = &self.ns_interner;
        let ordinal = match self.frames.last_mut() {
            None => SegmentOrdinal::Root,
            Some(parent) => {
                if ns_unknown {
                    SegmentOrdinal::Unknown
                } else {
                    let count = if let Some(slot) = parent.child_counts.get_mut(&hash).and_then(|b| b.find_mut(ns, local, interner)) {
                        *slot = slot.and_then(|c| c.checked_add(1));
                        *slot
                    } else {
                        let modelled = match ns {
                            NsId::Modelled(prefix) => {
                                let prefixed = format!("{prefix}:{local}");
                                is_modelled(&prefixed) || parent.grammar.as_ref().is_some_and(|g| g.is_known_child(&prefixed))
                            }
                            NsId::None => parent.grammar.as_ref().is_some_and(|g| g.is_known_child(local)),
                            NsId::Unknown | NsId::Interned(_) => false,
                        };
                        let insert = if modelled {
                            true
                        } else if parent.unmodelled_path_names < PATH_ORDINAL_CAP {
                            parent.unmodelled_path_names += 1;
                            true
                        } else {
                            false
                        };
                        if insert {
                            match parent.child_counts.get_mut(&hash) {
                                Some(bucket) => bucket.push(key.clone(), Some(1)),
                                None => {
                                    parent.child_counts.insert(hash, CountBucket::One(key.clone(), Some(1)));
                                }
                            }
                            Some(1)
                        } else {
                            None
                        }
                    };
                    let lower_bound = dtd_tainted || parent.is_child_count_lower_bound(local);
                    match (count, lower_bound) {
                        (Some(n), false) => SegmentOrdinal::Exact(n),
                        (Some(n), true) => SegmentOrdinal::LowerBound(n),
                        (None, _) => SegmentOrdinal::Unknown,
                    }
                }
            }
        };
        (PathSegment { key, ordinal }, hash)
    }

    /// Classify an active, unsuppressed element event along the measured chart
    /// `c15:formulaRef` extension path (`c:tx[c:CT_SerTx] / c:strRef / c:extLst /
    /// c:ext / c15:formulaRef / c15:sqref`), returning [`FormulaRefStep::None`]
    /// for short stacks, foreign wrappers, non-series contexts, and non-`c:strRef`
    /// references (`c:numRef`, `c:multiLvlStrRef`).
    ///
    /// Measurement citation: Word for Mac 16.118 (`reubgr/word-oracles` commit
    /// `126e8ee93f8fd8893d87445ab6037a505ef93165`,
    /// `measurements/8015-formularef/RESULTS-mac.md`).
    fn formula_ref_step(&self, ev: &ElementEvent<'_>) -> FormulaRefStep {
        observation_contract! {
            rules: "-";
            collections: "field.frames*2";
            scope: "exact ancestor-path match on the open grammar stack for the measured chart c:tx/c:strRef c15:formulaRef extension";
            loss: "none; short stacks, suppressed or unmodelled/fallback frames, foreign wrappers, non-series contexts, and non-strRef references return FormulaRefStep::None";
            fallback: "leaves non-matching paths untouched so missing-c:f warnings stay intact";
            package_loss: "independent";
        }

        if self.scope != GrammarScope::Chart || ev.unresolved || ev.ns_unknown || ev.ns != Some(NS_C15.as_bytes()) {
            return FormulaRefStep::None;
        }
        if ev.local == "formulaRef" {
            let [.., tx_f, str_ref_f, ext_lst_f, ext_f] = self.frames.as_slice() else {
                return FormulaRefStep::None;
            };
            if is_modelled_walk_frame(tx_f, "c:tx", "c:CT_SerTx")
                && is_modelled_walk_frame(str_ref_f, "c:strRef", "c:CT_StrRef")
                && is_modelled_walk_frame(ext_lst_f, "c:extLst", "c:CT_ExtensionList")
                && is_modelled_walk_frame(ext_f, "c:ext", "c:CT_Extension")
            {
                return FormulaRefStep::FormulaRef;
            }
            return FormulaRefStep::None;
        }
        if ev.local == "sqref" && self.frames.last().is_some_and(|f| !f.suppressed && f.formula_ref_step == FormulaRefStep::FormulaRef) {
            return FormulaRefStep::Sqref(SqrefCandidate::empty());
        }
        FormulaRefStep::None
    }

    /// Record non-whitespace character data delivered directly to the currently
    /// open element. When that element is an unsuppressed `c15:sqref` candidate
    /// on the measured ordinary-series
    /// `c:tx/c:strRef/c:extLst/c:ext/c15:formulaRef/c15:sqref` path, records
    /// direct non-whitespace text on that candidate; `formula_ref_supplied` is
    /// committed only when a child-free, non-empty candidate closes (Word for
    /// Mac 16.118, `reubgr/word-oracles` commit
    /// `126e8ee93f8fd8893d87445ab6037a505ef93165`,
    /// `measurements/8015-formularef/RESULTS-mac.md`).
    pub(crate) fn observe_non_empty_text(&mut self) {
        observation_contract! {
            rules: "-";
            collections: "field.frames*1";
            scope: "non-whitespace character data delivered directly to an open c15:sqref candidate on the measured chart ordinary-series c:tx/c:strRef extension path";
            loss: "inactive/non-Chart scope, ATTLIST-tainted DOCTYPE, suppressed subtrees, or elements outside the measured c15:sqref step are no-ops";
            fallback: "records direct text on the open c15:sqref candidate only; commitment is deferred to candidate close so any child element invalidates the candidate";
            package_loss: "independent";
        }

        if self.scope != GrammarScope::Chart || self.is_attlist_tainted() {
            return;
        }
        if let Some(frame) = self.frames.last_mut()
            && !frame.suppressed
            && let FormulaRefStep::Sqref(candidate) = &mut frame.formula_ref_step
        {
            candidate.record_direct_text();
        }
    }

    /// Commit `formula_ref_supplied` on the enclosing modelled ordinary-series
    /// `c:tx/c:strRef` frame after a child-free, non-empty `c15:sqref`
    /// candidate closes (Word for Mac 16.118, `reubgr/word-oracles` commit
    /// `126e8ee93f8fd8893d87445ab6037a505ef93165`,
    /// `measurements/8015-formularef/RESULTS-mac.md`).
    fn commit_formula_ref_supplied(&mut self) {
        observation_contract! {
            rules: "-";
            collections: "field.frames*1";
            scope: "enclosing modelled c:strRef frame on the open grammar stack when a child-free, non-empty c15:sqref candidate closes";
            loss: "none; short stacks or non-matching ancestor frames are no-ops";
            fallback: "bounds-checked slice match leaves short stacks and non-strRef frames untouched; sets only formula_ref_supplied on the modelled c:strRef frame";
            package_loss: "independent";
        }

        // Remaining stack after popping c15:sqref:
        // [.., c:tx[c:CT_SerTx], c:strRef[c:CT_StrRef], c:extLst, c:ext, c15:formulaRef].
        if let [.., tx_f, str_ref_f, ext_lst_f, ext_f, formula_ref_f] = self.frames.as_mut_slice()
            && is_modelled_walk_frame(tx_f, "c:tx", "c:CT_SerTx")
            && is_modelled_walk_frame(ext_lst_f, "c:extLst", "c:CT_ExtensionList")
            && is_modelled_walk_frame(ext_f, "c:ext", "c:CT_Extension")
            && !formula_ref_f.suppressed
            && formula_ref_f.formula_ref_step == FormulaRefStep::FormulaRef
            && !str_ref_f.suppressed
            && let Some(g) = str_ref_f.grammar.as_mut()
            && !g.is_fallback()
            && g.name == "c:strRef"
            && g.type_key == "c:CT_StrRef"
        {
            g.formula_ref_supplied = true;
        }
    }

    /// Observe an opening or empty element and return its rendered segment,
    /// selected grammar frame (if not suppressed), suppression flag, and
    /// whether `mc:ProcessContent` scope is active for its children.
    fn enter_element(&mut self, ev: &ElementEvent<'_>, part: &str, acc: &mut Acc) -> Entered {
        observation_contract! {
            rules: "-";
            collections: "field.fallback_noted*1,field.frames*7";
            scope: "streaming grammar evaluation for one XML start/empty event";
            loss: "DTD internal subset (taint forces lower-bound ordinals and ATTLIST suppresses all grammar checks), suppressed mc:AlternateContent subtrees, non-modelled elements in mc:ProcessContent scope, unresolved namespaces, undeliverable w:val values, unresolved-prefix val attributes, or >32 unmodelled child names";
            fallback: "records distinct isolated informational grammar notes for DTD taint, undeliverable values, unresolved attribute identity, and non-modelled elements in mc:ProcessContent scope, propagates parent lower-bound uncertainty for DTD taint, mc:AlternateContent, non-modelled elements in mc:ProcessContent scope, and unresolved-namespace children, skips non-modelled subtrees in mc:ProcessContent scope, enforces finite limits for explicitly declared cross-namespace child slots while leaving child subtrees out of scope, never calls set_incomplete(), emits Warning only";
            package_loss: "independent";
        }

        // Count every child element (Event::Start and Event::Empty) entering
        // under an open c15:sqref candidate before any suppression/MCE early
        // return so mixed content permanently invalidates the candidate, while
        // merging mc:ProcessContent scope monotonically down the frame stack
        // (covering mc:ProcessContent self-declared on the element itself).
        let (parent_suppressed, parent_active) = self.frames.last_mut().map_or((false, false), |f| {
            f.record_formula_ref_child();
            (f.suppressed, f.mce_process_active)
        });
        let mce_process_active = parent_active || ev.mc_process_active;
        if ev.suppressed || parent_suppressed || self.is_attlist_tainted() {
            return Entered {
                segment: PathSegment::empty(),
                grammar: None,
                suppressed: true,
                mce_process_active,
                formula_ref_step: FormulaRefStep::None,
            };
        }
        let prefix = prefix_for(ev.ns);
        if mce_process_active && prefix.is_none() {
            if let Some(parent) = self.frames.last_mut() {
                parent.all_ordinals_lower_bound = true;
                if let Some(pg) = &mut parent.grammar {
                    pg.child_set_incomplete = true;
                }
            }
            if !self.mce_noted {
                self.mce_noted = true;
                acc.note_grammar(format!(
                    "{part} contains a non-modelled element in mc:ProcessContent scope; grammar checks skipped its subtree and required-child checks on its parent are incomplete"
                ));
            }
            return Entered {
                segment: PathSegment::empty(),
                grammar: None,
                suppressed: true,
                mce_process_active,
                formula_ref_step: FormulaRefStep::None,
            };
        }
        let ns = self.resolve_ns(ev.ns, ev.ns_unknown, prefix);
        let formula_ref_step = self.formula_ref_step(ev);
        let (segment, rendered_hash) = self.next_segment(ns, ev.local, ev.ns_unknown);
        if self.scope == GrammarScope::Wml && ev.ns == Some(NS_W.as_bytes()) && ev.local == "numFmt" {
            match judge_num_fmt(ev.numfmt_val, part, || render_path(&self.ns_interner, &self.frames, &segment), acc) {
                Some(NumFmtSkip::ValueUnreadable) if !self.unreadable_attr_noted => {
                    self.unreadable_attr_noted = true;
                    let path = render_path(&self.ns_interner, &self.frames, &segment);
                    acc.note_grammar(format!(
                        "{part} has a w:numFmt/@w:val attribute at {path} whose value could not be delivered; format value was not checked"
                    ));
                }
                Some(NumFmtSkip::IdentityUnresolved) if !self.unresolved_attr_noted => {
                    self.unresolved_attr_noted = true;
                    let path = render_path(&self.ns_interner, &self.frames, &segment);
                    acc.note_grammar(format!(
                        "{part} has a val attribute with an unresolved namespace prefix on w:numFmt at {path}; whether it is w:val could not be established, so format value was not checked"
                    ));
                }
                _ => {}
            }
        }
        if let Some((parent, ancestors)) = self.frames.split_last_mut() {
            if ev.is_alt {
                parent.all_ordinals_lower_bound = true;
            }
            if ev.unresolved {
                parent.mark_local_uncertain(ev.local);
            }
            let parent_segment = &parent.segment;
            if let Some(pg) = &mut parent.grammar {
                if ev.is_alt || ev.unresolved {
                    pg.child_set_incomplete = true;
                }
                if pg.observe(ns, ev.local, rendered_hash, &self.ns_interner) && !self.cap_noted {
                    self.cap_noted = true;
                    acc.note_grammar(format!(
                        "{part} has an element with more than {UNKNOWN_CAP} distinct unmodelled child names; further unmodelled names were not tracked for grammar"
                    ));
                }
                if let NsId::Modelled(prefix) = ns {
                    let display = format!("{prefix}:{}", ev.local);
                    if (self.scope.allows(prefix) && is_modelled(&display)) || pg.is_known_child(&display) {
                        judge_child(
                            pg,
                            &display,
                            part,
                            || {
                                render_path_segments(
                                    &self.ns_interner,
                                    ancestors.iter().map(|f| &f.segment).chain([parent_segment, &segment]),
                                    MAX_RENDERED_PATH_LEN,
                                )
                            },
                            acc,
                        );
                    }
                }
            }
        }
        let parent = match self.frames.last() {
            None => Parent::Root,
            Some(f) => match &f.grammar {
                Some(g) if !g.is_fallback() => Parent::Modelled(g.type_key()),
                _ => Parent::Unmodelled,
            },
        };
        let opened = child_frame(&parent, ev.ns, ev.local, self.scope);
        if opened.fallback
            && let Some(f) = &opened.frame
            && self.fallback_noted.insert(f.name().to_string())
        {
            acc.note_grammar(format!("grammar model for {} in {part} could not be selected by parent context; cardinality not checked", f.name()));
        }
        Entered { segment, grammar: opened.frame, suppressed: false, mce_process_active, formula_ref_step }
    }

    /// Process a start tag (`Event::Start`).
    pub(crate) fn open(&mut self, ev: &ElementEvent<'_>, part: &str, acc: &mut Acc) {
        observation_contract! {
            rules: "-";
            collections: "field.frames*1,type.HashMap*1,type.HashSet*1";
            scope: "push one XML start-element frame onto the per-part grammar stack";
            loss: "inactive/conflicting scope or ATTLIST-tainted DOCTYPE is a no-op";
            fallback: "suppressed subtrees keep stack balance without emitting grammar findings";
            package_loss: "independent";
        }

        if !self.scope.is_active() || self.is_attlist_tainted() {
            return;
        }
        let entered = self.enter_element(ev, part, acc);
        self.frames.push(WalkFrame {
            segment: entered.segment,
            child_counts: HashMap::new(),
            unmodelled_path_names: 0,
            all_ordinals_lower_bound: false,
            uncertain_locals: HashSet::new(),
            grammar: entered.grammar,
            suppressed: entered.suppressed,
            mce_process_active: entered.mce_process_active,
            formula_ref_step: entered.formula_ref_step,
        });
    }

    /// Process an empty tag (`Event::Empty`): opens and closes immediately.
    pub(crate) fn empty(&mut self, ev: &ElementEvent<'_>, part: &str, acc: &mut Acc) {
        observation_contract! {
            rules: "-";
            collections: "field.frames*1";
            scope: "evaluate one XML empty element without pushing a frame";
            loss: "inactive/conflicting scope or ATTLIST-tainted DOCTYPE is a no-op; DTD-tainted part skips required-child checks";
            fallback: "renders path lazily from open frames only when emitting a finding; emits Warning only";
            package_loss: "independent";
        }

        if !self.scope.is_active() || self.is_attlist_tainted() {
            return;
        }
        let entered = self.enter_element(ev, part, acc);
        if let Some(g) = entered.grammar
            && !self.is_dtd_tainted()
        {
            close(&g, part, || render_path(&self.ns_interner, &self.frames, &entered.segment), acc);
        }
    }

    /// Process an end tag (`Event::End`).
    pub(crate) fn close(&mut self, part: &str, acc: &mut Acc) {
        observation_contract! {
            rules: "-";
            collections: "field.frames*2";
            scope: "pop one XML end-element frame, commit a closing child-free non-empty c15:sqref candidate, and judge closed required children";
            loss: "inactive/conflicting scope or DTD-tainted part skips required-child checks";
            fallback: "prefix-established on closed elements in non-tainted parts; emits Warning only";
            package_loss: "independent";
        }

        if !self.scope.is_active() || self.is_attlist_tainted() {
            return;
        }
        let Some(f) = self.frames.pop() else {
            return;
        };
        if f.suppressed {
            return;
        }
        if self.scope == GrammarScope::Chart
            && let FormulaRefStep::Sqref(candidate) = f.formula_ref_step
            && candidate.is_valid_formula()
        {
            self.commit_formula_ref_supplied();
        }
        if !self.is_dtd_tainted()
            && let Some(g) = &f.grammar
        {
            close(g, part, || render_path(&self.ns_interner, &self.frames, &f.segment), acc);
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::Severity;
    use crate::model::{ChildSpec, MaxOccurs, TRANSITIONAL_TYPES, TYPES};

    /// Build the frame `child_frame` selects for `name` under a modelled
    /// parent of type `parent_key` (or at the root when `None`).
    fn select(name: &str, parent_key: Option<&str>, scope: GrammarScope) -> Opened {
        let (prefix, local) = name.split_once(':').unwrap();
        let ns = match prefix {
            "w" => Some(NS_W.as_bytes()),
            "m" => Some(NS_M.as_bytes()),
            "a" => Some(NS_A.as_bytes()),
            "c" => Some(NS_C.as_bytes()),
            "pic" => Some(NS_PIC.as_bytes()),
            _ => None,
        }
        .unwrap();
        let parent = match parent_key {
            None => Parent::Root,
            Some(k) => Parent::Modelled(k),
        };
        child_frame(&parent, Some(ns), local, scope)
    }

    #[test]
    fn flagship_sectpr_selection() {
        let in_body = select("w:sectPr", Some("w:CT_Body"), GrammarScope::Wml);
        assert_eq!(in_body.frame.as_ref().map(|f| f.type_key), Some("w:CT_SectPr"));
        let in_change = select("w:sectPr", Some("w:CT_SectPrChange"), GrammarScope::Wml);
        assert_eq!(in_change.frame.as_ref().map(|f| f.type_key), Some("w:CT_SectPrBase"));
    }

    #[test]
    fn flagship_run_and_style_selection() {
        let wr = select("w:r", Some("w:CT_P"), GrammarScope::Wml);
        assert_eq!(wr.frame.as_ref().map(|f| f.type_key), Some("w:CT_R"));
        let mr = select("m:r", Some("m:CT_OMath"), GrammarScope::Wml);
        assert_eq!(mr.frame.as_ref().map(|f| f.type_key), Some("m:CT_R"));
        let style = select("w:style", Some("w:CT_Styles"), GrammarScope::Wml);
        let f = style.frame.expect("w:style is modelled");
        assert_eq!(f.type_key, "w:CT_Style");
        assert_eq!(f.model.map(|m| m.children.len()), Some(22));
    }

    #[test]
    fn flagship_ins_selection_differs_by_parent() {
        let in_p = select("w:ins", Some("w:CT_P"), GrammarScope::Wml);
        let in_numpr = select("w:ins", Some("w:CT_NumPr"), GrammarScope::Wml);
        let a = in_p.frame.as_ref().map(|f| f.type_key);
        let b = in_numpr.frame.as_ref().map(|f| f.type_key);
        assert!(a.is_some() && b.is_some() && a != b, "w:ins variants must differ by parent: {a:?} vs {b:?}");
    }

    #[test]
    fn scope_merge_conflicts_instead_of_choosing_order() {
        assert!(GrammarScope::None.merge(GrammarScope::Wml) == GrammarScope::Wml);
        assert!(GrammarScope::Wml.merge(GrammarScope::Wml) == GrammarScope::Wml);
        assert!(GrammarScope::Wml.merge(GrammarScope::Chart) == GrammarScope::Conflicting);
        assert!(GrammarScope::Chart.merge(GrammarScope::Wml) == GrammarScope::Conflicting);
        assert!(!GrammarScope::Conflicting.is_active());
        assert!(!GrammarScope::Conflicting.allows("w"));
    }

    #[test]
    fn dual_group_names_are_never_in_two_required_groups() {
        for t in TYPES.iter().chain(TRANSITIONAL_TYPES.iter()) {
            let mut groups: Vec<(&str, u16, Vec<&str>)> = Vec::new();
            for c in t.children {
                if let Some(g) = c.choice_group {
                    match groups.iter_mut().find(|(id, _, _)| *id == g) {
                        Some((_, req, members)) => {
                            *req = (*req).max(c.min);
                            members.push(c.name);
                        }
                        None => groups.push((g, c.min, vec![c.name])),
                    }
                }
            }
            for (name, _, _) in groups.iter().flat_map(|(g, req, members)| members.iter().map(move |m| (*m, g, req))) {
                let required: Vec<&str> =
                    groups.iter().filter(|(_, req, members)| *req >= 1 && members.contains(&name)).map(|(g, _, _)| *g).collect();
                assert!(required.len() <= 1, "{} places {name} in two required choice groups: {required:?}", t.key);
            }
        }
    }

    /// Observe a synthetic or modelled `"prefix:local"` child in unit tests.
    fn observe_prefixed(frame: &mut GFrame, name: &'static str) -> bool {
        static TEST_INTERNER: std::sync::OnceLock<NsInterner> = std::sync::OnceLock::new();
        let interner = TEST_INTERNER.get_or_init(NsInterner::default);
        let (prefix, local) = name.split_once(':').unwrap();
        let ns = NsId::Modelled(prefix);
        frame.observe(ns, local, interner.hash_rendered(ns, local), interner)
    }

    #[test]
    fn plotarea_choice_group_clause() {
        let opened = select("c:plotArea", Some("c:CT_ChartSpace"), GrammarScope::Chart);
        let mut f = opened.frame.expect("plotArea is modelled");
        observe_prefixed(&mut f, "c:layout");
        let v = required_violations(f.model.unwrap(), &f);
        assert_eq!(v.len(), 1, "layout alone satisfies no chart-type member");
        observe_prefixed(&mut f, "c:barChart");
        assert!(required_violations(f.model.unwrap(), &f).is_empty());
    }

    #[test]
    fn fraction_requires_num_and_den() {
        let opened = select("m:f", Some("m:CT_OMath"), GrammarScope::Wml);
        let mut f = opened.frame.expect("m:f is modelled");
        observe_prefixed(&mut f, "m:num");
        let v = required_violations(f.model.unwrap(), &f);
        assert!(matches!(&v[..], [Violation::Missing("m:den", 0, 1)]));
    }

    fn judged(name: &str, parent_key: &str, child: &'static str) -> Vec<String> {
        let mut opened = select(name, Some(parent_key), GrammarScope::Wml);
        let frame = opened.frame.as_mut().expect("modelled frame");
        let mut acc = Acc::default();
        observe_prefixed(frame, child);
        judge_child(frame, child, "word/document.xml", || "w:document/w:body[1]/child[1]".to_string(), &mut acc);
        let acc_report = acc.finish();
        acc_report.findings.iter().map(|f| f.rule.to_string()).collect()
    }

    #[test]
    fn judge_child_vetoes_transitional_only_children() {
        assert!(judged("w:tcBorders", "w:CT_TcPr", "w:left").is_empty());
        assert!(judged("w:tcBorders", "w:CT_TcPr", "w:start").is_empty());
    }

    #[test]
    fn judge_child_flags_a_child_no_profile_allows() {
        let rules = judged("w:pPr", "w:CT_P", "w:r");
        assert_eq!(rules, ["GRAMMAR-CHILD-NOT-ALLOWED"]);
    }

    #[test]
    fn judge_child_too_many_fires_once_at_the_crossing() {
        let mut opened = select("w:tbl", Some("w:CT_Body"), GrammarScope::Wml);
        let frame = opened.frame.as_mut().expect("tbl frame");
        let mut acc = Acc::default();
        for i in 1..=3 {
            observe_prefixed(frame, "w:tblPr");
            judge_child(frame, "w:tblPr", "word/document.xml", || format!("w:document/w:body[1]/w:tbl[1]/w:tblPr[{i}]"), &mut acc);
        }
        let acc_report = acc.finish();
        let hits: Vec<_> = acc_report.findings.iter().filter(|f| f.rule == "GRAMMAR-CHILD-TOO-MANY").collect();
        assert_eq!(hits.len(), 1, "{:?}", acc_report.findings);
        assert_eq!(hits[0].severity, Severity::Warning);
        assert!(hits[0].message.contains("w:tblPr[2]") && hits[0].message.contains("has at least 2 w:tblPr elements"), "{:?}", hits[0]);
        assert!(!hits[0].message.contains("has 2 w:tblPr"), "{:?}", hits[0]);

        // Lower-bound crossing path uses [>=2] and still reports "has at least 2".
        let mut opened_lb = select("w:tbl", Some("w:CT_Body"), GrammarScope::Wml);
        let frame_lb = opened_lb.frame.as_mut().expect("tbl frame");
        let mut acc_lb = Acc::default();
        for i in 1..=2 {
            observe_prefixed(frame_lb, "w:tblPr");
            judge_child(frame_lb, "w:tblPr", "word/document.xml", || format!("w:document/w:body[1]/w:tbl[1]/w:tblPr[>={i}]"), &mut acc_lb);
        }
        let acc_lb_report = acc_lb.finish();
        let hits_lb: Vec<_> = acc_lb_report.findings.iter().filter(|f| f.rule == "GRAMMAR-CHILD-TOO-MANY").collect();
        assert_eq!(hits_lb.len(), 1, "{:?}", acc_lb_report.findings);
        assert!(hits_lb[0].message.contains("w:tblPr[>=2]") && hits_lb[0].message.contains("has at least 2 w:tblPr elements"), "{:?}", hits_lb[0]);
    }

    #[test]
    fn judge_num_fmt_domain() {
        let mut acc = Acc::default();
        for ok in ["decimal", "custom", "hebrew1", "arabicAlpha", "hindiNumbers", "thaiCounting", "bahtText"] {
            assert!(
                judge_num_fmt(
                    &GrammarAttrValue::Present(ok.to_string()),
                    "word/numbering.xml",
                    || "w:numbering/w:abstractNum[1]/w:lvl[1]/w:numFmt[1]".to_string(),
                    &mut acc,
                )
                .is_none()
            );
        }
        assert!(
            judge_num_fmt(
                &GrammarAttrValue::Missing,
                "word/numbering.xml",
                || "w:numbering/w:abstractNum[1]/w:lvl[1]/w:numFmt[1]".to_string(),
                &mut acc,
            )
            .is_none()
        );
        assert!(matches!(
            judge_num_fmt(
                &GrammarAttrValue::ValueUnreadable,
                "word/numbering.xml",
                || "w:numbering/w:abstractNum[1]/w:lvl[1]/w:numFmt[1]".to_string(),
                &mut acc,
            ),
            Some(NumFmtSkip::ValueUnreadable)
        ));
        assert!(matches!(
            judge_num_fmt(
                &GrammarAttrValue::IdentityUnresolved,
                "word/numbering.xml",
                || "w:numbering/w:abstractNum[1]/w:lvl[1]/w:numFmt[1]".to_string(),
                &mut acc,
            ),
            Some(NumFmtSkip::IdentityUnresolved)
        ));
        let acc_report = acc.finish();
        assert!(acc_report.findings.is_empty(), "{:?}", acc_report.findings);
        let mut acc = Acc::default();
        assert!(
            judge_num_fmt(
                &GrammarAttrValue::Present("Decimal".to_string()),
                "word/numbering.xml",
                || "w:numbering/w:abstractNum[1]/w:lvl[1]/w:numFmt[1]".to_string(),
                &mut acc,
            )
            .is_none()
        );
        assert!(
            judge_num_fmt(
                &GrammarAttrValue::Present("banana".to_string()),
                "word/numbering.xml",
                || "w:numbering/w:abstractNum[1]/w:lvl[2]/w:numFmt[1]".to_string(),
                &mut acc,
            )
            .is_none()
        );
        let acc_report = acc.finish();
        let hits: Vec<_> = acc_report.findings.iter().filter(|f| f.rule == "GRAMMAR-NUMFMT-VALUE").collect();
        assert_eq!(hits.len(), 2, "{:?}", acc_report.findings);
        assert!(hits.iter().all(|f| f.severity == Severity::Warning));
    }

    #[test]
    fn judge_child_order_in_rpr_fires_once() {
        // Choice-group members (EG_RPrBase is an unbounded Choice in both
        // schemas) are legal in either order: sz before rFonts, and the
        // reverse, both stay silent.
        for order in [["w:sz", "w:rFonts"], ["w:rFonts", "w:sz"]] {
            let mut opened = select("w:rPr", Some("w:CT_R"), GrammarScope::Wml);
            let frame = opened.frame.as_mut().expect("rPr frame");
            let mut acc = Acc::default();
            for child in order {
                observe_prefixed(frame, child);
                judge_child(frame, child, "word/document.xml", || "w:document/w:body[1]/w:p[1]/w:r[1]/w:rPr[1]/w:x[1]".to_string(), &mut acc);
            }
            let acc_report = acc.finish();
            assert!(acc_report.findings.is_empty(), "choice-group order must not fire: {:?}", acc_report.findings);
        }
        // The sequence-backed constraint: w:rPrChange is a Sequence slot
        // after the choice group, so a choice member after it fires once.
        let mut opened = select("w:rPr", Some("w:CT_R"), GrammarScope::Wml);
        let frame = opened.frame.as_mut().expect("rPr frame");
        let mut acc = Acc::default();
        observe_prefixed(frame, "w:b");
        judge_child(frame, "w:b", "word/document.xml", || "w:document/w:body[1]/w:p[1]/w:r[1]/w:rPr[1]/w:b[1]".to_string(), &mut acc);
        observe_prefixed(frame, "w:rPrChange");
        judge_child(frame, "w:rPrChange", "word/document.xml", || "w:document/w:body[1]/w:p[1]/w:r[1]/w:rPr[1]/w:rPrChange[1]".to_string(), &mut acc);
        observe_prefixed(frame, "w:rFonts");
        judge_child(frame, "w:rFonts", "word/document.xml", || "w:document/w:body[1]/w:p[1]/w:r[1]/w:rPr[1]/w:rFonts[1]".to_string(), &mut acc);
        observe_prefixed(frame, "w:sz");
        judge_child(frame, "w:sz", "word/document.xml", || "w:document/w:body[1]/w:p[1]/w:r[1]/w:rPr[1]/w:sz[1]".to_string(), &mut acc);
        let acc_report = acc.finish();
        let hits: Vec<_> = acc_report.findings.iter().filter(|f| f.rule == "GRAMMAR-ORDER").collect();
        assert_eq!(hits.len(), 1, "{:?}", acc_report.findings);
        assert_eq!(hits[0].severity, Severity::Warning);
        assert!(hits[0].message.contains("w:rFonts") && hits[0].message.contains("w:rPrChange"), "{:?}", hits[0]);
    }

    #[test]
    fn judge_child_fallback_uses_union_without_cardinality() {
        let opened = child_frame(&Parent::Unmodelled, Some(NS_W.as_bytes()), "sdtContent", GrammarScope::Wml);
        assert!(!opened.fallback, "w:sdtContent has only min-0/unbounded candidate slots, so no coverage note should fire");
        let mut frame = opened.frame.expect("fallback frame");
        assert!(frame.is_fallback(), "w:sdtContent under an unmodelled parent still runs in union-fallback mode");
        let mut acc = Acc::default();
        judge_child(&mut frame, "w:p", "word/document.xml", || "w:document/w:body[1]/w:sdtContent[1]/w:p[1]".to_string(), &mut acc);
        judge_child(&mut frame, "w:tc", "word/document.xml", || "w:document/w:body[1]/w:sdtContent[1]/w:tc[1]".to_string(), &mut acc);
        for _ in 0..3 {
            judge_child(&mut frame, "w:p", "word/document.xml", || "w:document/w:body[1]/w:sdtContent[1]/w:p[2]".to_string(), &mut acc);
        }
        let acc_report = acc.finish();
        assert!(acc_report.findings.is_empty(), "{:?}", acc_report.findings);
        let mut acc = Acc::default();
        judge_child(&mut frame, "w:sectPr", "word/document.xml", || "w:document/w:body[1]/w:sdtContent[1]/w:sectPr[1]".to_string(), &mut acc);
        let acc_report = acc.finish();
        assert_eq!(acc_report.findings.len(), 1, "{:?}", acc_report.findings);
        assert_eq!(acc_report.findings[0].rule, "GRAMMAR-CHILD-NOT-ALLOWED");
        assert_eq!(acc_report.findings[0].severity, Severity::Warning);
    }

    #[test]
    fn fallback_is_per_element_not_subtree() {
        let ins = child_frame(&Parent::Unmodelled, Some(NS_W.as_bytes()), "ins", GrammarScope::Wml);
        assert!(ins.fallback, "multi-variant w:ins under an unmodelled parent falls back");
        let tbl = child_frame(&Parent::Unmodelled, Some(NS_W.as_bytes()), "tbl", GrammarScope::Wml);
        assert!(!tbl.fallback, "single-variant w:tbl is selected regardless of parent");
        let f = tbl.frame.expect("tbl is modelled");
        assert_eq!(f.type_key(), "w:CT_Tbl");
        let v = required_violations(f.model.as_ref().expect("modelled"), &f);
        assert_eq!(v.len(), 2, "an unjudged parent does not shield the child");
    }

    #[test]
    fn cap_counts_extension_namespace_children_without_losing_modelled_children() {
        let opened = select("w:tbl", Some("w:CT_Body"), GrammarScope::Wml);
        let mut f = opened.frame.expect("w:tbl is modelled");
        let mut interner = NsInterner::default();
        let ext_ns = NsId::Interned(interner.intern(b"urn:example:x"));
        for i in 0..32 {
            let local = format!("e{i}");
            assert!(!f.observe(ext_ns, &local, interner.hash_rendered(ext_ns, &local), &interner), "no trip at {i}");
        }
        assert!(f.observe(ext_ns, "e32", interner.hash_rendered(ext_ns, "e32"), &interner), "the 33rd distinct name trips");
        assert!(!f.observe(ext_ns, "e33", interner.hash_rendered(ext_ns, "e33"), &interner), "the trip is reported once");
        assert!(f.capped());
        // Modelled children arriving after the unmodelled cap are still tracked accurately.
        assert!(!observe_prefixed(&mut f, "w:tblPr"));
        assert!(!observe_prefixed(&mut f, "w:tblGrid"));
        assert_eq!(f.count("w:tblPr"), 1);
        assert_eq!(f.count("w:tblGrid"), 1);
        assert!(required_violations(f.model.unwrap(), &f).is_empty());
    }

    static VETO_STRICT_CHILDREN: &[ChildSpec] = &[
        ChildSpec { name: "x:a", min: 1, max: MaxOccurs::Limited(1), compositor: Compositor::Sequence, choice_group: None, position: 0 },
        ChildSpec { name: "x:b", min: 1, max: MaxOccurs::Limited(1), compositor: Compositor::Sequence, choice_group: None, position: 1 },
    ];

    static VETO_OVER_CHILDREN: &[ChildSpec] = &[
        ChildSpec { name: "x:b", min: 1, max: MaxOccurs::Limited(1), compositor: Compositor::Sequence, choice_group: None, position: 0 },
        ChildSpec { name: "x:c", min: 1, max: MaxOccurs::Limited(1), compositor: Compositor::Sequence, choice_group: None, position: 1 },
    ];

    #[test]
    fn veto_drops_strict_only_keeps_shared_never_adds() {
        let strict = TypeModel { key: "x:CT_Veto", children: VETO_STRICT_CHILDREN };
        let over = TypeModel { key: "x:CT_Veto", children: VETO_OVER_CHILDREN };
        let opened = select("w:p", Some("w:CT_Body"), GrammarScope::Wml);
        let mut f = opened.frame.expect("w:p is modelled");
        observe_prefixed(&mut f, "x:b");
        assert!(judge(&strict, Some(&over), &f).is_empty(), "strict-only violation vetoed; override-only violation not introduced");
        let opened = select("w:p", Some("w:CT_Body"), GrammarScope::Wml);
        let f = opened.frame.expect("w:p is modelled");
        let v = judge(&strict, Some(&over), &f);
        assert!(matches!(&v[..], [Violation::Missing("x:b", 0, 1)]));
        let v = judge(&strict, None, &f);
        assert_eq!(v.len(), 2);
    }

    static VETO_STRICT_CHOICE: &[ChildSpec] =
        &[ChildSpec { name: "x:a", min: 1, max: MaxOccurs::Limited(1), compositor: Compositor::Choice, choice_group: Some("choice1"), position: 0 }];

    static VETO_OVER_CHOICE: &[ChildSpec] = &[
        ChildSpec { name: "x:a", min: 1, max: MaxOccurs::Limited(1), compositor: Compositor::Choice, choice_group: Some("choice1"), position: 0 },
        ChildSpec { name: "x:b", min: 1, max: MaxOccurs::Limited(1), compositor: Compositor::Choice, choice_group: Some("choice1"), position: 1 },
    ];

    #[test]
    fn shipped_overrides_never_change_a_choice_groups_minimum() {
        fn requirements(t: &TypeModel) -> Vec<(&'static str, u16)> {
            let mut out: Vec<(&'static str, u16)> = Vec::new();
            for c in t.children {
                if let Some(g) = c.choice_group {
                    match out.iter_mut().find(|(id, _)| *id == g) {
                        Some((_, req)) => *req = (*req).max(c.min),
                        None => out.push((g, c.min)),
                    }
                }
            }
            out
        }
        for over in TRANSITIONAL_TYPES {
            let Some(strict) = type_model(over.key) else { continue };
            let strict_reqs = requirements(strict);
            for (group, req) in requirements(over) {
                if let Some((_, strict_req)) = strict_reqs.iter().find(|(g, _)| *g == group) {
                    assert_eq!(*strict_req, req, "{} choice group {group} changes minimum across profiles", over.key);
                }
            }
        }
    }

    #[test]
    fn dlbls_choice_is_satisfied_by_a_group_branch_member() {
        let opened = select("c:dLbls", Some("c:CT_Ser"), GrammarScope::Chart);
        let mut f = opened.frame.expect("c:dLbls is modelled");
        let model = f.model.expect("modelled");
        assert!(required_violations(model, &f).is_empty(), "the all-optional group branch makes the choice nullable: empty is valid");
        observe_prefixed(&mut f, "c:showVal");
        assert!(required_violations(model, &f).is_empty(), "a group member satisfies the choice");
        let opened = select("c:dLbls", Some("c:CT_Ser"), GrammarScope::Chart);
        let mut f = opened.frame.expect("c:dLbls is modelled");
        observe_prefixed(&mut f, "c:delete");
        assert!(required_violations(f.model.expect("modelled"), &f).is_empty(), "the bare branch satisfies it too");
    }

    #[test]
    fn veto_choice_widening_keeps_the_shared_clause() {
        let strict = TypeModel { key: "x:CT_VetoChoice", children: VETO_STRICT_CHOICE };
        let over = TypeModel { key: "x:CT_VetoChoice", children: VETO_OVER_CHOICE };
        let opened = select("w:p", Some("w:CT_Body"), GrammarScope::Wml);
        let mut f = opened.frame.expect("w:p is modelled");
        observe_prefixed(&mut f, "x:b");
        assert!(judge(&strict, Some(&over), &f).is_empty());
        let opened = select("w:p", Some("w:CT_Body"), GrammarScope::Wml);
        let f = opened.frame.expect("w:p is modelled");
        let v = judge(&strict, Some(&over), &f);
        assert!(matches!(&v[..], [Violation::MissingChoice("choice1", members, 0, 1)] if members.as_slice() == ["x:a", "x:b"]));
    }

    static SHORTFALL_ANY_CHILDREN: &[ChildSpec] =
        &[ChildSpec { name: "<any>", min: 2, max: MaxOccurs::Unbounded, compositor: Compositor::Sequence, choice_group: None, position: 0 }];

    static SHORTFALL_NAMED_CHILDREN: &[ChildSpec] =
        &[ChildSpec { name: "x:item", min: 3, max: MaxOccurs::Unbounded, compositor: Compositor::Sequence, choice_group: None, position: 0 }];

    static SHORTFALL_STRICT_CHOICE: &[ChildSpec] =
        &[ChildSpec { name: "x:a", min: 3, max: MaxOccurs::Unbounded, compositor: Compositor::Choice, choice_group: Some("choice1"), position: 0 }];

    static SHORTFALL_OVER_CHOICE: &[ChildSpec] = &[
        ChildSpec { name: "x:a", min: 3, max: MaxOccurs::Unbounded, compositor: Compositor::Choice, choice_group: Some("choice1"), position: 0 },
        ChildSpec { name: "x:b", min: 3, max: MaxOccurs::Unbounded, compositor: Compositor::Choice, choice_group: Some("choice1"), position: 1 },
    ];

    #[test]
    fn shortfall_messages_report_observed_count_for_named_choice_and_any() {
        let make_frame = |name: &'static str, model: &'static TypeModel, children: &[&'static str]| {
            let mut f = GFrame {
                name,
                type_key: model.key,
                model: Some(model),
                fallback: false,
                counts: Vec::new(),
                total: 0,
                unknown: 0,
                capped: false,
                child_set_incomplete: false,
                formula_ref_supplied: false,
                last_position: None,
                seq_position: None,
                order_reported: false,
            };
            for c in children {
                observe_prefixed(&mut f, c);
            }
            f
        };

        // <any>: 0 vs 1 of 2
        static ANY_MODEL: TypeModel = TypeModel { key: "x:CT_Any", children: SHORTFALL_ANY_CHILDREN };
        let mut acc0 = Acc::default();
        close(&make_frame("x:any", &ANY_MODEL, &[]), "p.xml", || "x:any".to_string(), &mut acc0);
        let acc0_report = acc0.finish();
        assert!(acc0_report.findings[0].message.contains("has no child elements; x:CT_Any requires at least 2"), "{:?}", acc0_report.findings);
        let mut acc1 = Acc::default();
        close(&make_frame("x:any", &ANY_MODEL, &["x:one"]), "p.xml", || "x:any".to_string(), &mut acc1);
        let acc1_report = acc1.finish();
        assert!(
            acc1_report.findings[0].message.contains("has 1 child element (short by 1); x:CT_Any requires at least 2"),
            "{:?}",
            acc1_report.findings
        );

        // Named child: 0, 1, 2 of 3
        static NAMED_MODEL: TypeModel = TypeModel { key: "x:CT_Named", children: SHORTFALL_NAMED_CHILDREN };
        let mut acc_n1 = Acc::default();
        close(&make_frame("x:box", &NAMED_MODEL, &["x:item"]), "p.xml", || "x:box".to_string(), &mut acc_n1);
        let acc_n1_report = acc_n1.finish();
        assert!(
            acc_n1_report.findings[0].message.contains("has 1 x:item element (short by 2); x:CT_Named requires at least 3"),
            "{:?}",
            acc_n1_report.findings
        );
        let mut acc_n2 = Acc::default();
        close(&make_frame("x:box", &NAMED_MODEL, &["x:item", "x:item"]), "p.xml", || "x:box".to_string(), &mut acc_n2);
        let acc_n2_report = acc_n2.finish();
        assert!(
            acc_n2_report.findings[0].message.contains("has 2 x:item elements (short by 1); x:CT_Named requires at least 3"),
            "{:?}",
            acc_n2_report.findings
        );

        // Choice group with Transitional widening: observed count reflects the Transitional union.
        let strict = TypeModel { key: "x:CT_ChoiceShort", children: SHORTFALL_STRICT_CHOICE };
        let over = TypeModel { key: "x:CT_ChoiceShort", children: SHORTFALL_OVER_CHOICE };
        let mut f = select("w:p", Some("w:CT_Body"), GrammarScope::Wml).frame.unwrap();
        observe_prefixed(&mut f, "x:a");
        observe_prefixed(&mut f, "x:b");
        let v = judge(&strict, Some(&over), &f);
        assert!(matches!(&v[..], [Violation::MissingChoice("choice1", members, 2, 3)] if members.as_slice() == ["x:a", "x:b"]));
    }

    #[test]
    fn render_segments_preserves_short_paths_and_caps_long_paths_with_marker() {
        let mut interner = NsInterner::default();
        let short_segs = [
            PathSegment { key: ChildKey::new(NsId::Modelled("w"), "document"), ordinal: SegmentOrdinal::Root },
            PathSegment { key: ChildKey::new(NsId::Modelled("w"), "body"), ordinal: SegmentOrdinal::Exact(1) },
            PathSegment { key: ChildKey::new(NsId::Modelled("w"), "tbl"), ordinal: SegmentOrdinal::Exact(1) },
        ];
        let short = render_path_segments(&interner, short_segs.iter(), 64);
        assert_eq!(short, "w:document/w:body[1]/w:tbl[1]");

        let uri = format!("urn:example:{}", "a".repeat(40));
        let ns = NsId::Interned(interner.intern(uri.as_bytes()));
        let repeated: Vec<PathSegment> = (0..10).map(|_| PathSegment { key: ChildKey::new(ns, "el"), ordinal: SegmentOrdinal::Exact(1) }).collect();
        let capped = render_path_segments(&interner, repeated.iter(), 100);
        assert!(capped.len() <= 100, "capped len {}", capped.len());
        assert!(capped.ends_with(PATH_TRUNCATION_MARKER), "{capped}");

        // Single giant UTF-8 segment still truncates cleanly on a char boundary.
        let utf8_seg = PathSegment { key: ChildKey::new(NsId::None, &"é".repeat(60)), ordinal: SegmentOrdinal::Root };
        let capped_single = render_path_segments(&interner, std::iter::once(&utf8_seg), 40);
        assert!(capped_single.len() <= 40, "capped len {}", capped_single.len());
        assert!(capped_single.ends_with(PATH_TRUNCATION_MARKER), "{capped_single}");
    }

    #[test]
    fn fallback_note_predicate_matches_acceptance_sets_and_positive_control() {
        // Childless multi-variant formatting/table names stay quiet while still entering fallback mode.
        for local in ["jc", "spacing", "left", "right"] {
            let opened = child_frame(&Parent::Unmodelled, Some(NS_W.as_bytes()), local, GrammarScope::Wml);
            assert!(!opened.fallback, "w:{local} is childless and must not emit a fallback note");
            assert!(opened.frame.as_ref().is_some_and(GFrame::is_fallback), "w:{local} stays in fallback mode");
        }

        // Min-0/unbounded multi-variant names stay quiet while still entering union-fallback mode.
        for local in ["endnote", "footnote", "moveFrom", "moveTo", "sdtContent"] {
            let opened = child_frame(&Parent::Unmodelled, Some(NS_W.as_bytes()), local, GrammarScope::Wml);
            assert!(!opened.fallback, "w:{local} has no surviving cardinality clause and must not emit a fallback note");
            assert!(opened.frame.as_ref().is_some_and(GFrame::is_fallback), "w:{local} stays in fallback mode");
        }
        for scope in [GrammarScope::Theme, GrammarScope::Chart] {
            let opened = child_frame(&Parent::Unmodelled, Some(NS_A.as_bytes()), "ext", scope);
            assert!(!opened.fallback, "a:ext has no surviving cardinality clause and must not emit a fallback note");
            assert!(opened.frame.as_ref().is_some_and(GFrame::is_fallback), "a:ext stays in fallback mode");
        }

        // Positive controls: w:rPr (surviving finite named limits) and w:rPrChange (surviving required clause + limit) keep the note.
        for local in ["rPr", "rPrChange"] {
            let opened = child_frame(&Parent::Unmodelled, Some(NS_W.as_bytes()), local, GrammarScope::Wml);
            assert!(opened.fallback, "w:{local} has surviving cardinality clauses and must keep the fallback note");
            assert!(opened.frame.as_ref().is_some_and(GFrame::is_fallback), "w:{local} runs in fallback mode");
        }
    }

    #[test]
    fn has_surviving_cardinality_respects_transitional_veto_and_choice_nullability() {
        static EMPTY: TypeModel = TypeModel { key: "x:CT_Empty", children: &[] };
        static REQ_SLOT: TypeModel = TypeModel {
            key: "x:CT_Req",
            children: &[ChildSpec {
                name: "x:a",
                min: 1,
                max: MaxOccurs::Unbounded,
                compositor: Compositor::Sequence,
                choice_group: None,
                position: 0,
            }],
        };
        static OPT_SLOT: TypeModel = TypeModel {
            key: "x:CT_Req",
            children: &[ChildSpec {
                name: "x:a",
                min: 0,
                max: MaxOccurs::Unbounded,
                compositor: Compositor::Sequence,
                choice_group: None,
                position: 0,
            }],
        };
        static REQ_CHOICE: TypeModel = TypeModel {
            key: "x:CT_Choice",
            children: &[ChildSpec {
                name: "x:a",
                min: 1,
                max: MaxOccurs::Unbounded,
                compositor: Compositor::Choice,
                choice_group: Some("g1"),
                position: 0,
            }],
        };
        static NULLABLE_CHOICE: TypeModel = TypeModel {
            key: "x:CT_Choice",
            children: &[
                ChildSpec { name: "x:a", min: 1, max: MaxOccurs::Unbounded, compositor: Compositor::Choice, choice_group: Some("g1"), position: 0 },
                ChildSpec { name: "x:b", min: 0, max: MaxOccurs::Unbounded, compositor: Compositor::Choice, choice_group: Some("g1"), position: 1 },
            ],
        };
        static NULLABLE_SEQ_CHOICE: TypeModel = TypeModel {
            key: "x:CT_SeqChoice",
            children: &[
                ChildSpec { name: "x:a", min: 1, max: MaxOccurs::Unbounded, compositor: Compositor::Choice, choice_group: Some("g1"), position: 0 },
                ChildSpec { name: "x:b", min: 0, max: MaxOccurs::Unbounded, compositor: Compositor::Sequence, choice_group: Some("g1"), position: 1 },
            ],
        };
        static FINITE_ONE: TypeModel = TypeModel {
            key: "x:CT_Fin",
            children: &[ChildSpec {
                name: "x:a",
                min: 0,
                max: MaxOccurs::Limited(1),
                compositor: Compositor::Sequence,
                choice_group: None,
                position: 0,
            }],
        };
        static FINITE_TWO: TypeModel = TypeModel {
            key: "x:CT_Fin",
            children: &[ChildSpec {
                name: "x:a",
                min: 0,
                max: MaxOccurs::Limited(2),
                compositor: Compositor::Sequence,
                choice_group: None,
                position: 0,
            }],
        };
        static ANY_OPT_FINITE: TypeModel = TypeModel {
            key: "x:CT_AnyOptFin",
            children: &[ChildSpec {
                name: "<any>",
                min: 0,
                max: MaxOccurs::Limited(1),
                compositor: Compositor::Sequence,
                choice_group: None,
                position: 0,
            }],
        };
        static ANY_REQ: TypeModel = TypeModel {
            key: "x:CT_AnyReq",
            children: &[ChildSpec {
                name: "<any>",
                min: 1,
                max: MaxOccurs::Unbounded,
                compositor: Compositor::Sequence,
                choice_group: None,
                position: 0,
            }],
        };

        // Required clause: survives alone or when override shares it; vetoed when override omits or relaxes it.
        assert!(has_surviving_cardinality(&REQ_SLOT, None));
        assert!(has_surviving_cardinality(&REQ_SLOT, Some(&REQ_SLOT)));
        assert!(!has_surviving_cardinality(&REQ_SLOT, Some(&OPT_SLOT)));
        assert!(!has_surviving_cardinality(&REQ_SLOT, Some(&EMPTY)));

        // Choice groups: nullable branches never fire; override making a choice nullable vetoes it.
        assert!(has_surviving_cardinality(&REQ_CHOICE, None));
        assert!(has_surviving_cardinality(&REQ_CHOICE, Some(&REQ_CHOICE)));
        assert!(!has_surviving_cardinality(&REQ_CHOICE, Some(&NULLABLE_CHOICE)));
        assert!(!has_surviving_cardinality(&NULLABLE_CHOICE, None));
        assert!(!has_surviving_cardinality(&NULLABLE_SEQ_CHOICE, None));

        // Finite named limit: survives when override does not widen it; vetoed by Unbounded, larger finite cap, or `<any>`.
        assert!(has_surviving_cardinality(&FINITE_ONE, None));
        assert!(has_surviving_cardinality(&FINITE_ONE, Some(&FINITE_ONE)));
        assert!(has_surviving_cardinality(&FINITE_TWO, Some(&FINITE_ONE)));
        assert!(has_surviving_cardinality(&FINITE_ONE, Some(&EMPTY)));
        assert!(!has_surviving_cardinality(&FINITE_ONE, Some(&OPT_SLOT)));
        assert!(!has_surviving_cardinality(&FINITE_ONE, Some(&FINITE_TWO)));
        assert!(!has_surviving_cardinality(&FINITE_ONE, Some(&ANY_OPT_FINITE)));

        // `<any>`: finite max is never judged as a named cap, whereas `min >= 1` is a required clause.
        assert!(!has_surviving_cardinality(&ANY_OPT_FINITE, None));
        assert!(has_surviving_cardinality(&ANY_REQ, None));

        // Override alone can never introduce standalone cardinality checks on an empty Strict model.
        assert!(!has_surviving_cardinality(&EMPTY, Some(&REQ_SLOT)));
        assert!(!has_surviving_cardinality(&EMPTY, Some(&FINITE_ONE)));
    }

    #[test]
    fn has_surviving_cardinality_matches_runtime_checks_across_all_types() {
        let make_frame = |model: &'static TypeModel| GFrame {
            name: "x:probe",
            type_key: model.key,
            model: Some(model),
            fallback: false,
            counts: Vec::new(),
            total: 0,
            unknown: 0,
            capped: false,
            child_set_incomplete: false,
            formula_ref_supplied: false,
            last_position: None,
            seq_position: None,
            order_reported: false,
        };
        for model in TYPES {
            let over = transitional_type_model(model.key);
            let can_require = !judge(model, over, &make_frame(model)).is_empty();
            let can_too_many = model.children.iter().any(|c| {
                if c.name == "<any>" {
                    return false;
                }
                let Some(MaxOccurs::Limited(max)) = max_occurs_of(model, c.name) else {
                    return false;
                };
                let mut f = make_frame(model);
                for _ in 0..=max {
                    observe_prefixed(&mut f, c.name);
                }
                let mut acc = Acc::default();
                judge_child(&mut f, c.name, "p.xml", || "p".to_string(), &mut acc);
                acc.finish().findings.iter().any(|hit| hit.rule == "GRAMMAR-CHILD-TOO-MANY")
            });
            assert_eq!(
                has_surviving_cardinality(model, over),
                can_require || can_too_many,
                "predicate disagrees with runtime cardinality checks for {}",
                model.key
            );
        }
    }

    static FORMULAREF_CLAUSE_CHILDREN: &[ChildSpec] = &[
        ChildSpec { name: "c:f", min: 1, max: MaxOccurs::Limited(1), compositor: Compositor::Sequence, choice_group: None, position: 0 },
        ChildSpec { name: "c:other", min: 1, max: MaxOccurs::Limited(1), compositor: Compositor::Sequence, choice_group: None, position: 1 },
    ];

    #[test]
    fn close_formularef_suppresses_only_cf_clause_on_strref() {
        static TWO_REQUIRED: TypeModel = TypeModel { key: "c:CT_StrRefTest", children: FORMULAREF_CLAUSE_CHILDREN };
        let make_frame = |name: &'static str, formula_ref_supplied: bool| GFrame {
            name,
            type_key: TWO_REQUIRED.key,
            model: Some(&TWO_REQUIRED),
            fallback: false,
            counts: Vec::new(),
            total: 0,
            unknown: 0,
            capped: false,
            child_set_incomplete: false,
            formula_ref_supplied,
            last_position: None,
            seq_position: None,
            order_reported: false,
        };

        // On c:strRef with formula_ref_supplied, ONLY the c:f clause is suppressed; other
        // required children on the same frame still emit GRAMMAR-REQUIRED-CHILD.
        let mut acc = Acc::default();
        close(&make_frame("c:strRef", true), "word/charts/chart1.xml", || "c:strRef".to_string(), &mut acc);
        let report = acc.finish();
        let findings = &report.findings;
        assert_eq!(findings.len(), 1, "{findings:?}");
        assert_eq!(findings[0].rule, "GRAMMAR-REQUIRED-CHILD");
        assert!(findings[0].message.contains("c:other") && !findings[0].message.contains("c:f"), "{findings:?}");

        // Non-strRef frames never suppress c:f even if the flag were set.
        for other_ref in ["c:numRef", "c:multiLvlStrRef"] {
            let mut acc = Acc::default();
            close(&make_frame(other_ref, true), "word/charts/chart1.xml", || other_ref.to_string(), &mut acc);
            let report = acc.finish();
            let findings = &report.findings;
            assert_eq!(findings.len(), 2, "{other_ref}: {findings:?}");
            assert!(findings.iter().any(|f| f.message.contains("c:f")), "{other_ref}: {findings:?}");
            assert!(findings.iter().any(|f| f.message.contains("c:other")), "{other_ref}: {findings:?}");
        }
    }

    fn plain_ev<'a>(ns: Option<&'a [u8]>, local: &'a str, ns_unknown: bool) -> ElementEvent<'a> {
        static MISSING: GrammarAttrValue = GrammarAttrValue::Missing;
        ElementEvent {
            ns,
            local,
            is_alt: false,
            unresolved: ns_unknown,
            ns_unknown,
            suppressed: false,
            numfmt_val: &MISSING,
            mc_process_active: false,
        }
    }

    #[test]
    fn ns_keys_keep_none_unknown_modelled_and_interned_distinct() {
        let mut walk = GrammarWalk::new(GrammarScope::Wml);
        let mut acc = Acc::default();
        let part = "word/document.xml";

        walk.open(&plain_ev(Some(NS_W.as_bytes()), "document", false), part, &mut acc);
        walk.open(&plain_ev(Some(NS_W.as_bytes()), "body", false), part, &mut acc);

        // Five siblings sharing the same local name across distinct namespace classes:
        // no-namespace, unknown-namespace, modelled w:, concrete URI "?", concrete URI "urn:example:a".
        walk.empty(&plain_ev(None, "foo", false), part, &mut acc);
        walk.empty(&plain_ev(None, "foo", true), part, &mut acc);
        walk.empty(&plain_ev(Some(NS_W.as_bytes()), "foo", false), part, &mut acc);
        walk.empty(&plain_ev(Some(b"?"), "foo", false), part, &mut acc);
        walk.empty(&plain_ev(Some(b"urn:example:a"), "foo", false), part, &mut acc);

        // Intern table holds only the two non-modelled concrete URIs.
        assert_eq!(walk.ns_interner.uris.len(), 2);
        assert_eq!(walk.ns_interner.by_uri.len(), 2);

        // Parent body frame keeps all known-namespace keys distinct in child_counts (unknown
        // namespace is never inserted into child_counts). Cap accounting in GFrame.counts merges
        // `NsId::Unknown` and literal URI `"?"` into one `{?}foo` equivalence class (matching
        // legacy rendered-key counting) while keeping all other namespace classes distinct.
        let body = walk.frames.last().expect("body frame");
        let body_count_entries: usize = body.child_counts.values().map(CountBucket::len).sum();
        let lookup_count = |ns: NsId, local: &str| {
            let h = walk.ns_interner.hash_rendered(ns, local);
            body.child_counts.get(&h).and_then(|b| b.get(ns, local, &walk.ns_interner))
        };
        assert_eq!(body_count_entries, 4);
        assert_eq!(lookup_count(NsId::None, "foo"), Some(Some(1)));
        assert_eq!(lookup_count(NsId::Modelled("w"), "foo"), Some(Some(1)));
        assert_eq!(lookup_count(NsId::Interned(0), "foo"), Some(Some(1)));
        assert_eq!(lookup_count(NsId::Interned(1), "foo"), Some(Some(1)));

        let body_g = body.grammar.as_ref().expect("body grammar");
        assert_eq!(body_g.counts.len(), 4);
        assert_eq!(body_g.unknown, 4);
        assert!(body_g.counts.iter().any(|(k, _, n)| k.matches(NsId::None, "foo") && *n == 1));
        assert!(body_g.counts.iter().any(|(k, _, n)| k.matches(NsId::Unknown, "foo") && *n == 2));
        assert!(body_g.counts.iter().any(|(k, _, n)| k.matches(NsId::Modelled("w"), "foo") && *n == 1));
        assert!(body_g.counts.iter().any(|(k, _, n)| k.matches(NsId::Interned(1), "foo") && *n == 1));

        // Rendered segment strings preserve exact formatting for every namespace class.
        let seg_none = PathSegment { key: ChildKey::new(NsId::None, "foo"), ordinal: SegmentOrdinal::Exact(1) };
        let seg_unknown = PathSegment { key: ChildKey::new(NsId::Unknown, "foo"), ordinal: SegmentOrdinal::Unknown };
        let seg_modelled = PathSegment { key: ChildKey::new(NsId::Modelled("w"), "foo"), ordinal: SegmentOrdinal::Exact(1) };
        let seg_q = PathSegment { key: ChildKey::new(NsId::Interned(0), "foo"), ordinal: SegmentOrdinal::Exact(1) };
        let seg_a = PathSegment { key: ChildKey::new(NsId::Interned(1), "foo"), ordinal: SegmentOrdinal::Exact(1) };
        assert_eq!(render_segment_full(&seg_none, &walk.ns_interner), "foo[1]");
        assert_eq!(render_segment_full(&seg_unknown, &walk.ns_interner), "{?}foo[?]");
        assert_eq!(render_segment_full(&seg_modelled, &walk.ns_interner), "w:foo[1]");
        assert_eq!(render_segment_full(&seg_q, &walk.ns_interner), "{?}foo[1]");
        assert_eq!(render_segment_full(&seg_a, &walk.ns_interner), "{urn:example:a}foo[1]");

        walk.close(part, &mut acc);
        walk.close(part, &mut acc);
    }

    #[test]
    fn bounded_segment_prefix_matches_full_render_truncation_across_utf8_and_invalid_bytes() {
        let mut interner = NsInterner::default();
        let utf8_id = interner.intern("urn:ééé:🚀:end".as_bytes());
        let invalid_id = interner.intern(b"urn:\xff\xfe\xf0\x90\x80abc");
        let empty_id = interner.intern(b"");

        let cases = [
            PathSegment { key: ChildKey::new(NsId::Interned(utf8_id), "éé"), ordinal: SegmentOrdinal::Exact(12) },
            PathSegment { key: ChildKey::new(NsId::Interned(invalid_id), "el"), ordinal: SegmentOrdinal::LowerBound(7) },
            PathSegment { key: ChildKey::new(NsId::Interned(empty_id), "éx"), ordinal: SegmentOrdinal::Unknown },
            PathSegment { key: ChildKey::new(NsId::None, "éé"), ordinal: SegmentOrdinal::Exact(1) },
            PathSegment { key: ChildKey::new(NsId::Unknown, "éé"), ordinal: SegmentOrdinal::Unknown },
            PathSegment { key: ChildKey::new(NsId::Modelled("wp"), "éé"), ordinal: SegmentOrdinal::Root },
        ];

        for seg in &cases {
            let full = render_segment_full(seg, &interner);
            for max_len in PATH_TRUNCATION_MARKER.len()..=(full.len() + 4) {
                let got = render_path_segments(&interner, std::iter::once(seg), max_len);
                let expected = if full.len() > max_len {
                    let budget = max_len.saturating_sub(PATH_TRUNCATION_MARKER.len());
                    format!("{}{PATH_TRUNCATION_MARKER}", truncate_utf8(&full, budget))
                } else {
                    full.clone()
                };
                assert_eq!(got, expected, "mismatch at max_len={max_len} for full={full:?}");
            }
        }
    }

    #[test]
    fn long_uri_interned_once_across_capped_siblings_and_matches_short_uri() {
        let long_uri = format!("urn:example:{}", "a".repeat(1 << 20));
        let short_uri = "urn:example:s";

        let run_walk = |uri: &str, check_structure: bool| {
            let mut walk = GrammarWalk::new(GrammarScope::Wml);
            let mut acc = Acc::default();
            let part = "word/document.xml";
            let uri_bytes = uri.as_bytes();

            walk.open(&plain_ev(Some(NS_W.as_bytes()), "document", false), part, &mut acc);
            walk.open(&plain_ev(Some(NS_W.as_bytes()), "body", false), part, &mut acc);

            // Exceed both the 32-name GFrame cap and the 1,024-name PATH_ORDINAL_CAP under w:p,
            // then trigger GRAMMAR-CHILD-TOO-MANY on w:pPr at exact ordinal [2].
            walk.open(&plain_ev(Some(NS_W.as_bytes()), "p", false), part, &mut acc);
            for i in 0..1040 {
                let local = format!("e{i}");
                walk.empty(&plain_ev(Some(uri_bytes), &local, false), part, &mut acc);
            }
            walk.empty(&plain_ev(Some(NS_W.as_bytes()), "pPr", false), part, &mut acc);
            walk.empty(&plain_ev(Some(NS_W.as_bytes()), "pPr", false), part, &mut acc);

            if check_structure {
                // Structural assertion: the 1 MiB URI is stored exactly once in the intern table.
                assert_eq!(walk.ns_interner.uris.len(), 1);
                assert_eq!(walk.ns_interner.by_uri.len(), 1);
                assert_eq!(Arc::strong_count(&walk.ns_interner.uris[0].text), 2);
                assert_eq!(walk.ns_interner.uris[0].text.as_ref(), uri);

                // Frame child_counts and GFrame counts store only compact (NsId, short local name)
                // keys, never rendered {uri}local strings.
                let p_frame = walk.frames.last().expect("w:p frame");
                assert_eq!(p_frame.unmodelled_path_names, PATH_ORDINAL_CAP);
                let entry_count: usize = p_frame.child_counts.values().map(CountBucket::len).sum();
                assert_eq!(entry_count, PATH_ORDINAL_CAP + 1);
                assert!(p_frame.child_counts.values().all(|b| b.all_locals_shorter_than(32)));
                let p_grammar = p_frame.grammar.as_ref().expect("w:p grammar");
                assert!(p_grammar.capped());
                assert_eq!(p_grammar.unknown, UNKNOWN_CAP);
                assert!(p_grammar.counts.iter().all(|(k, _, _)| k.local.len() < 32));
            }
            walk.close(part, &mut acc);

            // Second modelled element with missing required child (w:tblPr) after foreign siblings.
            walk.open(&plain_ev(Some(NS_W.as_bytes()), "tbl", false), part, &mut acc);
            for i in 0..40 {
                let local = format!("t{i}");
                walk.empty(&plain_ev(Some(uri_bytes), &local, false), part, &mut acc);
            }
            walk.empty(&plain_ev(Some(NS_W.as_bytes()), "tblGrid", false), part, &mut acc);
            walk.close(part, &mut acc);

            // Nested long-URI ancestors wrapping an offending modelled table: rendered path must
            // stay bounded by MAX_RENDERED_PATH_LEN while the open stack retains no rendered URI.
            walk.open(&plain_ev(Some(uri_bytes), "outer", false), part, &mut acc);
            walk.open(&plain_ev(Some(uri_bytes), "inner", false), part, &mut acc);
            walk.open(&plain_ev(Some(NS_W.as_bytes()), "tbl", false), part, &mut acc);
            if check_structure {
                assert_eq!(walk.ns_interner.uris.len(), 1);
                assert_eq!(Arc::strong_count(&walk.ns_interner.uris[0].text), 2);
                assert!(walk.frames.iter().all(|f| f.segment.key.local.len() < 32));
            }
            walk.empty(&plain_ev(Some(NS_W.as_bytes()), "tblPr", false), part, &mut acc);
            walk.empty(&plain_ev(Some(NS_W.as_bytes()), "tblPr", false), part, &mut acc);
            walk.empty(&plain_ev(Some(NS_W.as_bytes()), "tblGrid", false), part, &mut acc);
            walk.close(part, &mut acc);
            walk.close(part, &mut acc);
            walk.close(part, &mut acc);

            walk.close(part, &mut acc);
            walk.close(part, &mut acc);
            acc.finish()
        };

        let long_report = run_walk(&long_uri, true);
        let short_report = run_walk(short_uri, false);

        assert_eq!(long_report.verdict, short_report.verdict);
        assert_eq!(long_report.coverage_notes, short_report.coverage_notes);
        assert!(
            long_report.coverage_notes.iter().any(|n| n.contains("more than 32 distinct unmodelled child names")),
            "{:?}",
            long_report.coverage_notes
        );
        assert_eq!(long_report.findings.len(), short_report.findings.len());
        assert_eq!(long_report.findings.len(), 3, "{:?}", long_report.findings);
        assert_eq!(
            long_report.findings.iter().map(|f| (f.rule, f.severity, f.part.as_deref())).collect::<Vec<_>>(),
            short_report.findings.iter().map(|f| (f.rule, f.severity, f.part.as_deref())).collect::<Vec<_>>()
        );

        // Findings without a long-URI ancestor match byte-for-byte.
        let long_p_too_many = long_report.findings.iter().find(|f| f.rule == "GRAMMAR-CHILD-TOO-MANY" && f.message.contains("w:pPr")).unwrap();
        let short_p_too_many = short_report.findings.iter().find(|f| f.rule == "GRAMMAR-CHILD-TOO-MANY" && f.message.contains("w:pPr")).unwrap();
        assert_eq!(long_p_too_many.message, short_p_too_many.message);
        assert!(long_p_too_many.message.contains("at w:document/w:body[1]/w:p[1]/w:pPr[2] "));

        let long_req = long_report.findings.iter().find(|f| f.rule == "GRAMMAR-REQUIRED-CHILD").unwrap();
        let short_req = short_report.findings.iter().find(|f| f.rule == "GRAMMAR-REQUIRED-CHILD").unwrap();
        assert_eq!(long_req.message, short_req.message);
        assert!(long_req.message.contains("at w:document/w:body[1]/w:tbl[1] "));

        // Finding under the long-URI ancestor matches rule/severity/part/clause and truncates its
        // path cleanly at MAX_RENDERED_PATH_LEN instead of copying the 1 MiB URI into the finding.
        let long_tbl_too_many = long_report.findings.iter().find(|f| f.rule == "GRAMMAR-CHILD-TOO-MANY" && f.message.contains("w:tblPr")).unwrap();
        let short_tbl_too_many = short_report.findings.iter().find(|f| f.rule == "GRAMMAR-CHILD-TOO-MANY" && f.message.contains("w:tblPr")).unwrap();
        assert_eq!(long_tbl_too_many.severity, short_tbl_too_many.severity);
        assert_eq!(long_tbl_too_many.part, short_tbl_too_many.part);
        assert!(long_tbl_too_many.message.len() <= MAX_RENDERED_PATH_LEN + 256);
        assert!(
            long_tbl_too_many.message.contains("at w:document/w:body[1]/...(truncated) ")
                && long_tbl_too_many.message.contains("has at least 2 w:tblPr elements"),
            "{long_tbl_too_many:?}"
        );
        assert!(
            short_tbl_too_many.message.contains("at w:document/w:body[1]/{urn:example:s}outer[1]/{urn:example:s}inner[1]/w:tbl[1]/w:tblPr[2] ")
                && short_tbl_too_many.message.contains("has at least 2 w:tblPr elements"),
            "{short_tbl_too_many:?}"
        );
    }

    #[test]
    fn rendered_hash_and_eq_match_across_chunk_boundaries_braces_invalid_utf8_and_bucket_spill() {
        let mut interner = NsInterner::default();
        let q_id = interner.intern(b"?");
        let abc_id = interner.intern(b"abc");
        let foo_id = interner.intern(b"foo");
        let foo_bar_id = interner.intern(b"foo}bar");
        let empty_id = interner.intern(b"");

        // All pairs that render identically must agree on both rendered_eq and hash_rendered.
        let groups: &[&[(NsId, &str)]] = &[
            &[(NsId::Unknown, "f"), (NsId::Interned(q_id), "f"), (NsId::None, "{?}f")],
            &[(NsId::Interned(abc_id), "f"), (NsId::None, "{abc}f")],
            &[(NsId::Interned(foo_id), "bar}baz"), (NsId::Interned(foo_bar_id), "baz"), (NsId::None, "{foo}bar}baz")],
            &[(NsId::Interned(empty_id), "x"), (NsId::None, "{}x")],
            &[(NsId::Modelled("w"), "p"), (NsId::None, "w:p")],
        ];
        for group in groups {
            let expected_hash = interner.hash_rendered(group[0].0, group[0].1);
            for &(ns_a, local_a) in *group {
                assert_eq!(interner.hash_rendered(ns_a, local_a), expected_hash);
                for &(ns_b, local_b) in *group {
                    assert!(rendered_eq(ns_a, local_a, ns_b, local_b, &interner));
                }
            }
        }
        assert!(!rendered_eq(NsId::Interned(abc_id), "f", NsId::Interned(abc_id), "g", &interner));
        assert!(!rendered_eq(NsId::Interned(abc_id), "f", NsId::None, "f", &interner));

        // Different invalid UTF-8 byte sequences with the same lossy UTF-8 string share one interned id.
        let bad_a = interner.intern(b"urn:\xff");
        let bad_b = interner.intern(b"urn:\xfe");
        let rep = interner.intern("urn:\u{FFFD}".as_bytes());
        assert_eq!(bad_a, bad_b);
        assert_eq!(bad_a, rep);

        // Sweep URI lengths across ChunkHasher's 64-byte block boundaries (0..130 bytes)
        // comparing interned `{uri}local` against bare `"{uri}local"`.
        for uri_len in 0..=130 {
            let uri = "u".repeat(uri_len);
            let id = interner.intern(uri.as_bytes());
            for local in ["", "x", "local_name_spanning_tail"] {
                let bare = format!("{{{uri}}}{local}");
                assert!(rendered_eq(NsId::Interned(id), local, NsId::None, &bare, &interner));
                assert_eq!(
                    interner.hash_rendered(NsId::Interned(id), local),
                    interner.hash_rendered(NsId::None, &bare),
                    "hash mismatch at uri_len={uri_len} local={local:?}"
                );
            }
        }

        // CountBucket collision promotion: One -> Many preserves independent entries and merges equivalents.
        let mut bucket = CountBucket::One(ChildKey::new(NsId::Interned(abc_id), "f"), Some(1));
        assert_eq!(bucket.find_mut(NsId::None, "{abc}f", &interner).copied(), Some(Some(1)));
        bucket.push(ChildKey::new(NsId::None, "other"), Some(5));
        assert_eq!(bucket.len(), 2);
        assert_eq!(bucket.find_mut(NsId::None, "{abc}f", &interner).copied(), Some(Some(1)));
        assert_eq!(bucket.find_mut(NsId::Interned(abc_id), "f", &interner).copied(), Some(Some(1)));
        assert_eq!(bucket.find_mut(NsId::None, "other", &interner).copied(), Some(Some(5)));
        assert_eq!(bucket.find_mut(NsId::None, "missing", &interner), None);

        // Long URI containing `}` still interns once without copying URI bytes into sibling keys.
        let brace_long = format!("a}}{}", "b".repeat(1 << 20));
        let mut walk = GrammarWalk::new(GrammarScope::Wml);
        let mut acc = Acc::default();
        let part = "word/document.xml";
        walk.open(&plain_ev(Some(NS_W.as_bytes()), "document", false), part, &mut acc);
        walk.open(&plain_ev(Some(NS_W.as_bytes()), "body", false), part, &mut acc);
        for i in 0..1040 {
            let local = format!("e{i}");
            walk.empty(&plain_ev(Some(brace_long.as_bytes()), &local, false), part, &mut acc);
        }
        assert_eq!(walk.ns_interner.uris.len(), 1);
        assert_eq!(Arc::strong_count(&walk.ns_interner.uris[0].text), 2);
        let body = walk.frames.last().expect("body frame");
        assert!(body.child_counts.values().all(|b| b.all_locals_shorter_than(32)));
        walk.close(part, &mut acc);
        walk.close(part, &mut acc);
    }

    #[test]
    fn cap_accounting_hash_filter_rejects_equal_len_ids_and_preserves_brace_splits() {
        let mut interner = NsInterner::default();
        let brace_a = interner.intern(b"a}b");
        let brace_b = interner.intern(b"a}c");
        let foo_id = interner.intern(b"foo");
        let foo_bar_id = interner.intern(b"foo}bar");

        // Distinct interned URIs of equal length can never render equal, even with embedded braces.
        assert!(!rendered_eq(NsId::Interned(brace_a), "x", NsId::Interned(brace_b), "x", &interner));

        // Fill 31 cap slots with `brace_a`, then add an ambiguous brace split (`{foo}bar}baz`) in
        // slot 32 and verify its different-length equivalent (`{foo}bar` + `baz`) merges without
        // tripping the cap.
        let mut cap_frame = select("w:p", Some("w:CT_Body"), GrammarScope::Wml).frame.unwrap();
        for i in 0..31 {
            let local = format!("k{i:02}");
            let h = interner.hash_rendered(NsId::Interned(brace_a), &local);
            assert!(!cap_frame.observe(NsId::Interned(brace_a), &local, h, &interner));
        }
        let brace_split_hash = interner.hash_rendered(NsId::Interned(foo_id), "bar}baz");
        assert!(!cap_frame.observe(NsId::Interned(foo_id), "bar}baz", brace_split_hash, &interner));
        assert!(!cap_frame.observe(NsId::Interned(foo_bar_id), "baz", brace_split_hash, &interner));
        assert!(!cap_frame.capped());

        // Simulated 64-bit hash collision against slot 0 for a distinct equal-length interned URI
        // still rejects via exact rendered_eq and trips the 32-key cap as the 33rd distinct name.
        let colliding_hash = interner.hash_rendered(NsId::Interned(brace_a), "k00");
        assert!(cap_frame.observe(NsId::Interned(brace_b), "k00", colliding_hash, &interner));
        assert!(cap_frame.capped());
    }

    #[test]
    fn interner_raw_lookup_preserves_lossy_equivalence_and_bounds_storage() {
        // Order 1: invalid sequences first, then valid UTF-8 replacement text, then repeats.
        let mut a = NsInterner::default();
        let id_ff = a.intern(b"urn:\xff");
        let id_fe = a.intern(b"urn:\xfe");
        let id_rep = a.intern("urn:\u{FFFD}".as_bytes());
        assert_eq!(id_ff, id_fe);
        assert_eq!(id_ff, id_rep);
        assert_eq!(a.get(id_ff), "urn:\u{FFFD}");
        assert_eq!(a.intern(b"urn:\xff"), id_ff);
        assert_eq!(a.intern(b"urn:\xfe"), id_ff);
        assert_eq!(a.intern("urn:\u{FFFD}".as_bytes()), id_ff);
        assert_eq!(a.uris.len(), 1);
        assert_eq!(a.by_uri.len(), 3);
        assert_eq!(Arc::strong_count(&a.uris[0].text), 2);

        // Distinct lossy renderings stay distinct.
        let id_two = a.intern(b"urn:\xff\xff");
        assert_ne!(id_two, id_ff);
        assert_eq!(a.get(id_two), "urn:\u{FFFD}\u{FFFD}");

        // Order 2: valid UTF-8 replacement text first, then distinct invalid raw sequences.
        let mut b = NsInterner::default();
        let b_rep = b.intern("urn:\u{FFFD}".as_bytes());
        let b_ff = b.intern(b"urn:\xff");
        let b_fe = b.intern(b"urn:\xfe");
        assert_eq!(b_rep, b_ff);
        assert_eq!(b_rep, b_fe);
        assert_eq!(b.intern(b"urn:\xff"), b_rep);
        assert_eq!(b.intern("urn:\u{FFFD}".as_bytes()), b_rep);
        assert_eq!(b.uris.len(), 1);
        assert_eq!(b.by_uri.len(), 3);
        assert_eq!(Arc::strong_count(&b.uris[0].text), 2);

        // Valid UTF-8 URIs store one shared Arc<str> and zero separate raw copies across repeats.
        let mut c = NsInterner::default();
        let first = c.intern(b"urn:example:valid");
        for _ in 0..16 {
            assert_eq!(c.intern(b"urn:example:valid"), first);
        }
        assert_eq!(c.uris.len(), 1);
        assert_eq!(c.by_uri.len(), 1);
        assert_eq!(Arc::strong_count(&c.uris[0].text), 2);
    }
}
