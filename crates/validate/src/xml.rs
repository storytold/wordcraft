//! Namespace-aware reader for already decoded XML parts.

#[cfg(test)]
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
#[cfg(test)]
use std::{collections::hash_map::DefaultHasher, hash::Hasher};
use std::{
    collections::{
        HashMap,
        hash_map::{Entry, RandomState},
    },
    hash::BuildHasher,
};

use quick_xml::{
    Reader, XmlVersion,
    events::{BytesStart, Event},
    name::{LocalName, Namespace, NamespaceError, NamespaceResolver, PrefixDeclaration, QName, ResolveResult},
};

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

/// Canonical URI ID reserved for the built-in `xml` namespace
/// (`http://www.w3.org/XML/1998/namespace`).
const URI_ID_XML: u64 = 0;

/// Canonical URI ID reserved for the built-in `xmlns` namespace
/// (`http://www.w3.org/2000/xmlns/`).
const URI_ID_XMLNS: u64 = 1;

/// First canonical URI ID assigned to user-declared `xmlns:prefix` bindings.
const FIRST_DYNAMIC_URI_ID: u64 = 2;

/// Namespace resolution of an attribute name against the active scope in [`XmlReader`].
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

/// Active state of a named `xmlns:prefix` binding at a given scope level.
#[derive(Clone, Copy, PartialEq, Eq)]
enum PrefixBindingState {
    Bound(u64),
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

#[cfg(not(test))]
type TableBuildHasher = RandomState;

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
enum SlotBucket {
    One(usize),
    Many(Vec<usize>),
}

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

struct UriSlot {
    uri: Box<[u8]>,
    hash: u64,
    id: u64,
    refcount: usize,
}

struct PrefixSlot {
    prefix: Box<[u8]>,
    hash: u64,
    bindings: Vec<(u16, PrefixBindingState)>,
}

struct ScopedPrefixPush {
    level: u16,
    prefix_slot: usize,
    uri_slot: Option<usize>,
}

/// Binding-time canonical URI interner and scoped prefix table for named `xmlns:prefix`
/// declarations.
///
/// Each normalized URI value and declared prefix is hashed once with a keyed 64-bit hash at
/// binding time, and the precomputed hash is cached in its slot. The bucket maps key solely
/// on fixed-size `u64` hashes, so map growth, rebuild-after-deletion, and scope-pop eviction
/// never re-hash or read stored URI or prefix bytes; stored bytes are compared only on
/// candidate bucket matches (aliases and genuine hash collisions). Attribute resolution
/// hashes the attribute's prefix once and returns a canonical `u64` URI ID in O(1) without
/// scanning, hashing, or comparing URI bytes.
struct AttributeNamespaceTable {
    prefix_hasher: TableBuildHasher,
    prefix_buckets: HashMap<u64, SlotBucket, TableBuildHasher>,
    prefix_slots: Vec<Option<PrefixSlot>>,
    free_prefix_slots: Vec<usize>,
    uri_hasher: TableBuildHasher,
    uri_buckets: HashMap<u64, SlotBucket, TableBuildHasher>,
    uri_slots: Vec<Option<UriSlot>>,
    free_uri_slots: Vec<usize>,
    scope_pushes: Vec<ScopedPrefixPush>,
    next_uri_id: u64,
    #[cfg(test)]
    attr_resolve_calls: AtomicUsize,
}

impl AttributeNamespaceTable {
    fn new() -> Self {
        #[cfg(not(test))]
        let (prefix_hasher, uri_hasher) = (RandomState::new(), RandomState::new());
        #[cfg(test)]
        let (prefix_hasher, uri_hasher) = (CountingBuildHasher::new(), CountingBuildHasher::new());
        Self::with_hashers(prefix_hasher, uri_hasher)
    }

    #[cfg(test)]
    fn with_forced_hash_collisions() -> Self {
        Self::with_hashers(CountingBuildHasher::with_forced_hash(0x5eed_cafe_1234_5678), CountingBuildHasher::with_forced_hash(0x5eed_cafe_1234_5678))
    }

    fn with_hashers(prefix_hasher: TableBuildHasher, uri_hasher: TableBuildHasher) -> Self {
        observation_contract! {
            rules: "-";
            collections: "type.HashMap*2,type.Vec*5";
            scope: "scoped binding-time canonical URI and prefix table bounded by element depth and per-element declaration cap";
            loss: "reader failure, namespace binding error, or declaration/depth limit";
            fallback: "return read error or mark failed named prefix as obscured until its scope pops";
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
            scope_pushes: Vec::new(),
            next_uri_id: FIRST_DYNAMIC_URI_ID,
            #[cfg(test)]
            attr_resolve_calls: AtomicUsize::new(0),
        }
    }

    fn hash_uri(&self, value: &[u8]) -> u64 {
        self.uri_hasher.hash_one(value)
    }

