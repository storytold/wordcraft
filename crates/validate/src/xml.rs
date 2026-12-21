//! Namespace-aware reader for already decoded XML parts, plus parse-level attribute taint.

use std::collections::HashSet;

#[cfg(test)]
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
#[cfg(test)]
use std::{
    collections::{
        HashMap,
        hash_map::{DefaultHasher, Entry, RandomState},
    },
    hash::{BuildHasher, Hasher},
};

use quick_xml::{
    Reader,
    events::{BytesStart, Event, attributes::Attribute},
    name::{LocalName, Namespace, NamespaceError, NamespaceResolver, PrefixDeclaration, QName, ResolveResult},
};

/// Bitmask of XML reference kinds present in a raw attribute value.
///
/// Measured semantics (Windows Word):
/// - [`PREDEFINED_XML`](Self::PREDEFINED_XML) (`&lt;`, `&gt;`, `&amp;`, `&apos;`, `&quot;`) and
///   [`CHAR_REF`](Self::CHAR_REF) (`&#...;`, `&#x...;`) are operative: Word expands them and
///   grades/binds on the normalized value.
/// - [`GENERAL_ENTITY`](Self::GENERAL_ENTITY) (`&name;`) is never resolved by Word in carrier
///   attributes: an entity-obscured value is unknown to Word, so consumers that ask must withhold.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) struct RefKindMask(u8);

impl RefKindMask {
    /// No references appeared in the raw attribute value.
    pub(crate) const EMPTY: Self = Self(0);
    /// One of the five predefined XML 1.0 entity references (`lt`, `gt`, `amp`, `apos`, `quot`).
    pub(crate) const PREDEFINED_XML: Self = Self(1 << 0);
    /// A numeric character reference (`&#...;` or `&#x...;`).
    pub(crate) const CHAR_REF: Self = Self(1 << 1);
    /// A named general entity reference (`&name;`).
    pub(crate) const GENERAL_ENTITY: Self = Self(1 << 2);

    /// Whether no reference kinds are recorded.
    pub(crate) const fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// Whether every flag in `other` is set in `self`.
    pub(crate) const fn has(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }

    /// Whether the raw attribute value contained any general entity reference (`&name;`).
    pub(crate) const fn has_general_entity(self) -> bool {
        self.has(Self::GENERAL_ENTITY)
    }
}

impl std::ops::BitOr for RefKindMask {
    type Output = Self;

    fn bitor(self, rhs: Self) -> Self {
        Self(self.0 | rhs.0)
    }
}

impl std::ops::BitOrAssign for RefKindMask {
    fn bitor_assign(&mut self, rhs: Self) {
        self.0 |= rhs.0;
    }
}

impl std::ops::BitAnd for RefKindMask {
    type Output = Self;

    fn bitand(self, rhs: Self) -> Self {
        Self(self.0 & rhs.0)
    }
}

/// Parse-level taint-carrying attribute value.
///
/// - [`AttrValue::Clean`] holds the XML 1.0 normalized value when the raw attribute source
///   contained no references (`&...;`).
/// - [`AttrValue::Escaped`] holds `(normalized, kinds)` when the raw attribute source contained
///   one or more references. Predefined XML escapes and character references are operative
///   (expanded by Word); general entities ([`RefKindMask::GENERAL_ENTITY`]) are obscured (never
///   resolved by Word in carrier attributes) and remain unexpanded in `normalized`.
///
/// `Escaped` uses a tuple variant rather than a struct variant so production code can match it
/// within the observation recognizer's closed grammar, which forbids named-field patterns.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum AttrValue {
    Clean(String),
    Escaped(String, RefKindMask),
}

impl AttrValue {
    /// Parse a raw UTF-8 XML 1.0 attribute value slice into a taint-carrying [`AttrValue`].
    /// Returns `None` on unterminated references, invalid character references, or malformed
    /// entity names.
    pub(crate) fn from_raw(raw: &str) -> Option<Self> {
        let (normalized, kinds) = normalize_xml10_raw(raw)?;
        if kinds.is_empty() { Some(Self::Clean(normalized)) } else { Some(Self::Escaped(normalized, kinds)) }
    }

    /// Parse a `quick-xml` attribute into a taint-carrying [`AttrValue`].
    /// Returns `None` on invalid UTF-8 or malformed references.
    pub(crate) fn from_attribute(attr: &Attribute<'_>) -> Option<Self> {
        let raw = std::str::from_utf8(attr.value.as_ref()).ok()?;
        Self::from_raw(raw)
    }

    /// The mask of XML reference kinds present in the raw attribute value.
    pub(crate) fn kinds(&self) -> RefKindMask {
        match self {
            Self::Clean(_) => RefKindMask::EMPTY,
            Self::Escaped(_, kinds) => *kinds,
        }
    }

    /// Whether the attribute value is obscured by at least one general entity reference (`&name;`).
    pub(crate) fn is_obscured(&self) -> bool {
        self.kinds().has_general_entity()
    }

    /// Whether the attribute value is operative in Word (clean, predefined XML escapes, or
    /// character references only — no general entity references).
    pub(crate) fn is_operative(&self) -> bool {
        !self.is_obscured()
    }

    /// Return the normalized value if it is operative in Word, or `None` if obscured by a general
    /// entity reference. Fails closed so callers cannot silently consume entity-obscured values.
    pub(crate) fn operative(&self) -> Option<&str> {
        if !self.is_operative() {
            return None;
        }
        match self {
            Self::Clean(s) | Self::Escaped(s, _) => Some(s.as_str()),
        }
    }

    /// Consume `self` and return the normalized string if operative in Word, or `None` if obscured
    /// by a general entity reference.
    pub(crate) fn into_operative(self) -> Option<String> {
        if !self.is_operative() {
            return None;
        }
        match self {
            Self::Clean(s) | Self::Escaped(s, _) => Some(s),
        }
    }
}

/// Read one XML attribute with parse-level reference taint.
pub(crate) fn attr_value(attr: &Attribute<'_>) -> Option<AttrValue> {
    AttrValue::from_attribute(attr)
}

/// Legacy single-attribute accessor returning only the normalized string for operative values
/// (clean, predefined XML escapes, and character references) and `None` for general entities or
/// malformed escapes. New checks must read [`AttrValue`] through [`attr_value`] instead.
pub(crate) fn attr_value_legacy(attr: &Attribute<'_>) -> Option<String> {
    attr_value(attr).and_then(AttrValue::into_operative)
}

/// Decode the body of an XML 1.0 numeric character reference (`&#...;` with `&#` stripped),
/// enforcing XML 1.0 §2.2 `Char` and §4.1 rules (rejecting `U+0000`, `U+0001..=U+0008`, `U+000B`,
/// `U+000C`, `U+000E..=U+001F`, surrogates, `U+FFFE`, and `U+FFFF`).
fn decode_char_ref(num: &str) -> Option<char> {
    let (digits, radix) = match num.strip_prefix('x') {
        Some(hex) => (hex, 16),
        None => (num, 10),
    };
    if digits.starts_with(['+', '-']) {
        return None;
    }
    let code = u32::from_str_radix(digits, radix).ok()?;
    char::from_u32(code).filter(|&ch| craft_xml::is_xml_char(ch))
}

/// Decode one `&pat;` reference into `out` and record its kind in `kinds`.
/// General entity references are kept verbatim in `out` and flagged with
/// [`RefKindMask::GENERAL_ENTITY`].
fn decode_reference(pat: &str, out: &mut String, kinds: &mut RefKindMask) -> Option<()> {
    if let Some(num) = pat.strip_prefix('#') {
        out.push(decode_char_ref(num)?);
        *kinds |= RefKindMask::CHAR_REF;
        return Some(());
    }
    let predefined = match pat {
        "lt" => Some('<'),
        "gt" => Some('>'),
        "amp" => Some('&'),
        "apos" => Some('\''),
        "quot" => Some('"'),
        _ => None,
    };
    if let Some(ch) = predefined {
        out.push(ch);
        *kinds |= RefKindMask::PREDEFINED_XML;
        return Some(());
    }
    if !craft_xml::is_name(pat) {
        return None;
    }
    out.push('&');
    out.push_str(pat);
    out.push(';');
    *kinds |= RefKindMask::GENERAL_ENTITY;
    Some(())
}

