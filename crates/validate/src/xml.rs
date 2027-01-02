//! Namespace-aware reader for already decoded XML parts, plus parse-level attribute taint.

use std::collections::HashSet;

use quick_xml::{
    Reader,
    events::{BytesStart, Event, attributes::Attribute},
    name::{LocalName, Namespace, NamespaceError, NamespaceResolver as InnerResolver, PrefixDeclaration, QName, ResolveResult},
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
    let bytes = raw.as_bytes();
    // Fast path for the overwhelmingly common case: pure printable ASCII with no `<`, `&`, or
    // whitespace characters requiring XML 1.0 normalization.
    let mut fast_clean = true;
    for &b in bytes {
        if !(0x20..0x80).contains(&b) || b == b'<' || b == b'&' {
            fast_clean = false;
            break;
        }
    }
    if fast_clean {
        return Some((raw.to_string(), RefKindMask::EMPTY));
    }
    if raw.chars().any(|ch| ch == '<' || !craft_xml::is_xml_char(ch)) {
        return None;
    }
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

const HOT_PREFIX_COUNT: usize = 8;
const HOT_PREFIX_PROBES: [&[u8]; HOT_PREFIX_COUNT] = [b"w:_", b"r:_", b"a:_", b"m:_", b"wp:_", b"mc:_", b"w14:_", b"w15:_"];

fn hot_prefix_slot(prefix: &[u8]) -> Option<usize> {
    match prefix {
        b"w" => Some(0),
        b"r" => Some(1),
        b"a" => Some(2),
        b"m" => Some(3),
        b"wp" => Some(4),
        b"mc" => Some(5),
        b"w14" => Some(6),
        b"w15" => Some(7),
        _ => None,
    }
}

/// Namespace resolver with an O(1) cache for the hot OOXML prefixes (`w`, `r`, `a`, `wp`, `mc`,
/// `w14`, `w15`, `m`). Only slots modified at a nesting level are updated and restored on scope
/// exit (by moving prior values back without cloning unrelated URIs).
#[derive(Default)]
pub(crate) struct NamespaceResolver {
    inner: InnerResolver,
    hot: [Option<Vec<u8>>; HOT_PREFIX_COUNT],
    hot_undo: Vec<(u16, u8, Option<Vec<u8>>)>,
}

impl NamespaceResolver {
    fn save_hot_slot(&mut self, level: u16, slot: usize, touched_mask: &mut u8) {
        observation_contract! {
            rules: "-";
            collections: "field.hot*1,field.hot_undo*1";
            scope: "record previous cached binding for one modified hot prefix before overwriting it at this nesting level";
            loss: "none";
            fallback: "none";
            package_loss: "independent";
        }
        let bit = 1u8 << slot;
        if (*touched_mask & bit) == 0 {
            *touched_mask |= bit;
            let prev = self.hot.get_mut(slot).and_then(Option::take);
            self.hot_undo.push((level, slot as u8, prev));
        }
    }

    fn refresh_hot_mask(&mut self, mask: u8) {
        observation_contract! {
            rules: "-";
            collections: "field.hot*1";
            scope: "synchronize only the hot OOXML prefix slots modified at the current nesting level with inner NamespaceResolver";
            loss: "none";
            fallback: "uncached prefixes fall through to inner NamespaceResolver";
            package_loss: "independent";
        }
        for (slot, probe) in HOT_PREFIX_PROBES.iter().enumerate() {
            if (mask & (1u8 << slot)) != 0
                && let Some(entry) = self.hot.get_mut(slot)
            {
                *entry = bound_prefix_bytes(&self.inner, probe);
            }
        }
    }

    fn fast_prefixed<'n>(&self, name: QName<'n>) -> Option<(ResolveResult<'_>, LocalName<'n>)> {
        observation_contract! {
            rules: "-";
            collections: "field.hot*1";
            scope: "O(1) lookup for cached hot OOXML prefixes";
            loss: "none";
            fallback: "return None so caller falls through to inner NamespaceResolver";
            package_loss: "independent";
        }
        let raw = name.into_inner();
        let slot = if raw.get(1) == Some(&b':') {
            match raw[0] {
                b'w' => Some(0),
                b'r' => Some(1),
                b'a' => Some(2),
                b'm' => Some(3),
                _ => None,
            }
        } else if raw.get(2) == Some(&b':') {
            match (raw[0], raw[1]) {
                (b'w', b'p') => Some(4),
                (b'm', b'c') => Some(5),
                _ => None,
            }
        } else if raw.get(3) == Some(&b':') {
            match (raw[0], raw[1], raw[2]) {
                (b'w', b'1', b'4') => Some(6),
                (b'w', b'1', b'5') => Some(7),
                _ => None,
            }
        } else {
            None
        };
        let cached = slot.and_then(|idx| self.hot.get(idx).and_then(Option::as_deref));
        cached.map(|ns| (ResolveResult::Bound(Namespace(ns)), name.local_name()))
    }

    pub(crate) fn resolve_element<'n>(&self, name: QName<'n>) -> (ResolveResult<'_>, LocalName<'n>) {
        if let Some(hit) = self.fast_prefixed(name) {
            return hit;
        }
        self.inner.resolve_element(name)
    }

    pub(crate) fn resolve_attribute<'n>(&self, name: QName<'n>) -> (ResolveResult<'_>, LocalName<'n>) {
        if let Some(hit) = self.fast_prefixed(name) {
            return hit;
        }
        self.inner.resolve_attribute(name)
    }

    fn pop(&mut self) {
        observation_contract! {
            rules: "-";
            collections: "field.hot*1,field.hot_undo*2";
            scope: "pop current XML namespace nesting level and restore only hot prefixes modified at that level";
            loss: "none";
            fallback: "none";
            package_loss: "independent";
        }
        let level = self.inner.level();
        self.inner.pop();
        while let Some(&(undo_level, _, _)) = self.hot_undo.last() {
            if undo_level != level {
                break;
            }
            if let Some((_, slot, prev)) = self.hot_undo.pop()
                && let Some(target) = self.hot.get_mut(usize::from(slot))
            {
                *target = prev;
            }
        }
    }
}

