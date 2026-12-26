//! In-memory, content-addressed part cache for batch validation.
//!
//! One process can validate many packages whose parts repeat byte for byte (shared styles,
//! themes, numbering, headers, or whole copies). [`PartCache`] remembers, per repeated part, the
//! *fragment* a scan of it produced — its scan facts, ordered emission journal, prolog DOCTYPE
//! observation, root-element observation, and literal-character finding — and replays it into
//! subsequent packages through the exact same accumulator budgets as a fresh scan. Package-level
//! checks never come from the cache, and media parts are never cached.
//!
//! The identity of a cached fragment is everything that can change what scanning one part
//! produces:
//!
//! * the entry's compressed bytes as read once, hashed with SHA-256 (domain-separated and
//!   length-prefixed);
//! * compared exactly: the part name, compression method, stored CRC-32, per-part byte budget,
//!   part role, scan budgets (depth, events, facts, findings per rule, notes), and the
//!   unknown-entry suppression seed.
//!
//! The byte budget bounds retained fragment allocations (their capacities after
//! [`Fragment::compact`]) plus pending claim reservations, including both retained identities and
//! their owned names. Because [`SliceTap`] observes spans directly in the caller's borrowed input
//! slice, deferred entries hold only a `(start, end)` byte offset pair with no extra payload copy.

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::io::{Read, Seek, SeekFrom};
use std::rc::Rc;
use std::sync::{Arc, Condvar, Mutex};

use sha2::{Digest, Sha256};

use crate::Limits;
use crate::grades::Emission;
use crate::observed::Observed;
use crate::scan::{DecimalId, DoctypeForm, HexId, PartRole, PartScan, RelId, StoryFacts, StyleId};

/// Largest compressed entry the cache path will hash (64 MiB). Larger entries take the uncached
/// path.
pub(crate) const RAW_CAP: u64 = 64 << 20;

/// Default budget of a [`PartCache`] (256 MiB for retained fragments and pending claims).
const DEFAULT_BUDGET: usize = 256 << 20;

/// Largest single fragment admitted (32 MiB of retained heap, see [`Fragment::weight`]).
const FRAGMENT_CAP: usize = 32 << 20;

/// Smallest reservation a claim takes (4 KiB, above an empty fragment's weight), so a zero-byte or
/// full cache grants no claim and outstanding claims are bounded by the budget.
const MIN_RESERVE: usize = 4 << 10;

/// Domain separator for the entry-data digest.
const DIGEST_DOMAIN: &[u8] = b"wordcraft-validate/zip-entry-data/v1\0";

/// The content identity of a zip entry's stored data: the SHA-256 digest of its compressed bytes
/// plus the two header fields that, with those bytes, fix what decompression yields.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct BlobId {
    digest: [u8; 32],
    method: zip::CompressionMethod,
    crc32: u32,
}

impl std::hash::Hash for BlobId {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.digest.hash(state);
        self.crc32.hash(state);
    }
}

impl BlobId {
    /// Identify `raw` (the entry's compressed data exactly as the decompressor reads it).
    pub(crate) fn of(raw: &[u8], method: zip::CompressionMethod, crc32: u32) -> BlobId {
        let mut h = Sha256::new();
        h.update(DIGEST_DOMAIN);
        h.update((raw.len() as u64).to_le_bytes());
        h.update(raw);
        BlobId { digest: h.finalize().into(), method, crc32 }
    }
}

/// Everything besides the bytes that a part's scan depends on, compared exactly.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct FragKey {
    role: PartRole,
    depth: usize,
    events: usize,
    facts: usize,
    findings_per_rule: usize,
    notes: usize,
    seed_unknown: bool,
}

impl FragKey {
    /// The key for a part scanned with `role` under `limits`, with the fragment accumulator seeded
    /// with `seed_unknown`.
    pub(crate) fn new(role: PartRole, limits: &Limits, seed_unknown: bool) -> FragKey {
        FragKey {
            role,
            depth: limits.depth,
            events: limits.events,
            facts: limits.facts,
            findings_per_rule: limits.findings_per_rule,
            notes: limits.notes,
            seed_unknown,
        }
    }
}

/// First observed root element of an XML part, for `owner_roots_supported` when decompression is
/// skipped on a cache hit.
#[derive(Clone, PartialEq, Eq)]
pub(crate) enum CachedRoot {
    /// The root element's namespace could not be resolved.
    Unresolved,
    /// The root element resolved to `(namespace_uri, local_name)`.
    Resolved(String, String),
}

impl CachedRoot {
    fn shrink_to_fit(&mut self) {
        if let CachedRoot::Resolved(ns, local) = self {
            ns.shrink_to_fit();
            local.shrink_to_fit();
        }
    }

    fn heap_capacity(&self) -> usize {
        match self {
            CachedRoot::Unresolved => 0,
            CachedRoot::Resolved(ns, local) => ns.capacity().saturating_add(local.capacity()),
        }
    }
}

/// What scanning one part produced, in replayable form.
#[derive(Clone)]
pub(crate) struct Fragment {
    /// The part's scan facts, consumed by `check_xml` exactly as a fresh scan's.
    pub scan: PartScan,
    /// The ordered emission journal.
    pub journal: Vec<Emission>,
    /// The fragment accumulator ended incomplete.
    pub incomplete: bool,
    /// Additional measured `DML-COORDINATE` errors counted past `findings_per_rule + 1` in this
    /// part (updates the package accumulator's error count without storing unbounded messages).
    pub dml_coordinate_extra: usize,
    /// The part's first illegal literal character, as `invalid_literal_char` describes it.
    pub invalid_char: Option<String>,
    /// Prolog DOCTYPE observation, for `check_doctypes` when decompression was skipped.
    pub doctype: Option<DoctypeForm>,
    /// Root element observation, for `owner_roots_supported` when decompression was skipped.
    pub root_element: Option<CachedRoot>,
}

impl Fragment {
    /// Heap weight for the cache budget, charged by retained capacity (every vector's and string's
    /// allocation, at its element size). [`Fragment::compact`] runs first, so this is close to the
    /// fragment's live bytes.
    fn weight(&self) -> usize {
        observation_contract! {
            rules: "-";
            collections: "field.journal*1,field.scan*1";
            scope: "cache memory accounting for replayable per-part fragments; no validation conclusions";
            loss: "none";
            fallback: "capacity over-estimates or matches retained heap so cache budget enforcement stays conservative";
            package_loss: "independent";
        }

        let mut w = std::mem::size_of::<Fragment>().saturating_add(64);
        w = w.saturating_add(vec_heap(&self.journal, |e| match e {
            Emission::Note(n) => n.capacity(),
            Emission::Add(_, part, msg)
            | Emission::AddGraded(_, part, msg)
            | Emission::AddProven(_, part, msg)
            | Emission::AddDoctypeCell(_, part, msg) => msg.capacity().saturating_add(opt_heap(part)),
            Emission::DmlCoordinateError(part, message) => part.capacity().saturating_add(message.capacity()),
            Emission::Overflow(..) | Emission::NoteOverflow | Emission::RanDmlCoordinate => 0,
        }));
        w = w.saturating_add(opt_heap(&self.invalid_char));
        w = w.saturating_add(self.root_element.as_ref().map_or(0, CachedRoot::heap_capacity));
        w.saturating_add(scan_weight(&self.scan))
    }

    /// Release spare capacity of every allocation the fragment retains before cache admission.
    pub(crate) fn compact(&mut self) {
        observation_contract! {
            rules: "-";
            collections: "field.content_part_exemptions*1,field.content_parts*1,field.dml_coordinate_warnings*2,field.ink_content_parts*1,field.journal*2,field.note_listings*2,field.refs*2,field.scan*1,field.special_notes*2,field.unknown_prefixes*1";
            scope: "cache compaction of replayable per-part fragments; preserves exact logical values";
            loss: "none";
            fallback: "shrink_to_fit only releases unused spare capacity";
            package_loss: "independent";
        }

        self.journal.shrink_to_fit();
        for e in &mut self.journal {
            match e {
                Emission::Note(n) => n.shrink_to_fit(),
                Emission::Add(_, part, msg)
                | Emission::AddGraded(_, part, msg)
                | Emission::AddProven(_, part, msg)
                | Emission::AddDoctypeCell(_, part, msg) => {
                    msg.shrink_to_fit();
                    shrink_opt(part);
                }
                Emission::DmlCoordinateError(part, message) => {
                    part.shrink_to_fit();
                    message.shrink_to_fit();
                }
                Emission::Overflow(..) | Emission::NoteOverflow | Emission::RanDmlCoordinate => {}
            }
        }
        shrink_opt(&mut self.invalid_char);
        if let Some(root) = &mut self.root_element {
            root.shrink_to_fit();
        }
        let s = &mut self.scan;
        shrink_opt(&mut s.malformed);
        shrink_strings(&mut s.unknown_prefixes);
        s.refs.shrink_to_fit();
        for r in &mut s.refs {
            r.attr.shrink_to_fit();
            r.value.shrink_to_fit();
        }
        shrink_rel_ids(&mut s.content_parts);
        shrink_rel_ids(&mut s.content_part_exemptions);
        shrink_rel_ids(&mut s.ink_content_parts);
        s.special_notes.shrink_to_fit();
        for (id, _, t) in &mut s.special_notes {
            id.shrink_to_fit();
            t.shrink_to_fit();
        }
        shrink_decimal_ids(&mut s.note_listings.0);
        shrink_decimal_ids(&mut s.note_listings.1);
        s.dml_coordinate_warnings.shrink_to_fit();
        for (_, msg) in &mut s.dml_coordinate_warnings {
            msg.shrink_to_fit();
        }
        compact_facts(&mut s.facts);
    }
}

/// A vector's retained heap: its allocation (capacity × element size) plus what `each` owns.
fn vec_heap<T>(v: &Vec<T>, each: impl Fn(&T) -> usize) -> usize {
    observation_contract! {
        rules: "-";
        collections: "type.Vec*1";
        scope: "cache memory accounting helper; reads only vector capacity and element heap";
        loss: "none";
        fallback: "saturating arithmetic avoids overflow";
        package_loss: "independent";
    }

    v.iter().fold(v.capacity().saturating_mul(std::mem::size_of::<T>()), |a, x| a.saturating_add(each(x)))
}

/// An optional string's retained heap.
fn opt_heap(s: &Option<String>) -> usize {
    s.as_ref().map_or(0, String::capacity)
}

/// Shrink an optional string to its length.
fn shrink_opt(s: &mut Option<String>) {
    if let Some(s) = s {
        s.shrink_to_fit();
    }
}

/// Shrink a vector of strings and each string to their lengths.
fn shrink_strings(v: &mut Vec<String>) {
    observation_contract! {
        rules: "-";
        collections: "type.Vec*1";
        scope: "cache compaction helper; preserves exact elements";
        loss: "none";
        fallback: "shrink_to_fit only releases spare capacity";
        package_loss: "independent";
    }

    v.shrink_to_fit();
    for s in v.iter_mut() {
        s.shrink_to_fit();
    }
}

/// Shrink a vector of `RelId`s and each id's owned string.
fn shrink_rel_ids(v: &mut Vec<RelId>) {
    observation_contract! {
        rules: "-";
        collections: "type.Vec*1";
        scope: "cache compaction helper; preserves exact elements";
        loss: "none";
        fallback: "shrink_to_fit only releases spare capacity";
        package_loss: "independent";
    }

    v.shrink_to_fit();
    for id in v.iter_mut() {
        id.shrink_to_fit();
    }
}

/// Shrink a vector of `DecimalId`s and each id's owned strings.
fn shrink_decimal_ids(v: &mut Vec<DecimalId>) {
    observation_contract! {
        rules: "-";
        collections: "type.Vec*1";
        scope: "cache compaction helper; preserves exact elements";
        loss: "none";
        fallback: "shrink_to_fit only releases spare capacity";
        package_loss: "independent";
    }

    v.shrink_to_fit();
    for id in v.iter_mut() {
        id.shrink_to_fit();
    }
}

/// Compact an `Observed<Vec<(K, String)>>` via `project`, preserving its completeness status.
fn compact_observed<K: Clone>(obs: &mut Observed<Vec<(K, String)>>, shrink_key: impl Fn(&mut K)) {
    observation_contract! {
        rules: "-";
        collections: "access.project*1,type.Observed*1,type.Vec*2";
        scope: "cache compaction helper; projects exact vector contents while preserving completeness";
        loss: "none";
        fallback: "exact clone into right-sized vector";
        package_loss: "independent";
    }

    *obs = obs.project(|v| {
        let mut out = Vec::with_capacity(v.len());
        for (k, p) in v {
            let mut k = k.clone();
            shrink_key(&mut k);
            let mut p = p.clone();
            p.shrink_to_fit();
            out.push((k, p));
        }
        out
    });
}

