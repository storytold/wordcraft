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
pub(crate) const NS_XML: &[u8] = b"http://www.w3.org/XML/1998/namespace";

/// Built-in XMLNS namespace URI (`xmlns` prefix).
#[cfg(test)]
pub(crate) const NS_XMLNS: &[u8] = b"http://www.w3.org/2000/xmlns/";

/// Canonical URI ID reserved for the built-in `xml` namespace
/// (`http://www.w3.org/XML/1998/namespace`).
#[cfg(test)]
pub(crate) const URI_ID_XML: u64 = 0;

/// Canonical URI ID reserved for the built-in `xmlns` namespace
/// (`http://www.w3.org/2000/xmlns/`).
#[cfg(test)]
pub(crate) const URI_ID_XMLNS: u64 = 1;

/// First canonical URI ID assigned to user-declared namespace bindings.
#[cfg(test)]
const FIRST_DYNAMIC_URI_ID: u64 = 2;

/// Copyable canonical namespace URI identity and immutable MCE policy class bits, constructed
/// exclusively inside [`AttributeNamespaceTable`]. Membership checks, duplicate detection, and
/// rule keys use [`Self::id`] alone; a handle grants no slot access.
#[cfg(test)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct UriHandle {
    id: u64,
    class: crate::mce::UriClass,
}

#[cfg(test)]
impl UriHandle {
    pub(crate) const fn id(self) -> u64 {
        self.id
    }

    pub(crate) const fn is_mc(self) -> bool {
        self.class.is_mc()
    }

    pub(crate) const fn is_ignorable_keep(self) -> bool {
        self.class.is_ignorable_keep()
    }

    pub(crate) const fn is_requires_supported(self) -> bool {
        self.class.is_requires_supported()
    }

    pub(crate) const fn class(self) -> crate::mce::UriClass {
        self.class
    }
}

/// Permanent descriptor for a reserved XML namespace (`xml` -> 0, `xmlns` -> 1). Neither
/// reserved URI can occupy a dynamic slot or reference count.
#[cfg(test)]
struct ReservedUriDescriptor {
    prefix: &'static [u8],
    uri: &'static [u8],
    handle: UriHandle,
}

#[cfg(test)]
const RESERVED_XML: ReservedUriDescriptor =
    ReservedUriDescriptor { prefix: b"xml", uri: NS_XML, handle: UriHandle { id: URI_ID_XML, class: crate::mce::UriClass::EMPTY } };

#[cfg(test)]
const RESERVED_XMLNS: ReservedUriDescriptor =
    ReservedUriDescriptor { prefix: b"xmlns", uri: NS_XMLNS, handle: UriHandle { id: URI_ID_XMLNS, class: crate::mce::UriClass::EMPTY } };

#[cfg(test)]
const RESERVED_URIS: [ReservedUriDescriptor; 2] = [RESERVED_XML, RESERVED_XMLNS];

/// Namespace resolution of an element name or prefix against the active scope in [`XmlReader`],
/// carrying a binding-time canonical URI handle for bound namespaces.
#[cfg(test)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ResolvedUri {
    /// Unprefixed element with no active default namespace (or explicitly unbound `xmlns=""`).
    Unbound,
    /// Namespace bound cleanly to a canonical URI handle assigned at binding time. Equal
    /// normalized URI bytes share the same ID and class bits across default, named, descendant,
    /// and alias bindings within their active scopes.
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
    /// Prefixed attribute whose prefix resolved cleanly to a canonical namespace URI handle
    /// assigned at binding time. Equal normalized URI bytes share the same ID and class bits
    /// across descendants and alias prefixes within their active scopes.
    Bound(UriHandle),
    /// Prefixed attribute whose active `xmlns:prefix` declaration failed value
    /// normalization (e.g. an unexpanded general entity or malformed character reference),
    /// leaving its real namespace URI unknowable.
    Obscured,
    /// Prefixed attribute whose prefix is not bound in the current scope (undeclared or
    /// explicitly unbound).
    Undeclared,
}

/// Caller category for canonical attribute resolution metering in tests.
#[cfg(test)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum AttrResolveSite {
    Direct,
    ControlScan,
    SkippedCheck,
    ConsumerQuery,
}

/// Active state of a default or named namespace binding at a given scope level.
#[cfg(test)]
#[derive(Clone, Copy, PartialEq, Eq)]
enum PrefixBindingState {
    Bound(UriHandle),
    Obscured,
    Unbound,
}

/// Outcome of the sole URI-table search primitive [`AttributeNamespaceTable::probe_uri`].
#[cfg(test)]
enum UriProbe {
    Reserved(UriHandle),
    DynamicHit(usize, UriHandle),
    Miss(u64),
}

/// Key byte-length threshold above which `#[cfg(test)]` hash instrumentation also records
/// long-key hash work separately, so churn regressions pin that long surviving keys are not
/// re-hashed during map growth or rebuild-after-deletion.
#[cfg(test)]
pub(crate) const LONG_KEY_HASH_THRESHOLD: usize = 1024;

#[cfg(test)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct HashWorkSnapshot {
    pub(crate) byte_hash_writes: usize,
    pub(crate) byte_hash_bytes: usize,
    pub(crate) long_key_hash_calls: usize,
    pub(crate) long_key_hash_bytes: usize,
    pub(crate) fixed_key_hash_writes: usize,
    pub(crate) fixed_key_hash_bytes: usize,
    pub(crate) finish_calls: usize,
    pub(crate) eq_calls: usize,
    pub(crate) eq_bytes: usize,
    pub(crate) long_eq_bytes: usize,
}

#[cfg(test)]
#[derive(Clone)]
pub(crate) struct HashWorkCounters {
    byte_hash_writes: Arc<AtomicUsize>,
    byte_hash_bytes: Arc<AtomicUsize>,
    long_key_hash_calls: Arc<AtomicUsize>,
    long_key_hash_bytes: Arc<AtomicUsize>,
    fixed_key_hash_writes: Arc<AtomicUsize>,
    fixed_key_hash_bytes: Arc<AtomicUsize>,
    finish_calls: Arc<AtomicUsize>,
    eq_calls: Arc<AtomicUsize>,
    eq_bytes: Arc<AtomicUsize>,
    long_eq_bytes: Arc<AtomicUsize>,
}

#[cfg(test)]
impl HashWorkCounters {
    pub(crate) fn new() -> Self {
        Self {
            byte_hash_writes: Arc::new(AtomicUsize::new(0)),
            byte_hash_bytes: Arc::new(AtomicUsize::new(0)),
            long_key_hash_calls: Arc::new(AtomicUsize::new(0)),
            long_key_hash_bytes: Arc::new(AtomicUsize::new(0)),
            fixed_key_hash_writes: Arc::new(AtomicUsize::new(0)),
            fixed_key_hash_bytes: Arc::new(AtomicUsize::new(0)),
            finish_calls: Arc::new(AtomicUsize::new(0)),
            eq_calls: Arc::new(AtomicUsize::new(0)),
            eq_bytes: Arc::new(AtomicUsize::new(0)),
            long_eq_bytes: Arc::new(AtomicUsize::new(0)),
        }
    }