/// Normalize a raw XML 1.0 attribute value in a single pass while collecting [`RefKindMask`].
/// Rejects literal `'<'` (XML 1.0 §3.1 WFC: No `<` in Attribute Values) and any literal scalar
/// failing XML 1.0 §2.2 `Char` (`craft_xml::is_xml_char`).
fn normalize_xml10_raw(raw: &str) -> Option<(String, RefKindMask)> {
    if raw.chars().any(|ch| ch == '<' || !craft_xml::is_xml_char(ch)) {
        return None;
    }
    let bytes = raw.as_bytes();
    let mut normalized = String::with_capacity(raw.len());
    let mut kinds = RefKindMask::EMPTY;
    let mut pos = 0usize;
    let mut i = 0usize;
    while let Some(&b) = bytes.get(i) {
        match b {
            b'\t' | b'\n' => {
                normalized.push_str(raw.get(pos..i)?);
                normalized.push(' ');
                i += 1;
                pos = i;
            }
            b'\r' => {
                normalized.push_str(raw.get(pos..i)?);
                normalized.push(' ');
                i += if bytes.get(i + 1) == Some(&b'\n') { 2 } else { 1 };
                pos = i;
            }
            b'&' => {
                normalized.push_str(raw.get(pos..i)?);
                let after = raw.get(i + 1..)?;
                let rel_semi = after.find(';')?;
                decode_reference(after.get(..rel_semi)?, &mut normalized, &mut kinds)?;
                i += 1 + rel_semi + 1;
                pos = i;
            }
            _ => i += 1,
        }
    }
    normalized.push_str(raw.get(pos..)?);
    Some((normalized, kinds))
}

/// The binding recorded for a default namespace declaration whose value could not be resolved.
/// The NUL byte cannot occur in a namespace URI, so it never equals one. Resolve elements through
/// [`resolve_element`], which reports it as unknown.
const UNRESOLVED_DEFAULT: &[u8] = b"\0unresolved";

/// Resolve an element name. A default namespace that could not be resolved is unknown, never unbound.
pub(crate) fn resolve_element<'r, 'n>(res: &'r NamespaceResolver, name: QName<'n>) -> (ResolveResult<'r>, LocalName<'n>) {
    observation_contract! {
        rules: "-";
        collections: "type.Vec*1";
        scope: "one element name resolved against the in-scope namespace bindings";
        loss: "a namespace declaration that could not be resolved";
        fallback: "report the name's namespace as unknown, never unbound or bound";
        package_loss: "independent";
    }

    match res.resolve_element(name) {
        (ResolveResult::Bound(Namespace(UNRESOLVED_DEFAULT)), local) => (ResolveResult::Unknown(Vec::new()), local),
        resolved => resolved,
    }
}

/// Built-in XML namespace URI (`xml` prefix).
#[cfg(test)]
const NS_XML: &[u8] = b"http://www.w3.org/XML/1998/namespace";

/// Built-in XMLNS namespace URI (`xmlns` prefix).
#[cfg(test)]
const NS_XMLNS: &[u8] = b"http://www.w3.org/2000/xmlns/";

/// Canonical URI ID reserved for the built-in `xml` namespace
/// (`http://www.w3.org/XML/1998/namespace`).
#[cfg(test)]
const URI_ID_XML: u64 = 0;

/// Canonical URI ID reserved for the built-in `xmlns` namespace
/// (`http://www.w3.org/2000/xmlns/`).
#[cfg(test)]
const URI_ID_XMLNS: u64 = 1;

/// First canonical URI ID assigned to user-declared namespace bindings.
#[cfg(test)]
const FIRST_DYNAMIC_URI_ID: u64 = 2;

/// Canonical namespace URI identity paired with its active intern-table slot index (when
/// dynamically interned). Built-in `xml` and `xmlns` namespaces have `slot: None`.
#[cfg(test)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct UriHandle {
    pub(crate) id: u64,
    slot: Option<usize>,
}

/// Namespace resolution of an element name or prefix against the active scope in [`XmlReader`],
/// carrying a binding-time canonical URI handle for bound namespaces.
#[cfg(test)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ResolvedUri {
    /// Unprefixed element with no active default namespace (or explicitly unbound `xmlns=""`).
    Unbound,
    /// Namespace bound cleanly to a canonical URI handle assigned at binding time. Equal
    /// normalized URI bytes share the same ID across default, named, descendant, and alias
    /// bindings within their active scopes.
    Bound(UriHandle),
    /// Active namespace declaration failed value normalization or was duplicated on the tag,
    /// leaving its real namespace URI unknowable.
    Obscured,
    /// Prefixed name whose prefix is not bound in the current scope (undeclared or
    /// explicitly unbound).
    Undeclared,
}

/// Namespace resolution of an attribute name against the active scope in [`XmlReader`].
#[cfg(test)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum AttributeNamespace {
    /// Unprefixed attribute (in no namespace).
    Unbound,
    /// Prefixed attribute whose prefix resolved cleanly to a canonical namespace URI ID
    /// assigned at binding time. Equal normalized URI bytes share the same ID across
    /// descendants and alias prefixes within their active scopes.
    Bound(u64),
    /// Prefixed attribute whose active `xmlns:prefix` declaration failed value
    /// normalization (e.g. an unexpanded general entity or malformed character reference),
    /// leaving its real namespace URI unknowable.
    Obscured,
    /// Prefixed attribute whose prefix is not bound in the current scope (undeclared or
    /// explicitly unbound).
    Undeclared,
}

/// Active state of a default or named namespace binding at a given scope level.
#[cfg(test)]
#[derive(Clone, Copy, PartialEq, Eq)]
enum PrefixBindingState {
    Bound(u64, usize),
    Obscured,
    Unbound,
}

/// Key byte-length threshold above which `#[cfg(test)]` hash instrumentation also records
/// long-key hash work separately, so churn regressions pin that long surviving keys are not
/// re-hashed during map growth or rebuild-after-deletion.
#[cfg(test)]
const LONG_KEY_HASH_THRESHOLD: usize = 1024;

#[cfg(test)]
#[derive(Clone)]
struct HashWorkCounters {
    hash_bytes: Arc<AtomicUsize>,
    long_key_hash_bytes: Arc<AtomicUsize>,
    long_key_hash_calls: Arc<AtomicUsize>,
    eq_bytes: Arc<AtomicUsize>,
}

#[cfg(test)]
impl HashWorkCounters {
    fn new() -> Self {
        Self {
            hash_bytes: Arc::new(AtomicUsize::new(0)),
            long_key_hash_bytes: Arc::new(AtomicUsize::new(0)),
            long_key_hash_calls: Arc::new(AtomicUsize::new(0)),
            eq_bytes: Arc::new(AtomicUsize::new(0)),
        }
    }

    fn record_eq(&self, a: &[u8], b: &[u8]) {
        if a.len() == b.len() {
            self.eq_bytes.fetch_add(a.len(), Ordering::Relaxed);
        }
    }
}

#[cfg(test)]
#[derive(Clone)]
struct CountingBuildHasher {
    inner: RandomState,
    counters: HashWorkCounters,
    force_hash: Option<u64>,
}

#[cfg(test)]
impl CountingBuildHasher {
    fn new() -> Self {
        Self { inner: RandomState::new(), counters: HashWorkCounters::new(), force_hash: None }
    }

    fn with_forced_hash(fixed: u64) -> Self {
        Self { inner: RandomState::new(), counters: HashWorkCounters::new(), force_hash: Some(fixed) }
    }
}

#[cfg(test)]
struct CountingHasher {
    inner: DefaultHasher,
    counters: HashWorkCounters,
    force_hash: Option<u64>,
}

#[cfg(test)]
impl Hasher for CountingHasher {
    fn finish(&self) -> u64 {
        self.force_hash.unwrap_or_else(|| self.inner.finish())
    }

    fn write(&mut self, bytes: &[u8]) {
        self.counters.hash_bytes.fetch_add(bytes.len(), Ordering::Relaxed);
        if bytes.len() >= LONG_KEY_HASH_THRESHOLD {
            self.counters.long_key_hash_bytes.fetch_add(bytes.len(), Ordering::Relaxed);
            self.counters.long_key_hash_calls.fetch_add(1, Ordering::Relaxed);
        }
        self.inner.write(bytes);
    }