/// Compact every collection inside [`StoryFacts`].
fn compact_facts(f: &mut StoryFacts) {
    observation_contract! {
        rules: "-";
        collections: "field.bookmarks*1,field.comment_defs*1,field.comment_para_ids*1,field.comment_refs*1,field.docpr*1,field.endnote_defs*1,field.endnote_refs*1,field.footer_refs*1,field.footnote_defs*1,field.footnote_refs*1,field.header_refs*1,field.num_ids*1,field.revisions*1,field.style_refs*1";
        scope: "cache compaction of StoryFacts; preserves exact values and completeness";
        loss: "none";
        fallback: "exact projection into right-sized vectors";
        package_loss: "independent";
    }

    compact_observed(&mut f.comment_defs, DecimalId::shrink_to_fit);
    compact_observed(&mut f.comment_refs, DecimalId::shrink_to_fit);
    compact_observed(&mut f.comment_para_ids, HexId::shrink_to_fit);
    compact_observed(&mut f.docpr, DecimalId::shrink_to_fit);
    compact_observed(&mut f.bookmarks, DecimalId::shrink_to_fit);
    compact_observed(&mut f.revisions, DecimalId::shrink_to_fit);
    compact_observed(&mut f.footnote_refs, DecimalId::shrink_to_fit);
    compact_observed(&mut f.endnote_refs, DecimalId::shrink_to_fit);
    compact_observed(&mut f.footnote_defs, DecimalId::shrink_to_fit);
    compact_observed(&mut f.endnote_defs, DecimalId::shrink_to_fit);
    compact_observed(&mut f.header_refs, RelId::shrink_to_fit);
    compact_observed(&mut f.footer_refs, RelId::shrink_to_fit);
    compact_observed(&mut f.style_refs, StyleId::shrink_to_fit);
    compact_observed(&mut f.num_ids, DecimalId::shrink_to_fit);
}

/// Retained heap of an `Observed<Vec<(K, String)>>`, by capacity.
fn observed_weight<K>(obs: &Observed<Vec<(K, String)>>, key_cap: impl Fn(&K) -> usize) -> usize {
    observation_contract! {
        rules: "-";
        collections: "access.prefix*1,type.Observed*1,type.Vec*1";
        scope: "cache memory accounting helper; inspects only retained vector capacity";
        loss: "none";
        fallback: "saturating arithmetic avoids overflow";
        package_loss: "independent";
    }

    vec_heap(obs.prefix(), |(k, p)| key_cap(k).saturating_add(p.capacity()))
}

/// Retained heap of a [`PartScan`], by capacity.
fn scan_weight(s: &PartScan) -> usize {
    observation_contract! {
        rules: "-";
        collections: "field.content_part_exemptions*1,field.content_parts*1,field.dml_coordinate_warnings*1,field.ink_content_parts*1,field.note_listings*2,field.refs*1,field.special_notes*1,field.unknown_prefixes*1";
        scope: "cache memory accounting of PartScan; inspects only retained capacities";
        loss: "none";
        fallback: "saturating arithmetic avoids overflow";
        package_loss: "independent";
    }

    let mut w = opt_heap(&s.malformed);
    w = w.saturating_add(vec_heap(&s.unknown_prefixes, String::capacity));
    w = w.saturating_add(vec_heap(&s.refs, |r| r.attr.capacity().saturating_add(r.value.heap_capacity())));
    w = w.saturating_add(facts_weight(&s.facts));
    w = w.saturating_add(vec_heap(&s.content_parts, RelId::heap_capacity));
    w = w.saturating_add(vec_heap(&s.content_part_exemptions, RelId::heap_capacity));
    w = w.saturating_add(vec_heap(&s.ink_content_parts, RelId::heap_capacity));
    w = w.saturating_add(vec_heap(&s.special_notes, |(id, _, t)| id.heap_capacity().saturating_add(t.capacity())));
    w = w.saturating_add(vec_heap(&s.note_listings.0, DecimalId::heap_capacity));
    w = w.saturating_add(vec_heap(&s.note_listings.1, DecimalId::heap_capacity));
    w.saturating_add(vec_heap(&s.dml_coordinate_warnings, |(_, msg)| msg.capacity()))
}

/// Retained heap of [`StoryFacts`], by capacity.
fn facts_weight(f: &StoryFacts) -> usize {
    observation_contract! {
        rules: "-";
        collections: "field.bookmarks*1,field.comment_defs*1,field.comment_para_ids*1,field.comment_refs*1,field.docpr*1,field.endnote_defs*1,field.endnote_refs*1,field.footer_refs*1,field.footnote_defs*1,field.footnote_refs*1,field.header_refs*1,field.num_ids*1,field.revisions*1,field.style_refs*1";
        scope: "cache memory accounting of StoryFacts; inspects only retained capacities";
        loss: "none";
        fallback: "saturating arithmetic avoids overflow";
        package_loss: "independent";
    }

    let mut w = 0usize;
    w = w.saturating_add(observed_weight(&f.comment_defs, DecimalId::heap_capacity));
    w = w.saturating_add(observed_weight(&f.comment_refs, DecimalId::heap_capacity));
    w = w.saturating_add(observed_weight(&f.comment_para_ids, HexId::heap_capacity));
    w = w.saturating_add(observed_weight(&f.docpr, DecimalId::heap_capacity));
    w = w.saturating_add(observed_weight(&f.bookmarks, DecimalId::heap_capacity));
    w = w.saturating_add(observed_weight(&f.revisions, DecimalId::heap_capacity));
    w = w.saturating_add(observed_weight(&f.footnote_refs, DecimalId::heap_capacity));
    w = w.saturating_add(observed_weight(&f.endnote_refs, DecimalId::heap_capacity));
    w = w.saturating_add(observed_weight(&f.footnote_defs, DecimalId::heap_capacity));
    w = w.saturating_add(observed_weight(&f.endnote_defs, DecimalId::heap_capacity));
    w = w.saturating_add(observed_weight(&f.header_refs, RelId::heap_capacity));
    w = w.saturating_add(observed_weight(&f.footer_refs, RelId::heap_capacity));
    w = w.saturating_add(observed_weight(&f.style_refs, StyleId::heap_capacity));
    w.saturating_add(observed_weight(&f.num_ids, DecimalId::heap_capacity))
}

/// Power-of-two bucket count for a hash table with `cap` reported insertion capacity, or `None` if
/// the bucket count overflows `usize`.
fn hashmap_buckets(cap: usize) -> Option<usize> {
    if cap == 0 {
        return Some(0);
    }
    // Rust's `HashMap`/`HashSet` (hashbrown) allocates a power-of-two bucket count `B` such that
    // `cap == B - 1` for `B < 8` and `cap == B * 7 / 8` for `B >= 8`.
    if cap < 4 { Some(4) } else { cap.checked_mul(8)?.checked_add(6)?.checked_div(7)?.checked_next_power_of_two() }
}

/// Conservative upper bound on the heap bytes allocated by a hash table of `buckets` slots of `T`,
/// or `None` if the bound overflows `usize`.
fn hashtable_bytes_for_buckets<T>(buckets: usize) -> Option<usize> {
    if buckets == 0 {
        return Some(0);
    }
    let entry_bytes = buckets.checked_mul(std::mem::size_of::<T>())?;
    // Control bytes (1 per bucket) plus one SIMD group width and table alignment (conservatively
    // 32 bytes to cover 16-byte SSE2/NEON and 32-byte AVX2 groups).
    let align = std::mem::align_of::<T>().max(32);
    let data_padded = entry_bytes.checked_add(align - 1)? & !(align - 1);
    data_padded.checked_add(buckets)?.checked_add(align)
}

/// Conservative upper bound on the heap bytes allocated by a `HashMap<K, V>` with `cap` capacity,
/// or `None` if the bound overflows `usize`.
fn hashmap_table_bytes<K, V>(cap: usize) -> Option<usize> {
    hashtable_bytes_for_buckets::<(K, V)>(hashmap_buckets(cap)?)
}

/// Conservative upper bound on the `HashMap<K, V>` table heap after inserting one new key when
/// the map currently has `len` entries and `cap` capacity, or `None` if the bound overflows `usize`.
fn hashmap_next_table_bytes<K, V>(len: usize, cap: usize) -> Option<usize> {
    if len < cap {
        return hashmap_table_bytes::<K, V>(cap);
    }
    let buckets = hashmap_buckets(cap)?;
    let next_buckets = if buckets == 0 { 4 } else { buckets.checked_mul(2)? };
    hashtable_bytes_for_buckets::<(K, V)>(next_buckets)
}

/// Hash-table overhead bytes of `in_flight` for a backing table of `buckets` slots not already
/// covered by per-element `Identity::weight()` in `reserved`, or `None` if the table byte bound
/// overflows `usize`.
fn in_flight_spare_bytes(len: usize, buckets: usize) -> Option<usize> {
    let table = hashtable_bytes_for_buckets::<Identity>(buckets)?;
    let live_slots = len.checked_mul(std::mem::size_of::<Identity>())?;
    Some(table.saturating_sub(live_slots))
}

/// Conservative bucket count of `in_flight` after inserting one more identity, or `None` if the
/// doubled bucket count overflows `usize`.
///
/// Tracks the conservative high-water `charged_buckets` rather than `cap` alone: removals leave
/// deleted slots that reduce `HashSet::capacity()` while the backing allocation stays in place,
/// and when `len >= cap` (zero growth left) an insertion can double the backing allocation even
/// when `cap` is below half the table's full capacity.
fn in_flight_next_buckets(len: usize, cap: usize, charged_buckets: usize) -> Option<usize> {
    let current = charged_buckets.max(hashmap_buckets(cap)?);
    if len < cap {
        Some(current)
    } else if current == 0 {
        Some(4)
    } else {
        current.checked_mul(2)
    }
}

/// Conservative bucket count and spare table bytes of `in_flight` after inserting one more
/// identity, or `None` if either overflows `usize`.
fn in_flight_next_spare_bytes(len: usize, cap: usize, charged_buckets: usize) -> Option<(usize, usize)> {
    let next_len = len.checked_add(1)?;
    let next_buckets = in_flight_next_buckets(len, cap, charged_buckets)?;
    let next_spare = in_flight_spare_bytes(next_len, next_buckets)?;
    Some((next_buckets, next_spare))
}

/// One cached entry identity: the exactly-compared header and name fields under a digest, the
/// decompressed length (for the package's total-bytes budget), and the fragments scanned from it
/// under each distinct [`FragKey`].
///
/// The first fragment is stored inline and additional [`FragKey`] variants live in an exact-length
/// boxed slice (`Box<[_]>`, zero heap when empty), avoiding per-record `Vec` spare capacity.
struct Record {
    blob: BlobId,
    name: Box<str>,
    part_bytes: u64,
    decompressed_len: u64,
    head: (FragKey, Arc<Fragment>),
    more: Box<[(FragKey, Arc<Fragment>)]>,
}

impl Record {
    /// Whether this record is the one for `blob` stored as `name` under `part_bytes`.
    fn is(&self, blob: &BlobId, name: &str, part_bytes: u64) -> bool {
        self.blob == *blob && &*self.name == name && self.part_bytes == part_bytes
    }

    /// The fragment stored for `key`, if any.
    fn find_fragment(&self, key: &FragKey) -> Option<Arc<Fragment>> {
        if self.head.0 == *key {
            return Some(Arc::clone(&self.head.1));
        }
        self.more.iter().find(|(k, _)| *k == *key).map(|(_, f)| Arc::clone(f))
    }

    /// Append a distinct `(key, fragment)` pair into an exact-sized slice.
    fn push_fragment(&mut self, key: FragKey, fragment: Arc<Fragment>) {
        observation_contract! {
            rules: "-";
            collections: "type.Vec*1";
            scope: "exact-sized overflow fragment storage in PartCache";
            loss: "none";
            fallback: "retains all stored fragments without spare capacity";
            package_loss: "independent";
        }

        let mut next = Vec::with_capacity(self.more.len().saturating_add(1));
        next.extend(std::mem::take(&mut self.more).into_vec());
        next.push((key, fragment));
        self.more = next.into_boxed_slice();
    }
}

/// All records stored under one 32-byte SHA-256 digest. The first record lives inline in the
/// heap-boxed bucket; additional records live in an exact-length boxed slice.
struct Bucket {
    head: Record,
    more: Box<[Record]>,
}

impl Bucket {
    fn find(&self, blob: &BlobId, name: &str, part_bytes: u64) -> Option<&Record> {
        if self.head.is(blob, name, part_bytes) {
            return Some(&self.head);
        }
        self.more.iter().find(|r| r.is(blob, name, part_bytes))
    }

    fn find_mut(&mut self, blob: &BlobId, name: &str, part_bytes: u64) -> Option<&mut Record> {
        if self.head.is(blob, name, part_bytes) {
            return Some(&mut self.head);
        }
        self.more.iter_mut().find(|r| r.is(blob, name, part_bytes))
    }