    pub(crate) fn record_eq(&self, a: &[u8], b: &[u8]) -> bool {
        if a.len() != b.len() {
            return false;
        }
        self.eq_calls.fetch_add(1, Ordering::Relaxed);
        self.eq_bytes.fetch_add(a.len(), Ordering::Relaxed);
        if a.len() >= LONG_KEY_HASH_THRESHOLD {
            self.long_eq_bytes.fetch_add(a.len(), Ordering::Relaxed);
        }
        a == b
    }

    pub(crate) fn snapshot(&self) -> HashWorkSnapshot {
        HashWorkSnapshot {
            byte_hash_writes: self.byte_hash_writes.load(Ordering::Relaxed),
            byte_hash_bytes: self.byte_hash_bytes.load(Ordering::Relaxed),
            long_key_hash_calls: self.long_key_hash_calls.load(Ordering::Relaxed),
            long_key_hash_bytes: self.long_key_hash_bytes.load(Ordering::Relaxed),
            fixed_key_hash_writes: self.fixed_key_hash_writes.load(Ordering::Relaxed),
            fixed_key_hash_bytes: self.fixed_key_hash_bytes.load(Ordering::Relaxed),
            finish_calls: self.finish_calls.load(Ordering::Relaxed),
            eq_calls: self.eq_calls.load(Ordering::Relaxed),
            eq_bytes: self.eq_bytes.load(Ordering::Relaxed),
            long_eq_bytes: self.long_eq_bytes.load(Ordering::Relaxed),
        }
    }
}

#[cfg(test)]
#[derive(Clone, Copy)]
enum HashMode {
    Keyed,
    Forced(u64),
    Deterministic,
}

#[cfg(test)]
#[derive(Clone)]
pub(crate) struct CountingBuildHasher {
    inner: RandomState,
    counters: HashWorkCounters,
    mode: HashMode,
}

#[cfg(test)]
impl CountingBuildHasher {
    pub(crate) fn new() -> Self {
        Self { inner: RandomState::new(), counters: HashWorkCounters::new(), mode: HashMode::Keyed }
    }

    pub(crate) fn with_forced_hash(fixed: u64) -> Self {
        Self { inner: RandomState::new(), counters: HashWorkCounters::new(), mode: HashMode::Forced(fixed) }
    }

    pub(crate) fn with_deterministic_hash() -> Self {
        Self { inner: RandomState::new(), counters: HashWorkCounters::new(), mode: HashMode::Deterministic }
    }

    pub(crate) fn snapshot(&self) -> HashWorkSnapshot {
        self.counters.snapshot()
    }

    pub(crate) fn eq_bytes(&self, a: &[u8], b: &[u8]) -> bool {
        self.counters.record_eq(a, b)
    }
}

#[cfg(test)]
pub(crate) struct CountingHasher {
    inner: DefaultHasher,
    counters: HashWorkCounters,
    force_hash: Option<u64>,
}

#[cfg(test)]
impl Hasher for CountingHasher {
    fn finish(&self) -> u64 {
        self.counters.finish_calls.fetch_add(1, Ordering::Relaxed);
        self.force_hash.unwrap_or_else(|| self.inner.finish())
    }

    fn write(&mut self, bytes: &[u8]) {
        self.counters.byte_hash_writes.fetch_add(1, Ordering::Relaxed);
        self.counters.byte_hash_bytes.fetch_add(bytes.len(), Ordering::Relaxed);
        if bytes.len() >= LONG_KEY_HASH_THRESHOLD {
            self.counters.long_key_hash_bytes.fetch_add(bytes.len(), Ordering::Relaxed);
            self.counters.long_key_hash_calls.fetch_add(1, Ordering::Relaxed);
        }
        self.inner.write(bytes);
    }

    fn write_u8(&mut self, i: u8) {
        self.counters.fixed_key_hash_writes.fetch_add(1, Ordering::Relaxed);
        self.counters.fixed_key_hash_bytes.fetch_add(std::mem::size_of::<u8>(), Ordering::Relaxed);
        self.inner.write_u8(i);
    }

    fn write_u16(&mut self, i: u16) {
        self.counters.fixed_key_hash_writes.fetch_add(1, Ordering::Relaxed);
        self.counters.fixed_key_hash_bytes.fetch_add(std::mem::size_of::<u16>(), Ordering::Relaxed);
        self.inner.write_u16(i);
    }

    fn write_u32(&mut self, i: u32) {
        self.counters.fixed_key_hash_writes.fetch_add(1, Ordering::Relaxed);
        self.counters.fixed_key_hash_bytes.fetch_add(std::mem::size_of::<u32>(), Ordering::Relaxed);
        self.inner.write_u32(i);
    }

    fn write_u64(&mut self, i: u64) {
        self.counters.fixed_key_hash_writes.fetch_add(1, Ordering::Relaxed);
        self.counters.fixed_key_hash_bytes.fetch_add(std::mem::size_of::<u64>(), Ordering::Relaxed);
        self.inner.write_u64(i);
    }

    fn write_u128(&mut self, i: u128) {
        self.counters.fixed_key_hash_writes.fetch_add(1, Ordering::Relaxed);
        self.counters.fixed_key_hash_bytes.fetch_add(std::mem::size_of::<u128>(), Ordering::Relaxed);
        self.inner.write_u128(i);
    }

    fn write_usize(&mut self, i: usize) {
        self.counters.fixed_key_hash_writes.fetch_add(1, Ordering::Relaxed);
        self.counters.fixed_key_hash_bytes.fetch_add(std::mem::size_of::<usize>(), Ordering::Relaxed);
        self.inner.write_usize(i);
    }

    fn write_i8(&mut self, i: i8) {
        self.counters.fixed_key_hash_writes.fetch_add(1, Ordering::Relaxed);
        self.counters.fixed_key_hash_bytes.fetch_add(std::mem::size_of::<i8>(), Ordering::Relaxed);
        self.inner.write_i8(i);
    }

    fn write_i16(&mut self, i: i16) {
        self.counters.fixed_key_hash_writes.fetch_add(1, Ordering::Relaxed);
        self.counters.fixed_key_hash_bytes.fetch_add(std::mem::size_of::<i16>(), Ordering::Relaxed);
        self.inner.write_i16(i);
    }

    fn write_i32(&mut self, i: i32) {
        self.counters.fixed_key_hash_writes.fetch_add(1, Ordering::Relaxed);
        self.counters.fixed_key_hash_bytes.fetch_add(std::mem::size_of::<i32>(), Ordering::Relaxed);
        self.inner.write_i32(i);
    }

    fn write_i64(&mut self, i: i64) {
        self.counters.fixed_key_hash_writes.fetch_add(1, Ordering::Relaxed);
        self.counters.fixed_key_hash_bytes.fetch_add(std::mem::size_of::<i64>(), Ordering::Relaxed);
        self.inner.write_i64(i);
    }