    fn write_u64(&mut self, i: u64) {
        self.counters.hash_bytes.fetch_add(std::mem::size_of::<u64>(), Ordering::Relaxed);
        self.inner.write_u64(i);
    }

    fn write_usize(&mut self, i: usize) {
        self.counters.hash_bytes.fetch_add(std::mem::size_of::<usize>(), Ordering::Relaxed);
        self.inner.write_usize(i);
    }
}

#[cfg(test)]
impl BuildHasher for CountingBuildHasher {
    type Hasher = CountingHasher;

    fn build_hasher(&self) -> Self::Hasher {
        CountingHasher { inner: self.inner.build_hasher(), counters: self.counters.clone(), force_hash: self.force_hash }
    }
}

#[cfg(test)]
type TableBuildHasher = CountingBuildHasher;

/// Actual hash, equality, and resolution work observed in [`XmlReader`] during tests.
#[cfg(test)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct AttrNamespaceWork {
    pub(crate) uri_hash_bytes: usize,
    pub(crate) long_uri_hash_bytes: usize,
    pub(crate) long_uri_hash_calls: usize,
    pub(crate) uri_eq_bytes: usize,
    pub(crate) prefix_hash_bytes: usize,
    pub(crate) long_prefix_hash_bytes: usize,
    pub(crate) long_prefix_hash_calls: usize,
    pub(crate) prefix_eq_bytes: usize,
    pub(crate) attr_resolve_calls: usize,
    pub(crate) raw_resolver_accesses: usize,
}

/// Bucket of slot indices sharing one precomputed 64-bit keyed hash.
///
/// The common non-colliding case stores a single index inline; genuine 64-bit hash
/// collisions chain into `Many` so full byte equality always separates distinct keys.
#[cfg(test)]
enum SlotBucket {
    One(usize),
    Many(Vec<usize>),
}

#[cfg(test)]
impl SlotBucket {
    fn as_slice(&self) -> &[usize] {
        match self {
            Self::One(idx) => std::slice::from_ref(idx),
            Self::Many(indices) => indices.as_slice(),
        }
    }

    fn push(&mut self, slot_idx: usize) {
        observation_contract! {
            rules: "-";
            collections: "type.Vec*1";
            scope: "collision bucket in scoped binding-time canonical URI/prefix table bounded by element depth and per-element declaration cap";
            loss: "reader failure, namespace binding error, or declaration/depth limit";
            fallback: "chain colliding slot indices and verify full byte equality on lookup";
            package_loss: "independent";
        }

        match self {
            Self::One(existing) => {
                *self = Self::Many(Vec::from([*existing, slot_idx]));
            }
            Self::Many(indices) => indices.push(slot_idx),
        }
    }

    /// Remove `slot_idx` from this bucket; returns `true` when the bucket becomes empty.
    fn remove(&mut self, slot_idx: usize) -> bool {
        match self {
            Self::One(existing) => *existing == slot_idx,
            Self::Many(indices) => {
                if let Some(pos) = indices.iter().position(|&idx| idx == slot_idx) {
                    indices.swap_remove(pos);
                }
                match indices.as_slice() {
                    [] => true,
                    &[only] => {
                        *self = Self::One(only);
                        false
                    }
                    _ => false,
                }
            }
        }
    }
}

#[cfg(test)]
struct UriSlot {
    uri: Box<[u8]>,
    hash: u64,
    id: u64,
    refcount: usize,
    uri_tag: u8,
}

#[cfg(test)]
struct PrefixSlot {
    prefix: Box<[u8]>,
    hash: u64,
    bindings: Vec<(u16, PrefixBindingState)>,
}

#[cfg(test)]
struct ScopedPrefixPush {
    level: u16,
    prefix_slot: usize,
    uri_slot: Option<usize>,
}

/// Binding-time canonical URI interner and scoped default/prefix table for namespace
/// declarations.
///
/// Each normalized URI value and declared prefix is hashed once with a keyed 64-bit hash at
/// binding time, and the precomputed hash is cached in its slot. The bucket maps key solely
/// on fixed-size `u64` hashes, so map growth, rebuild-after-deletion, and scope-pop eviction
/// never re-hash or read stored URI or prefix bytes; stored bytes are compared only on
/// candidate bucket matches (aliases and genuine hash collisions). Element and attribute
/// resolution returns a canonical `u64` URI ID (and slot handle for cached classification)
/// in O(1) without scanning, hashing, or comparing URI bytes.
#[cfg(test)]
struct AttributeNamespaceTable {
    prefix_hasher: TableBuildHasher,
    prefix_buckets: HashMap<u64, SlotBucket, TableBuildHasher>,
    prefix_slots: Vec<Option<PrefixSlot>>,
    free_prefix_slots: Vec<usize>,
    uri_hasher: TableBuildHasher,
    uri_buckets: HashMap<u64, SlotBucket, TableBuildHasher>,
    uri_slots: Vec<Option<UriSlot>>,
    free_uri_slots: Vec<usize>,
    default_bindings: Vec<(u16, PrefixBindingState, Option<usize>)>,
    scope_pushes: Vec<ScopedPrefixPush>,
    next_uri_id: u64,
    attr_resolve_calls: AtomicUsize,
}

#[cfg(test)]
impl AttributeNamespaceTable {
    fn new() -> Self {
        let (prefix_hasher, uri_hasher) = (CountingBuildHasher::new(), CountingBuildHasher::new());
        Self::with_hashers(prefix_hasher, uri_hasher)
    }

    fn with_forced_hash_collisions() -> Self {
        Self::with_hashers(CountingBuildHasher::with_forced_hash(0x5eed_cafe_1234_5678), CountingBuildHasher::with_forced_hash(0x5eed_cafe_1234_5678))
    }

    fn with_hashers(prefix_hasher: TableBuildHasher, uri_hasher: TableBuildHasher) -> Self {
        observation_contract! {
            rules: "-";
            collections: "type.HashMap*2,type.Vec*6";
            scope: "scoped binding-time canonical URI and prefix table bounded by element depth and per-element declaration cap";
            loss: "reader failure, namespace binding error, or declaration/depth limit";
            fallback: "return read error or mark failed namespace binding as obscured until its scope pops";
            package_loss: "independent";
        }

        Self {
            prefix_buckets: HashMap::with_hasher(prefix_hasher.clone()),
            prefix_hasher,
            prefix_slots: Vec::new(),
            free_prefix_slots: Vec::new(),
            uri_buckets: HashMap::with_hasher(uri_hasher.clone()),
            uri_hasher,
            uri_slots: Vec::new(),
            free_uri_slots: Vec::new(),
            default_bindings: Vec::new(),
            scope_pushes: Vec::new(),
            next_uri_id: FIRST_DYNAMIC_URI_ID,
            attr_resolve_calls: AtomicUsize::new(0),
        }
    }

    fn hash_uri(&self, value: &[u8]) -> u64 {
        self.uri_hasher.hash_one(value)
    }

    fn uri_eq(&self, a: &[u8], b: &[u8]) -> bool {
        self.uri_hasher.counters.record_eq(a, b);
        a == b
    }

    fn hash_prefix(&self, prefix: &[u8]) -> u64 {
        self.prefix_hasher.hash_one(prefix)
    }

    fn prefix_eq(&self, a: &[u8], b: &[u8]) -> bool {
        self.prefix_hasher.counters.record_eq(a, b);
        a == b
    }

    fn intern_uri(&mut self, value: &[u8]) -> (usize, u64) {
        observation_contract! {
            rules: "-";
            collections: "field.free_uri_slots*1,field.uri_buckets*2,field.uri_slots*5";
            scope: "scoped binding-time canonical URI and prefix table bounded by element depth and per-element declaration cap";
            loss: "reader failure, namespace binding error, or declaration/depth limit";
            fallback: "return read error or mark failed namespace binding as obscured until its scope pops";
            package_loss: "independent";
        }

        let hash = self.hash_uri(value);
        let existing_slot = self.uri_buckets.get(&hash).and_then(|bucket| {
            bucket
                .as_slice()
                .iter()
                .copied()
                .find(|&slot_idx| self.uri_slots.get(slot_idx).and_then(Option::as_ref).is_some_and(|slot| self.uri_eq(&slot.uri, value)))
        });
        if let Some(slot_idx) = existing_slot
            && let Some(slot) = self.uri_slots.get_mut(slot_idx).and_then(Option::as_mut)
        {
            slot.refcount += 1;
            return (slot_idx, slot.id);
        }
        let id = self.next_uri_id;
        self.next_uri_id += 1;
        let slot_idx = match self.free_uri_slots.pop() {
            Some(idx) => idx,
            None => {
                self.uri_slots.push(None);
                self.uri_slots.len() - 1
            }
        };
        self.uri_slots[slot_idx] = Some(UriSlot { uri: Box::from(value), hash, id, refcount: 1, uri_tag: 0 });
        match self.uri_buckets.entry(hash) {
            Entry::Occupied(mut occ) => occ.get_mut().push(slot_idx),
            Entry::Vacant(vac) => {
                vac.insert(SlotBucket::One(slot_idx));
            }
        }
        (slot_idx, id)
    }