fn bound_prefix_bytes(inner: &InnerResolver, probe_qname: &[u8]) -> Option<Vec<u8>> {
    observation_contract! {
        rules: "-";
        collections: "type.Vec*1";
        scope: "copy active namespace URI for one hot prefix into the resolver cache";
        loss: "none";
        fallback: "return None for unbound or unknown prefixes";
        package_loss: "independent";
    }
    match inner.resolve_attribute(QName(probe_qname)).0 {
        ResolveResult::Bound(Namespace(ns)) => Some(ns.to_vec()),
        _ => None,
    }
}

/// Fast check for whether raw attribute bytes could contain an `xmlns` declaration.
fn contains_xmlns(raw: &[u8]) -> bool {
    if raw.len() < 5 {
        return false;
    }
    let end = raw.len() - 4;
    let mut i = 0usize;
    while i < end {
        if raw[i] == b'x' && raw[i + 1] == b'm' && raw[i + 2] == b'l' && raw[i + 3] == b'n' && raw[i + 4] == b's' {
            return true;
        }
        i += 1;
    }
    false
}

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

/// Keep the original events for diagnostics, but bind XML-normalized namespace values.
pub(crate) struct XmlReader<'a> {
    reader: Reader<&'a [u8]>,
    resolver: NamespaceResolver,
    pending_pop: bool,
}

impl<'a> XmlReader<'a> {
    pub(crate) fn new(text: &'a str) -> Self {
        Self { reader: Reader::from_str(text), resolver: NamespaceResolver::default(), pending_pop: false }
    }

    pub(crate) fn resolver(&self) -> &NamespaceResolver {
        &self.resolver
    }

    pub(crate) fn buffer_position(&self) -> u64 {
        self.reader.buffer_position()
    }