    fn write_i128(&mut self, i: i128) {
        self.counters.fixed_key_hash_writes.fetch_add(1, Ordering::Relaxed);
        self.counters.fixed_key_hash_bytes.fetch_add(std::mem::size_of::<i128>(), Ordering::Relaxed);
        self.inner.write_i128(i);
    }

    fn write_isize(&mut self, i: isize) {
        self.counters.fixed_key_hash_writes.fetch_add(1, Ordering::Relaxed);
        self.counters.fixed_key_hash_bytes.fetch_add(std::mem::size_of::<isize>(), Ordering::Relaxed);
        self.inner.write_isize(i);
    }
}

#[cfg(test)]
impl BuildHasher for CountingBuildHasher {
    type Hasher = CountingHasher;

    fn build_hasher(&self) -> Self::Hasher {
        let (inner, force_hash) = match self.mode {
            HashMode::Keyed => (self.inner.build_hasher(), None),
            HashMode::Forced(fixed) => (self.inner.build_hasher(), Some(fixed)),
            HashMode::Deterministic => (DefaultHasher::new(), None),
        };
        CountingHasher { inner, counters: self.counters.clone(), force_hash }
    }
}

#[cfg(test)]
type TableBuildHasher = CountingBuildHasher;

/// Owned heap byte allocations and releases tracked by purpose in tests.
#[cfg(test)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct PayloadAllocWork {
    pub(crate) alloc_count: usize,
    pub(crate) alloc_bytes: usize,
    pub(crate) drop_count: usize,
    pub(crate) drop_bytes: usize,
}

#[cfg(test)]
impl PayloadAllocWork {
    pub(crate) const fn new() -> Self {
        Self { alloc_count: 0, alloc_bytes: 0, drop_count: 0, drop_bytes: 0 }
    }

    pub(crate) fn record_alloc(&mut self, len: usize) {
        self.alloc_count += 1;
        self.alloc_bytes += len;
    }

    pub(crate) fn record_drop(&mut self, len: usize) {
        self.drop_count += 1;
        self.drop_bytes += len;
    }
}

/// Approximate bucket-array storage for a `HashMap`/`HashSet` with `cap` logical capacity.
#[cfg(test)]
pub(crate) fn hash_table_capacity_bytes<T>(cap: usize) -> usize {
    if cap == 0 {
        return 0;
    }
    let buckets = if cap < 4 {
        4
    } else if cap < 8 {
        8
    } else {
        (cap.saturating_mul(8) / 7).next_power_of_two()
    };
    buckets.saturating_mul(std::mem::size_of::<T>().saturating_add(1)).saturating_add(16)
}

/// Exhaustive retention accounting for [`AttributeNamespaceTable`] separated into live payload
/// bytes and container metadata capacities.
#[cfg(test)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct TableRetention {
    pub(crate) live_uri_payload_bytes: usize,
    pub(crate) live_prefix_payload_bytes: usize,
    pub(crate) live_uri_slot_count: usize,
    pub(crate) uri_slot_high_water: usize,
    pub(crate) live_prefix_slot_count: usize,
    pub(crate) uri_metadata_capacity_bytes: usize,
    pub(crate) prefix_metadata_capacity_bytes: usize,
    pub(crate) uri_payload_alloc: PayloadAllocWork,
    pub(crate) prefix_payload_alloc: PayloadAllocWork,
}

