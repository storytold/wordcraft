//! Namespace-aware reader for already decoded XML parts.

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

/// Namespace resolution of an attribute name against the active scope in [`XmlReader`].
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum AttributeNamespace<'r> {
    /// Unprefixed attribute (in no namespace).
    Unbound,
    /// Prefixed attribute whose prefix resolved cleanly to a namespace URI.
    Bound(&'r [u8]),
    /// Prefixed attribute whose active `xmlns:prefix` declaration failed value
    /// normalization (e.g. an unexpanded general entity or malformed character reference),
    /// leaving its real namespace URI unknowable.
    Obscured,
    /// Prefixed attribute whose prefix is not bound in the current scope (undeclared or
    /// explicitly unbound).
    Undeclared,
}

/// Scoped record tracking a named `xmlns:prefix` binding at `level` that either failed
/// normalization (`obscured == true`) or shadowed an outer obscured binding with a
/// resolved value (`obscured == false`).
struct NamedBindingState {
    level: u16,
    obscured_prefix: Vec<u8>,
    obscured: bool,
}

fn is_prefix_obscured(obscured_bindings: &[NamedBindingState], prefix: &[u8]) -> bool {
    observation_contract! {
        rules: "-";
        collections: "field.obscured_prefix*1";
        scope: "scoped stack of failed or shadowed named XML namespace declarations";
        loss: "namespace declaration value that failed normalization";
        fallback: "report the prefix as obscured so callers do not assume distinct expanded names";
        package_loss: "independent";
    }

    for entry in obscured_bindings.iter().rev() {
        if entry.obscured_prefix.as_slice() == prefix {
            return entry.obscured;
        }
    }
    false
}

/// Expand and bind `element`'s XML namespace declarations into `resolver` at a new nesting level.
fn push_namespace_bindings(
    resolver: &mut NamespaceResolver,
    obscured_bindings: &mut Vec<NamedBindingState>,
    element: &BytesStart<'_>,
) -> quick_xml::Result<()> {
    observation_contract! {
        rules: "-";
        collections: "type.Vec*1";
        scope: "scoped stack of failed or shadowed named XML namespace declarations, bounded by element depth and per-element declaration cap";
        loss: "reader failure, namespace binding error, or declaration/depth limit";
        fallback: "return read error or mark failed named prefix as obscured until its scope pops";
        package_loss: "independent";
    }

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
        // Expand each declaration once. Resolving inherited names then borrows the URI
        // regardless of the size of the original spelling or the number of descendants.
        // A value that cannot be fully resolved (an entity or character reference that does not
        // expand, bad encoding) is not a namespace. Its spelling is never bound: a prefix becomes
        // unknown in the resolver (so consumers can neither match nor refute a URI with it),
        // while `obscured_bindings` preserves the failed-normalization cause across inherited
        // scopes until popped or shadowed by a valid declaration.
        let normalized = attr.normalized_value(XmlVersion::Implicit1_0);
        let value: &[u8] = match (&normalized, &prefix) {
            (Ok(uri), _) => uri.as_bytes(),
            (Err(_), PrefixDeclaration::Default) => UNRESOLVED_DEFAULT,
            (Err(_), PrefixDeclaration::Named(_)) => b"",
        };
        resolver.add(prefix, Namespace(value))?;
        if let PrefixDeclaration::Named(name) = prefix {
            if normalized.is_err() {
                obscured_bindings.push(NamedBindingState { level, obscured_prefix: name.to_vec(), obscured: true });
            } else if is_prefix_obscured(obscured_bindings, name) {
                obscured_bindings.push(NamedBindingState { level, obscured_prefix: name.to_vec(), obscured: false });
            }
        }
    }
    Ok(())
}

/// Keep the original events for diagnostics, but bind XML-normalized namespace values.
pub(crate) struct XmlReader<'a> {
    reader: Reader<&'a [u8]>,
    resolver: NamespaceResolver,
    obscured_bindings: Vec<NamedBindingState>,
    pending_pop: bool,
}

impl<'a> XmlReader<'a> {
    pub(crate) fn new(text: &'a str) -> Self {
        observation_contract! {
            rules: "-";
            collections: "type.Vec*1";
            scope: "scoped stack of failed or shadowed named XML namespace declarations, bounded by element depth and per-element declaration cap";
            loss: "reader failure, namespace binding error, or declaration/depth limit";
            fallback: "return read error or mark failed named prefix as obscured until its scope pops";
            package_loss: "independent";
        }

        Self {
            reader: Reader::from_reader(text.as_bytes()),
            resolver: NamespaceResolver::default(),
            obscured_bindings: Vec::new(),
            pending_pop: false,
        }
    }

    pub(crate) fn resolver(&self) -> &NamespaceResolver {
        &self.resolver
    }