    fn push_record(&mut self, record: Record) {
        observation_contract! {
            rules: "-";
            collections: "type.Vec*1";
            scope: "exact-sized overflow record storage in PartCache";
            loss: "none";
            fallback: "retains all stored records without spare capacity";
            package_loss: "independent";
        }

        let mut next = Vec::with_capacity(self.more.len().saturating_add(1));
        next.extend(std::mem::take(&mut self.more).into_vec());
        next.push(record);
        self.more = next.into_boxed_slice();
    }
}

/// The full identity of one cached fragment.
#[derive(Clone, PartialEq, Eq, Hash)]
struct Identity {
    blob: BlobId,
    name: String,
    part_bytes: u64,
    key: FragKey,
}

impl Identity {
    /// Storage retained by one identity, including its owned name allocation, or `None` if the
    /// sum overflows `usize`.
    fn checked_weight(&self) -> Option<usize> {
        std::mem::size_of::<Self>().checked_add(self.name.capacity())
    }

    /// Storage retained by one identity, including its owned name allocation.
    fn weight(&self) -> usize {
        std::mem::size_of::<Self>().saturating_add(self.name.capacity())
    }
}

/// The cache's mutable state.
#[derive(Default)]
struct State {
    records: HashMap<[u8; 32], Box<Bucket>>,
    /// Identities some validation has claimed and is scanning now; a concurrent validation that
    /// needs one waits for it rather than scanning the same part again.
    in_flight: HashSet<Identity>,
    /// Charged weight of all stored buckets, records, names, overflow slices, and fragments.
    entries_weight: usize,
    /// Charged weight of the `records` hash table's own allocation.
    table_weight: usize,
    /// Conservative bucket count of `in_flight`'s backing hash table. Never decreases on removal;
    /// cleared only when `in_flight` becomes empty and is replaced with `HashSet::new()`.
    in_flight_buckets: usize,
    /// Budget promised to outstanding claims (released when each settles).
    reserved: usize,
    stats: PartCacheStats,
}

impl State {
    /// Total currently charged retained heap across stored entries, hash table, and `in_flight`
    /// spare capacity (live `in_flight` elements are charged inside `reserved`), or `None` if the
    /// sum overflows `usize`.
    fn retained_weight(&self) -> Option<usize> {
        observation_contract! {
            rules: "-";
            collections: "field.in_flight*1";
            scope: "cache memory accounting across stored entries, hash table, and conservative in-flight table charge";
            loss: "none";
            fallback: "checked arithmetic returns None on overflow so budget checks reject rather than saturate";
            package_loss: "independent";
        }

        let spare = in_flight_spare_bytes(self.in_flight.len(), self.in_flight_buckets)?;
        self.entries_weight.checked_add(self.table_weight)?.checked_add(spare)
    }

    /// The stored fragment for `id`, if any.
    fn find(&self, id: &Identity) -> Option<Arc<Fragment>> {
        observation_contract! {
            rules: "-";
            collections: "field.records*1";
            scope: "exact-key lookup in PartCache; returns only fragments matching every keyed input";
            loss: "none";
            fallback: "cache miss falls back to scanning the part directly";
            package_loss: "independent";
        }

        self.records.get(&id.blob.digest)?.find(&id.blob, &id.name, id.part_bytes)?.find_fragment(&id.key)
    }

    /// Whether `id` is currently claimed by another worker.
    fn is_in_flight(&self, id: &Identity) -> bool {
        observation_contract! {
            rules: "-";
            collections: "field.in_flight*1";
            scope: "single-flight deduplication check in PartCache";
            loss: "none";
            fallback: "returns false when no worker holds a claim";
            package_loss: "independent";
        }

        self.in_flight.contains(id)
    }

    /// Count a hit.
    fn hit(&mut self, skipped_inflate: bool, waited: bool) {
        self.stats.hits = self.stats.hits.saturating_add(1);
        if skipped_inflate {
            self.stats.inflate_skips = self.stats.inflate_skips.saturating_add(1);
        }
        if waited {
            self.stats.waited = self.stats.waited.saturating_add(1);
        }
    }

    /// Store `fragment` for `id` (with `decompressed_len`) if it and any index growth fit beside
    /// the stored allocations and every outstanding reservation. Returns whether it was stored.
    fn admit(&mut self, budget: usize, id: &Identity, decompressed_len: u64, fragment: &Arc<Fragment>) -> bool {
        observation_contract! {
            rules: "-";
            collections: "field.records*5";
            scope: "budget-bounded fragment admission in PartCache, charging actual index and payload allocations";
            loss: "none";
            fallback: "fragments exceeding per-fragment cap or cache budget are rejected without growing index structures";
            package_loss: "independent";
        }

        let frag_weight = fragment.weight();
        let current_used = self.retained_weight().and_then(|w| w.checked_add(self.reserved));

        if let Some(bucket) = self.records.get_mut(&id.blob.digest) {
            if let Some(record) = bucket.find_mut(&id.blob, &id.name, id.part_bytes) {
                if record.find_fragment(&id.key).is_some() {
                    return false;
                }
                let Some(next_entries) =
                    frag_weight.checked_add(std::mem::size_of::<(FragKey, Arc<Fragment>)>()).filter(|&a| a <= FRAGMENT_CAP).and_then(|a| {
                        let total = current_used?.checked_add(a)?;
                        (total <= budget).then_some(self.entries_weight.checked_add(a)?)
                    })
                else {
                    self.stats.rejected = self.stats.rejected.saturating_add(1);
                    return false;
                };
                record.push_fragment(id.key, Arc::clone(fragment));
                self.entries_weight = next_entries;
                self.stats.inserts = self.stats.inserts.saturating_add(1);
                return true;
            }
            let owned_name: Box<str> = id.name.as_str().into();
            let Some(next_entries) = frag_weight
                .checked_add(std::mem::size_of::<Record>())
                .and_then(|n| n.checked_add(owned_name.len()))
                .filter(|&a| a <= FRAGMENT_CAP)
                .and_then(|a| {
                    let total = current_used?.checked_add(a)?;
                    (total <= budget).then_some(self.entries_weight.checked_add(a)?)
                })
            else {
                self.stats.rejected = self.stats.rejected.saturating_add(1);
                return false;
            };
            bucket.push_record(Record {
                blob: id.blob.clone(),
                name: owned_name,
                part_bytes: id.part_bytes,
                decompressed_len,
                head: (id.key, Arc::clone(fragment)),
                more: Box::default(),
            });
            self.entries_weight = next_entries;
            self.stats.inserts = self.stats.inserts.saturating_add(1);
            return true;
        }

        let owned_name: Box<str> = id.name.as_str().into();
        let next_table = hashmap_next_table_bytes::<[u8; 32], Box<Bucket>>(self.records.len(), self.records.capacity());
        let Some((next_entries, next_table_max)) = frag_weight
            .checked_add(std::mem::size_of::<Bucket>())
            .and_then(|n| n.checked_add(owned_name.len()))
            .filter(|&a| a <= FRAGMENT_CAP)
            .and_then(|a| {
                let next_table = next_table?;
                let table_delta = next_table.saturating_sub(self.table_weight);
                let total = current_used?.checked_add(a)?.checked_add(table_delta)?;
                (total <= budget).then_some((self.entries_weight.checked_add(a)?, self.table_weight.max(next_table)))
            })
        else {
            self.stats.rejected = self.stats.rejected.saturating_add(1);
            return false;
        };
        let record = Record {
            blob: id.blob.clone(),
            name: owned_name,
            part_bytes: id.part_bytes,
            decompressed_len,
            head: (id.key, Arc::clone(fragment)),
            more: Box::default(),
        };
        self.records.insert(id.blob.digest, Box::new(Bucket { head: record, more: Box::default() }));
        self.entries_weight = next_entries;
        self.table_weight = self.table_weight.max(hashmap_table_bytes::<[u8; 32], Box<Bucket>>(self.records.capacity()).unwrap_or(next_table_max));
        self.stats.inserts = self.stats.inserts.saturating_add(1);
        true
    }
}

/// The outcome of [`PartCache::lookup_or_claim`].
pub(crate) enum Lookup<'a> {
    /// A stored fragment.
    Hit(Arc<Fragment>),
    /// Nobody has scanned this part and the cache reserved room for its fragment: the caller
    /// scans it and fulfils the claim.
    Claimed(Claim<'a>),
    /// Another validation is scanning this part now; [`PartCache::wait_for`] it.
    InFlight,
}

/// The right and duty to scan one part for the cache, with budget reserved for its fragment.
/// Fulfilling stores the fragment (if it fits); dropping an unfulfilled claim (an abandoned scan,
/// an unwinding panic) releases it. Either way the reservation returns and waiting validations
/// wake: a waiter never outlives its claimant.
pub(crate) struct Claim<'a> {
    cache: &'a PartCache,
    id: Option<Identity>,
    /// Budget reserved for the fragment and both retained identities (including their names).
    reserve: usize,
}

impl Claim<'_> {
    /// Store `fragment` (decompressed from `decompressed_len` bytes) and release the claim and its
    /// reservation. Returns whether the cache stored it.
    pub(crate) fn fulfil(mut self, decompressed_len: u64, fragment: &Arc<Fragment>) -> bool {
        match self.id.take() {
            Some(id) => self.cache.settle(id, self.reserve, Some((decompressed_len, fragment))),
            None => false,
        }
    }
}

impl Drop for Claim<'_> {
    /// Release an unfulfilled claim and its reservation.
    fn drop(&mut self) {
        if let Some(id) = self.id.take() {
            self.cache.settle(id, self.reserve, None);
        }
    }
}

/// Counters describing what a [`PartCache`] did; useful to confirm a batch actually reused work.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PartCacheStats {
    /// Part scans replaced by a cached fragment.
    pub hits: u64,
    /// Of those hits, parts that were also never decompressed or decoded.
    pub inflate_skips: u64,
    /// Fragments stored.
    pub inserts: u64,
    /// Fragments not stored because they or the cache were over budget.
    pub rejected: u64,
    /// Of the hits, those that waited for a concurrent validation's scan of the same part.
    pub waited: u64,
    /// Parts scanned without the cache because no reservation fit for their fragment and identities.
    pub bypassed: u64,
}

/// An in-memory cache of part-scan fragments shared by the validations of one process (for
/// example one batch run). Validating through a cache never changes a [`crate::Report`]: a hit
/// replays the exact emission stream a fresh scan of the same part produces, through the same
/// budgeted accumulator. It only saves the work of decompressing, decoding and scanning repeated
/// parts.
///
/// The cache is safe to share between threads. Its byte budget (256 MiB by default) bounds
/// retained fragments plus pending claim reservations, including both owned identities and names.
/// A part that cannot reserve scans uncached. Active scans may temporarily exceed their
/// reservations, subject to scan limits.
pub struct PartCache {
    state: Mutex<State>,
    /// Signalled whenever an in-flight claim is released.
    settled: Condvar,
    budget: usize,
}

impl Default for PartCache {
    /// An empty cache with the default budget.
    fn default() -> Self {
        PartCache::new()
    }
}

impl PartCache {
    /// An empty cache with the default memory budget (256 MiB).
    pub fn new() -> PartCache {
        PartCache::with_budget(DEFAULT_BUDGET)
    }

    /// An empty cache that stops admitting (and claiming) fragments once their retained weight,
    /// with outstanding reservations (including both identities and names), would exceed `bytes`.
    /// A budget of 0 never claims.
    pub fn with_budget(bytes: usize) -> PartCache {
        PartCache { state: Mutex::new(State::default()), settled: Condvar::new(), budget: bytes }
    }

    /// A snapshot of the cache's counters.
    pub fn stats(&self) -> PartCacheStats {
        self.state.lock().map(|s| s.stats).unwrap_or_default()
    }

    /// The decompressed length recorded for `blob` stored as `name`, when at least one fragment
    /// exists for it (so deferring its decompression can pay off).
    pub(crate) fn decompressed_len(&self, blob: &BlobId, name: &str, part_bytes: u64) -> Option<u64> {
        observation_contract! {
            rules: "-";
            collections: "field.records*1";
            scope: "read-only lookup of recorded decompressed length for deferred-inflate eligibility";
            loss: "none";
            fallback: "None causes normal decompression";
            package_loss: "independent";
        }

        let state = self.state.lock().ok()?;
        let bucket = state.records.get(&blob.digest)?;
        bucket.find(blob, name, part_bytes).map(|r| r.decompressed_len)
    }

    /// The fragment for `blob` stored as `name`, scanned under `key`. `skipped_inflate` records
    /// whether the hit also spared the part's decompression.
    pub(crate) fn lookup(&self, blob: &BlobId, name: &str, part_bytes: u64, key: &FragKey, skipped_inflate: bool) -> Option<Arc<Fragment>> {
        let mut state = self.state.lock().ok()?;
        let found = state.find(&Identity { blob: blob.clone(), name: name.to_string(), part_bytes, key: *key })?;
        state.hit(skipped_inflate, false);
        Some(found)
    }

