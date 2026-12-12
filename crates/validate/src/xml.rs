//! Namespace-aware reader for already decoded XML parts, plus parse-level attribute taint.

use std::collections::HashSet;

use std::{collections::HashMap, sync::Arc};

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

struct UriSlot {
    uri: Arc<[u8]>,
    id: u64,
    refcount: usize,
}

struct ScopedPrefixPush {
    level: u16,
    bound_prefix: Vec<u8>,
    uri_slot: Option<usize>,
}

/// Binding-time canonical URI interner and scoped prefix table for named `xmlns:prefix`
/// declarations.
///
/// Each normalized URI value is hashed once when bound (and once when its last active
/// scope pops) so attribute resolution across descendants returns canonical URI IDs in
/// O(1) without scanning or re-hashing URI bytes.
struct AttributeNamespaceTable {
    prefix_scopes: HashMap<Vec<u8>, Vec<(u16, PrefixBindingState)>>,
    uri_ids: HashMap<Arc<[u8]>, usize>,
    uri_slots: Vec<Option<UriSlot>>,
    free_slots: Vec<usize>,
    scope_pushes: Vec<ScopedPrefixPush>,
    next_uri_id: u64,
    #[cfg(test)]
    uri_work_bytes: usize,
}

impl AttributeNamespaceTable {
    fn new() -> Self {
        observation_contract! {
            rules: "-";
            collections: "type.HashMap*2,type.Vec*3";
            scope: "scoped binding-time canonical URI and prefix table bounded by element depth and per-element declaration cap";
            loss: "reader failure, namespace binding error, or declaration/depth limit";
            fallback: "return read error or mark failed named prefix as obscured until its scope pops";
            package_loss: "independent";
        }

        Self {
            prefix_scopes: HashMap::new(),
            uri_ids: HashMap::new(),
            uri_slots: Vec::new(),
            free_slots: Vec::new(),
            scope_pushes: Vec::new(),
            next_uri_id: FIRST_DYNAMIC_URI_ID,
            #[cfg(test)]
            uri_work_bytes: 0,
        }
    }

    fn intern_uri(&mut self, value: &[u8]) -> (usize, u64) {
        observation_contract! {
            rules: "-";
            collections: "field.free_slots*1,field.uri_ids*2,field.uri_slots*4";
            scope: "scoped binding-time canonical URI and prefix table bounded by element depth and per-element declaration cap";
            loss: "reader failure, namespace binding error, or declaration/depth limit";
            fallback: "return read error or mark failed named prefix as obscured until its scope pops";
            package_loss: "independent";
        }

        #[cfg(test)]
        {
            self.uri_work_bytes += value.len().saturating_mul(2);
        }
        if let Some(&slot_idx) = self.uri_ids.get(value)
            && let Some(slot) = self.uri_slots.get_mut(slot_idx).and_then(Option::as_mut)
        {
            slot.refcount += 1;
            return (slot_idx, slot.id);
        }
        let id = self.next_uri_id;
        self.next_uri_id += 1;
        let arc: Arc<[u8]> = Arc::from(value);
        let slot_idx = match self.free_slots.pop() {
            Some(idx) => idx,
            None => {
                self.uri_slots.push(None);
                self.uri_slots.len() - 1
            }
        };
        self.uri_slots[slot_idx] = Some(UriSlot { uri: Arc::clone(&arc), id, refcount: 1 });
        self.uri_ids.insert(arc, slot_idx);
        (slot_idx, id)
    }

    fn bind_named(&mut self, level: u16, prefix: &[u8], value: &[u8], obscured: bool) {
        observation_contract! {
            rules: "-";
            collections: "field.prefix_scopes*2,field.scope_pushes*1,type.Vec*1";
            scope: "scoped binding-time canonical URI and prefix table bounded by element depth and per-element declaration cap";
            loss: "reader failure, namespace binding error, or declaration/depth limit";
            fallback: "return read error or mark failed named prefix as obscured until its scope pops";
            package_loss: "independent";
        }

        if prefix.is_empty() || prefix == b"xml" || prefix == b"xmlns" {
            return;
        }
        let (state, uri_slot) = if obscured {
            (PrefixBindingState::Obscured, None)
        } else if value.is_empty() {
            (PrefixBindingState::Unbound, None)
        } else {
            let (slot_idx, id) = self.intern_uri(value);
            (PrefixBindingState::Bound(id), Some(slot_idx))
        };
        if let Some(stack) = self.prefix_scopes.get_mut(prefix) {
            stack.push((level, state));
        } else {
            self.prefix_scopes.insert(prefix.to_vec(), Vec::from([(level, state)]));
        }
        self.scope_pushes.push(ScopedPrefixPush { level, bound_prefix: prefix.to_vec(), uri_slot });
    }