    fn release_uri_slot(&mut self, slot_idx: usize) {
        observation_contract! {
            rules: "-";
            collections: "field.free_uri_slots*1,field.uri_buckets*1,field.uri_slots*2";
            scope: "scoped binding-time canonical URI and prefix table bounded by element depth and per-element declaration cap";
            loss: "reader failure, namespace binding error, or declaration/depth limit";
            fallback: "return read error or mark failed namespace binding as obscured until its scope pops";
            package_loss: "independent";
        }

        if let Some(slot) = self.uri_slots.get_mut(slot_idx).and_then(Option::as_mut) {
            slot.refcount -= 1;
            if slot.refcount == 0
                && let Some(removed) = self.uri_slots[slot_idx].take()
            {
                if let Entry::Occupied(mut occ) = self.uri_buckets.entry(removed.hash)
                    && occ.get_mut().remove(slot_idx)
                {
                    occ.remove();
                }
                self.free_uri_slots.push(slot_idx);
            }
        }
    }

    fn bind_default(&mut self, level: u16, value: &[u8], obscured: bool) {
        observation_contract! {
            rules: "-";
            collections: "field.default_bindings*1";
            scope: "scoped binding-time canonical URI and prefix table bounded by element depth and per-element declaration cap";
            loss: "reader failure, namespace binding error, or declaration/depth limit";
            fallback: "return read error or mark failed default namespace as obscured until its scope pops";
            package_loss: "independent";
        }

        let (state, uri_slot) = if obscured {
            (PrefixBindingState::Obscured, None)
        } else if value.is_empty() {
            (PrefixBindingState::Unbound, None)
        } else {
            let (slot_idx, id) = self.intern_uri(value);
            (PrefixBindingState::Bound(id, slot_idx), Some(slot_idx))
        };
        self.default_bindings.push((level, state, uri_slot));
    }

    fn bind_named(&mut self, level: u16, prefix: &[u8], value: &[u8], obscured: bool) {
        observation_contract! {
            rules: "-";
            collections: "field.bindings*1,field.free_prefix_slots*1,field.prefix_buckets*2,field.prefix_slots*5,field.scope_pushes*1,type.Vec*1";
            scope: "scoped binding-time canonical URI and prefix table bounded by element depth and per-element declaration cap";
            loss: "reader failure, namespace binding error, or declaration/depth limit";
            fallback: "return read error or mark failed named prefix as obscured until its scope pops";
            package_loss: "independent";
        }

        if prefix == b"xml" || prefix == b"xmlns" {
            return;
        }
        let (state, uri_slot) = if obscured {
            (PrefixBindingState::Obscured, None)
        } else if prefix.is_empty() || value.is_empty() {
            // `quick-xml`'s `NamespaceResolver` never binds an empty named prefix (`xmlns:="uri"`),
            // resolving `:attr` as `Unknown(b"")`; recording `Unbound` matches it while still
            // shadowing any outer failed-normalization (`Obscured`) binding until this scope pops.
            (PrefixBindingState::Unbound, None)
        } else {
            let (slot_idx, id) = self.intern_uri(value);
            (PrefixBindingState::Bound(id, slot_idx), Some(slot_idx))
        };
        let prefix_hash = self.hash_prefix(prefix);
        let existing_prefix_slot =
            self.prefix_buckets.get(&prefix_hash).and_then(|bucket| {
                bucket.as_slice().iter().copied().find(|&slot_idx| {
                    self.prefix_slots.get(slot_idx).and_then(Option::as_ref).is_some_and(|slot| self.prefix_eq(&slot.prefix, prefix))
                })
            });
        let prefix_slot = if let Some(slot_idx) = existing_prefix_slot {
            if let Some(slot) = self.prefix_slots.get_mut(slot_idx).and_then(Option::as_mut) {
                slot.bindings.push((level, state));
            }
            slot_idx
        } else {
            let slot_idx = match self.free_prefix_slots.pop() {
                Some(idx) => idx,
                None => {
                    self.prefix_slots.push(None);
                    self.prefix_slots.len() - 1
                }
            };
            self.prefix_slots[slot_idx] = Some(PrefixSlot { prefix: Box::from(prefix), hash: prefix_hash, bindings: Vec::from([(level, state)]) });
            match self.prefix_buckets.entry(prefix_hash) {
                Entry::Occupied(mut occ) => occ.get_mut().push(slot_idx),
                Entry::Vacant(vac) => {
                    vac.insert(SlotBucket::One(slot_idx));
                }
            }
            slot_idx
        };
        self.scope_pushes.push(ScopedPrefixPush { level, prefix_slot, uri_slot });
    }

    fn truncate_to_level(&mut self, level: u16) {
        observation_contract! {
            rules: "-";
            collections: "field.bindings*2,field.default_bindings*2,field.free_prefix_slots*1,field.prefix_buckets*1,field.prefix_slots*2,field.scope_pushes*2";
            scope: "scoped binding-time canonical URI and prefix table bounded by element depth and per-element declaration cap";
            loss: "reader failure, namespace binding error, or declaration/depth limit";
            fallback: "return read error or mark failed namespace binding as obscured until its scope pops";
            package_loss: "independent";
        }

        while self.scope_pushes.last().is_some_and(|entry| entry.level > level) {
            let Some(push) = self.scope_pushes.pop() else {
                break;
            };
            if let Some(slot) = self.prefix_slots.get_mut(push.prefix_slot).and_then(Option::as_mut) {
                slot.bindings.pop();
                if slot.bindings.is_empty()
                    && let Some(removed) = self.prefix_slots[push.prefix_slot].take()
                {
                    if let Entry::Occupied(mut occ) = self.prefix_buckets.entry(removed.hash)
                        && occ.get_mut().remove(push.prefix_slot)
                    {
                        occ.remove();
                    }
                    self.free_prefix_slots.push(push.prefix_slot);
                }
            }
            if let Some(slot_idx) = push.uri_slot {
                self.release_uri_slot(slot_idx);
            }
        }
        while self.default_bindings.last().is_some_and(|entry| entry.0 > level) {
            let Some((_, _, uri_slot)) = self.default_bindings.pop() else {
                break;
            };
            if let Some(slot_idx) = uri_slot {
                self.release_uri_slot(slot_idx);
            }
        }
    }

    fn lookup_prefix_state(&self, prefix_bytes: &[u8]) -> Option<PrefixBindingState> {
        observation_contract! {
            rules: "-";
            collections: "field.bindings*1,field.prefix_buckets*1,field.prefix_slots*1";
            scope: "one prefix lookup against the active canonical URI and failed-normalization bindings";
            loss: "a namespace declaration that failed normalization";
            fallback: "report the prefix's namespace as Obscured rather than Undeclared";
            package_loss: "independent";
        }

        let prefix_hash = self.hash_prefix(prefix_bytes);
        self.prefix_buckets.get(&prefix_hash).and_then(|bucket| {
            bucket.as_slice().iter().copied().find_map(|slot_idx| {
                let slot = self.prefix_slots.get(slot_idx)?.as_ref()?;
                self.prefix_eq(&slot.prefix, prefix_bytes).then(|| slot.bindings.last().map(|&(_, state)| state)).flatten()
            })
        })
    }