    /// Resolve an attribute name against the active namespace scope, distinguishing a
    /// prefix whose declaration failed value normalization ([`AttributeNamespace::Obscured`])
    /// from an undeclared or explicitly unbound prefix ([`AttributeNamespace::Undeclared`]).
    pub(crate) fn resolve_attribute<'r, 'n>(&'r self, name: QName<'n>) -> (AttributeNamespace<'r>, LocalName<'n>) {
        observation_contract! {
            rules: "-";
            collections: "field.obscured_bindings*1";
            scope: "one attribute name resolved against the active namespace and failed-normalization bindings";
            loss: "a namespace declaration that failed normalization";
            fallback: "report the attribute's namespace as Obscured rather than Undeclared";
            package_loss: "independent";
        }

        let (res, local) = self.resolver.resolve_attribute(name);
        let ns = match res {
            ResolveResult::Unbound => AttributeNamespace::Unbound,
            ResolveResult::Bound(Namespace(uri)) => AttributeNamespace::Bound(uri),
            ResolveResult::Unknown(prefix) => {
                if is_prefix_obscured(&self.obscured_bindings, &prefix) {
                    AttributeNamespace::Obscured
                } else {
                    AttributeNamespace::Undeclared
                }
            }
        };
        (ns, local)
    }

    /// Current nesting depth of the namespace resolver stack.
    pub(crate) fn resolver_level(&self) -> u16 {
        self.resolver.level()
    }

    fn truncate_obscured_to_resolver(&mut self) {
        observation_contract! {
            rules: "-";
            collections: "field.obscured_bindings*2";
            scope: "scoped stack of failed or shadowed named XML namespace declarations, bounded by element depth and per-element declaration cap";
            loss: "reader failure, namespace binding error, or declaration/depth limit";
            fallback: "return read error or mark failed named prefix as obscured until its scope pops";
            package_loss: "independent";
        }

        let level = self.resolver.level();
        while self.obscured_bindings.last().is_some_and(|entry| entry.level > level) {
            self.obscured_bindings.pop();
        }
    }

    /// Push `element`'s namespace declarations onto [`Self::resolver`] without cloning
    /// inherited bindings.
    pub(crate) fn push_resolver_scope(&mut self, element: &BytesStart<'_>) -> quick_xml::Result<()> {
        observation_contract! {
            rules: "-";
            collections: "field.obscured_bindings*1";
            scope: "scoped stack of failed or shadowed named XML namespace declarations, bounded by element depth and per-element declaration cap";
            loss: "reader failure, namespace binding error, or declaration/depth limit";
            fallback: "return read error or mark failed named prefix as obscured until its scope pops";
            package_loss: "independent";
        }

        push_namespace_bindings(&mut self.resolver, &mut self.obscured_bindings, element)
    }

    /// Pop one namespace scope level from [`Self::resolver`].
    pub(crate) fn pop_resolver_scope(&mut self) {
        self.resolver.pop();
        self.truncate_obscured_to_resolver();
    }

    /// Pop namespace scope levels until [`Self::resolver_level`] is at most `level`.
    pub(crate) fn pop_resolver_to(&mut self, level: u16) {
        while self.resolver.level() > level {
            self.resolver.pop();
        }
        self.truncate_obscured_to_resolver();
    }

    /// Set whether the next [`Self::apply_event`] / [`Self::read_event`] pops the top scope.
    pub(crate) fn set_pending_pop(&mut self, pending: bool) {
        self.pending_pop = pending;
    }

    /// Read the next zero-copy XML event from the underlying reader without updating
    /// [`Self::resolver`]. Call [`Self::apply_event`] when advancing the active namespace
    /// scope to this event.
    pub(crate) fn read_raw_event(&mut self) -> quick_xml::Result<Event<'a>> {
        self.reader.read_event()
    }

    /// Apply namespace scope transitions for a previously read event.
    pub(crate) fn apply_event(&mut self, event: &Event<'_>) -> quick_xml::Result<()> {
        if self.pending_pop {
            self.pop_resolver_scope();
        }
        if let Event::Start(e) | Event::Empty(e) = event {
            self.push_resolver_scope(e)?;
        }
        self.pending_pop = matches!(event, Event::Empty(_) | Event::End(_));
        Ok(())
    }

    /// Read the next XML event directly borrowing from the input slice (zero-copy),
    /// maintaining in-scope namespace declarations in [`Self::resolver`].
    pub(crate) fn read_event(&mut self) -> quick_xml::Result<Event<'a>> {
        if self.pending_pop {
            self.pop_resolver_scope();
        }
        let event = self.reader.read_event()?;
        if let Event::Start(e) | Event::Empty(e) = &event {
            self.push_resolver_scope(e)?;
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

        if self.pending_pop {
            self.pop_resolver_scope();
        }
        let event = self.reader.read_event_into(buf)?;
        if let Event::Start(e) | Event::Empty(e) = &event {
            self.push_resolver_scope(e)?;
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