    /// Look the fragment up; when it is absent and nobody is scanning it, claim it, reserving
    /// `reserve` bytes of budget (clamped to `MIN_RESERVE..=FRAGMENT_CAP`) for its fragment, plus
    /// the storage of both retained identities and their owned names until released. `None` —
    /// the caller scans without the cache — when no such reservation fits beside the stored
    /// fragments, index allocations, and other reservations, or the cache's lock is poisoned.
    pub(crate) fn lookup_or_claim(&self, blob: &BlobId, name: &str, part_bytes: u64, key: &FragKey, reserve: usize) -> Option<Lookup<'_>> {
        observation_contract! {
            rules: "-";
            collections: "field.in_flight*4";
            scope: "single-flight lookup/claim with upfront budget reservation in PartCache";
            loss: "none";
            fallback: "returns None on budget exhaustion so caller scans uncached";
            package_loss: "independent";
        }

        let id = Identity { blob: blob.clone(), name: name.to_string(), part_bytes, key: *key };
        let mut state = self.state.lock().ok()?;
        if let Some(found) = state.find(&id) {
            state.hit(false, false);
            return Some(Lookup::Hit(found));
        }
        if state.is_in_flight(&id) {
            return Some(Lookup::InFlight);
        }
        let in_flight = id.clone();
        let Some(reserve) = id
            .checked_weight()
            .and_then(|w| reserve.clamp(MIN_RESERVE, FRAGMENT_CAP).checked_add(w))
            .and_then(|n| n.checked_add(in_flight.checked_weight()?))
        else {
            state.stats.bypassed = state.stats.bypassed.saturating_add(1);
            return None;
        };
        let next_in_flight = in_flight_next_spare_bytes(state.in_flight.len(), state.in_flight.capacity(), state.in_flight_buckets);
        let Some((next_buckets, next_reserved)) = next_in_flight.and_then(|(next_buckets, next_spare)| {
            let next_reserved = state.reserved.checked_add(reserve)?;
            let next_total = state.entries_weight.checked_add(state.table_weight)?.checked_add(next_spare)?.checked_add(next_reserved)?;
            (next_total <= self.budget).then_some((next_buckets, next_reserved))
        }) else {
            state.stats.bypassed = state.stats.bypassed.saturating_add(1);
            return None;
        };
        state.reserved = next_reserved;
        state.in_flight.insert(in_flight);
        state.in_flight_buckets = state.in_flight_buckets.max(hashmap_buckets(state.in_flight.capacity()).unwrap_or(next_buckets));
        Some(Lookup::Claimed(Claim { cache: self, id: Some(id), reserve }))
    }

    /// Wait for a part another validation claimed: its fragment once stored, or `None` when the
    /// claim was released without one (the caller then scans the part itself).
    ///
    /// Deadlock freedom: a validation waits only after it has fulfilled or dropped every claim
    /// it holds (see `prepare_scans`), so no waiter is ever waited on.
    pub(crate) fn wait_for(&self, blob: &BlobId, name: &str, part_bytes: u64, key: &FragKey) -> Option<Arc<Fragment>> {
        let id = Identity { blob: blob.clone(), name: name.to_string(), part_bytes, key: *key };
        let mut state = self.state.lock().ok()?;
        loop {
            if let Some(found) = state.find(&id) {
                state.hit(false, true);
                return Some(found);
            }
            if !state.is_in_flight(&id) {
                return None;
            }
            state = self.settled.wait(state).ok()?;
        }
    }

    /// Settle an in-flight claim: return its reservation, store `store`'s fragment if given and it
    /// fits, and release the claim under one lock, then wake every waiter.
    fn settle(&self, id: Identity, reserve: usize, store: Option<(u64, &Arc<Fragment>)>) -> bool {
        observation_contract! {
            rules: "-";
            collections: "field.in_flight*3,type.HashSet*1";
            scope: "atomic claim settlement and reservation release in PartCache";
            loss: "none";
            fallback: "releases claim and wakes waiters even if admission rejects or lock fails";
            package_loss: "independent";
        }

        let stored = match self.state.lock() {
            Ok(mut state) => {
                state.in_flight.remove(&id);
                if state.in_flight.is_empty() {
                    state.in_flight = HashSet::new();
                    state.in_flight_buckets = 0;
                }
                let remaining = id.weight();
                state.reserved = state.reserved.saturating_sub(reserve.saturating_sub(remaining));
                let stored = store.is_some_and(|(len, f)| state.admit(self.budget, &id, len, f));
                drop(id);
                state.reserved = state.reserved.saturating_sub(remaining);
                stored
            }
            Err(_) => false,
        };
        self.settled.notify_all();
        stored
    }
}

/// Recording state for [`TapMode::Capture`].
pub(crate) struct CaptureState {
    pub start: Option<u64>,
    pub len: u64,
    pub broken: bool,
}

/// Verification state for [`TapMode::Verify`].
pub(crate) struct VerifyState {
    pub start: u64,
    pub end: u64,
    pub outside: bool,
}

/// What [`SliceTap`] is currently observing.
#[derive(Default)]
pub(crate) enum TapMode {
    /// Plain pass-through.
    #[default]
    Off,
    /// Observe the exact contiguous byte span `[start, start + len)` read from the slice.
    Capture(CaptureState),
    /// Verify every read falls inside `[start, end)`; any read outside sets `outside = true`.
    Verify(VerifyState),
}

/// A zero-copy read-once span observer/verifier wrapping an immutable `&[u8]` for `ZipArchive`.
///
/// The cache path hashes `&data[start..end]` observed during `by_index_raw` and then verifies in
/// `Verify` mode that decompression via `by_index` reads exclusively from that exact byte span of
/// the same immutable slice — enforcing the read-once identity invariant with zero payload copy.
pub(crate) struct SliceTap<'a> {
    data: &'a [u8],
    pos: u64,
    mode: Rc<Cell<TapMode>>,
}

impl<'a> SliceTap<'a> {
    /// Wrap `data`; the returned handle switches the observation mode.
    pub(crate) fn new(data: &'a [u8]) -> (SliceTap<'a>, Rc<Cell<TapMode>>) {
        let mode = Rc::new(Cell::new(TapMode::Off));
        (SliceTap { data, pos: 0, mode: Rc::clone(&mode) }, mode)
    }

    fn read_in(&mut self, mode: &mut TapMode, buf: &mut [u8]) -> std::io::Result<usize> {
        let before = self.pos;
        let avail = usize::try_from(before).ok().and_then(|off| self.data.get(off..)).unwrap_or(&[]);
        let n = avail.len().min(buf.len());
        if let (Some(dst), Some(src)) = (buf.get_mut(..n), avail.get(..n)) {
            dst.copy_from_slice(src);
        }
        let after = before.saturating_add(n as u64);
        self.pos = after;
        if n > 0 {
            match mode {
                TapMode::Off => {}
                TapMode::Capture(cap) => {
                    match cap.start {
                        None => cap.start = Some(before),
                        Some(s) if s.checked_add(cap.len) == Some(before) => {}
                        _ => cap.broken = true,
                    }
                    if !cap.broken {
                        cap.len = cap.len.saturating_add(n as u64);
                        if cap.len > RAW_CAP {
                            cap.broken = true;
                        }
                    }
                }
                TapMode::Verify(ver) => {
                    if before < ver.start || after > ver.end {
                        ver.outside = true;
                    }
                }
            }
        }
        Ok(n)
    }
}

impl Read for SliceTap<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let mut mode = self.mode.take();
        let result = self.read_in(&mut mode, buf);
        self.mode.set(mode);
        result
    }
}

impl Seek for SliceTap<'_> {
    fn seek(&mut self, to: SeekFrom) -> std::io::Result<u64> {
        let next = match to {
            SeekFrom::Start(n) => Some(n),
            SeekFrom::End(d) => (self.data.len() as u64).checked_add_signed(d),
            SeekFrom::Current(d) => self.pos.checked_add_signed(d),
        };
        let at = next.ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidInput, "seek before the start"))?;
        self.pos = at;
        Ok(at)
    }
}