    fn resolve_attribute<'n>(&self, name: QName<'n>) -> (AttributeNamespace, LocalName<'n>) {
        self.attr_resolve_calls.fetch_add(1, Ordering::Relaxed);
        let (local, prefix) = name.decompose();
        let Some(prefix) = prefix else {
            return (AttributeNamespace::Unbound, local);
        };
        let prefix_bytes = prefix.into_inner();
        if prefix_bytes == b"xml" {
            return (AttributeNamespace::Bound(URI_ID_XML), local);
        }
        if prefix_bytes == b"xmlns" {
            return (AttributeNamespace::Bound(URI_ID_XMLNS), local);
        }
        let ns = match self.lookup_prefix_state(prefix_bytes) {
            Some(PrefixBindingState::Bound(id, _)) => AttributeNamespace::Bound(id),
            Some(PrefixBindingState::Obscured) => AttributeNamespace::Obscured,
            Some(PrefixBindingState::Unbound) | None => AttributeNamespace::Undeclared,
        };
        (ns, local)
    }

    fn resolve_element_id<'n>(&self, name: QName<'n>) -> (ResolvedUri, LocalName<'n>) {
        observation_contract! {
            rules: "-";
            collections: "field.default_bindings*1";
            scope: "one element name resolved against the active canonical URI and failed-normalization bindings";
            loss: "a namespace declaration that failed normalization";
            fallback: "report the element's namespace as Obscured rather than Unbound or Bound";
            package_loss: "independent";
        }

        let (local, prefix) = name.decompose();
        let Some(prefix) = prefix else {
            let ns = match self.default_bindings.last().copied() {
                Some((_, PrefixBindingState::Bound(id, slot), _)) => ResolvedUri::Bound(UriHandle { id, slot: Some(slot) }),
                Some((_, PrefixBindingState::Obscured, _)) => ResolvedUri::Obscured,
                Some((_, PrefixBindingState::Unbound, _)) | None => ResolvedUri::Unbound,
            };
            return (ns, local);
        };
        let prefix_bytes = prefix.into_inner();
        if prefix_bytes == b"xml" {
            return (ResolvedUri::Bound(UriHandle { id: URI_ID_XML, slot: None }), local);
        }
        if prefix_bytes == b"xmlns" {
            return (ResolvedUri::Bound(UriHandle { id: URI_ID_XMLNS, slot: None }), local);
        }
        let ns = match self.lookup_prefix_state(prefix_bytes) {
            Some(PrefixBindingState::Bound(id, slot)) => ResolvedUri::Bound(UriHandle { id, slot: Some(slot) }),
            Some(PrefixBindingState::Obscured) => ResolvedUri::Obscured,
            Some(PrefixBindingState::Unbound) | None => ResolvedUri::Undeclared,
        };
        (ns, local)
    }

    fn resolve_prefix_id(&self, prefix_bytes: &[u8]) -> Option<UriHandle> {
        if prefix_bytes == b"xml" {
            return Some(UriHandle { id: URI_ID_XML, slot: None });
        }
        if prefix_bytes == b"xmlns" {
            return None;
        }
        match self.lookup_prefix_state(prefix_bytes) {
            Some(PrefixBindingState::Bound(id, slot)) => Some(UriHandle { id, slot: Some(slot) }),
            Some(PrefixBindingState::Obscured | PrefixBindingState::Unbound) | None => None,
        }
    }

    fn lookup_uri_id(&self, value: &[u8]) -> Option<u64> {
        observation_contract! {
            rules: "-";
            collections: "field.uri_buckets*1,field.uri_slots*1";
            scope: "one URI lookup against currently active interned namespace URIs";
            loss: "URI not currently bound in active scope";
            fallback: "return None so caller falls back to static classification and unresolved scope";
            package_loss: "independent";
        }

        if value == NS_XML {
            return Some(URI_ID_XML);
        }
        if value == NS_XMLNS {
            return Some(URI_ID_XMLNS);
        }
        let hash = self.hash_uri(value);
        self.uri_buckets.get(&hash).and_then(|bucket| {
            bucket
                .as_slice()
                .iter()
                .copied()
                .find_map(|slot_idx| self.uri_slots.get(slot_idx)?.as_ref().filter(|slot| self.uri_eq(&slot.uri, value)).map(|slot| slot.id))
        })
    }

    fn uri_tag(&self, slot_idx: usize, id: u64) -> u8 {
        observation_contract! {
            rules: "-";
            collections: "field.uri_slots*1";
            scope: "one active interned URI slot looked up by binding-time slot index and canonical ID";
            loss: "slot cleared or ID mismatch";
            fallback: "return 0 (unclassified) so caller classifies from stored URI bytes";
            package_loss: "independent";
        }

        self.uri_slots.get(slot_idx).and_then(Option::as_ref).filter(|slot| slot.id == id).map_or(0, |slot| slot.uri_tag)
    }

    fn uri_bytes(&self, slot_idx: usize, id: u64) -> Option<&[u8]> {
        observation_contract! {
            rules: "-";
            collections: "field.uri_slots*1";
            scope: "one active interned URI slot looked up by binding-time slot index and canonical ID";
            loss: "slot cleared or ID mismatch";
            fallback: "return None so caller treats the handle as a built-in namespace";
            package_loss: "independent";
        }

        self.uri_slots.get(slot_idx).and_then(Option::as_ref).filter(|slot| slot.id == id).map(|slot| slot.uri.as_ref())
    }

    fn set_uri_tag(&mut self, slot_idx: usize, id: u64, tag: u8) {
        observation_contract! {
            rules: "-";
            collections: "field.uri_slots*1";
            scope: "one active interned URI slot updated with cached classification bitflags";
            loss: "slot cleared or ID mismatch";
            fallback: "no-op when the slot is no longer active";
            package_loss: "independent";
        }

        if let Some(slot) = self.uri_slots.get_mut(slot_idx).and_then(Option::as_mut)
            && slot.id == id
        {
            slot.uri_tag = tag;
        }
    }

    fn retained_uri_bytes(&self) -> usize {
        observation_contract! {
            rules: "-";
            collections: "field.uri_slots*1";
            scope: "total URI bytes retained across currently active interned namespace slots";
            loss: "none";
            fallback: "report exact sum of active interned URI slot lengths";
            package_loss: "independent";
        }

        let mut total = 0usize;
        for slot in self.uri_slots.iter().flatten() {
            total += slot.uri.len();
        }
        total
    }
}

/// Expand and bind `element`'s XML namespace declarations into `resolver` (and, when active in
/// tests / projector mode, `attr_namespaces`) at a new nesting level.
fn push_namespace_bindings(
    resolver: &mut NamespaceResolver,
    #[cfg(test)] attr_namespaces: &mut AttributeNamespaceTable,
    #[cfg(test)] isolate_empty_prefix: bool,
    element: &BytesStart<'_>,
) -> quick_xml::Result<()> {
    observation_contract! {
        rules: "-";
        collections: "type.HashSet*1,type.Vec*2";
        scope: "namespace declarations on one element, capped by max_declarations_per_element";
        loss: "declaration cap exceeded, attribute syntax error, duplicate or unnormalizable namespace binding, reserved-prefix/URI error, or nesting overflow";
        fallback: "stop scanning on attribute syntax error (callers check syntax separately for diagnostics), poison duplicate or unnormalizable parsed bindings as unknown/obscured, and return cap, reserved-namespace, or nesting errors";
        package_loss: "independent";
    }
    let level = resolver.level().checked_add(1).ok_or_else(|| std::io::Error::other("XML namespace nesting overflow"))?;
    resolver.set_level(level);
    let cap = resolver.max_declarations_per_element();
    let mut count = 0;
    let mut seen = HashSet::new();
    // Match quick-xml's resolver traversal: break on the first attribute syntax error so
    // callers checking the original attributes preserve main's diagnostics; declarations
    // after the syntax error are not scanned or poisoned.
    for attr in element.attributes().with_checks(false) {
        let Ok(attr) = attr else { break };
        let Some(prefix) = attr.key.as_namespace_binding() else { continue };
        if count >= cap {
            return Err(NamespaceError::TooManyDeclarations(cap).into());
        }
        count += 1;
        // Expand each declaration once. Resolving inherited names then reuses the canonical
        // binding regardless of the size of the original spelling or the number of descendants.
        // A duplicate namespace binding on the same start tag is poisoned (unresolved)
        // rather than letting the later duplicate win. A value that cannot be fully resolved
        // (an entity or character reference that does not expand, bad encoding) is not a
        // namespace: its spelling is never bound, so a prefix becomes unknown in the resolver
        // (so consumers can neither match nor refute a URI with it), while `attr_namespaces`
        // preserves the failed-normalization cause and canonical URI IDs across inherited
        // scopes until popped or shadowed.
        let duplicate = !seen.insert(attr.key.into_inner());
        let attr_val = (!duplicate).then(|| attr_value(&attr)).flatten();
        let operative = attr_val.as_ref().and_then(AttrValue::operative);
        let value: &[u8] = match (operative, &prefix) {
            (Some(uri), _) => uri.as_bytes(),
            (None, PrefixDeclaration::Default) => UNRESOLVED_DEFAULT,
            (None, PrefixDeclaration::Named(_)) => b"",
        };
        #[cfg(test)]
        if isolate_empty_prefix && matches!(prefix, PrefixDeclaration::Named(b"")) {
            // `quick-xml`'s `NamespaceResolver` stores `Named(b"")` with prefix length 0,
            // colliding with the default namespace. Projector mode keeps empty named bindings
            // separate from the default stack while preserving reserved-URI errors.
            if value == NS_XML {
                return Err(NamespaceError::InvalidPrefixForXml(Vec::new()).into());
            }
            if value == NS_XMLNS {
                return Err(NamespaceError::InvalidPrefixForXmlns(Vec::new()).into());
            }
            attr_namespaces.bind_named(level, b"", value, operative.is_none());
            continue;
        }
        resolver.add(prefix, Namespace(value))?;
        #[cfg(test)]
        match prefix {
            PrefixDeclaration::Default => attr_namespaces.bind_default(level, value, operative.is_none()),
            PrefixDeclaration::Named(name) => attr_namespaces.bind_named(level, name, value, operative.is_none()),
        }
    }
    Ok(())
}