    fn uri_eq(&self, a: &[u8], b: &[u8]) -> bool {
        #[cfg(test)]
        self.uri_hasher.counters.record_eq(a, b);
        a == b
    }

    fn hash_prefix(&self, prefix: &[u8]) -> u64 {
        self.prefix_hasher.hash_one(prefix)
    }

    fn prefix_eq(&self, a: &[u8], b: &[u8]) -> bool {
        #[cfg(test)]
        self.prefix_hasher.counters.record_eq(a, b);
        a == b
    }

    fn intern_uri(&mut self, value: &[u8]) -> (usize, u64) {
        observation_contract! {
            rules: "-";
            collections: "field.free_uri_slots*1,field.uri_buckets*2,field.uri_slots*5";
            scope: "scoped binding-time canonical URI and prefix table bounded by element depth and per-element declaration cap";
            loss: "reader failure, namespace binding error, or declaration/depth limit";
            fallback: "return read error or mark failed named prefix as obscured until its scope pops";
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
        self.uri_slots[slot_idx] = Some(UriSlot { uri: Box::from(value), hash, id, refcount: 1 });
        match self.uri_buckets.entry(hash) {
            Entry::Occupied(mut occ) => occ.get_mut().push(slot_idx),
            Entry::Vacant(vac) => {
                vac.insert(SlotBucket::One(slot_idx));
            }
        }
        (slot_idx, id)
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
            (PrefixBindingState::Bound(id), Some(slot_idx))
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
            collections: "field.bindings*2,field.free_prefix_slots*1,field.free_uri_slots*1,field.prefix_buckets*1,field.prefix_slots*2,field.scope_pushes*2,field.uri_buckets*1,field.uri_slots*2";
            scope: "scoped binding-time canonical URI and prefix table bounded by element depth and per-element declaration cap";
            loss: "reader failure, namespace binding error, or declaration/depth limit";
            fallback: "return read error or mark failed named prefix as obscured until its scope pops";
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
            if let Some(slot_idx) = push.uri_slot
                && let Some(slot) = self.uri_slots.get_mut(slot_idx).and_then(Option::as_mut)
            {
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
    }

    fn resolve_attribute<'n>(&self, name: QName<'n>) -> (AttributeNamespace, LocalName<'n>) {
        observation_contract! {
            rules: "-";
            collections: "field.bindings*1,field.prefix_buckets*1,field.prefix_slots*1";
            scope: "one attribute name resolved against the active canonical URI and failed-normalization bindings";
            loss: "a namespace declaration that failed normalization";
            fallback: "report the attribute's namespace as Obscured rather than Undeclared";
            package_loss: "independent";
        }

        #[cfg(test)]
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
        let prefix_hash = self.hash_prefix(prefix_bytes);
        let state = self.prefix_buckets.get(&prefix_hash).and_then(|bucket| {
            bucket.as_slice().iter().copied().find_map(|slot_idx| {
                let slot = self.prefix_slots.get(slot_idx)?.as_ref()?;
                self.prefix_eq(&slot.prefix, prefix_bytes).then(|| slot.bindings.last().copied()).flatten()
            })
        });
        let ns = match state {
            Some((_, PrefixBindingState::Bound(id))) => AttributeNamespace::Bound(id),
            Some((_, PrefixBindingState::Obscured)) => AttributeNamespace::Obscured,
            Some((_, PrefixBindingState::Unbound)) | None => AttributeNamespace::Undeclared,
        };
        (ns, local)
    }
}

/// Expand and bind `element`'s XML namespace declarations into `resolver` and `attr_namespaces`
/// at a new nesting level.
fn push_namespace_bindings(
    resolver: &mut NamespaceResolver,
    attr_namespaces: &mut AttributeNamespaceTable,
    element: &BytesStart<'_>,
) -> quick_xml::Result<()> {
    let level = resolver.level().checked_add(1).ok_or_else(|| std::io::Error::other("XML namespace nesting overflow"))?;
    resolver.set_level(level);
    let cap = resolver.max_declarations_per_element();
    let mut count = 0;
    // Match quick-xml's resolver traversal. The callers check the original attributes
    // for syntax separately, which preserves the diagnostics on a malformed event.
    for attr in element.attributes().with_checks(false) {
        let Ok(attr) = attr else { break };
        let Some(prefix) = attr.key.as_namespace_binding() else { continue };
        if count >= cap {
            return Err(NamespaceError::TooManyDeclarations(cap).into());
        }
        count += 1;
        // Expand each declaration once. Resolving inherited names then reuses the canonical
        // binding regardless of the size of the original spelling or the number of descendants.
        // A value that cannot be fully resolved (an entity or character reference that does not
        // expand, bad encoding) is not a namespace. Its spelling is never bound: a prefix becomes
        // unknown in the resolver (so consumers can neither match nor refute a URI with it),
        // while `attr_namespaces` preserves the failed-normalization cause and canonical URI IDs
        // across inherited scopes until popped or shadowed.
        let normalized = attr.normalized_value(XmlVersion::Implicit1_0);
        let value: &[u8] = match (&normalized, &prefix) {
            (Ok(uri), _) => uri.as_bytes(),
            (Err(_), PrefixDeclaration::Default) => UNRESOLVED_DEFAULT,
            (Err(_), PrefixDeclaration::Named(_)) => b"",
        };
        resolver.add(prefix, Namespace(value))?;
        if let PrefixDeclaration::Named(name) = prefix {
            attr_namespaces.bind_named(level, name, value, normalized.is_err());
        }
    }
    Ok(())
}

/// Keep the original events for diagnostics, but bind XML-normalized namespace values.
pub(crate) struct XmlReader<'a> {
    reader: Reader<&'a [u8]>,
    resolver: NamespaceResolver,
    attr_namespaces: AttributeNamespaceTable,
    pending_pop: bool,
    /// Whether [`Self::resolver`] is proven to be synchronized with the underlying cursor:
    /// `true` while every read has succeeded through the synchronized `read_event*` methods
    /// with no raw cursor advances or manual resolver/pending-pop mutations.
    synchronized: bool,
    #[cfg(test)]
    raw_resolver_accesses: AtomicUsize,
}

impl<'a> XmlReader<'a> {
    pub(crate) fn new(text: &'a str) -> Self {
        Self {
            reader: Reader::from_reader(text.as_bytes()),
            resolver: NamespaceResolver::default(),
            attr_namespaces: AttributeNamespaceTable::new(),
            pending_pop: false,
            synchronized: true,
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
            raw_resolver_accesses: AtomicUsize::new(0),
        }
    }

