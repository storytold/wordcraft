//! Namespace-aware reader for already decoded XML parts.

use std::{collections::HashMap, sync::Arc};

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