/// Keep the original events for diagnostics, but bind XML-normalized namespace values.
pub(crate) struct XmlReader<'a> {
    reader: Reader<&'a [u8]>,
    resolver: NamespaceResolver,
    #[cfg(test)]
    attr_namespaces: AttributeNamespaceTable,
    pending_pop: bool,
    /// Whether [`Self::resolver`] is proven to be synchronized with the underlying cursor:
    /// `true` while every read has succeeded through the synchronized `read_event*` methods
    /// with no raw cursor advances or manual resolver/pending-pop mutations.
    #[cfg(test)]
    synchronized: bool,
    /// When enabled (projector mode), keep empty named prefix bindings (`xmlns:=...`)
    /// separate from the default namespace in [`Self::resolver`].
    #[cfg(test)]
    isolate_empty_prefix: bool,
    #[cfg(test)]
    raw_resolver_accesses: AtomicUsize,
}

impl<'a> XmlReader<'a> {
    pub(crate) fn new(text: &'a str) -> Self {
        Self {
            reader: Reader::from_reader(text.as_bytes()),
            resolver: NamespaceResolver::default(),
            #[cfg(test)]
            attr_namespaces: AttributeNamespaceTable::new(),
            pending_pop: false,
            #[cfg(test)]
            synchronized: true,
            #[cfg(test)]
            isolate_empty_prefix: false,
            #[cfg(test)]
            raw_resolver_accesses: AtomicUsize::new(0),
        }
    }

    #[cfg(test)]
    pub(crate) fn with_forced_hash_collisions(text: &'a str) -> Self {
        Self {
            reader: Reader::from_reader(text.as_bytes()),
            resolver: NamespaceResolver::default(),
            attr_namespaces: AttributeNamespaceTable::with_forced_hash_collisions(),
            pending_pop: false,
            synchronized: true,
            isolate_empty_prefix: false,
            raw_resolver_accesses: AtomicUsize::new(0),
        }
    }

    pub(crate) fn resolver(&self) -> &NamespaceResolver {
        #[cfg(test)]
        self.raw_resolver_accesses.fetch_add(1, Ordering::Relaxed);
        &self.resolver
    }

    pub(crate) fn buffer_position(&self) -> u64 {
        self.reader.buffer_position()
    }

    /// Whether [`Self::resolver`] is proven to match the underlying XML cursor (no raw reads,
    /// manual resolver mutations, or failed reads have occurred).
    #[cfg(test)]
    pub(crate) fn is_synchronized(&self) -> bool {
        self.synchronized
    }

    /// Enable projector-mode isolation of empty named prefix declarations (`xmlns:=...`)
    /// from the default namespace stack.
    #[cfg(test)]
    pub(crate) fn set_isolate_empty_prefix(&mut self, isolate: bool) {
        self.isolate_empty_prefix = isolate;
    }

    #[cfg(test)]
    pub(crate) fn attr_namespace_work(&self) -> AttrNamespaceWork {
        AttrNamespaceWork {
            uri_hash_bytes: self.attr_namespaces.uri_hasher.counters.hash_bytes.load(Ordering::Relaxed),
            long_uri_hash_bytes: self.attr_namespaces.uri_hasher.counters.long_key_hash_bytes.load(Ordering::Relaxed),
            long_uri_hash_calls: self.attr_namespaces.uri_hasher.counters.long_key_hash_calls.load(Ordering::Relaxed),
            uri_eq_bytes: self.attr_namespaces.uri_hasher.counters.eq_bytes.load(Ordering::Relaxed),
            prefix_hash_bytes: self.attr_namespaces.prefix_hasher.counters.hash_bytes.load(Ordering::Relaxed),
            long_prefix_hash_bytes: self.attr_namespaces.prefix_hasher.counters.long_key_hash_bytes.load(Ordering::Relaxed),
            long_prefix_hash_calls: self.attr_namespaces.prefix_hasher.counters.long_key_hash_calls.load(Ordering::Relaxed),
            prefix_eq_bytes: self.attr_namespaces.prefix_hasher.counters.eq_bytes.load(Ordering::Relaxed),
            attr_resolve_calls: self.attr_namespaces.attr_resolve_calls.load(Ordering::Relaxed),
            raw_resolver_accesses: self.raw_resolver_accesses.load(Ordering::Relaxed),
        }
    }

    #[cfg(test)]
    pub(crate) fn retained_uri_bytes(&self) -> usize {
        self.attr_namespaces.retained_uri_bytes()
    }