/// Actual hash, equality, classification, copy, and resolution work observed in [`XmlReader`]
/// during tests.
#[cfg(test)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct AttrNamespaceWork {
    pub(crate) uri_hash_writes: usize,
    pub(crate) uri_hash_bytes: usize,
    pub(crate) long_uri_hash_bytes: usize,
    pub(crate) long_uri_hash_calls: usize,
    pub(crate) uri_eq_calls: usize,
    pub(crate) uri_eq_bytes: usize,
    pub(crate) long_uri_eq_bytes: usize,
    pub(crate) uri_bucket_hash_ops: usize,
    pub(crate) uri_bucket_fixed_hash_bytes: usize,
    pub(crate) uri_bucket_byte_hash_bytes: usize,
    pub(crate) prefix_hash_writes: usize,
    pub(crate) prefix_hash_bytes: usize,
    pub(crate) long_prefix_hash_bytes: usize,
    pub(crate) long_prefix_hash_calls: usize,
    pub(crate) prefix_eq_calls: usize,
    pub(crate) prefix_eq_bytes: usize,
    pub(crate) prefix_bucket_hash_ops: usize,
    pub(crate) prefix_bucket_fixed_hash_bytes: usize,
    pub(crate) prefix_bucket_byte_hash_bytes: usize,
    pub(crate) uri_class_work: crate::mce::UriClassWork,
    pub(crate) uri_payload_alloc: PayloadAllocWork,
    pub(crate) prefix_payload_alloc: PayloadAllocWork,
    pub(crate) attr_resolve_calls: usize,
    pub(crate) direct_attr_resolve_calls: usize,
    pub(crate) control_attr_resolve_calls: usize,
    pub(crate) skipped_attr_resolve_calls: usize,
    pub(crate) consumer_attr_resolve_calls: usize,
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

    fn heap_capacity_bytes(&self) -> usize {
        match self {
            Self::One(_) => 0,
            Self::Many(indices) => indices.capacity().saturating_mul(std::mem::size_of::<usize>()),
        }
    }

    fn push(&mut self, slot_idx: usize) {
        observation_contract! {
            rules: "-";
            collections: "type.Vec*1";
            scope: "collision bucket in scoped binding-time canonical URI/prefix table bounded by element depth and per-element declaration cap (up to 131,328 = (depth + 1) * 256 live bindings at default depth 512 and 256 declarations/element, since the reader pushes before the depth check and an Empty can sit below 512 opens)";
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
    handle: UriHandle,
    refcount: usize,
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
/// Reserved URIs (`xml` -> 0, `xmlns` -> 1) are served from permanent static descriptors with
/// no dynamic slot or reference count. Every remaining nonempty operative normalized URI value
/// and declared prefix is hashed once with a keyed 64-bit hash at binding time, and fresh
/// dynamic URIs are classified once at creation against the fixed MCE policy tables. The bucket
/// maps key solely on fixed-size `u64` hashes, so map growth, rebuild-after-deletion, and
/// scope-pop eviction never re-hash or read stored URI or prefix bytes; stored bytes are
/// compared only on length-matched candidate bucket hits (aliases and genuine hash collisions).
/// Prefix and URI collision chains are bounded by live bindings (`(depth + 1) * max_declarations_per_element`,
/// up to 131,328 entries at default depth 512 and 256 declarations/element because the reader
/// pushes before the depth check and an `Event::Empty` can sit below 512 opens). Element, attribute,
/// and prefix resolution returns a copyable [`UriHandle`] carrying the canonical `u64` ID and
/// immutable policy bits without touching stored URI bytes.
#[cfg(test)]
struct AttributeNamespaceTable {
    prefix_hasher: TableBuildHasher,
    prefix_bucket_hasher: TableBuildHasher,
    prefix_buckets: HashMap<u64, SlotBucket, TableBuildHasher>,
    prefix_slots: Vec<Option<PrefixSlot>>,
    free_prefix_slots: Vec<usize>,
    uri_hasher: TableBuildHasher,
    uri_bucket_hasher: TableBuildHasher,
    uri_buckets: HashMap<u64, SlotBucket, TableBuildHasher>,
    uri_slots: Vec<Option<UriSlot>>,
    free_uri_slots: Vec<usize>,
    default_bindings: Vec<(u16, PrefixBindingState, Option<usize>)>,
    scope_pushes: Vec<ScopedPrefixPush>,
    next_uri_id: u64,
    uri_class_counters: crate::mce::UriClassCounters,
    uri_payload_alloc: PayloadAllocWork,
    prefix_payload_alloc: PayloadAllocWork,
    direct_attr_resolve_calls: AtomicUsize,
    control_attr_resolve_calls: AtomicUsize,
    skipped_attr_resolve_calls: AtomicUsize,
    consumer_attr_resolve_calls: AtomicUsize,
}

#[cfg(test)]
impl AttributeNamespaceTable {
    fn new() -> Self {
        Self::with_hashers(CountingBuildHasher::new(), CountingBuildHasher::new(), CountingBuildHasher::new(), CountingBuildHasher::new())
    }

    fn with_forced_hash_collisions() -> Self {
        let fixed = 0x5eed_cafe_1234_5678;
        Self::with_hashers(
            CountingBuildHasher::with_forced_hash(fixed),
            CountingBuildHasher::with_forced_hash(fixed),
            CountingBuildHasher::with_forced_hash(fixed),
            CountingBuildHasher::with_forced_hash(fixed),
        )
    }

    fn with_deterministic_hashes() -> Self {
        Self::with_hashers(
            CountingBuildHasher::with_deterministic_hash(),
            CountingBuildHasher::with_deterministic_hash(),
            CountingBuildHasher::with_deterministic_hash(),
            CountingBuildHasher::with_deterministic_hash(),
        )
    }

    fn with_hashers(
        prefix_hasher: TableBuildHasher,
        prefix_bucket_hasher: TableBuildHasher,
        uri_hasher: TableBuildHasher,
        uri_bucket_hasher: TableBuildHasher,
    ) -> Self {
        observation_contract! {
            rules: "-";
            collections: "type.HashMap*2,type.Vec*6";
            scope: "scoped binding-time canonical URI and prefix table bounded by element depth and per-element declaration cap (prefix/URI chains capped by live bindings, up to 131,328 = (depth + 1) * 256 entries at default depth 512 and 256 declarations/element)";
            loss: "reader failure, namespace binding error, URI ID exhaustion, or declaration/depth limit";
            fallback: "return read error or mark failed namespace binding as obscured until its scope pops";
            package_loss: "independent";
        }

        Self {
            prefix_buckets: HashMap::with_hasher(prefix_bucket_hasher.clone()),
            prefix_hasher,
            prefix_bucket_hasher,
            prefix_slots: Vec::new(),
            free_prefix_slots: Vec::new(),
            uri_buckets: HashMap::with_hasher(uri_bucket_hasher.clone()),
            uri_hasher,
            uri_bucket_hasher,
            uri_slots: Vec::new(),
            free_uri_slots: Vec::new(),
            default_bindings: Vec::new(),
            scope_pushes: Vec::new(),
            next_uri_id: FIRST_DYNAMIC_URI_ID,
            uri_class_counters: crate::mce::UriClassCounters::new(),
            uri_payload_alloc: PayloadAllocWork::new(),
            prefix_payload_alloc: PayloadAllocWork::new(),
            direct_attr_resolve_calls: AtomicUsize::new(0),
            control_attr_resolve_calls: AtomicUsize::new(0),
            skipped_attr_resolve_calls: AtomicUsize::new(0),
            consumer_attr_resolve_calls: AtomicUsize::new(0),
        }
    }

    fn hash_uri(&self, value: &[u8]) -> u64 {
        self.uri_hasher.hash_one(value)
    }

    fn uri_eq(&self, a: &[u8], b: &[u8]) -> bool {
        self.uri_hasher.eq_bytes(a, b)
    }

    fn hash_prefix(&self, prefix: &[u8]) -> u64 {
        self.prefix_hasher.hash_one(prefix)
    }

    fn prefix_eq(&self, a: &[u8], b: &[u8]) -> bool {
        self.prefix_hasher.eq_bytes(a, b)
    }

    /// Sole URI-table search primitive: checks permanent reserved descriptors first by exact
    /// normalized bytes, then probes the keyed dynamic bucket checking length before equality.
    fn probe_uri(&self, value: &[u8]) -> UriProbe {
        observation_contract! {
            rules: "-";
            collections: "field.uri_buckets*1,field.uri_slots*1";
            scope: "one exact normalized URI probe against reserved descriptors and live dynamic URI slots (chains capped by live bindings, up to 131,328 = (depth + 1) * 256 entries at default depth 512 and 256 declarations/element)";
            loss: "URI not currently bound in active scope";
            fallback: "return Miss with computed keyed hash so binding acquisition allocates a slot or read-only literal probe falls back to static policy";
            package_loss: "independent";
        }

        for desc in RESERVED_URIS {
            if self.uri_eq(desc.uri, value) {
                return UriProbe::Reserved(desc.handle);
            }
        }
        let hash = self.hash_uri(value);
        if let Some(bucket) = self.uri_buckets.get(&hash) {
            for &slot_idx in bucket.as_slice() {
                if let Some(slot) = self.uri_slots.get(slot_idx).and_then(Option::as_ref)
                    && self.uri_eq(&slot.uri, value)
                {
                    return UriProbe::DynamicHit(slot_idx, slot.handle);
                }
            }
        }
        UriProbe::Miss(hash)
    }

    fn probe_uri_readonly(&self, value: &[u8]) -> Option<UriHandle> {
        match self.probe_uri(value) {
            UriProbe::Reserved(handle) | UriProbe::DynamicHit(_, handle) => Some(handle),
            UriProbe::Miss(_) => None,
        }
    }

    fn acquire_uri(&mut self, value: &[u8]) -> quick_xml::Result<(UriHandle, Option<usize>)> {
        observation_contract! {
            rules: "-";
            collections: "field.free_uri_slots*1,field.uri_buckets*1,field.uri_slots*4";
            scope: "binding-time canonical URI acquisition bounded by live declarations (chains capped by live bindings, up to 131,328 = (depth + 1) * 256 entries at default depth 512 and 256 declarations/element)";
            loss: "reader failure, namespace binding error, URI ID exhaustion, or declaration/depth limit";
            fallback: "return permanent reserved handle with no slot on reserved hit, increment refcount on live dynamic hit, or error before insertion on u64 ID exhaustion";
            package_loss: "independent";
        }

        match self.probe_uri(value) {
            UriProbe::Reserved(handle) => Ok((handle, None)),
            UriProbe::DynamicHit(slot_idx, handle) => {
                if let Some(slot) = self.uri_slots.get_mut(slot_idx).and_then(Option::as_mut) {
                    slot.refcount += 1;
                }
                Ok((handle, Some(slot_idx)))
            }
            UriProbe::Miss(hash) => {
                let id = self.next_uri_id;
                let next_id = id.checked_add(1).ok_or_else(|| std::io::Error::other("XML namespace URI ID overflow"))?;
                let class = crate::mce::classify_uri_bytes(value, &self.uri_class_counters);
                self.next_uri_id = next_id;
                let handle = UriHandle { id, class };
                let slot_idx = match self.free_uri_slots.pop() {
                    Some(idx) => idx,
                    None => {
                        self.uri_slots.push(None);
                        self.uri_slots.len() - 1
                    }
                };
                let boxed: Box<[u8]> = Box::from(value);
                self.uri_payload_alloc.record_alloc(boxed.len());
                self.uri_slots[slot_idx] = Some(UriSlot { uri: boxed, hash, handle, refcount: 1 });
                match self.uri_buckets.entry(hash) {
                    Entry::Occupied(mut occ) => occ.get_mut().push(slot_idx),
                    Entry::Vacant(vac) => {
                        vac.insert(SlotBucket::One(slot_idx));
                    }
                }
                Ok((handle, Some(slot_idx)))
            }
        }
    }

    fn release_uri_slot(&mut self, slot_idx: usize) {
        observation_contract! {
            rules: "-";
            collections: "field.free_uri_slots*1,field.uri_buckets*1,field.uri_slots*2";
            scope: "scoped binding-time canonical URI release bounded by live declarations";
            loss: "reader failure, namespace binding error, or declaration/depth limit";
            fallback: "decrement refcount and free slot by cached hash on zero without reading stored bytes";
            package_loss: "independent";
        }

        if let Some(slot) = self.uri_slots.get_mut(slot_idx).and_then(Option::as_mut) {
            slot.refcount -= 1;
            if slot.refcount == 0
                && let Some(removed) = self.uri_slots[slot_idx].take()
            {
                self.uri_payload_alloc.record_drop(removed.uri.len());
                if let Entry::Occupied(mut occ) = self.uri_buckets.entry(removed.hash)
                    && occ.get_mut().remove(slot_idx)
                {
                    occ.remove();
                }
                self.free_uri_slots.push(slot_idx);
            }
        }
    }

    fn bind_default(&mut self, level: u16, value: &[u8], obscured: bool) -> quick_xml::Result<()> {
        observation_contract! {
            rules: "-";
            collections: "field.default_bindings*1";
            scope: "scoped default namespace binding bounded by element depth and per-element declaration cap";
            loss: "reader failure, namespace binding error, URI ID exhaustion, or declaration/depth limit";
            fallback: "return read error or mark failed default namespace as obscured until its scope pops";
            package_loss: "independent";
        }

        let (state, uri_slot) = if obscured {
            (PrefixBindingState::Obscured, None)
        } else if value.is_empty() {
            (PrefixBindingState::Unbound, None)
        } else {
            let (handle, slot_idx) = self.acquire_uri(value)?;
            (PrefixBindingState::Bound(handle), slot_idx)
        };
        self.default_bindings.push((level, state, uri_slot));
        Ok(())
    }

    fn bind_named(&mut self, level: u16, prefix: &[u8], value: &[u8], obscured: bool) -> quick_xml::Result<()> {
        observation_contract! {
            rules: "-";
            collections: "field.bindings*1,field.free_prefix_slots*1,field.prefix_buckets*2,field.prefix_slots*5,field.scope_pushes*1,type.Vec*1";
            scope: "scoped named prefix binding bounded by element depth and per-element declaration cap (prefix chains capped by live bindings, up to 131,328 = (depth + 1) * 256 entries at default depth 512 and 256 declarations/element)";
            loss: "reader failure, namespace binding error, URI ID exhaustion, or declaration/depth limit";
            fallback: "return read error or mark failed named prefix as obscured until its scope pops";
            package_loss: "independent";
        }

        if prefix == RESERVED_XML.prefix || prefix == RESERVED_XMLNS.prefix {
            return Ok(());
        }
        let (state, uri_slot) = if obscured {
            (PrefixBindingState::Obscured, None)
        } else if prefix.is_empty() || value.is_empty() {
            // `quick-xml`'s `NamespaceResolver` never binds an empty named prefix (`xmlns:="uri"`),
            // resolving `:attr` as `Unknown(b"")`; recording `Unbound` matches it while still
            // shadowing any outer failed-normalization (`Obscured`) binding until this scope pops.
            (PrefixBindingState::Unbound, None)
        } else {
            let (handle, slot_idx) = self.acquire_uri(value)?;
            (PrefixBindingState::Bound(handle), slot_idx)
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
            let boxed_prefix: Box<[u8]> = Box::from(prefix);
            self.prefix_payload_alloc.record_alloc(boxed_prefix.len());
            self.prefix_slots[slot_idx] = Some(PrefixSlot { prefix: boxed_prefix, hash: prefix_hash, bindings: Vec::from([(level, state)]) });
            match self.prefix_buckets.entry(prefix_hash) {
                Entry::Occupied(mut occ) => occ.get_mut().push(slot_idx),
                Entry::Vacant(vac) => {
                    vac.insert(SlotBucket::One(slot_idx));
                }
            }
            slot_idx
        };
        self.scope_pushes.push(ScopedPrefixPush { level, prefix_slot, uri_slot });
        Ok(())
    }

    fn truncate_to_level(&mut self, level: u16) {
        observation_contract! {
            rules: "-";
            collections: "field.bindings*2,field.default_bindings*2,field.free_prefix_slots*1,field.prefix_buckets*1,field.prefix_slots*2,field.scope_pushes*2";
            scope: "scoped binding-time canonical URI and prefix unwind bounded by live declarations";
            loss: "none";
            fallback: "pop pushes in reverse within each stack and release each recorded dynamic acquisition by cached hash and slot index";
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
                    self.prefix_payload_alloc.record_drop(removed.prefix.len());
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
            scope: "one prefix lookup against the active canonical URI and failed-normalization bindings (chains capped by live bindings, up to 131,328 = (depth + 1) * 256 entries at default depth 512 and 256 declarations/element)";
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

    fn resolve_qname_prefix(&self, prefix_bytes: &[u8]) -> PrefixBindingState {
        if prefix_bytes == RESERVED_XML.prefix {
            return PrefixBindingState::Bound(RESERVED_XML.handle);
        }
        if prefix_bytes == RESERVED_XMLNS.prefix {
            return PrefixBindingState::Bound(RESERVED_XMLNS.handle);
        }
        self.lookup_prefix_state(prefix_bytes).unwrap_or(PrefixBindingState::Unbound)
    }

    fn resolve_attribute_at<'n>(&self, name: QName<'n>, site: AttrResolveSite) -> (AttributeNamespace, LocalName<'n>) {
        match site {
            AttrResolveSite::Direct => {
                self.direct_attr_resolve_calls.fetch_add(1, Ordering::Relaxed);
            }
            AttrResolveSite::ControlScan => {
                self.control_attr_resolve_calls.fetch_add(1, Ordering::Relaxed);
            }
            AttrResolveSite::SkippedCheck => {
                self.skipped_attr_resolve_calls.fetch_add(1, Ordering::Relaxed);
            }
            AttrResolveSite::ConsumerQuery => {
                self.consumer_attr_resolve_calls.fetch_add(1, Ordering::Relaxed);
            }
        }
        let (local, prefix) = name.decompose();
        let Some(prefix) = prefix else {
            return (AttributeNamespace::Unbound, local);
        };
        let ns = match self.resolve_qname_prefix(prefix.into_inner()) {
            PrefixBindingState::Bound(handle) => AttributeNamespace::Bound(handle),
            PrefixBindingState::Obscured => AttributeNamespace::Obscured,
            PrefixBindingState::Unbound => AttributeNamespace::Undeclared,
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
                Some((_, PrefixBindingState::Bound(handle), _)) => ResolvedUri::Bound(handle),
                Some((_, PrefixBindingState::Obscured, _)) => ResolvedUri::Obscured,
                Some((_, PrefixBindingState::Unbound, _)) | None => ResolvedUri::Unbound,
            };
            return (ns, local);
        };
        let ns = match self.resolve_qname_prefix(prefix.into_inner()) {
            PrefixBindingState::Bound(handle) => ResolvedUri::Bound(handle),
            PrefixBindingState::Obscured => ResolvedUri::Obscured,
            PrefixBindingState::Unbound => ResolvedUri::Undeclared,
        };
        (ns, local)
    }

    fn resolve_prefix_id(&self, prefix_bytes: &[u8]) -> Option<UriHandle> {
        if prefix_bytes == RESERVED_XMLNS.prefix {
            return None;
        }
        match self.resolve_qname_prefix(prefix_bytes) {
            PrefixBindingState::Bound(handle) => Some(handle),
            PrefixBindingState::Obscured | PrefixBindingState::Unbound => None,
        }
    }

    fn retention(&self) -> TableRetention {
        observation_contract! {
            rules: "-";
            collections: "field.bindings*1,field.default_bindings*1,field.free_prefix_slots*1,field.free_uri_slots*1,field.prefix_buckets*2,field.prefix_slots*2,field.scope_pushes*1,field.uri_buckets*2,field.uri_slots*2";
            scope: "test retention accounting across owning fields of AttributeNamespaceTable (excludes quick-xml resolver and allocator rounding)";
            loss: "none";
            fallback: "report exact live payload lengths and approximate container metadata capacities separately";
            package_loss: "independent";
        }

        let mut live_uri_payload_bytes = 0usize;
        let mut live_uri_slot_count = 0usize;
        let mut uri_slot_high_water = 0usize;
        for entry in &self.uri_slots {
            uri_slot_high_water += 1;
            let (bytes, count) = match entry {
                Some(slot) => (slot.uri.len(), 1),
                None => (0, 0),
            };
            live_uri_payload_bytes += bytes;
            live_uri_slot_count += count;
        }
        let mut uri_bucket_chain_cap = 0usize;
        for bucket in self.uri_buckets.values() {
            uri_bucket_chain_cap += bucket.heap_capacity_bytes();
        }
        let uri_metadata_capacity_bytes = self
            .uri_slots
            .capacity()
            .saturating_mul(std::mem::size_of::<Option<UriSlot>>())
            .saturating_add(self.free_uri_slots.capacity().saturating_mul(std::mem::size_of::<usize>()))
            .saturating_add(hash_table_capacity_bytes::<(u64, SlotBucket)>(self.uri_buckets.capacity()))
            .saturating_add(uri_bucket_chain_cap);

        let mut live_prefix_payload_bytes = 0usize;
        let mut live_prefix_slot_count = 0usize;
        let mut prefix_bindings_cap = 0usize;
        for entry in &self.prefix_slots {
            let (bytes, count, cap) = match entry {
                Some(slot) => (slot.prefix.len(), 1, slot.bindings.capacity().saturating_mul(std::mem::size_of::<(u16, PrefixBindingState)>())),
                None => (0, 0, 0),
            };
            live_prefix_payload_bytes += bytes;
            live_prefix_slot_count += count;
            prefix_bindings_cap += cap;
        }
        let mut prefix_bucket_chain_cap = 0usize;
        for bucket in self.prefix_buckets.values() {
            prefix_bucket_chain_cap += bucket.heap_capacity_bytes();
        }
        let prefix_metadata_capacity_bytes = self
            .prefix_slots
            .capacity()
            .saturating_mul(std::mem::size_of::<Option<PrefixSlot>>())
            .saturating_add(prefix_bindings_cap)
            .saturating_add(self.free_prefix_slots.capacity().saturating_mul(std::mem::size_of::<usize>()))
            .saturating_add(hash_table_capacity_bytes::<(u64, SlotBucket)>(self.prefix_buckets.capacity()))
            .saturating_add(prefix_bucket_chain_cap)
            .saturating_add(self.default_bindings.capacity().saturating_mul(std::mem::size_of::<(u16, PrefixBindingState, Option<usize>)>()))
            .saturating_add(self.scope_pushes.capacity().saturating_mul(std::mem::size_of::<ScopedPrefixPush>()));

        TableRetention {
            live_uri_payload_bytes,
            live_prefix_payload_bytes,
            live_uri_slot_count,
            uri_slot_high_water,
            live_prefix_slot_count,
            uri_metadata_capacity_bytes,
            prefix_metadata_capacity_bytes,
            uri_payload_alloc: self.uri_payload_alloc,
            prefix_payload_alloc: self.prefix_payload_alloc,
        }
    }

    fn uri_slot_handle(&self, slot_idx: usize) -> Option<UriHandle> {
        observation_contract! {
            rules: "-";
            collections: "field.uri_slots*1";
            scope: "test-only read of one dynamic URI slot handle by slot index";
            loss: "none";
            fallback: "return Some(handle) when slot_idx is currently occupied and None when free or out of range";
            package_loss: "independent";
        }
        self.uri_slots.get(slot_idx).and_then(Option::as_ref).map(|slot| slot.handle)
    }

    fn set_next_uri_id_for_test(&mut self, next: u64) {
        self.next_uri_id = next;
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
        loss: "declaration cap exceeded, attribute syntax error, duplicate or unnormalizable namespace binding, reserved-prefix/URI error, URI ID exhaustion, or nesting overflow";
        fallback: "stop scanning on attribute syntax error (callers check syntax separately for diagnostics), poison duplicate or unnormalizable parsed bindings as unknown/obscured, and return cap, reserved-namespace, URI ID exhaustion, or nesting errors";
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
        // preserves the failed-normalization cause and canonical URI handles across inherited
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
            attr_namespaces.bind_named(level, b"", value, operative.is_none())?;
            continue;
        }
        resolver.add(prefix, Namespace(value))?;
        #[cfg(test)]
        match prefix {
            PrefixDeclaration::Default => attr_namespaces.bind_default(level, value, operative.is_none())?,
            PrefixDeclaration::Named(name) => attr_namespaces.bind_named(level, name, value, operative.is_none())?,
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

    #[cfg(test)]
    pub(crate) fn with_deterministic_hashes(text: &'a str) -> Self {
        Self {
            reader: Reader::from_reader(text.as_bytes()),
            resolver: NamespaceResolver::default(),
            attr_namespaces: AttributeNamespaceTable::with_deterministic_hashes(),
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
        let uri = self.attr_namespaces.uri_hasher.snapshot();
        let uri_bucket = self.attr_namespaces.uri_bucket_hasher.snapshot();
        let prefix = self.attr_namespaces.prefix_hasher.snapshot();
        let prefix_bucket = self.attr_namespaces.prefix_bucket_hasher.snapshot();
        let direct = self.attr_namespaces.direct_attr_resolve_calls.load(Ordering::Relaxed);
        let control = self.attr_namespaces.control_attr_resolve_calls.load(Ordering::Relaxed);
        let skipped = self.attr_namespaces.skipped_attr_resolve_calls.load(Ordering::Relaxed);
        let consumer = self.attr_namespaces.consumer_attr_resolve_calls.load(Ordering::Relaxed);
        AttrNamespaceWork {
            uri_hash_writes: uri.byte_hash_writes,
            uri_hash_bytes: uri.byte_hash_bytes,
            long_uri_hash_bytes: uri.long_key_hash_bytes,
            long_uri_hash_calls: uri.long_key_hash_calls,
            uri_eq_calls: uri.eq_calls,
            uri_eq_bytes: uri.eq_bytes,
            long_uri_eq_bytes: uri.long_eq_bytes,
            uri_bucket_hash_ops: uri_bucket.finish_calls,
            uri_bucket_fixed_hash_bytes: uri_bucket.fixed_key_hash_bytes,
            uri_bucket_byte_hash_bytes: uri_bucket.byte_hash_bytes,
            prefix_hash_writes: prefix.byte_hash_writes,
            prefix_hash_bytes: prefix.byte_hash_bytes,
            long_prefix_hash_bytes: prefix.long_key_hash_bytes,
            long_prefix_hash_calls: prefix.long_key_hash_calls,
            prefix_eq_calls: prefix.eq_calls,
            prefix_eq_bytes: prefix.eq_bytes,
            prefix_bucket_hash_ops: prefix_bucket.finish_calls,
            prefix_bucket_fixed_hash_bytes: prefix_bucket.fixed_key_hash_bytes,
            prefix_bucket_byte_hash_bytes: prefix_bucket.byte_hash_bytes,
            uri_class_work: self.attr_namespaces.uri_class_counters.snapshot(),
            uri_payload_alloc: self.attr_namespaces.uri_payload_alloc,
            prefix_payload_alloc: self.attr_namespaces.prefix_payload_alloc,
            attr_resolve_calls: direct + control + skipped + consumer,
            direct_attr_resolve_calls: direct,
            control_attr_resolve_calls: control,
            skipped_attr_resolve_calls: skipped,
            consumer_attr_resolve_calls: consumer,
            raw_resolver_accesses: self.raw_resolver_accesses.load(Ordering::Relaxed),
        }
    }

    #[cfg(test)]
    pub(crate) fn uri_class_work(&self) -> crate::mce::UriClassWork {
        self.attr_namespaces.uri_class_counters.snapshot()
    }

    #[cfg(test)]
    pub(crate) fn table_retention(&self) -> TableRetention {
        self.attr_namespaces.retention()
    }

    #[cfg(test)]
    pub(crate) fn live_uri_slot(&self, slot_idx: usize) -> Option<UriHandle> {
        self.attr_namespaces.uri_slot_handle(slot_idx)
    }

    #[cfg(test)]
    pub(crate) fn retained_uri_bytes(&self) -> usize {
        self.attr_namespaces.retention().live_uri_payload_bytes
    }

    /// Resolve an attribute name against the active namespace scope, returning a binding-time
    /// canonical URI handle for bound prefixes and distinguishing failed value normalization
    /// ([`AttributeNamespace::Obscured`]) from undeclared or explicitly unbound prefixes
    /// ([`AttributeNamespace::Undeclared`]).
    #[cfg(test)]
    pub(crate) fn resolve_attribute<'n>(&self, name: QName<'n>) -> (AttributeNamespace, LocalName<'n>) {
        self.attr_namespaces.resolve_attribute_at(name, AttrResolveSite::Direct)
    }

    /// Resolve an attribute name attributing the canonical resolution call to `site`.
    #[cfg(test)]
    pub(crate) fn resolve_attribute_at<'n>(&self, name: QName<'n>, site: AttrResolveSite) -> (AttributeNamespace, LocalName<'n>) {
        self.attr_namespaces.resolve_attribute_at(name, site)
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

    /// Test-only read-only probe of an independently supplied normalized URI literal against
    /// reserved descriptors and currently active dynamic slots. Never call on resolver output.
    #[cfg(test)]
    pub(crate) fn probe_uri_literal(&self, literal_uri: &[u8]) -> Option<UriHandle> {
        self.attr_namespaces.probe_uri_readonly(literal_uri)
    }

    #[cfg(test)]
    pub(crate) fn set_next_uri_id_for_test(&mut self, next: u64) {
        self.attr_namespaces.set_next_uri_id_for_test(next);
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

    #[test]
    fn xml_reader_reserved_defaults_map_to_permanent_handles_with_no_dynamic_slot() {
        // Both static descriptors must agree with the MCE policy classifier (all bits clear).
        let counters = crate::mce::UriClassCounters::new();
        assert!(crate::mce::classify_uri_bytes(NS_XML, &counters) == crate::mce::UriClass::EMPTY);
        assert!(crate::mce::classify_uri_bytes(NS_XMLNS, &counters) == crate::mce::UriClass::EMPTY);

        let xml = concat!(
            r#"<r>"#,
            r#"<x xmlns="http://www.w3.org/XML/1998/namespace"/>"#,
            r#"<xcr xmlns="http://www.w3.org/XML/1998/&#110;amespace"/>"#,
            r#"<xml:xp/>"#,
            r#"<y xmlns="http://www.w3.org/2000/xmlns/"><cleared xmlns=""/><restored/></y>"#,
            r#"<ycr xmlns="http://www.w3.org/2000/&#120;mlns/"/>"#,
            r#"<xmlns:yp/>"#,
            r#"</r>"#,
        );
        let mut reader = XmlReader::new(xml);
        assert!(matches!(reader.read_event().expect("r"), Event::Start(_)));
        assert_eq!(reader.table_retention().live_uri_slot_count, 0);

        // Literal and char-ref XML defaults and prefixed xml:xp all resolve to permanent ID 0.
        for label in ["x", "xcr", "xml:xp"] {
            let ev = reader.read_event().expect(label);
            let Event::Empty(e) = ev else { panic!("expected Empty({label})") };
            let (res, _) = reader.resolve_element_id(e.name());
            match res {
                ResolvedUri::Bound(handle) => {
                    assert_eq!(handle.id(), URI_ID_XML, "{label} must map to permanent XML ID 0");
                    assert!(handle.class() == crate::mce::UriClass::EMPTY, "{label} must have clear class bits");
                }
                _ => panic!("{label} must resolve to Bound(0)"),
            }
            assert_eq!(reader.table_retention().live_uri_slot_count, 0, "{label} must not allocate a dynamic URI slot");
            assert_eq!(reader.retained_uri_bytes(), 0, "{label} must not retain dynamic URI bytes");
        }

        // XMLNS default resolves to permanent ID 1, clears to Unbound, and restores to ID 1.
        let Event::Start(y_elem) = reader.read_event().expect("y") else { panic!("expected Start(y)") };
        match reader.resolve_element_id(y_elem.name()).0 {
            ResolvedUri::Bound(h) => {
                assert_eq!(h.id(), URI_ID_XMLNS);
                assert!(h.class() == crate::mce::UriClass::EMPTY);
            }
            _ => panic!("y must resolve to Bound(1)"),
        }
        assert_eq!(reader.table_retention().live_uri_slot_count, 0);

        let Event::Empty(cleared) = reader.read_event().expect("cleared") else { panic!("expected Empty(cleared)") };
        assert!(reader.resolve_element_id(cleared.name()).0 == ResolvedUri::Unbound);

        let Event::Empty(restored) = reader.read_event().expect("restored") else { panic!("expected Empty(restored)") };
        match reader.resolve_element_id(restored.name()).0 {
            ResolvedUri::Bound(h) => assert_eq!(h.id(), URI_ID_XMLNS),
            _ => panic!("restored must return to Bound(1)"),
        }
        assert!(matches!(reader.read_event().expect("end y"), Event::End(_)));

        // Char-ref XMLNS default and xmlns:yp QName both resolve to permanent ID 1 with no slot.
        for label in ["ycr", "xmlns:yp"] {
            let Event::Empty(e) = reader.read_event().expect(label) else { panic!("expected Empty({label})") };
            match reader.resolve_element_id(e.name()).0 {
                ResolvedUri::Bound(h) => {
                    assert_eq!(h.id(), URI_ID_XMLNS, "{label} must map to permanent XMLNS ID 1");
                    assert!(h.class() == crate::mce::UriClass::EMPTY);
                }
                _ => panic!("{label} must resolve to Bound(1)"),
            }
            assert_eq!(reader.table_retention().live_uri_slot_count, 0);
        }

        // Token resolution preserves `xml` -> Some(0) and `xmlns` -> None before lookup.
        let xml_tok = reader.resolve_prefix_id(b"xml").expect("xml token admissible");
        assert_eq!(xml_tok.id(), URI_ID_XML);
        assert!(xml_tok.class() == crate::mce::UriClass::EMPTY);
        assert!(reader.resolve_prefix_id(b"xmlns").is_none());
    }

    #[test]
    fn xml_reader_reserved_validation_boundary_and_id_exhaustion() {
        // Valid explicit xmlns:xml is a built-in no-op with no dynamic slot.
        let mut valid_xml = XmlReader::new(r#"<r xmlns:xml="http://www.w3.org/XML/1998/namespace"/>"#);
        assert!(matches!(valid_xml.read_event().expect("valid xmlns:xml"), Event::Empty(_)));
        assert_eq!(valid_xml.table_retention().live_uri_slot_count, 0);
        assert!(matches!(valid_xml.resolve_attribute(QName(b"xml:lang")).0, AttributeNamespace::Bound(h) if h.id() == URI_ID_XML));

        // Invalid reserved named bindings keep quick-xml's exact NamespaceError variants.
        let mut wrong_xml = XmlReader::new(r#"<r xmlns:xml="urn:wrong"/>"#);
        assert!(matches!(wrong_xml.read_event(), Err(quick_xml::Error::Namespace(NamespaceError::InvalidXmlPrefixBind(_)))));

        for xml in [r#"<r xmlns:xmlns="http://www.w3.org/2000/xmlns/"/>"#, r#"<r xmlns:xmlns="urn:other"/>"#] {
            let mut r = XmlReader::new(xml);
            assert!(matches!(r.read_event(), Err(quick_xml::Error::Namespace(NamespaceError::InvalidXmlnsPrefixBind(_)))));
        }

        let mut p_xml = XmlReader::new(r#"<r xmlns:p="http://www.w3.org/XML/1998/namespace"/>"#);
        assert!(matches!(p_xml.read_event(), Err(quick_xml::Error::Namespace(NamespaceError::InvalidPrefixForXml(_)))));

        let mut p_xmlns = XmlReader::new(r#"<r xmlns:p="http://www.w3.org/2000/xmlns/"/>"#);
        assert!(matches!(p_xmlns.read_event(), Err(quick_xml::Error::Namespace(NamespaceError::InvalidPrefixForXmlns(_)))));

        let mut empty_xml = XmlReader::new(r#"<r xmlns:="http://www.w3.org/XML/1998/namespace"/>"#);
        empty_xml.set_isolate_empty_prefix(true);
        assert!(matches!(empty_xml.read_event(), Err(quick_xml::Error::Namespace(NamespaceError::InvalidPrefixForXml(_)))));

        let mut empty_xmlns = XmlReader::new(r#"<r xmlns:="http://www.w3.org/2000/xmlns/"/>"#);
        empty_xmlns.set_isolate_empty_prefix(true);
        assert!(matches!(empty_xmlns.read_event(), Err(quick_xml::Error::Namespace(NamespaceError::InvalidPrefixForXmlns(_)))));

        // Checked ID advance propagates a reader error before slot insertion on u64 exhaustion.
        let mut exhausted = XmlReader::new(r#"<r xmlns:a="urn:new"/>"#);
        exhausted.set_next_uri_id_for_test(u64::MAX);
        assert!(exhausted.read_event().is_err(), "URI ID exhaustion must error without wraparound");
        assert!(!exhausted.is_synchronized());
        assert_eq!(exhausted.table_retention().live_uri_slot_count, 0, "failed ID advance must not insert a slot");
    }

    #[test]
    fn xml_reader_syntax_error_stops_binding_scan_and_preserves_outer_binding() {
        let xml = r#"<r xmlns:p="urn:old"><p:x xmlns:p=bad xmlns:p="urn:new"/></r>"#;
        let mut reader = XmlReader::new(xml);
        assert!(matches!(reader.read_event().expect("r"), Event::Start(_)));
        let outer = match reader.resolve_prefix_id(b"p") {
            Some(h) => h.id(),
            None => panic!("expected outer p binding"),
        };

        let Event::Empty(elem) = reader.read_event().expect("binding scan stops on syntax error") else {
            panic!("expected Empty(p:x)");
        };
        assert!(matches!(reader.resolve_element_id(elem.name()).0, ResolvedUri::Bound(h) if h.id() == outer));
        assert_eq!(resolve_element(reader.resolver(), elem.name()).0, ResolveResult::Bound(Namespace(b"urn:old")));
        let attr_errs: Vec<_> = elem.attributes().filter_map(Result::err).collect();
        assert!(
            attr_errs.iter().any(|err| matches!(err, quick_xml::events::attributes::AttrError::UnquotedValue(_))),
            "separate attribute syntax check must report UnquotedValue: {attr_errs:?}"
        );
    }
}