/// Observe entry `index`'s compressed byte span `(start, end)` in the underlying slice through the
/// tap without copying payload bytes. Returns `None` if the entry is empty, exceeds [`RAW_CAP`],
/// fails to read, or is not one contiguous span.
pub(crate) fn capture_raw_span(zip: &mut zip::ZipArchive<SliceTap<'_>>, index: usize, mode: &Rc<Cell<TapMode>>) -> Option<(u64, u64)> {
    let read = {
        let mut f = zip.by_index_raw(index).ok()?;
        mode.set(TapMode::Capture(CaptureState { start: None, len: 0, broken: false }));
        std::io::copy(&mut (&mut f).take(RAW_CAP + 1), &mut std::io::sink())
    };
    match (read, mode.take()) {
        (Ok(n), TapMode::Capture(cap)) if !cap.broken && n > 0 && n == cap.len => {
            let start = cap.start?;
            let end = start.checked_add(cap.len)?;
            Some((start, end))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Independent lower bound on `in_flight`'s backing table bytes, computed solely from live
    /// element memory addresses (`max_addr - min_addr + size_of::<Identity>()`). Does not consult
    /// `HashSet::capacity()` or any cache accounting field.
    fn in_flight_addr_span_bytes(set: &HashSet<Identity>) -> usize {
        let mut min_addr = usize::MAX;
        let mut max_addr = 0usize;
        for id in set {
            let addr = std::ptr::from_ref(id).addr();
            min_addr = min_addr.min(addr);
            max_addr = max_addr.max(addr);
        }
        if min_addr == usize::MAX { 0 } else { max_addr.saturating_sub(min_addr).saturating_add(std::mem::size_of::<Identity>()) }
    }

    /// Independent lower bound on `records`'s backing table bytes from live key addresses.
    fn records_addr_span_bytes(map: &HashMap<[u8; 32], Box<Bucket>>) -> usize {
        let mut min_addr = usize::MAX;
        let mut max_addr = 0usize;
        for key in map.keys() {
            let addr = std::ptr::from_ref(key).addr();
            min_addr = min_addr.min(addr);
            max_addr = max_addr.max(addr);
        }
        if min_addr == usize::MAX { 0 } else { max_addr.saturating_sub(min_addr).saturating_add(std::mem::size_of::<([u8; 32], Box<Bucket>)>()) }
    }

    /// Independently measure a conservative lower bound on retained bytes using ONLY live element
    /// address spans and stored allocations (zero reliance on `HashSet::capacity()` or hash-table
    /// bucket rounding formulas). Returns `(in_flight_table_lb, cached_roots_bytes, total_lb)`.
    fn independent_retained_lower_bound(state: &State) -> (usize, usize, usize) {
        let in_flight_table_lb = in_flight_addr_span_bytes(&state.in_flight);
        let in_flight_names: usize = state.in_flight.iter().map(|id| id.name.capacity()).sum();
        let records_table_lb = records_addr_span_bytes(&state.records);
        let mut cached_roots_bytes = 0usize;
        let mut stored_entries = 0usize;
        for bucket in state.records.values() {
            stored_entries += std::mem::size_of::<Bucket>();
            stored_entries += bucket.more.len() * std::mem::size_of::<Record>();
            for record in std::iter::once(&bucket.head).chain(bucket.more.iter()) {
                stored_entries += record.name.len();
                stored_entries += record.more.len() * std::mem::size_of::<(FragKey, Arc<Fragment>)>();
                for (_, frag) in std::iter::once(&record.head).chain(record.more.iter()) {
                    cached_roots_bytes += frag.root_element.as_ref().map_or(0, CachedRoot::heap_capacity);
                    stored_entries += frag.weight();
                }
            }
        }
        let total_lb = in_flight_table_lb + in_flight_names + records_table_lb + stored_entries;
        (in_flight_table_lb, cached_roots_bytes, total_lb)
    }

    /// Independently measure the cache state's retained heap bytes directly from its live
    /// container allocations and live element address spans, without reading `entries_weight` or
    /// `table_weight` and without trusting `HashSet::capacity()` alone across removals.
    fn measure_state_retained_bytes(state: &State) -> usize {
        let mut total = 0usize;
        // 1. HashMap bucket table allocation (power-of-two buckets × (entry + ctrl byte) + group),
        // bounded below by the live key address span.
        let cap = state.records.capacity();
        let records_cap_buckets = if cap == 0 {
            0
        } else if cap < 4 {
            4
        } else {
            (cap * 8).div_ceil(7).next_power_of_two()
        };
        let records_span = records_addr_span_bytes(&state.records);
        let records_span_slots = records_span.div_ceil(std::mem::size_of::<([u8; 32], Box<Bucket>)>());
        let records_span_buckets = if records_span_slots == 0 { 0 } else { records_span_slots.max(4).next_power_of_two() };
        let records_buckets = records_cap_buckets.max(records_span_buckets);
        if records_buckets > 0 {
            let entry_bytes = records_buckets * std::mem::size_of::<([u8; 32], Box<Bucket>)>();
            let align = std::mem::align_of::<([u8; 32], Box<Bucket>)>().max(16);
            let data_padded = entry_bytes.div_ceil(align) * align;
            total += (data_padded + records_buckets + align).max(records_span);
        }
        // 2. Every Box<Bucket>, Record, overflow slice, owned name, and Arc<Fragment>.
        for bucket in state.records.values() {
            total += std::mem::size_of::<Bucket>();
            total += bucket.more.len() * std::mem::size_of::<Record>();
            for record in std::iter::once(&bucket.head).chain(bucket.more.iter()) {
                total += record.name.len();
                total += record.more.len() * std::mem::size_of::<(FragKey, Arc<Fragment>)>();
                for (_, frag) in std::iter::once(&record.head).chain(record.more.iter()) {
                    // ArcInner<Fragment> header (2 × usize) + Fragment + every heap allocation.
                    total += frag.weight();
                }
            }
        }
        // 3. `in_flight` HashSet backing allocation and every retained `Identity` name.
        // Removals leave tombstones that can shrink `HashSet::capacity()` while the backing array
        // stays allocated, so combine reported capacity with the live element address span.
        let in_flight_cap = state.in_flight.capacity();
        let cap_buckets = if in_flight_cap == 0 {
            0
        } else if in_flight_cap < 4 {
            4
        } else {
            (in_flight_cap * 8).div_ceil(7).next_power_of_two()
        };
        let span_bytes = in_flight_addr_span_bytes(&state.in_flight);
        let span_slots = span_bytes.div_ceil(std::mem::size_of::<Identity>());
        let span_buckets = if span_slots == 0 { 0 } else { span_slots.max(4).next_power_of_two() };
        let buckets = cap_buckets.max(span_buckets);
        if buckets > 0 {
            let entry_bytes = buckets * std::mem::size_of::<Identity>();
            let align = std::mem::align_of::<Identity>().max(16);
            let data_padded = entry_bytes.div_ceil(align) * align;
            total += (data_padded + buckets + align).max(span_bytes);
        }
        for id in &state.in_flight {
            total += id.name.capacity();
        }
        total
    }

    impl PartCache {
        /// Whether this exact fragment is retained in the cache, whose stored allocations are
        /// fully charged and whose total charge (including pending claims) stays within budget.
        pub(crate) fn retains_charged(&self, fragment: &Arc<Fragment>) -> bool {
            self.state.lock().is_ok_and(|state| {
                let mut retained = false;
                for bucket in state.records.values() {
                    for record in std::iter::once(&bucket.head).chain(bucket.more.iter()) {
                        for (_, f) in std::iter::once(&record.head).chain(record.more.iter()) {
                            retained |= Arc::ptr_eq(f, fragment);
                        }
                    }
                }
                let Some(retained_weight) = state.retained_weight() else {
                    return false;
                };
                let measured = measure_state_retained_bytes(&state);
                let live_in_flight = state.in_flight.iter().map(Identity::weight).sum::<usize>();
                retained
                    && retained_weight.checked_add(live_in_flight).is_some_and(|bound| measured <= bound)
                    && retained_weight.checked_add(state.reserved).is_some_and(|total| total <= self.budget)
            })
        }

        /// Store `fragment` for `blob` stored as `name`, scanned under `key`, outside the claim
        /// protocol (tests).
        pub(crate) fn insert(
            &self,
            blob: &BlobId,
            name: &str,
            part_bytes: u64,
            decompressed_len: u64,
            key: FragKey,
            fragment: &Arc<Fragment>,
        ) -> bool {
            let id = Identity { blob: blob.clone(), name: name.to_string(), part_bytes, key };
            self.state.lock().is_ok_and(|mut state| state.admit(self.budget, &id, decompressed_len, fragment))
        }
    }

    #[test]
    /// The tap captures one contiguous byte span without copying, verifies in-span reads, and
    /// flags any read that leaves the captured span.
    fn slice_tap_capture_verify_and_outside_reads() {
        let data: Vec<u8> = (0..=255u8).cycle().take(4096).collect();
        let (mut tap, mode) = SliceTap::new(&data);
        tap.seek(SeekFrom::Start(100)).unwrap();
        mode.set(TapMode::Capture(CaptureState { start: None, len: 0, broken: false }));
        let mut buf = vec![0u8; 300];
        tap.read_exact(&mut buf).unwrap();
        assert_eq!(buf, data[100..400]);
        let captured = mode.take();
        assert!(matches!(captured, TapMode::Capture(CaptureState { start: Some(100), len: 300, broken: false })));

        // Reads inside [100, 400) verify cleanly.
        mode.set(TapMode::Verify(VerifyState { start: 100, end: 400, outside: false }));
        tap.seek(SeekFrom::Start(150)).unwrap();
        let mut got = vec![0u8; 50];
        tap.read_exact(&mut got).unwrap();
        assert_eq!(got, data[150..200]);
        tap.seek(SeekFrom::Current(10)).unwrap();
        let mut one = [0u8; 1];
        tap.read_exact(&mut one).unwrap();
        assert_eq!(one[0], data[210]);
        assert!(matches!(mode.take(), TapMode::Verify(VerifyState { outside: false, .. })));

        // A read past the span flags outside = true.
        mode.set(TapMode::Verify(VerifyState { start: 100, end: 400, outside: false }));
        tap.seek(SeekFrom::Start(400)).unwrap();
        tap.read_exact(&mut one).unwrap();
        assert!(matches!(mode.take(), TapMode::Verify(VerifyState { outside: true, .. })));
    }

    #[test]
    /// A capture whose reads are not one contiguous run is broken.
    fn slice_tap_capture_rejects_a_gap() {
        let data = vec![1u8; 64];
        let (mut tap, mode) = SliceTap::new(&data);
        tap.seek(SeekFrom::Start(0)).unwrap();
        mode.set(TapMode::Capture(CaptureState { start: None, len: 0, broken: false }));
        let mut b = [0u8; 4];
        tap.read_exact(&mut b).unwrap();
        tap.seek(SeekFrom::Start(10)).unwrap();
        tap.read_exact(&mut b).unwrap();
        assert!(matches!(mode.take(), TapMode::Capture(CaptureState { broken: true, .. })));
    }

    /// An empty fragment, for exercising the claim protocol.
    fn empty_fragment() -> Fragment {
        Fragment {
            scan: crate::scan::scan_part("x.xml", "<a/>", PartRole::default(), &mut crate::Acc::with_limits(Limits::default())),
            journal: Vec::new(),
            incomplete: false,
            dml_coordinate_extra: 0,
            invalid_char: None,
            doctype: None,
            root_element: None,
        }
    }

    #[test]
    /// A second validation that needs a claimed part waits and receives the claimant's fragment;
    /// one whose claimant abandons the scan wakes with `None` and scans for itself. Neither hangs.
    fn claims_publish_to_waiters_and_release_on_drop() {
        let cache = PartCache::new();
        let limits = Limits::default();
        let key = FragKey::new(PartRole::default(), &limits, false);
        for fulfil in [true, false] {
            let blob = BlobId::of(if fulfil { b"one" } else { b"two" }, zip::CompressionMethod::Stored, 0);
            let Some(Lookup::Claimed(claim)) = cache.lookup_or_claim(&blob, "p.xml", 1, &key, 0) else { panic!("first sight claims") };
            assert!(matches!(cache.lookup_or_claim(&blob, "p.xml", 1, &key, 0), Some(Lookup::InFlight)));
            std::thread::scope(|s| {
                let waiter = s.spawn(|| cache.wait_for(&blob, "p.xml", 1, &key).is_some());
                std::thread::sleep(std::time::Duration::from_millis(20));
                if fulfil {
                    claim.fulfil(3, &Arc::new(empty_fragment()));
                } else {
                    drop(claim);
                }
                assert_eq!(waiter.join().unwrap(), fulfil);
            });
            let after = cache.lookup_or_claim(&blob, "p.xml", 1, &key, 0);
            assert_eq!(matches!(after, Some(Lookup::Hit(_))), fulfil);
        }
    }

    #[test]
    /// A claim reserves budget before its part is scanned, and settling releases it.
    fn claims_reserve_budget_before_scanning() {
        let limits = Limits::default();
        let key = FragKey::new(PartRole::default(), &limits, false);
        let blob = |b: &[u8]| BlobId::of(b, zip::CompressionMethod::Stored, 0);
        let none = PartCache::with_budget(0);
        assert!(none.lookup_or_claim(&blob(b"a"), "a.xml", 1, &key, 0).is_none());
        assert_eq!(none.stats().bypassed, 1);

        let two =
            PartCache::with_budget(2 * (MIN_RESERVE + 2 * (std::mem::size_of::<Identity>() + "a.xml".len())) + in_flight_spare_bytes(2, 4).unwrap());
        let Some(Lookup::Claimed(a)) = two.lookup_or_claim(&blob(b"a"), "a.xml", 1, &key, 0) else { panic!("room for one") };
        let Some(Lookup::Claimed(b)) = two.lookup_or_claim(&blob(b"b"), "b.xml", 1, &key, 0) else { panic!("room for two") };
        assert!(two.lookup_or_claim(&blob(b"c"), "c.xml", 1, &key, 0).is_none());
        assert!(two.lookup_or_claim(&blob(b"d"), "d.xml", 1, &key, 1 << 30).is_none());
        drop(a);
        let Some(Lookup::Claimed(c)) = two.lookup_or_claim(&blob(b"c"), "c.xml", 1, &key, 0) else { panic!("dropped claim returns its reservation") };
        assert!(b.fulfil(1, &Arc::new(empty_fragment())));
        drop(c);
        let state = two.state.lock().unwrap();
        assert_eq!(state.reserved, 0);
        assert!(state.in_flight.is_empty());
        assert_eq!(state.in_flight.capacity(), 0);
        assert_eq!((state.stats.inserts, state.stats.bypassed), (1, 2));
    }

    #[test]
    /// Long names alone exhaust a positive budget while claims are pending, even with tiny XML.
    fn pending_long_names_exhaust_the_claim_budget() {
        let cache = PartCache::with_budget(1 << 20);
        let key = FragKey::new(PartRole::default(), &Limits::default(), false);
        let blob = BlobId::of(b"<r/>", zip::CompressionMethod::Stored, 0);
        let mut claims = Vec::new();
        for i in 0..256 {
            let name = format!("{i:03}{}.xml", "n".repeat(60 << 10));
            match cache.lookup_or_claim(&blob, &name, 4, &key, 4) {
                Some(Lookup::Claimed(claim)) => claims.push(claim),
                None => {}
                _ => panic!("distinct names cannot hit or wait"),
            }
        }
        assert!(!claims.is_empty());
        assert!(cache.stats().bypassed > 0);
        {
            let state = cache.state.lock().unwrap();
            let identities = state.in_flight.iter().chain(claims.iter().filter_map(|c| c.id.as_ref()));
            let retained = identities.map(|id| std::mem::size_of::<Identity>() + id.name.capacity()).sum::<usize>();
            assert!(retained <= state.reserved);
            assert!(state.retained_weight().unwrap().checked_add(state.reserved).is_some_and(|total| total <= cache.budget));
            assert_eq!(state.in_flight.len(), claims.len());
        }
        drop(claims);
        let state = cache.state.lock().unwrap();
        assert_eq!(state.reserved, 0);
        assert!(state.in_flight.is_empty());
        assert_eq!(state.in_flight.capacity(), 0);
    }

    #[test]
    /// Claim identities are released and uncharged on fulfilment, rejection, drop and unwind.
    fn claim_identity_charges_release_on_every_exit() {
        let key = FragKey::new(PartRole::default(), &Limits::default(), false);
        let blob = BlobId::of(b"<r/>", zip::CompressionMethod::Stored, 0);
        let name = format!("{}.xml", "n".repeat(60 << 10));
        for exit in 0..4 {
            let cache = PartCache::with_budget(256 << 10);
            let Some(Lookup::Claimed(claim)) = cache.lookup_or_claim(&blob, &name, 4, &key, 4) else { panic!("one claim fits") };
            assert!(cache.state.lock().unwrap().reserved >= 2 * name.len() + MIN_RESERVE);
            match exit {
                0 => assert!(claim.fulfil(4, &Arc::new(empty_fragment()))),
                1 => {
                    let mut oversized = empty_fragment();
                    oversized.invalid_char = Some("x".repeat(256 << 10));
                    assert!(!claim.fulfil(4, &Arc::new(oversized)));
                }
                2 => drop(claim),
                _ => assert!(
                    std::panic::catch_unwind(|| {
                        let _claim = claim;
                        panic!("abandon the scan while unwinding");
                    })
                    .is_err()
                ),
            }
            let state = cache.state.lock().unwrap();
            assert_eq!(state.reserved, 0, "exit {exit}");
            assert!(state.in_flight.is_empty(), "exit {exit}");
            assert_eq!(state.in_flight.capacity(), 0, "exit {exit}");
            assert_eq!(state.stats.inserts, u64::from(exit == 0));
            assert!(state.retained_weight().unwrap() <= cache.budget);
        }
    }

    #[test]
    /// The budget charges retained capacity, not logical length.
    fn retained_capacity_is_charged() {
        let limits = Limits::default();
        let key = FragKey::new(PartRole::default(), &limits, false);
        let blob = BlobId::of(b"prefixes", zip::CompressionMethod::Stored, 0);
        let bloated = |slots: usize| {
            let mut f = empty_fragment();
            let mut v = Vec::with_capacity(slots);
            v.push("q".to_string());
            f.scan.unknown_prefixes = v;
            Arc::new(f)
        };
        let small = PartCache::with_budget(1 << 20);
        let mut f = bloated(100_000);
        assert!(!small.insert(&blob, "p.xml", 1, 1, key, &f));
        assert_eq!((small.stats().inserts, small.stats().rejected), (0, 1));
        let roomy = PartCache::new();
        let over_fragment_cap = FRAGMENT_CAP / std::mem::size_of::<String>() + 1;
        assert!(!roomy.insert(&blob, "p.xml", 1, 1, key, &bloated(over_fragment_cap)));
        let original = Arc::get_mut(&mut f).unwrap();
        assert!(original.scan.unknown_prefixes.capacity() >= 100_000);
        original.compact();
        assert!(original.scan.unknown_prefixes.capacity() < 16);
        assert!(small.insert(&blob, "p.xml", 1, 1, key, &f));
    }

    #[test]
    /// Keys differ when any exactly-compared field differs, and digests differ with the bytes.
    fn blob_identity_separates_every_field() {
        let a = BlobId::of(b"abc", zip::CompressionMethod::Stored, 1);
        assert!(a == BlobId::of(b"abc", zip::CompressionMethod::Stored, 1));
        assert!(a != BlobId::of(b"abd", zip::CompressionMethod::Stored, 1));
        assert!(a != BlobId::of(b"abc", zip::CompressionMethod::Deflated, 1));
        assert!(a != BlobId::of(b"abc", zip::CompressionMethod::Stored, 2));
        let limits = Limits::default();
        let k = FragKey::new(PartRole::default(), &limits, false);
        assert!(k != FragKey::new(PartRole::default(), &limits, true));
        assert!(k != FragKey::new(PartRole::Main, &limits, false));
        assert!(k != FragKey::new(PartRole::default(), &Limits { events: 9, ..limits }, false));
        assert!(k != FragKey::new(PartRole::default(), &Limits { notes: 9, ..limits }, false));
        assert!(k == FragKey::new(PartRole::default(), &Limits { total_bytes: 5, ..limits }, false));
    }

    #[test]
    /// Saturating the default 256 MiB cache with hundreds of thousands of small distinct parts must
    /// keep actual retained allocations (hash table + buckets + records + names + fragments +
    /// in-flight buffer) strictly within the default budget.
    fn default_budget_bounds_actual_retained_allocations_under_small_entry_saturation() {
        let cache = PartCache::new();
        let limits = Limits::default();
        let key = FragKey::new(PartRole::default(), &limits, false);
        let template = empty_fragment();
        let mut idx = 0u64;
        loop {
            let mut digest = [0u8; 32];
            digest[..8].copy_from_slice(&idx.to_le_bytes());
            let blob = BlobId { digest, method: zip::CompressionMethod::Deflated, crc32: idx as u32 };
            let name = format!("word/part_{}.xml", idx % 144);
            if let Some(Lookup::Claimed(claim)) = cache.lookup_or_claim(&blob, &name, limits.part_bytes, &key, 64) {
                let _ = claim.fulfil(64, &Arc::new(template.clone()));
            }
            idx += 1;
            if cache.stats().bypassed >= 1000 || idx >= 600_000 {
                break;
            }
        }
        let stats = cache.stats();
        assert!(stats.inserts > 100_000, "cache should admit many small entries before saturating: {stats:?}");
        assert!(stats.bypassed >= 1000, "cache should saturate and bypass excess claims: {stats:?}");
        let state = cache.state.lock().unwrap();
        let actual_retained = measure_state_retained_bytes(&state);
        let charged = state.retained_weight().unwrap();
        assert_eq!(state.reserved, 0);
        assert_eq!(state.in_flight.capacity(), 0);
        assert!(
            actual_retained <= DEFAULT_BUDGET,
            "actual retained allocations ({actual_retained} bytes) exceeded default budget ({DEFAULT_BUDGET} bytes); charged={charged}, table={}, entries={}, records.len()={}, records.cap()={}",
            state.table_weight,
            state.entries_weight,
            state.records.len(),
            state.records.capacity()
        );
        assert!(actual_retained <= charged, "charged weight ({charged}) must conservatively cover actual retained allocations ({actual_retained})");
    }

    #[test]
    /// Multi-record buckets (same digest, distinct names) and multi-key records (same record,
    /// distinct `FragKey`s) charge their exact overflow allocations and never exceed budget.
    fn multi_record_and_multi_key_index_growth_stays_within_budget() {
        let budget = 64 << 10;
        let cache = PartCache::with_budget(budget);
        let limits = Limits::default();
        let shared_blob = BlobId::of(b"<w:p/>", zip::CompressionMethod::Stored, 42);
        let template = empty_fragment();
        // Same digest under multiple names -> exercises Bucket::more.
        for i in 0..200 {
            let name = format!("word/dup_{i:03}.xml");
            let key = FragKey::new(PartRole::default(), &limits, false);
            let _ = cache.insert(&shared_blob, &name, limits.part_bytes, 6, key, &Arc::new(template.clone()));
        }
        // Same digest and name under multiple FragKeys -> exercises Record::more.
        for events in 1..200usize {
            let key = FragKey::new(PartRole::default(), &Limits { events, ..limits }, false);
            let _ = cache.insert(&shared_blob, "word/dup_000.xml", limits.part_bytes, 6, key, &Arc::new(template.clone()));
        }
        let state = cache.state.lock().unwrap();
        let actual_retained = measure_state_retained_bytes(&state);
        let charged = state.retained_weight().unwrap();
        assert!(state.stats.inserts > 0 && state.stats.rejected > 0, "{:?}", state.stats);
        assert!(actual_retained <= budget, "actual {actual_retained} > budget {budget}");
        assert!(actual_retained <= charged, "actual {actual_retained} > charged {charged}");
        assert!(charged <= budget, "charged {charged} > budget {budget}");
    }

    /// Return the indices into `claims` whose corresponding `in_flight` identities occupy the
    /// lowest and highest memory addresses in `state.in_flight`.
    fn extreme_address_claim_indices(state: &State, claims: &[Claim<'_>]) -> (usize, usize) {
        let mut min_entry: Option<(usize, usize)> = None;
        let mut max_entry: Option<(usize, usize)> = None;
        for (idx, claim) in claims.iter().enumerate() {
            let id = claim.id.as_ref().expect("live claim carries identity");
            let stored = state.in_flight.get(id).expect("live claim is in `in_flight`");
            let addr = std::ptr::from_ref(stored).addr();
            if min_entry.is_none_or(|(best, _)| addr < best) {
                min_entry = Some((addr, idx));
            }
            if max_entry.is_none_or(|(best, _)| addr > best) {
                max_entry = Some((addr, idx));
            }
        }
        (min_entry.expect("non-empty claims").1, max_entry.expect("non-empty claims").1)
    }

    /// Build a stored ZIP matching the first three entries of `cache_tests::package("<w:p/>", "",
    /// "", "")` plus `customXml/big.xml` containing `<a xmlns='…'/>` with `ns_len` ASCII `x` bytes.
    fn stored_zip_with_big_custom_xml(ns_len: usize) -> Vec<u8> {
        use std::io::{Cursor, Write};
        use zip::write::SimpleFileOptions;

        const CT_RELS: &str = "application/vnd.openxmlformats-package.relationships+xml";
        const REL: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
        let ct = format!(
            r#"<?xml version="1.0"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="{CT_RELS}"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/word/document.xml" ContentType="{}"/><Override PartName="/word/header1.xml" ContentType=""/><Override PartName="/word/styles.xml" ContentType="{}"/><Override PartName="/word/theme/theme1.xml" ContentType="{}"/><Override PartName="/word/footnotes.xml" ContentType="{}"/></Types>"#,
            crate::package::MAIN_CONTENT_TYPE,
            crate::package::STYLES_CONTENT_TYPE,
            crate::package::THEME_CONTENT_TYPE,
            crate::package::FOOTNOTES_CONTENT_TYPE
        );
        let root = format!(
            r#"<?xml version="1.0"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="{REL}/officeDocument" Target="word/document.xml"/></Relationships>"#
        );
        let document = format!(
            r#"<?xml version="1.0"?><w:document xmlns:w="{}" xmlns:r="{}"><w:body><w:p/><w:sectPr><w:headerReference w:type="default" r:id="rH"/></w:sectPr></w:body></w:document>"#,
            crate::NS_W,
            crate::NS_R
        );
        let big = format!("<a xmlns='{}'/>", "x".repeat(ns_len));
        let entries = [
            ("[Content_Types].xml", ct.into_bytes()),
            ("_rels/.rels", root.into_bytes()),
            ("word/document.xml", document.into_bytes()),
            ("customXml/big.xml", big.into_bytes()),
        ];
        let mut w = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for (name, data) in entries {
            w.start_file(name, SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored)).unwrap();
            w.write_all(&data).unwrap();
        }
        w.finish().unwrap().into_inner()
    }

    /// Assert that live retained allocations stay within both the cache's own conservative charge
    /// and its configured byte budget, measured against both the raw address-distance lower bound
    /// and `measure_state_retained_bytes`. Returns `(table_lb, cached_roots_bytes, total_lb, measured)`.
    fn assert_live_bounds(cache: &PartCache, context: &str) -> (usize, usize, usize, usize) {
        let state = cache.state.lock().unwrap();
        let (table_lb, cached_roots_bytes, total_lb) = independent_retained_lower_bound(&state);
        let measured = measure_state_retained_bytes(&state);
        let live_in_flight: usize = state.in_flight.iter().map(Identity::weight).sum();
        let charged = state.retained_weight().expect("retained weight must fit in usize");
        assert!(
            table_lb + cached_roots_bytes <= cache.budget,
            "{context}: table_lb ({table_lb}) + cached_roots ({cached_roots_bytes}) = {} > budget ({}); cap={}, charged={charged}, reserved={}",
            table_lb + cached_roots_bytes,
            cache.budget,
            state.in_flight.capacity(),
            state.reserved
        );
        assert!(
            total_lb <= cache.budget,
            "{context}: total_lb ({total_lb}) > budget ({}); cap={}, charged={charged}, reserved={}",
            cache.budget,
            state.in_flight.capacity(),
            state.reserved
        );
        assert!(
            charged.checked_add(live_in_flight).is_some_and(|bound| total_lb <= bound),
            "{context}: total_lb ({total_lb}) (table_lb={table_lb}, cap={}) > charged ({charged}) + live_in_flight ({live_in_flight})",
            state.in_flight.capacity()
        );
        assert!(
            measured <= cache.budget && charged.checked_add(live_in_flight).is_some_and(|bound| measured <= bound),
            "{context}: measured ({measured}) exceeded budget ({}) or charged ({charged}) + live_in_flight ({live_in_flight})",
            cache.budget
        );
        assert!(
            charged.checked_add(state.reserved).is_some_and(|total| total <= cache.budget),
            "{context}: charged ({charged}) + reserved ({}) > budget ({})",
            state.reserved,
            cache.budget
        );
        (table_lb, cached_roots_bytes, total_lb, measured)
    }

    /// Assert that all in-flight claims and backing table allocations have been released cleanly.
    fn assert_in_flight_released(cache: &PartCache) {
        let state = cache.state.lock().unwrap();
        let charged = state.retained_weight().expect("retained weight must fit in usize");
        assert_eq!(state.reserved, 0);
        assert!(state.in_flight.is_empty());
        assert_eq!(state.in_flight.capacity(), 0);
        assert_eq!(state.in_flight_buckets, 0);
        assert_eq!(in_flight_addr_span_bytes(&state.in_flight), 0);
        assert!(measure_state_retained_bytes(&state) <= charged);
        assert!(charged <= cache.budget);
    }

    /// Claim `range` distinct identities from `cache`, returning the live claims.
    fn take_distinct_claims<'a>(
        cache: &'a PartCache,
        tag: &str,
        name_prefix: &str,
        method: zip::CompressionMethod,
        range: std::ops::Range<usize>,
        key: &FragKey,
        reserve: usize,
    ) -> Vec<Claim<'a>> {
        let limits = Limits::default();
        let mut claims = Vec::with_capacity(range.len());
        for i in range {
            let blob = BlobId::of(format!("{tag}-{i}").as_bytes(), method, i as u32);
            let name = format!("{name_prefix}{i}.xml");
            let Some(Lookup::Claimed(claim)) = cache.lookup_or_claim(&blob, &name, limits.part_bytes, key, reserve) else {
                panic!("claim {tag}-{i} should fit in budget {}", cache.budget);
            };
            claims.push(claim);
        }
        claims
    }

    /// Keep the two claims occupying the lowest and highest addresses in `in_flight`; drop or
    /// fulfil the rest according to `settle_rest`.
    fn keep_extreme_claims<'a>(cache: &'a PartCache, claims: Vec<Claim<'a>>, mut settle_rest: impl FnMut(Claim<'a>)) -> Vec<Claim<'a>> {
        let (lo_idx, hi_idx) = {
            let state = cache.state.lock().unwrap();
            extreme_address_claim_indices(&state, &claims)
        };
        assert_ne!(lo_idx, hi_idx);
        let mut survivors = Vec::with_capacity(2);
        for (idx, claim) in claims.into_iter().enumerate() {
            if idx == lo_idx || idx == hi_idx {
                survivors.push(claim);
            } else {
                settle_rest(claim);
            }
        }
        survivors
    }

    #[test]
    /// Holding, partially draining, performing an intervening claim/admission, and fully settling
    /// thousands of simultaneous claims in the `HashSet`-backed in-flight table keeps actual
    /// retained heap strictly within charged weight and releases back to zero.
    fn many_concurrent_claims_stay_budgeted_and_release_cleanly() {
        let cache = PartCache::new();
        let limits = Limits::default();
        let key = FragKey::new(PartRole::default(), &limits, false);
        let template = Arc::new(empty_fragment());
        let count = 2_000usize;
        let mut claims = take_distinct_claims(&cache, "part", "customXml/item", zip::CompressionMethod::Deflated, 0..count, &key, 64);

        // Every outstanding claim reports InFlight without allocating extra entries.
        for i in 0..count {
            let blob = BlobId::of(format!("part-{i}").as_bytes(), zip::CompressionMethod::Deflated, i as u32);
            let name = format!("customXml/item{i}.xml");
            assert!(matches!(cache.lookup_or_claim(&blob, &name, limits.part_bytes, &key, 64), Some(Lookup::InFlight)));
        }
        let (table_lb_2k, _, _, _) = assert_live_bounds(&cache, "2000 live claims");
        assert!(table_lb_2k > 0);
        assert_eq!(cache.state.lock().unwrap().in_flight.len(), count);

        // Fill the same 4,096-bucket table to its 7/8 load threshold (3,584 entries) so partial
        // removals leave deleted tombstones that shrink `HashSet::capacity()` while the 4,096-
        // bucket allocation stays live.
        let full_count = 3_584usize;
        claims.extend(take_distinct_claims(&cache, "part", "customXml/item", zip::CompressionMethod::Deflated, count..full_count, &key, 64));
        let table_lb_before = {
            let state = cache.state.lock().unwrap();
            assert_eq!(state.in_flight.len(), full_count);
            in_flight_addr_span_bytes(&state.in_flight)
        };
        let min_full_span = full_count * std::mem::size_of::<Identity>();
        assert!(table_lb_before >= min_full_span, "expected pre-drain address span >= {min_full_span} B, got {table_lb_before} B");

        // Partially settle: fulfil 3,582 claims while keeping the two extreme-address claims live.
        let survivors = keep_extreme_claims(&cache, claims, |claim| assert!(claim.fulfil(64, &template)));
        let (table_lb, _, _, _) = assert_live_bounds(&cache, "partially drained 4096-bucket table");
        {
            let state = cache.state.lock().unwrap();
            assert_eq!(state.in_flight.len(), 2);
            assert!(
                state.in_flight.capacity() < full_count / 2,
                "expected tombstones to shrink cap below {}, got {}",
                full_count / 2,
                state.in_flight.capacity()
            );
            assert_eq!(table_lb, table_lb_before, "expected surviving address span to preserve the full pre-drain span");
            assert!(
                table_lb >= min_full_span,
                "expected surviving address span >= {min_full_span} B ({full_count} × size_of::<Identity>()), got {table_lb} B"
            );
        }

        // Intervening claim and fulfilment while the two extreme claims stay live.
        let extra_blob = BlobId::of(b"intervening-part", zip::CompressionMethod::Deflated, 999_999);
        let Some(Lookup::Claimed(extra)) = cache.lookup_or_claim(&extra_blob, "customXml/intervening.xml", limits.part_bytes, &key, 64) else {
            panic!("intervening claim should fit in default budget");
        };
        assert!(extra.fulfil(64, &template));
        assert_live_bounds(&cache, "after intervening claim/fulfil");

        for claim in survivors {
            assert!(claim.fulfil(64, &template));
        }
        assert_in_flight_released(&cache);
        assert_eq!(cache.stats().inserts, (full_count + 1) as u64);
    }

    #[test]
    /// Partial settlement followed by intervening fragment admission must stay strictly within a
    /// 2 MiB budget when measured against an independent address-distance allocation lower bound.
    fn partial_settlement_intervening_admission_stays_within_budget() {
        let budget = 2 << 20;
        let cache = PartCache::with_budget(budget);
        let limits = Limits::default();
        let key = FragKey::new(PartRole::default(), &limits, false);

        // 1. Take 448 distinct claims (fills a 512-bucket HashSet), keep the two claims occupying
        //    the lowest and highest addresses in `in_flight`, and drop the other 446.
        let claims = take_distinct_claims(&cache, "claim", "p", zip::CompressionMethod::Stored, 0..448, &key, 64);
        let table_lb_before = {
            let state = cache.state.lock().unwrap();
            assert_eq!(state.in_flight.len(), 448);
            in_flight_addr_span_bytes(&state.in_flight)
        };
        let min_full_span = 448 * std::mem::size_of::<Identity>();
        assert!(table_lb_before >= min_full_span, "expected pre-drain address span >= {min_full_span} B, got {table_lb_before} B");
        let survivors = keep_extreme_claims(&cache, claims, drop);

        // The surviving span is asserted at the instant of draining, before any intervening
        // insertion: deleting only interior entries preserves both endpoints, so the two
        // survivors span the full pre-drain span. (An intervening insertion can rehash the set
        // in place and move the survivors closer together while the allocation stays charged,
        // so the span is not a valid post-validation invariant.)
        {
            let state = cache.state.lock().unwrap();
            assert_eq!(state.in_flight.len(), 2);
            let surviving_span = in_flight_addr_span_bytes(&state.in_flight);
            assert_eq!(surviving_span, table_lb_before, "expected surviving address span to preserve the full pre-drain span");
            assert!(
                surviving_span >= min_full_span,
                "expected surviving address span >= {min_full_span} B (448 × size_of::<Identity>()), got {surviving_span} B"
            );
        }

        // 2. Validate a package with a 2,052,096-byte XML namespace in `customXml/big.xml` while
        //    holding the two surviving claims.
        let zip = stored_zip_with_big_custom_xml(2_052_096);
        let cached_report = crate::validate_bytes_with_cache(&zip, &cache);
        let plain_report = crate::validate_bytes(&zip);
        assert_eq!(serde_json::to_string(&cached_report).unwrap(), serde_json::to_string(&plain_report).unwrap());

        // 3. Check the independent address-distance allocation bound while the two claims are live.
        assert_live_bounds(&cache, "after validate_bytes_with_cache with 2 live claims");
        {
            let state = cache.state.lock().unwrap();
            assert_eq!(state.in_flight.len(), 2);
            assert!(state.in_flight_buckets >= 512, "conservative bucket charge must not shrink: {}", state.in_flight_buckets);
            assert!(state.stats.bypassed >= 1, "oversized reservation must bypass while 512-bucket table is live: {:?}", state.stats);
        }

        // 4. Also exercise the fragment-admission gate (`State::admit`) directly while the two
        //    claims remain live: a small reservation succeeds, but fulfilling it with a
        //    2,052,096-byte root-string fragment must be rejected rather than spending phantom
        //    table savings.
        let mut big_frag = empty_fragment();
        big_frag.root_element = Some(CachedRoot::Resolved("x".repeat(2_052_096), "a".to_string()));
        big_frag.compact();
        let big_frag = Arc::new(big_frag);
        let big_blob = BlobId::of(b"small-compressed-big-root", zip::CompressionMethod::Deflated, 777);
        let Some(Lookup::Claimed(small_claim)) = cache.lookup_or_claim(&big_blob, "customXml/big-admit.xml", limits.part_bytes, &key, 64) else {
            panic!("small reservation should fit beside two surviving claims");
        };
        assert!(!small_claim.fulfil(2_052_111, &big_frag), "fragment admission must reject oversized fragment while 512-bucket table is live");
        assert!(!cache.insert(&big_blob, "customXml/big-admit.xml", limits.part_bytes, 2_052_111, key, &big_frag));
        assert_live_bounds(&cache, "after direct State::admit rejections with 2 live claims");
        assert!(cache.stats().rejected >= 2, "expected both admission paths to reject: {:?}", cache.stats());

        // 5. Releasing the final two claims frees the backing table so the big fragment can now be
        //    admitted cleanly within the same 2 MiB budget.
        drop(survivors);
        assert_in_flight_released(&cache);
        let after_report = crate::validate_bytes_with_cache(&zip, &cache);
        assert_eq!(serde_json::to_string(&after_report).unwrap(), serde_json::to_string(&plain_report).unwrap());
        let (_, cached_roots_after, _, _) = assert_live_bounds(&cache, "after releasing claims and re-validating");
        assert!(cached_roots_after >= 2_052_096, "big fragment should admit once backing table is released: {cached_roots_after}");
    }

    /// Fill `cache` with compacted filler fragments until at most `target_headroom` bytes of free
    /// budget remain (leaving `> target_headroom - 8 KiB` for small reservations).
    fn tighten_budget_headroom(cache: &PartCache, target_headroom: usize, key: FragKey) {
        let limits = Limits::default();
        let mut filler_idx = 0u32;
        loop {
            let remaining = {
                let state = cache.state.lock().unwrap();
                cache.budget.saturating_sub(state.retained_weight().unwrap().checked_add(state.reserved).unwrap())
            };
            if remaining <= target_headroom {
                break;
            }
            let pad = (remaining - (target_headroom - (4 << 10))).min(256 << 10);
            let mut frag = empty_fragment();
            frag.root_element = Some(CachedRoot::Resolved("f".repeat(pad), "a".to_string()));
            frag.compact();
            let blob = BlobId::of(format!("filler-{filler_idx}").as_bytes(), zip::CompressionMethod::Stored, filler_idx);
            if !cache.insert(&blob, &format!("fill{filler_idx}.xml"), limits.part_bytes, pad as u64, key, &Arc::new(frag)) {
                break;
            }
            filler_idx += 1;
        }
    }

    #[test]
    /// Partial settlement followed by intervening reservations must not spend phantom table
    /// savings when filling the rest of the cache budget.
    fn partial_settlement_intervening_reservations_stay_within_budget() {
        let budget = 2 << 20;
        let cache = PartCache::with_budget(budget);
        let limits = Limits::default();
        let key = FragKey::new(PartRole::default(), &limits, false);

        let claims = take_distinct_claims(&cache, "res-a", "a", zip::CompressionMethod::Stored, 0..448, &key, 64);
        let mut live = keep_extreme_claims(&cache, claims, drop);

        // Request large reservations to spend every remaining byte of budget without doubling the
        // 512-bucket table, testing that `lookup_or_claim` cannot spend phantom savings.
        for j in 0..32usize {
            let blob = BlobId::of(format!("intervene-a-{j}").as_bytes(), zip::CompressionMethod::Stored, 10_000 + j as u32);
            if let Some(Lookup::Claimed(claim)) = cache.lookup_or_claim(&blob, &format!("b{j}.xml"), limits.part_bytes, &key, 128 << 10) {
                live.push(claim);
            }
            assert_live_bounds(&cache, &format!("intervening reservation step {j}"));
        }
        assert!(cache.stats().bypassed > 0, "intervening reservations must hit the budget ceiling");
        drop(live);
        assert_in_flight_released(&cache);
    }

    #[test]
    /// When tombstones exhaust `growth_left` (`len == cap`) in a partially drained 512-bucket
    /// table, `lookup_or_claim` must charge potential doubling from `in_flight_buckets` (512 ->
    /// 1024) rather than doubling `cap`, bypassing claims that would otherwise blow the budget.
    fn partial_settlement_tombstone_growth_stays_within_budget() {
        let budget = 2 << 20;
        let cache = PartCache::with_budget(budget);
        let limits = Limits::default();
        let key = FragKey::new(PartRole::default(), &limits, false);

        let claims = take_distinct_claims(&cache, "res-b", "g", zip::CompressionMethod::Stored, 0..448, &key, 64);
        let (lo_idx, hi_idx) = {
            let state = cache.state.lock().unwrap();
            extreme_address_claim_indices(&state, &claims)
        };
        let mut live: Vec<Claim<'_>> = Vec::with_capacity(260);
        for (idx, claim) in claims.into_iter().enumerate() {
            if idx == lo_idx || idx == hi_idx || (live.len() < 220 && idx % 2 == 0) {
                live.push(claim);
            } else {
                drop(claim);
            }
        }
        // Refill until `len == cap` (zero growth_left) while the 512-bucket table holds tombstones.
        for refill in 0..256u32 {
            let at_cap = {
                let state = cache.state.lock().unwrap();
                state.in_flight.len() >= state.in_flight.capacity()
            };
            if at_cap {
                break;
            }
            let blob = BlobId::of(format!("refill-{refill}").as_bytes(), zip::CompressionMethod::Stored, 20_000 + refill);
            let Some(Lookup::Claimed(claim)) = cache.lookup_or_claim(&blob, &format!("r{refill}.xml"), limits.part_bytes, &key, 64) else {
                panic!("refill claim {refill} should fit");
            };
            live.push(claim);
        }
        {
            let state = cache.state.lock().unwrap();
            assert_eq!(state.in_flight.len(), state.in_flight.capacity(), "expected zero growth_left before doubling test");
            assert_eq!(state.in_flight_buckets, 512, "expected 512-bucket table before doubling test");
        }
        // Leave <= 24 KiB headroom: enough for one claim reserve (~4.3 KiB), not enough for a
        // 512 -> 1024 bucket doubling (~62 KiB).
        tighten_budget_headroom(&cache, 24 << 10, key);

        for j in 0..64usize {
            let blob = BlobId::of(format!("grow-{j}").as_bytes(), zip::CompressionMethod::Stored, 50_000 + j as u32);
            if let Some(Lookup::Claimed(claim)) = cache.lookup_or_claim(&blob, &format!("n{j}.xml"), limits.part_bytes, &key, 64) {
                live.push(claim);
            }
            assert_live_bounds(&cache, &format!("tombstone growth step {j}"));
        }
        assert!(cache.stats().bypassed > 0, "table-doubling claim must bypass when headroom is below 512->1024 growth");
        drop(live);
        assert_in_flight_released(&cache);
    }

    #[test]
    /// At the maximum configurable budget (`usize::MAX`), the claim gate must reject any claim
    /// whose full price plus table overhead overflows `usize` rather than saturating to the
    /// budget, and partial release must leave `state.reserved` equal to the exact sum of the
    /// still-live claims' prices.
    fn extreme_budget_claim_gate_and_partial_release_stay_exact() {
        let limits = Limits::default();
        let key = FragKey::new(PartRole::default(), &limits, false);
        let template = Arc::new(empty_fragment());
        let sample_name = format!("p{:07}.xml", 0usize);
        let id_size = std::mem::size_of::<Identity>();
        let claim_price = MIN_RESERVE + 2 * (id_size + sample_name.len());

        // 80 live claims fit inside a 128-bucket HashSet (cap = 112) without resizing during the
        // 100-claim attempt loop, exercising the claim gate and partial release in the reviewer's
        // reproduction shape without allocating gigabytes.
        let fit_count = 80usize;
        let attempt_count = 100usize;
        let keep_count = 16usize;
        let align = std::mem::align_of::<Identity>().max(32);
        let table_128 = (128 * id_size).div_ceil(align) * align + 128 + align;
        let spare_80 = table_128 - fit_count * id_size;
        let eighty_claims_total = spare_80 + fit_count * claim_price;

        // 1. Positive residual headroom (100 B) after 80 claims, with claim 81 overflowing
        //    `usize::MAX`, plus exact-fit boundary (0 B headroom) after 80 claims.
        for residual_headroom in [100usize, 0usize] {
            let cache = PartCache::with_budget(usize::MAX);
            let base_reserved = usize::MAX - eighty_claims_total - residual_headroom;
            cache.state.lock().unwrap().reserved = base_reserved;

            let mut claims = Vec::with_capacity(attempt_count);
            for i in 0..attempt_count {
                let mut digest = [0u8; 32];
                digest[..8].copy_from_slice(&(i as u64).to_le_bytes());
                let blob = BlobId { digest, method: zip::CompressionMethod::Stored, crc32: i as u32 };
                let name = format!("p{i:07}.xml");
                if let Some(Lookup::Claimed(claim)) = cache.lookup_or_claim(&blob, &name, limits.part_bytes, &key, 4) {
                    claims.push(claim);
                }
            }
            assert_eq!(
                claims.len(),
                fit_count,
                "headroom={residual_headroom}: gate must stop at exact fit ({fit_count}), not saturate past usize::MAX"
            );
            assert_eq!(cache.stats().bypassed, (attempt_count - fit_count) as u64, "headroom={residual_headroom}");
            {
                let state = cache.state.lock().unwrap();
                assert_eq!(state.in_flight.len(), fit_count, "headroom={residual_headroom}");
                assert_eq!(
                    state.reserved,
                    base_reserved + fit_count * claim_price,
                    "headroom={residual_headroom}: reserved must equal exact sum of live claims"
                );
            }

            // Partially release: drop all but `keep_count` claims.
            let remainder = claims.split_off(fit_count - keep_count);
            drop(claims);
            {
                let state = cache.state.lock().unwrap();
                assert_eq!(state.in_flight.len(), keep_count, "headroom={residual_headroom}");
                assert_eq!(
                    state.reserved,
                    base_reserved + keep_count * claim_price,
                    "headroom={residual_headroom}: partial release must leave exact unreleased remainder"
                );
            }

            // Fulfil one surviving claim and verify exact reservation settlement.
            let mut remainder = remainder.into_iter();
            let first = remainder.next().unwrap();
            assert!(first.fulfil(4, &template), "headroom={residual_headroom}: released room must admit empty fragment");
            {
                let state = cache.state.lock().unwrap();
                assert_eq!(state.in_flight.len(), keep_count - 1, "headroom={residual_headroom}");
                assert_eq!(state.reserved, base_reserved + (keep_count - 1) * claim_price, "headroom={residual_headroom}");
            }

            // Drop the final surviving claims and verify zero drift from `base_reserved`.
            drop(remainder);
            let state = cache.state.lock().unwrap();
            assert!(state.in_flight.is_empty(), "headroom={residual_headroom}");
            assert_eq!(state.in_flight_buckets, 0, "headroom={residual_headroom}");
            assert_eq!(state.reserved, base_reserved, "headroom={residual_headroom}: settlement must never subtract more than accounted");
        }

        // 2. Overflow driven by `entries_weight` with `state.reserved` starting at 0, so after
        //    partial release `state.reserved` literally equals `keep_count * claim_price`.
        let cache = PartCache::with_budget(usize::MAX);
        cache.state.lock().unwrap().entries_weight = usize::MAX - eighty_claims_total;
        let mut claims = Vec::with_capacity(attempt_count);
        for i in 0..attempt_count {
            let mut digest = [0u8; 32];
            digest[..8].copy_from_slice(&(i as u64).to_le_bytes());
            let blob = BlobId { digest, method: zip::CompressionMethod::Stored, crc32: i as u32 };
            let name = format!("p{i:07}.xml");
            if let Some(Lookup::Claimed(claim)) = cache.lookup_or_claim(&blob, &name, limits.part_bytes, &key, 4) {
                claims.push(claim);
            }
        }
        assert_eq!(claims.len(), fit_count);
        assert_eq!(cache.stats().bypassed, (attempt_count - fit_count) as u64);
        let remainder = claims.split_off(fit_count - keep_count);
        drop(claims);
        assert_eq!(cache.state.lock().unwrap().reserved, keep_count * claim_price);
        drop(remainder);
        let state = cache.state.lock().unwrap();
        assert!(state.in_flight.is_empty());
        assert_eq!(state.in_flight_buckets, 0);
        assert_eq!(state.reserved, 0);
    }

    #[test]
    /// All three `State::admit` branches (existing record + new `FragKey`, existing bucket + new
    /// `Record`, new `Bucket` with and without hash-table growth) and table-sizing overflow on
    /// `lookup_or_claim` must reject overflow at `PartCache::with_budget(usize::MAX)`.
    fn extreme_budget_all_admission_branches_and_table_overflow_reject() {
        let limits = Limits::default();
        let frag = Arc::new(empty_fragment());
        let frag_weight = frag.weight();
        let key0 = FragKey::new(PartRole::default(), &limits, false);
        let key1 = FragKey::new(PartRole::default(), &limits, true);
        let blob_for = |n: u64| {
            let mut digest = [0u8; 32];
            digest[..8].copy_from_slice(&n.to_le_bytes());
            BlobId { digest, method: zip::CompressionMethod::Stored, crc32: n as u32 }
        };

        let cache = PartCache::with_budget(usize::MAX);
        let blob0 = blob_for(0);
        assert!(cache.insert(&blob0, "p0.xml", limits.part_bytes, 4, key0, &frag));

        // Branch 1: new FragKey on existing Record.
        let added_frag = frag_weight + std::mem::size_of::<(FragKey, Arc<Fragment>)>();
        {
            let mut state = cache.state.lock().unwrap();
            let used = state.entries_weight + state.table_weight;
            state.reserved = usize::MAX - used - (added_frag - 1);
        }
        assert!(!cache.insert(&blob0, "p0.xml", limits.part_bytes, 4, key1, &frag), "branch 1 must reject 1 byte over usize::MAX");
        cache.state.lock().unwrap().reserved -= 1;
        assert!(cache.insert(&blob0, "p0.xml", limits.part_bytes, 4, key1, &frag), "branch 1 must accept exact fit at usize::MAX");

        // Branch 2: new Record on existing Bucket (same digest, distinct name).
        let name2 = "p0-alt.xml";
        let added_record = frag_weight + std::mem::size_of::<Record>() + name2.len();
        {
            let mut state = cache.state.lock().unwrap();
            let used = state.entries_weight + state.table_weight;
            state.reserved = usize::MAX - used - (added_record - 1);
        }
        assert!(!cache.insert(&blob0, name2, limits.part_bytes, 4, key0, &frag), "branch 2 must reject 1 byte over usize::MAX");
        cache.state.lock().unwrap().reserved -= 1;
        assert!(cache.insert(&blob0, name2, limits.part_bytes, 4, key0, &frag), "branch 2 must accept exact fit at usize::MAX");

        // Branch 3a: new Bucket without table growth (len = 1 < cap = 3).
        let blob1 = blob_for(1);
        let name3 = "p1.xml";
        let added_bucket = frag_weight + std::mem::size_of::<Bucket>() + name3.len();
        {
            let mut state = cache.state.lock().unwrap();
            assert!(state.records.len() < state.records.capacity());
            let used = state.entries_weight + state.table_weight;
            state.reserved = usize::MAX - used - (added_bucket - 1);
        }
        assert!(!cache.insert(&blob1, name3, limits.part_bytes, 4, key0, &frag), "branch 3a must reject 1 byte over usize::MAX");
        cache.state.lock().unwrap().reserved -= 1;
        assert!(cache.insert(&blob1, name3, limits.part_bytes, 4, key0, &frag), "branch 3a must accept exact fit at usize::MAX");

        // Branch 3b: new Bucket WITH table growth (fill to len == cap == 3, then grow 4 -> 8).
        cache.state.lock().unwrap().reserved = 0;
        let blob2 = blob_for(2);
        assert!(cache.insert(&blob2, "p2.xml", limits.part_bytes, 4, key0, &frag));
        let entry_size = std::mem::size_of::<([u8; 32], Box<Bucket>)>();
        let entry_align = std::mem::align_of::<([u8; 32], Box<Bucket>)>().max(32);
        let table_8 = (8 * entry_size).div_ceil(entry_align) * entry_align + 8 + entry_align;
        let blob3 = blob_for(3);
        let name4 = "p3.xml";
        let added_bucket4 = frag_weight + std::mem::size_of::<Bucket>() + name4.len();
        {
            let mut state = cache.state.lock().unwrap();
            assert_eq!(state.records.len(), state.records.capacity(), "expected records table at full 4-bucket capacity");
            let table_delta = table_8 - state.table_weight;
            assert!(table_delta > 0);
            let used = state.entries_weight + state.table_weight;
            // Leaves enough room for `added_bucket4` alone, but 1 byte short once `table_delta` is added.
            state.reserved = usize::MAX - used - (added_bucket4 + table_delta - 1);
        }
        assert!(!cache.insert(&blob3, name4, limits.part_bytes, 4, key0, &frag), "branch 3b must reject table_delta overflow past usize::MAX");
        cache.state.lock().unwrap().reserved -= 1;
        assert!(cache.insert(&blob3, name4, limits.part_bytes, 4, key0, &frag), "branch 3b must accept exact fit including table_delta");

        // Table-sizing overflow in `lookup_or_claim`: huge `in_flight_buckets` must bypass cleanly.
        let overflow_cache = PartCache::with_budget(usize::MAX);
        overflow_cache.state.lock().unwrap().in_flight_buckets = 1usize << (usize::BITS - 1);
        assert!(
            overflow_cache.lookup_or_claim(&blob0, "p0.xml", limits.part_bytes, &key0, 4).is_none(),
            "overflowing in_flight table sizing must bypass rather than saturate"
        );
        let state = overflow_cache.state.lock().unwrap();
        assert_eq!(state.stats.bypassed, 1);
        assert_eq!(state.reserved, 0);
        assert!(state.in_flight.is_empty());
    }
}