    /// Zero-copy event read borrowing directly from the decoded `&'a str` source.
    pub(crate) fn read_event(&mut self) -> quick_xml::Result<Event<'a>> {
        if self.pending_pop {
            self.resolver.pop();
        }
        let event = self.reader.read_event()?;
        if let Event::Start(e) | Event::Empty(e) = &event {
            self.push(e)?;
        }
        self.pending_pop = matches!(event, Event::Empty(_) | Event::End(_));
        Ok(event)
    }

    pub(crate) fn read_event_into<'b>(&mut self, _buf: &'b mut Vec<u8>) -> quick_xml::Result<Event<'a>> {
        observation_contract! {
            rules: "-";
            collections: "type.Vec*1";
            scope: "one XML event from a byte-bounded decoded part; namespace declarations capped per element";
            loss: "reader failure, namespace binding error or declaration/depth limit";
            fallback: "return the read error to the caller, retaining the already processed event prefix";
            package_loss: "independent";
        }

        self.read_event()
    }

    pub(crate) fn read_resolved_event_into<'b>(&mut self, _buf: &'b mut Vec<u8>) -> quick_xml::Result<(ResolveResult<'_>, Event<'a>)> {
        observation_contract! {
            rules: "-";
            collections: "type.Vec*1";
            scope: "one XML event from a byte-bounded decoded part; namespace declarations capped per element";
            loss: "reader failure, namespace binding error or declaration/depth limit";
            fallback: "return the read error to the caller, retaining the already processed event prefix";
            package_loss: "independent";
        }

        let event = self.read_event()?;
        let namespace = match &event {
            Event::Start(e) | Event::Empty(e) => resolve_element(&self.resolver, e.name()).0,
            Event::End(e) => resolve_element(&self.resolver, e.name()).0,
            _ => ResolveResult::Unbound,
        };
        Ok((namespace, event))
    }

    fn push(&mut self, element: &BytesStart<'_>) -> quick_xml::Result<()> {
        let level = self.resolver.inner.level().checked_add(1).ok_or_else(|| std::io::Error::other("XML namespace nesting overflow"))?;
        self.resolver.inner.set_level(level);
        if !contains_xmlns(element.attributes_raw()) {
            return Ok(());
        }
        let mut touched_hot: u8 = 0;
        let res = self.push_bindings(element, level, &mut touched_hot);
        if touched_hot != 0 {
            self.resolver.refresh_hot_mask(touched_hot);
        }
        res
    }

    fn push_bindings(&mut self, element: &BytesStart<'_>, level: u16, touched_hot: &mut u8) -> quick_xml::Result<()> {
        observation_contract! {
            rules: "-";
            collections: "type.HashSet*1";
            scope: "namespace declarations on one element, capped by max_declarations_per_element";
            loss: "declaration cap exceeded, malformed or duplicate namespace binding, or nesting overflow";
            fallback: "poison duplicate or unreadable bindings as unknown/unresolved and return cap or nesting errors";
            package_loss: "independent";
        }

        let cap = self.resolver.inner.max_declarations_per_element();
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
            // Expand each declaration once. Resolving inherited names then borrows the URI
            // regardless of the size of the original spelling or the number of descendants.
            // A duplicate namespace binding on the same start tag is poisoned (unresolved)
            // rather than letting the later duplicate win. A value that cannot be fully resolved
            // (an entity or character reference that does not expand, bad encoding) is not a
            // namespace: its spelling is never bound, so consumers can neither match nor refute
            // a URI with it.
            let duplicate = !seen.insert(attr.key.into_inner());
            let attr_val = (!duplicate).then(|| attr_value(&attr)).flatten();
            let value: &[u8] = match (attr_val.as_ref().and_then(AttrValue::operative), &prefix) {
                (Some(uri), _) => uri.as_bytes(),
                (None, PrefixDeclaration::Default) => UNRESOLVED_DEFAULT,
                (None, PrefixDeclaration::Named(_)) => b"",
            };
            let hot_slot = match prefix {
                PrefixDeclaration::Named(p) => hot_prefix_slot(p),
                PrefixDeclaration::Default => None,
            };
            self.resolver.inner.add(prefix, Namespace(value))?;
            if let Some(slot) = hot_slot {
                self.resolver.save_hot_slot(level, slot, touched_hot);
            }
        }
        Ok(())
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
    fn hot_prefix_cache_restores_without_cloning_unrelated_or_shadowed_uris() {
        let long_w14 = format!("urn:long:{}", "a".repeat(32 * 1024));
        let xml = format!(
            concat!(
                r#"<w:root xmlns:w="urn:w" xmlns:w14="{long}">"#,
                r#"<x:a xmlns:x="urn:x1"><x:b xmlns:x="urn:x2"/></x:a>"#,
                r#"<w:shadow xmlns:w="urn:w-inner"><w14:inner xmlns:w14="urn:short"/></w:shadow>"#,
                r#"<w:dup xmlns:w="urn:d1" xmlns:w="urn:d2"/>"#,
                r#"<w:unbind xmlns:w=""/>"#,
                r#"<w:after/>"#,
                r#"</w:root>"#,
            ),
            long = long_w14
        );
        let mut reader = XmlReader::new(&xml);
        let ptr_of = |res: &NamespaceResolver, q: &[u8]| -> Option<(*const u8, usize)> {
            match res.resolve_element(QName(q)).0 {
                ResolveResult::Bound(Namespace(ns)) => Some((ns.as_ptr(), ns.len())),
                _ => None,
            }
        };
        let mut root_w14_ptr = None;
        let mut root_w_ptr = None;
        let mut checked_unrelated = 0usize;
        let mut checked_after = false;
        loop {
            let ev = reader.read_event().unwrap();
            let res = reader.resolver();
            match ev {
                Event::Start(ref e) | Event::Empty(ref e) => {
                    let name = e.name();
                    let local = name.local_name();
                    match local.as_ref() {
                        b"root" => {
                            root_w14_ptr = ptr_of(res, b"w14:t");
                            root_w_ptr = ptr_of(res, b"w:t");
                            assert_eq!(root_w14_ptr.map(|(_, len)| len), Some(long_w14.len()));
                        }
                        b"a" | b"b" => {
                            // Unrelated xmlns:x declarations must never clone or move w14 or w.
                            assert_eq!(ptr_of(res, b"w14:t"), root_w14_ptr);
                            assert_eq!(ptr_of(res, b"w:t"), root_w_ptr);
                            checked_unrelated += 1;
                        }
                        b"shadow" => {
                            // Shadowing w must leave w14 untouched in place.
                            assert_eq!(ptr_of(res, b"w14:t"), root_w14_ptr);
                            assert_eq!(res.resolve_element(QName(b"w:t")).0, ResolveResult::Bound(Namespace(b"urn:w-inner")));
                        }
                        b"inner" => {
                            assert_eq!(res.resolve_element(QName(b"w14:t")).0, ResolveResult::Bound(Namespace(b"urn:short")));
                        }
                        b"dup" | b"unbind" => {
                            // Duplicate or empty binding poisons/unbinds w while leaving w14 intact.
                            assert!(!matches!(res.resolve_element(QName(b"w:t")).0, ResolveResult::Bound(_)));
                            assert_eq!(ptr_of(res, b"w14:t"), root_w14_ptr);
                        }
                        b"after" => {
                            // Popping shadowed/poisoned/unbound scopes moves the exact prior buffers back.
                            assert_eq!(ptr_of(res, b"w14:t"), root_w14_ptr);
                            assert_eq!(ptr_of(res, b"w:t"), root_w_ptr);
                            checked_after = true;
                        }
                        _ => {}
                    }
                }
                Event::Eof => break,
                _ => {}
            }
        }
        assert_eq!(checked_unrelated, 2);
        assert!(checked_after);
    }
}