    fn truncate_to_level(&mut self, level: u16) {
        observation_contract! {
            rules: "-";
            collections: "field.bound_prefix*2,field.free_slots*1,field.prefix_scopes*2,field.scope_pushes*2,field.uri_ids*1,field.uri_slots*2";
            scope: "scoped binding-time canonical URI and prefix table bounded by element depth and per-element declaration cap";
            loss: "reader failure, namespace binding error, or declaration/depth limit";
            fallback: "return read error or mark failed named prefix as obscured until its scope pops";
            package_loss: "independent";
        }

        while self.scope_pushes.last().is_some_and(|entry| entry.level > level) {
            let Some(push) = self.scope_pushes.pop() else {
                break;
            };
            if let Some(stack) = self.prefix_scopes.get_mut(&push.bound_prefix) {
                stack.pop();
                if stack.is_empty() {
                    self.prefix_scopes.remove(&push.bound_prefix);
                }
            }
            if let Some(slot_idx) = push.uri_slot
                && let Some(slot) = self.uri_slots.get_mut(slot_idx).and_then(Option::as_mut)
            {
                slot.refcount -= 1;
                if slot.refcount == 0
                    && let Some(removed) = self.uri_slots[slot_idx].take()
                {
                    #[cfg(test)]
                    {
                        self.uri_work_bytes += removed.uri.len().saturating_mul(2);
                    }
                    self.uri_ids.remove(&removed.uri);
                    self.free_slots.push(slot_idx);
                }
            }
        }
    }

    fn resolve_attribute<'n>(&self, name: QName<'n>) -> (AttributeNamespace, LocalName<'n>) {
        observation_contract! {
            rules: "-";
            collections: "field.prefix_scopes*1";
            scope: "one attribute name resolved against the active canonical URI and failed-normalization bindings";
            loss: "a namespace declaration that failed normalization";
            fallback: "report the attribute's namespace as Obscured rather than Undeclared";
            package_loss: "independent";
        }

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
        if prefix_bytes.is_empty() {
            return (AttributeNamespace::Undeclared, local);
        }
        let ns = match self.prefix_scopes.get(prefix_bytes).and_then(|stack| stack.last()) {
            Some(&(_, PrefixBindingState::Bound(id))) => AttributeNamespace::Bound(id),
            Some(&(_, PrefixBindingState::Obscured)) => AttributeNamespace::Obscured,
            Some(&(_, PrefixBindingState::Unbound)) | None => AttributeNamespace::Undeclared,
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
    observation_contract! {
        rules: "-";
        collections: "type.HashSet*1";
        scope: "namespace declarations on one element, capped by max_declarations_per_element";
        loss: "declaration cap exceeded, malformed or duplicate namespace binding, or nesting overflow";
        fallback: "poison duplicate or unreadable bindings as unknown/obscured and return cap or nesting errors";
        package_loss: "independent";
    }
    let level = resolver.level().checked_add(1).ok_or_else(|| std::io::Error::other("XML namespace nesting overflow"))?;
    resolver.set_level(level);
    let cap = resolver.max_declarations_per_element();
    let mut count = 0;
    let mut seen = HashSet::new();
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
        resolver.add(prefix, Namespace(value))?;
        if let PrefixDeclaration::Named(name) = prefix {
            attr_namespaces.bind_named(level, name, value, operative.is_none());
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
}

impl<'a> XmlReader<'a> {
    pub(crate) fn new(text: &'a str) -> Self {
        Self {
            reader: Reader::from_reader(text.as_bytes()),
            resolver: NamespaceResolver::default(),
            attr_namespaces: AttributeNamespaceTable::new(),
            pending_pop: false,
            synchronized: true,
        }
    }

    pub(crate) fn resolver(&self) -> &NamespaceResolver {
        &self.resolver
    }

    pub(crate) fn buffer_position(&self) -> u64 {
        self.reader.buffer_position()
    }

    /// Whether [`Self::resolver`] is proven to match the underlying XML cursor (no raw reads,
    /// manual resolver mutations, or failed reads have occurred).
    pub(crate) fn is_synchronized(&self) -> bool {
        self.synchronized
    }

    #[cfg(test)]
    pub(crate) fn uri_work_bytes(&self) -> usize {
        self.attr_namespaces.uri_work_bytes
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
