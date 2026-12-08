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

/// Expand and bind `element`'s XML namespace declarations into `resolver` at a new nesting level.
fn push_namespace_bindings(resolver: &mut NamespaceResolver, element: &BytesStart<'_>) -> quick_xml::Result<()> {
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
        // unknown, so consumers can neither match nor refute a URI with it.
        let normalized = attr.normalized_value(XmlVersion::Implicit1_0);
        let value: &[u8] = match (&normalized, &prefix) {
            (Ok(uri), _) => uri.as_bytes(),
            (Err(_), PrefixDeclaration::Default) => UNRESOLVED_DEFAULT,
            (Err(_), PrefixDeclaration::Named(_)) => b"",
        };
        resolver.add(prefix, Namespace(value))?;
    }
    Ok(())
}

/// Keep the original events for diagnostics, but bind XML-normalized namespace values.
pub(crate) struct XmlReader<'a> {
    reader: Reader<&'a [u8]>,
    resolver: NamespaceResolver,
    pending_pop: bool,
}

impl<'a> XmlReader<'a> {
    pub(crate) fn new(text: &'a str) -> Self {
        Self { reader: Reader::from_reader(text.as_bytes()), resolver: NamespaceResolver::default(), pending_pop: false }
    }

    pub(crate) fn resolver(&self) -> &NamespaceResolver {
        &self.resolver
    }

    /// Current nesting depth of the namespace resolver stack.
    pub(crate) fn resolver_level(&self) -> u16 {
        self.resolver.level()
    }

    /// Push `element`'s namespace declarations onto [`Self::resolver`] without cloning
    /// inherited bindings.
    pub(crate) fn push_resolver_scope(&mut self, element: &BytesStart<'_>) -> quick_xml::Result<()> {
        push_namespace_bindings(&mut self.resolver, element)
    }

    /// Pop one namespace scope level from [`Self::resolver`].
    pub(crate) fn pop_resolver_scope(&mut self) {
        self.resolver.pop();
    }

    /// Pop namespace scope levels until [`Self::resolver_level`] is at most `level`.
    pub(crate) fn pop_resolver_to(&mut self, level: u16) {
        while self.resolver.level() > level {
            self.resolver.pop();
        }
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
            self.resolver.pop();
        }
        if let Event::Start(e) | Event::Empty(e) = event {
            push_namespace_bindings(&mut self.resolver, e)?;
        }
        self.pending_pop = matches!(event, Event::Empty(_) | Event::End(_));
        Ok(())
    }

    /// Read the next XML event directly borrowing from the input slice (zero-copy),
    /// maintaining in-scope namespace declarations in [`Self::resolver`].
    pub(crate) fn read_event(&mut self) -> quick_xml::Result<Event<'a>> {
        if self.pending_pop {
            self.resolver.pop();
        }
        let event = self.reader.read_event()?;
        if let Event::Start(e) | Event::Empty(e) = &event {
            push_namespace_bindings(&mut self.resolver, e)?;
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
            self.resolver.pop();
        }
        let event = self.reader.read_event_into(buf)?;
        if let Event::Start(e) | Event::Empty(e) = &event {
            push_namespace_bindings(&mut self.resolver, e)?;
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