    pub(crate) fn resolver(&self) -> &NamespaceResolver {
        #[cfg(test)]
        self.raw_resolver_accesses.fetch_add(1, Ordering::Relaxed);
        &self.resolver
    }

    /// Whether [`Self::resolver`] is proven to match the underlying XML cursor (no raw reads,
    /// manual resolver mutations, or failed reads have occurred).
    pub(crate) fn is_synchronized(&self) -> bool {
        self.synchronized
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

    /// Resolve an attribute name against the active namespace scope, returning a binding-time
    /// canonical URI ID for bound prefixes and distinguishing failed value normalization
    /// ([`AttributeNamespace::Obscured`]) from undeclared or explicitly unbound prefixes
    /// ([`AttributeNamespace::Undeclared`]).
    pub(crate) fn resolve_attribute<'n>(&self, name: QName<'n>) -> (AttributeNamespace, LocalName<'n>) {
        self.attr_namespaces.resolve_attribute(name)
    }

    /// Current nesting depth of the namespace resolver stack.
    pub(crate) fn resolver_level(&self) -> u16 {
        self.resolver.level()
    }

    fn push_resolver_scope_inner(&mut self, element: &BytesStart<'_>) -> quick_xml::Result<()> {
        push_namespace_bindings(&mut self.resolver, &mut self.attr_namespaces, element)
    }

    fn pop_resolver_scope_inner(&mut self) {
        self.resolver.pop();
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
    pub(crate) fn push_resolver_scope(&mut self, element: &BytesStart<'_>) -> quick_xml::Result<()> {
        self.synchronized = false;
        self.push_resolver_scope_inner(element)
    }

    /// Pop one namespace scope level from [`Self::resolver`]. Marks the reader unsynchronized
    /// (ineligible for adoption).
    pub(crate) fn pop_resolver_scope(&mut self) {
        self.synchronized = false;
        self.pop_resolver_scope_inner();
    }

    /// Pop namespace scope levels until [`Self::resolver_level`] is at most `level`. Marks the
    /// reader unsynchronized (ineligible for adoption).
    pub(crate) fn pop_resolver_to(&mut self, level: u16) {
        self.synchronized = false;
        while self.resolver.level() > level {
            self.resolver.pop();
        }
        self.attr_namespaces.truncate_to_level(self.resolver.level());
    }

    /// Set whether the next [`Self::apply_event`] / [`Self::read_event`] pops the top scope.
    /// Marks the reader unsynchronized (ineligible for adoption).
    pub(crate) fn set_pending_pop(&mut self, pending: bool) {
        self.synchronized = false;
        self.pending_pop = pending;
    }

    /// Read the next zero-copy XML event from the underlying reader without updating
    /// [`Self::resolver`]. Call [`Self::apply_event`] when advancing the active namespace
    /// scope to this event. Marks the reader unsynchronized (ineligible for adoption).
    pub(crate) fn read_raw_event(&mut self) -> quick_xml::Result<Event<'a>> {
        self.synchronized = false;
        self.reader.read_event()
    }

    /// Apply namespace scope transitions for a previously read event. Marks the reader
    /// unsynchronized (ineligible for adoption) because the caller supplies `event` directly.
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