    /// Resolve an attribute name against the active namespace scope, returning a binding-time
    /// canonical URI ID for bound prefixes and distinguishing failed value normalization
    /// ([`AttributeNamespace::Obscured`]) from undeclared or explicitly unbound prefixes
    /// ([`AttributeNamespace::Undeclared`]).
    #[cfg(test)]
    pub(crate) fn resolve_attribute<'n>(&self, name: QName<'n>) -> (AttributeNamespace, LocalName<'n>) {
        self.attr_namespaces.resolve_attribute(name)
    }

    /// Resolve an element name against the active namespace scope, returning a binding-time
    /// canonical URI handle for bound default and prefixed namespaces.
    #[cfg(test)]
    pub(crate) fn resolve_element_id<'n>(&self, name: QName<'n>) -> (ResolvedUri, LocalName<'n>) {
        self.attr_namespaces.resolve_element_id(name)
    }

    /// Resolve a namespace prefix against the active scope, returning its canonical URI handle.
    #[cfg(test)]
    pub(crate) fn resolve_prefix_id(&self, prefix: &[u8]) -> Option<UriHandle> {
        self.attr_namespaces.resolve_prefix_id(prefix)
    }

    /// Look up the canonical URI ID of an already active interned URI byte slice (or built-in
    /// `xml` / `xmlns` URI).
    #[cfg(test)]
    pub(crate) fn lookup_uri_id(&self, uri: &[u8]) -> Option<u64> {
        self.attr_namespaces.lookup_uri_id(uri)
    }

    #[cfg(test)]
    pub(crate) fn uri_tag(&self, handle: UriHandle) -> u8 {
        match handle.slot {
            Some(slot_idx) => self.attr_namespaces.uri_tag(slot_idx, handle.id),
            None => 0,
        }
    }

    #[cfg(test)]
    pub(crate) fn uri_bytes(&self, handle: UriHandle) -> Option<&[u8]> {
        handle.slot.and_then(|slot_idx| self.attr_namespaces.uri_bytes(slot_idx, handle.id))
    }

    #[cfg(test)]
    pub(crate) fn set_uri_tag(&mut self, handle: UriHandle, tag: u8) {
        if let Some(slot_idx) = handle.slot {
            self.attr_namespaces.set_uri_tag(slot_idx, handle.id, tag);
        }
    }

    /// Current nesting depth of the namespace resolver stack.
    #[cfg(test)]
    pub(crate) fn resolver_level(&self) -> u16 {
        self.resolver.level()
    }

    fn push_resolver_scope_inner(&mut self, element: &BytesStart<'_>) -> quick_xml::Result<()> {
        push_namespace_bindings(
            &mut self.resolver,
            #[cfg(test)]
            &mut self.attr_namespaces,
            #[cfg(test)]
            self.isolate_empty_prefix,
            element,
        )
    }

    fn pop_resolver_scope_inner(&mut self) {
        self.resolver.pop();
        #[cfg(test)]
        self.attr_namespaces.truncate_to_level(self.resolver.level());
    }

    /// Apply any deferred scope pop from the previously read `Event::Empty` or `Event::End`
    /// without advancing the XML cursor or breaking reader synchronization.
    pub(crate) fn flush_pending_pop(&mut self) {
        if self.pending_pop {
            self.pop_resolver_scope_inner();
            self.pending_pop = false;
        }
    }

    /// Push `element`'s namespace declarations onto [`Self::resolver`] without cloning
    /// inherited bindings. Marks the reader unsynchronized (ineligible for adoption).
    #[cfg(test)]
    pub(crate) fn push_resolver_scope(&mut self, element: &BytesStart<'_>) -> quick_xml::Result<()> {
        self.synchronized = false;
        self.push_resolver_scope_inner(element)
    }

    /// Pop one namespace scope level from [`Self::resolver`]. Marks the reader unsynchronized
    /// (ineligible for adoption).
    #[cfg(test)]
    pub(crate) fn pop_resolver_scope(&mut self) {
        self.synchronized = false;
        self.pop_resolver_scope_inner();
    }

    /// Pop namespace scope levels until [`Self::resolver_level`] is at most `level`. Marks the
    /// reader unsynchronized (ineligible for adoption).
    #[cfg(test)]
    pub(crate) fn pop_resolver_to(&mut self, level: u16) {
        self.synchronized = false;
        while self.resolver.level() > level {
            self.resolver.pop();
        }
        self.attr_namespaces.truncate_to_level(self.resolver.level());
    }

    /// Set whether the next [`Self::apply_event`] / [`Self::read_event`] pops the top scope.
    /// Marks the reader unsynchronized (ineligible for adoption).
    #[cfg(test)]
    pub(crate) fn set_pending_pop(&mut self, pending: bool) {
        self.synchronized = false;
        self.pending_pop = pending;
    }

    /// Read the next zero-copy XML event from the underlying reader without updating
    /// [`Self::resolver`]. Call [`Self::apply_event`] when advancing the active namespace
    /// scope to this event. Marks the reader unsynchronized (ineligible for adoption).
    #[cfg(test)]
    pub(crate) fn read_raw_event(&mut self) -> quick_xml::Result<Event<'a>> {
        self.synchronized = false;
        self.reader.read_event()
    }

    /// Apply namespace scope transitions for a previously read event. Marks the reader
    /// unsynchronized (ineligible for adoption) because the caller supplies `event` directly.
    #[cfg(test)]
    pub(crate) fn apply_event(&mut self, event: &Event<'_>) -> quick_xml::Result<()> {
        self.synchronized = false;
        self.flush_pending_pop();
        if let Event::Start(e) | Event::Empty(e) = event {
            self.push_resolver_scope_inner(e)?;
        }
        self.pending_pop = matches!(event, Event::Empty(_) | Event::End(_));
        Ok(())
    }

    /// Read the next XML event directly borrowing from the input slice (zero-copy),
    /// maintaining in-scope namespace declarations in [`Self::resolver`].
    #[cfg(test)]
    pub(crate) fn read_event(&mut self) -> quick_xml::Result<Event<'a>> {
        self.flush_pending_pop();
        let event = match self.reader.read_event() {
            Ok(event) => event,
            Err(err) => {
                self.synchronized = false;
                return Err(err);
            }
        };
        if let Event::Start(e) | Event::Empty(e) = &event
            && let Err(err) = self.push_resolver_scope_inner(e)
        {
            self.synchronized = false;
            return Err(err);
        }
        self.pending_pop = matches!(event, Event::Empty(_) | Event::End(_));
        Ok(event)
    }

    pub(crate) fn read_event_into<'b>(&mut self, buf: &'b mut Vec<u8>) -> quick_xml::Result<Event<'b>> {
        observation_contract! {
            rules: "-";
            collections: "type.Vec*1";
            scope: "one XML event from a byte-bounded decoded part; namespace declarations capped per element";
            loss: "reader failure, namespace binding error or declaration/depth limit";
            fallback: "return the read error to the caller, retaining the already processed event prefix";
            package_loss: "independent";
        }

        self.flush_pending_pop();
        let event = match self.reader.read_event_into(buf) {
            Ok(event) => event,
            Err(err) => {
                #[cfg(test)]
                {
                    self.synchronized = false;
                }
                return Err(err);
            }
        };
        if let Event::Start(e) | Event::Empty(e) = &event
            && let Err(err) = self.push_resolver_scope_inner(e)
        {
            #[cfg(test)]
            {
                self.synchronized = false;
            }
            return Err(err);
        }
        self.pending_pop = matches!(event, Event::Empty(_) | Event::End(_));
        Ok(event)
    }

    pub(crate) fn read_resolved_event_into<'b>(&mut self, buf: &'b mut Vec<u8>) -> quick_xml::Result<(ResolveResult<'_>, Event<'b>)> {
        observation_contract! {
            rules: "-";
            collections: "type.Vec*1";
            scope: "one XML event from a byte-bounded decoded part; namespace declarations capped per element";
            loss: "reader failure, namespace binding error or declaration/depth limit";
            fallback: "return the read error to the caller, retaining the already processed event prefix";
            package_loss: "independent";
        }

        let event = self.read_event_into(buf)?;
        let namespace = match &event {
            Event::Start(e) | Event::Empty(e) => resolve_element(&self.resolver, e.name()).0,
            Event::End(e) => resolve_element(&self.resolver, e.name()).0,
            _ => ResolveResult::Unbound,
        };
        Ok((namespace, event))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use quick_xml::XmlVersion;
    use std::borrow::Cow;

    fn make_attr(raw: &'static [u8]) -> Attribute<'static> {
        Attribute { key: QName(b"v"), value: Cow::Borrowed(raw) }
    }

    fn pre_change_normalized(attr: &Attribute<'_>) -> Option<String> {
        attr.normalized_value(XmlVersion::Implicit1_0).ok().map(Cow::into_owned)
    }

    #[test]
    fn ref_kind_mask_bitops() {
        assert!(RefKindMask::EMPTY.is_empty());
        assert!(!RefKindMask::EMPTY.has_general_entity());

        let pre = RefKindMask::PREDEFINED_XML;
        let chr = RefKindMask::CHAR_REF;
        let ent = RefKindMask::GENERAL_ENTITY;

        assert!(!pre.is_empty());
        assert!(!chr.is_empty());
        assert!(!ent.is_empty());
        assert!(!pre.has_general_entity());
        assert!(!chr.has_general_entity());
        assert!(ent.has_general_entity());

        let mut all = pre | chr;
        assert!(all.has(pre));
        assert!(all.has(chr));
        assert!(!all.has(ent));
        assert_eq!(all & pre, pre);
        all |= ent;
        assert!(all.has(pre | chr | ent));
        assert!(all.has_general_entity());
    }

    #[test]
    fn attr_value_covers_clean_and_every_ref_kind_combination() {
        let pre = RefKindMask::PREDEFINED_XML;
        let chr = RefKindMask::CHAR_REF;
        let ent = RefKindMask::GENERAL_ENTITY;

        // Clean values (including XML 1.0 whitespace normalization, no references).
        for (raw, expected) in [("", ""), ("rId1", "rId1"), ("a\tb\r\nc\rd\ne", "a b c d e"), ("café", "café")] {
            let val = AttrValue::from_raw(raw);
            assert_eq!(val, Some(AttrValue::Clean(expected.to_string())), "raw={raw:?}");
            if let Some(v) = val {
                assert_eq!(v.kinds(), RefKindMask::EMPTY);
                assert!(v.is_operative());
                assert!(!v.is_obscured());
                assert_eq!(v.operative(), Some(expected));
                assert_eq!(v.into_operative(), Some(expected.to_string()));
            }
        }

        // Operative escaped kinds: PREDEFINED_XML, CHAR_REF, and PREDEFINED_XML | CHAR_REF.
        let operative_cases: &[(&str, &str, RefKindMask)] = &[
            ("&lt;&gt;&amp;&apos;&quot;", "<>&'\"", pre),
            ("&amp;lt;", "&lt;", pre),
            ("r&#x49;d&#49;", "rId1", chr),
            ("&#9;&#10;&#13;", "\t\n\r", chr),
            ("a&amp;&#x49;b", "a&Ib", pre | chr),
        ];
        for &(raw, expected, mask) in operative_cases {
            let val = AttrValue::from_raw(raw);
            assert_eq!(val, Some(AttrValue::Escaped(expected.to_string(), mask)), "raw={raw:?}");
            if let Some(v) = val {
                assert_eq!(v.kinds(), mask);
                assert!(v.is_operative());
                assert!(!v.is_obscured());
                assert_eq!(v.operative(), Some(expected));
                assert_eq!(v.into_operative(), Some(expected.to_string()));
            }
        }

        // Obscured escaped kinds: GENERAL_ENTITY alone and every combination with it.
        let obscured_cases: &[(&str, &str, RefKindMask)] = &[
            ("&hid;", "&hid;", ent),
            ("r&hid;1", "r&hid;1", ent),
            ("&amp;&hid;", "&&hid;", pre | ent),
            ("&#x49;&hid;", "I&hid;", chr | ent),
            ("&lt;&#x49;&hid;", "<I&hid;", pre | chr | ent),
            ("a\t&amp;&#x49;\r\n&hid;", "a &I &hid;", pre | chr | ent),
        ];
        for &(raw, expected_norm, mask) in obscured_cases {
            let val = AttrValue::from_raw(raw);
            assert_eq!(val, Some(AttrValue::Escaped(expected_norm.to_string(), mask)), "raw={raw:?}");
            if let Some(v) = val {
                assert_eq!(v.kinds(), mask);
                assert!(v.is_obscured());
                assert!(!v.is_operative());
                assert_eq!(v.operative(), None);
                assert_eq!(v.into_operative(), None);
            }
        }
    }

    #[test]
    fn attr_value_rejects_malformed_references_and_invalid_utf8() {
        for raw in [
            b"&" as &[u8],
            b"&unterminated",
            b"&;",
            b"&a b;",
            b"&a&b;",
            b"&#;",
            b"&#0;",
            b"&#x0;",
            b"&#xD800;",
            b"&#x110000;",
            b"&#X49;",
            b"&#+65;",
            b"&#-1;",
            b"\xff",
        ] {
            let attr = make_attr(raw);
            assert_eq!(attr_value(&attr), None, "raw={raw:?}");
            assert_eq!(attr_value_legacy(&attr), None, "raw={raw:?}");
            assert_eq!(pre_change_normalized(&attr), None, "raw={raw:?}");
        }

        // XML 1.0 §2.2 forbidden scalars (via character reference or literal) and XML 1.0 §3.1
        // literal `<` in attribute values are rejected by `AttrValue` (tighter than quick-xml's
        // permissive `Implicit1_0` helper).
        for raw in [b"&#1;" as &[u8], b"&#xB;", b"&#x1F;", b"&#xFFFE;", b"&#xFFFF;", b"a<b", b"\x01"] {
            let attr = make_attr(raw);
            assert_eq!(attr_value(&attr), None, "raw={raw:?}");
            assert_eq!(attr_value_legacy(&attr), None, "raw={raw:?}");
        }
    }

    #[test]
    fn legacy_accessor_matches_quick_xml_byte_for_byte() {
        // `attr_value_legacy` matches quick-xml on all legal XML 1.0 inputs while tightening
        // XML-1.0-illegal `Char`s and literal `<` (covered in the test above).
        let samples: &[&[u8]] = &[
            b"",
            b"rId1",
            b"a\tb\r\nc\rd\ne",
            b"&lt;&gt;&amp;&apos;&quot;",
            b"&amp;lt;",
            b"r&#x49;d1",
            b"&#65;&#x42;&#9;&#10;&#13;&#x00E9;",
            b"a&amp;&#x49;\tb",
            b"&hid;",
            b"r&hid;1",
            b"&amp;&hid;",
            b"&#x49;&hid;",
            b"&lt;&#x49;&hid;",
            b"&unterminated",
            b"&;",
            b"&#0;",
            b"&#xD800;",
            b"&#X49;",
            b"\xff",
        ];
        for &raw in samples {
            let attr = make_attr(raw);
            assert_eq!(attr_value_legacy(&attr), pre_change_normalized(&attr), "raw={raw:?}");
        }
    }

    #[test]
    fn xml_reader_tainted_namespace_uris_fail_closed_and_char_refs_bind() {
        let resolve_inner = |xml: &str| -> Vec<(String, Option<String>, bool)> {
            let mut reader = XmlReader::new(xml);
            let mut buf = Vec::new();
            let mut out = Vec::new();
            loop {
                match reader.read_resolved_event_into(&mut buf) {
                    Ok((ns, Event::Start(e) | Event::Empty(e))) => {
                        let local = String::from_utf8_lossy(e.local_name().as_ref()).into_owned();
                        let (bound, unknown) = match ns {
                            ResolveResult::Bound(uri) => (Some(String::from_utf8_lossy(uri.as_ref()).into_owned()), false),
                            ResolveResult::Unknown(_) => (None, true),
                            ResolveResult::Unbound => (None, false),
                        };
                        out.push((local, bound, unknown));
                    }
                    Ok((_, Event::Eof)) | Err(_) => break,
                    Ok(_) => {}
                }
                buf.clear();
            }
            out
        };

        // General-entity default namespace becomes Unknown (never Unbound or outer URI);
        // character-reference default namespace binds to the decoded URI.
        let default_xml = concat!(r#"<root xmlns="urn:outer">"#, r#"<obscured xmlns="&ns;"/>"#, r#"<charref xmlns="urn:&#x6f;k"/>"#, r#"</root>"#,);
        assert_eq!(
            resolve_inner(default_xml),
            vec![
                ("root".to_string(), Some("urn:outer".to_string()), false),
                ("obscured".to_string(), None, true),
                ("charref".to_string(), Some("urn:ok".to_string()), false),
            ]
        );

        // General-entity named namespace shadows an outer binding as Unknown;
        // predefined + character-reference named namespace binds cleanly.
        let named_xml = concat!(
            r#"<p:root xmlns:p="urn:outer">"#,
            r#"<p:obscured xmlns:p="&ns;"/>"#,
            r#"<p:charref xmlns:p="urn:a&amp;&#x62;"/>"#,
            r#"</p:root>"#,
        );
        assert_eq!(
            resolve_inner(named_xml),
            vec![
                ("root".to_string(), Some("urn:outer".to_string()), false),
                ("obscured".to_string(), None, true),
                ("charref".to_string(), Some("urn:a&b".to_string()), false),
            ]
        );

        // Duplicate default or named namespace bindings on a single start tag are poisoned
        // (Unknown) rather than letting the later duplicate win or falling back to an outer scope.
        let dup_default = concat!(
            r#"<outer xmlns="urn:outer">"#,
            r#"<dup xmlns="urn:a" xmlns="urn:b"><child/></dup>"#,
            r#"<triple xmlns="urn:a" xmlns="urn:b" xmlns="urn:c"/>"#,
            r#"</outer>"#,
        );
        assert_eq!(
            resolve_inner(dup_default),
            vec![
                ("outer".to_string(), Some("urn:outer".to_string()), false),
                ("dup".to_string(), None, true),
                ("child".to_string(), None, true),
                ("triple".to_string(), None, true),
            ]
        );

        let dup_named = concat!(r#"<p:outer xmlns:p="urn:outer">"#, r#"<p:dup xmlns:p="urn:a" xmlns:p="urn:b"><p:child/></p:dup>"#, r#"</p:outer>"#,);
        assert_eq!(
            resolve_inner(dup_named),
            vec![("outer".to_string(), Some("urn:outer".to_string()), false), ("dup".to_string(), None, true), ("child".to_string(), None, true),]
        );
    }
}
