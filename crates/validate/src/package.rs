//! Package model: OPC content-type resolution, relationship parsing, and the sealed
//! [`authority`] boundary that owns all raw ZIP archive reading and entry state.

pub(crate) mod authority;

use std::collections::{BTreeSet, HashMap, HashSet};

use crate::xml::XmlReader;
use quick_xml::events::{BytesDecl, BytesStart, Event};
use quick_xml::name::{NamespaceResolver, PrefixDeclaration, ResolveResult};

use crate::resolution::Resolution;
use crate::scan::ParseGuard;

pub(crate) type Package = authority::SealedPackage;
pub(crate) use authority::{
    Entry, canonical_entry, content_unavailable, entry_by_name, entry_point_profile, is_xml_part, load, relationships_incomplete,
};

/// The main document part's content type (ECMA-376 Part 1 §11.3.10).
pub(crate) const MAIN_CONTENT_TYPE: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml";
/// The template main-document content type (ECMA-376 Part 1 §11.3.10).
pub(crate) const TEMPLATE_MAIN_CONTENT_TYPE: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.template.main+xml";
/// The macro-enabled main-document content type (`.docm`).
pub(crate) const MACRO_MAIN_CONTENT_TYPE: &str = "application/vnd.ms-word.document.macroEnabled.main+xml";
/// The macro-enabled template main-document content type (`.dotm`).
pub(crate) const MACRO_TEMPLATE_MAIN_CONTENT_TYPE: &str = "application/vnd.ms-word.template.macroEnabled.main+xml";
/// Every content type a package's main document part may carry: document, template, and their
/// macro-enabled variants. They are spellings of one main type, not different kinds of part.
pub(crate) const MAIN_CONTENT_TYPES: &[&str] =
    &[MAIN_CONTENT_TYPE, TEMPLATE_MAIN_CONTENT_TYPE, MACRO_MAIN_CONTENT_TYPE, MACRO_TEMPLATE_MAIN_CONTENT_TYPE];

/// Whether `ct` is one of the [`MAIN_CONTENT_TYPES`].
pub(crate) fn is_main_content_type(ct: &str) -> bool {
    MAIN_CONTENT_TYPES.contains(&ct)
}
/// A header part's content type.
pub(crate) const HEADER_CONTENT_TYPE: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.header+xml";
/// A footer part's content type.
pub(crate) const FOOTER_CONTENT_TYPE: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.footer+xml";
/// The comments part's content type.
pub(crate) const COMMENTS_CONTENT_TYPE: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.comments+xml";
/// The commentsExtended part's content type.
pub(crate) const COMMENTS_EXTENDED_CONTENT_TYPE: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.commentsExtended+xml";
/// The commentsIds part's content type.
pub(crate) const COMMENTS_IDS_CONTENT_TYPE: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.commentsIds+xml";
/// The footnotes part's content type.
pub(crate) const FOOTNOTES_CONTENT_TYPE: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.footnotes+xml";
/// The endnotes part's content type.
pub(crate) const ENDNOTES_CONTENT_TYPE: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.endnotes+xml";
/// The numbering part's content type.
pub(crate) const NUMBERING_CONTENT_TYPE: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.numbering+xml";
/// The styles part's content type.
pub(crate) const STYLES_CONTENT_TYPE: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml";
/// The settings part's content type.
pub(crate) const SETTINGS_CONTENT_TYPE: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.settings+xml";
/// The font table part's content type.
pub(crate) const FONT_TABLE_CONTENT_TYPE: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.fontTable+xml";
/// The theme part's content type.
pub(crate) const THEME_CONTENT_TYPE: &str = "application/vnd.openxmlformats-officedocument.theme+xml";
/// The glossary document part's content type.
pub(crate) const GLOSSARY_CONTENT_TYPE: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.document.glossary+xml";
/// The web-settings part's content type (ECMA-376 Part 1 §11.3.13).
pub(crate) const WEB_SETTINGS_CONTENT_TYPE: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.webSettings+xml";
/// The people part's content type (MS-DOCX; absent from ECMA-376 Part 1).
pub(crate) const PEOPLE_CONTENT_TYPE: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.people+xml";
/// The chart part's content type (ECMA-376 Part 1 §14.2.1).
pub(crate) const CHART_CONTENT_TYPE: &str = "application/vnd.openxmlformats-officedocument.drawingml.chart+xml";
/// The plain-XML content type a custom XML item and a bibliography part require
/// (ECMA-376 Part 1 §§15.2.5, 15.2.3).
pub(crate) const XML_CONTENT_TYPE: &str = "application/xml";
/// A custom-XML item-properties part's content type.
pub(crate) const CUSTOM_XML_PROPS_CONTENT_TYPE: &str = "application/vnd.openxmlformats-officedocument.customXmlProperties+xml";
/// The custom document-properties part's content type (docProps/custom.xml).
pub(crate) const CUSTOM_PROPERTIES_CONTENT_TYPE: &str = "application/vnd.openxmlformats-officedocument.custom-properties+xml";

/// `[Content_Types].xml`: Override by part name, else Default by extension (both case-insensitive).
/// Duplicate declarations are recorded too, for `CT-DUP-DEFAULT`/`CT-DUP-OVERRIDE`.
#[derive(Default)]
pub(crate) struct ContentTypes {
    overrides: HashMap<String, String>,
    /// Later declarations were not examined; absence and Default fallbacks are unestablished.
    pub incomplete: bool,
    defaults: HashMap<String, String>,
    /// Extensions with more than one Default entry (lowercased).
    pub dup_defaults: BTreeSet<String>,
    /// Part names with more than one Override entry (lowercased, leading `/` stripped).
    pub dup_overrides: BTreeSet<String>,
}

impl ContentTypes {
    /// The effective content type of `part` (a package path, leading `/` ignored).
    pub fn of(&self, part: &str) -> Option<&str> {
        observation_contract! {
            rules: "-";
            collections: "field.defaults*1,field.incomplete*1,field.overrides*1";
            scope: "source-local bounded extraction; no implicit document owner";
            loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
            fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
            package_loss: "independent";
        }

        let part = part.trim_start_matches('/').to_ascii_lowercase();
        if let Some(t) = self.overrides.get(&part) {
            return Some(t);
        }
        // An unexamined Override can supersede any recorded Default.
        if self.incomplete {
            return None;
        }
        let ext = part.rsplit_once('.').map(|(_, e)| e)?;
        self.defaults.get(ext).map(String::as_str)
    }
}

/// Recognized relationship classification, parsed once when loading the declaration.
pub(crate) enum RelationKind {
    Supported(String),
    StrictEntry,
    Other,
}
impl RelationKind {
    /// Custom suffix lookalikes never acquire official roles.
    fn parse(uri: &str) -> Self {
        if uri == "http://purl.oclc.org/ooxml/officeDocument/relationships/officeDocument" {
            Self::StrictEntry
        } else if let Some(kind) = relationship_kind(uri) {
            Self::Supported(kind.to_string())
        } else {
            Self::Other
        }
    }
    /// Only the supported official vocabulary supplies document roles.
    pub(crate) fn kind(&self) -> Option<&str> {
        match self {
            Self::Supported(kind) => Some(kind),
            Self::StrictEntry | Self::Other => None,
        }
    }
}

/// One relationship.
pub(crate) struct Rel {
    pub id: crate::scan::RelId,
    pub kind: String,
    pub role: RelationKind,
    /// Resolved package path for internal targets; `None` for external ones.
    pub target_abs: Option<String>,
    pub external: bool,
}

/// Bind lexical relationship IDs consistently: the first declaration in XML order wins.
/// Duplicate declarations still produce REL-DUP-ID, and every declaration retains its
/// independent target/type checks. Reordering duplicate declarations changes binding evidence.
pub(crate) fn relationship_bindings(rp: &RelsPart) -> RelationshipBindings<'_> {
    observation_contract! {
        rules: "-";
        collections: "field.incomplete*1,field.rels*1,type.HashMap*1";
        scope: "per relationships part and lexical ID; first XML declaration binds; duplicates retain independent REL-DUP-ID and per-declaration target checks";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retained first bindings prove presence even in an incomplete suffix; missing IDs require complete declarations";
        package_loss: "independent";
    }

    let mut bindings = HashMap::new();
    for rel in &rp.rels {
        bindings.entry(rel.id.as_str()).or_insert(rel);
    }
    RelationshipBindings { first: bindings, complete: !rp.incomplete }
}

/// A sealed first-declaration index carrying completeness of the declaring XML source.
pub(crate) struct RelationshipBindings<'a> {
    first: HashMap<&'a str, &'a Rel>,
    complete: bool,
}
impl<'a> RelationshipBindings<'a> {
    /// A missing ID is Absent only after complete declaration discovery; prefix bindings survive.
    pub(crate) fn resolve(&self, id: &str) -> Resolution<&'a Rel> {
        observation_contract! {
            rules: "-";
            collections: "field.first*1";
            scope: "source-local bounded extraction; no implicit document owner";
            loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
            fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
            package_loss: "independent";
        }

        Resolution::discovered(self.first.get(id).copied(), self.complete)
    }
    /// Presence-only traversal of retained bindings, never negative membership evidence.
    pub(crate) fn values(&self) -> impl Iterator<Item = &'a Rel> + '_ {
        observation_contract! {
            rules: "-";
            collections: "field.first*1";
            scope: "source-local bounded extraction; no implicit document owner";
            loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
            fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
            package_loss: "independent";
        }

        self.first.values().copied()
    }
    /// The declaration actually bound for this ID; other duplicates retain their independent checks.
    pub(crate) fn is_first(&self, rel: &Rel) -> bool {
        matches!(self.resolve(rel.id.as_str()), Resolution::One(first) if std::ptr::eq(first, rel))
    }
}

/// One `.rels` part.
pub(crate) struct RelsPart {
    pub name: String,
    pub rels: Vec<Rel>,
    /// Later relationships were not examined, so missing IDs/kinds are unknown.
    pub incomplete: bool,
    /// A negative package-wide target lookup requires a well-formed OPC container with no lost declarations.
    pub inventory_complete: bool,
}

/// Whether a content type denotes XML text: a `+xml` suffix, `text/xml` or `application/xml`. The
/// relationships type (`application/vnd.openxmlformats-package.relationships+xml`) matches by
/// suffix.
pub(crate) fn is_xml_content_type(ct: &str) -> bool {
    ct.ends_with("+xml") || ct == "text/xml" || ct == "application/xml"
}

/// Whether a part is XML text (a part the XML pass decodes and parses).
pub(crate) fn is_text_part(name: &str) -> bool {
    let l = name.to_ascii_lowercase();
    l.ends_with(".xml") || l.ends_with(".rels")
}

/// Relationship kinds whose target is an XML part, for the single XML-part classification (J4).
pub(super) fn is_xml_relationship_kind(kind: &str) -> bool {
    relationship_kind(kind).is_some_and(|kind| {
        matches!(
            kind,
            "officeDocument"
                | "styles"
                | "numbering"
                | "settings"
                | "comments"
                | "commentsExtended"
                | "commentsIds"
                | "footnotes"
                | "endnotes"
                | "header"
                | "footer"
                | "glossaryDocument"
                | "theme"
                | "fontTable"
                | "customXml"
                | "customXmlProps"
        )
    })
}

/// The source directory of a `.rels` part, or `None` when it is not a relationship part.
pub(crate) fn rels_dir(name: &str) -> Option<String> {
    let lower = name.to_ascii_lowercase();
    if lower == "_rels/.rels" {
        return Some(String::new());
    }
    if let Some(i) = lower.rfind("/_rels/") {
        return Some(name.get(..i).unwrap_or("").to_string());
    }
    lower.starts_with("_rels/").then(String::new)
}

/// The `.rels` part name that holds `part`'s relationships.
pub(crate) fn rels_part_name(part: &str) -> String {
    let p = part.trim_start_matches('/');
    match p.rsplit_once('/') {
        Some((dir, file)) => format!("{dir}/_rels/{file}.rels"),
        None => format!("_rels/{p}.rels"),
    }
}

/// Resolve an internal relationship target against a source directory into a package path,
/// following the OPC resolution steps: strip any query/fragment (OPC §§6.3.2, 6.4),
/// percent-decode each segment, and root-clamp `..` segments (a leading `/` is
/// package-absolute). Part-name equivalence itself is ASCII case-insensitive (§6.2.2.3) and is
/// applied by the caller when it looks the result up.
pub(crate) fn resolve(dir: &str, target: &str) -> String {
    observation_contract! {
        rules: "-";
        collections: "type.Vec*2";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    let target = target.split(['?', '#']).next().unwrap_or(target);
    let mut parts: Vec<String> =
        if target.starts_with('/') { Vec::new() } else { dir.split('/').filter(|s| !s.is_empty()).map(percent_decode).collect() };
    for seg in target.split('/') {
        let seg = percent_decode(seg);
        match seg.as_str() {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            _ => parts.push(seg),
        }
    }
    parts.join("/")
}

/// Percent-decode a URI path segment (`%20` → space); invalid escapes are left as written.
fn percent_decode(s: &str) -> String {
    observation_contract! {
        rules: "-";
        collections: "type.Vec*1";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && let (Some(hi), Some(lo)) = (b.get(i + 1).and_then(|c| hex(*c)), b.get(i + 2).and_then(|c| hex(*c)))
        {
            out.push(hi * 16 + lo);
            i += 3;
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Convert an ASCII hexadecimal byte to its numeric nibble value (0..=15).
fn hex(c: u8) -> Option<u8> {
    match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        b'A'..=b'F' => Some(c - b'A' + 10),
        _ => None,
    }
}

/// Only the Transitional and Strict officeDocument URIs establish a package entry point.
pub(super) fn is_office_document_relationship(kind: &str) -> bool {
    matches!(
        kind,
        "http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument"
            | "http://purl.oclc.org/ooxml/officeDocument/relationships/officeDocument"
    )
}

/// The local kind of a relationship in a supported official namespace. A matching suffix alone
/// cannot grant a custom relationship a Word role, select a supporting part, or prescribe its type.
pub(crate) fn relationship_kind(uri: &str) -> Option<&str> {
    let (namespace, kind) = uri.rsplit_once('/')?;
    let official = matches!(
        namespace,
        crate::NS_R
            | "http://schemas.microsoft.com/office/2006/relationships"
            | "http://schemas.microsoft.com/office/2007/relationships"
            | "http://schemas.microsoft.com/office/2011/relationships"
            | "http://schemas.microsoft.com/office/2016/09/relationships"
    );
    (official && !kind.is_empty()).then_some(kind)
}

/// Agreement of the recognized package entry points about the document profile.
pub(crate) enum EntryPointProfile {
    /// Every recognized entry point declares Transitional.
    Transitional,
    /// Every recognized entry point declares Strict, whose markup is unsupported.
    Strict,
}

/// Parse `[Content_Types].xml`. Returns `true` when the declaration budget stopped it early.
pub(super) fn parse_content_types(text: &str, ct: &mut ContentTypes, cap: usize, guard: &mut ParseGuard) -> bool {
    observation_contract! {
        rules: "-";
        collections: "field.incomplete*1,parser.parse_content_types*1,parser.parse_opc_children*1";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    let mut count = 0usize;
    let mut capped = false;
    let (complete, _) = parse_opc_children(text, b"Types", b"http://schemas.openxmlformats.org/package/2006/content-types", guard, |e| {
        if !matches!(e.local_name().as_ref(), b"Default" | b"Override") {
            return true;
        }
        if count >= cap {
            capped = true;
        } else {
            record_content_type(e, ct);
            count += 1;
        }
        !capped
    });
    ct.incomplete |= capped || !complete;
    capped
}

/// Visit only namespace-qualified direct children of the expected OPC root container.
/// All XML events still consume the guard, including ignored foreign or nested elements.
/// Returns traversal completeness and whether the traversal can certify an OPC inventory.
/// Other checks can still diagnose the declarations obtained from a source with inventory loss.
fn parse_opc_children(
    text: &str,
    container: &[u8],
    namespace: &[u8],
    guard: &mut ParseGuard,
    mut visit: impl FnMut(&BytesStart) -> bool,
) -> (bool, bool) {
    observation_contract! {
        rules: "-";
        collections: "access.is_complete*1,parser.parse_doctype_entities*1,parser.parse_opc_children*1,type.Vec*1";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "malformed XML or discarded declarations; XML event, depth, namespace and declaration budgets";
        fallback: "retain delivered declarations for positive checks; no negative membership from an incomplete inventory";
        package_loss: "independent";
    }

    let mut reader = XmlReader::new(text);
    let mut buf = Vec::new();
    let mut depth = 0usize;
    let mut valid_root = false;
    let mut roots = 0usize;
    let mut inventory_complete = text.chars().all(craft_xml::is_xml_char);
    let mut at_start = true;
    // An element whose namespace is unknown may be a declaration the walk did not visit, so a traversal
    // that met one (by a declaration's local name) is not complete.
    // The same holds for content the walk cannot read as expat delivers it: a DOCTYPE declaring more than plain
    // internal entities (an ATTLIST default changes attributes without any reference), a reference to an entity
    // this walk does not expand, and an attribute value that uses one. Nothing absent from an unexamined part
    // is established.
    let mut unknown_namespace = false;
    // Hashing expanded attribute names can rescan an inherited URI. Bound that work
    // separately from reading namespace declarations, which are expanded once.
    let mut namespace_work = text.len().saturating_mul(16);
    loop {
        if !guard.tick() {
            return (false, false);
        }
        let Ok(event) = reader.read_event_into(&mut buf) else { return (false, false) };
        let opens = matches!(event, Event::Start(_));
        match event {
            Event::Start(e) | Event::Empty(e) => {
                if opens && !guard.enter() {
                    return (false, false);
                }
                let res = reader.resolver();
                let ns = crate::xml::resolve_element(res, e.name()).0;
                let local = e.local_name();
                unknown_namespace |= references_unexpanded_entity(e.attributes_raw());
                let recognized = matches!(&ns, ResolveResult::Bound(uri) if uri.as_ref() == namespace);
                // Only the root and a depth-1 element with a declaration's own local name could be one the walk did
                // not visit; an unresolved element of any other name is not a missing declaration.
                unknown_namespace |= matches!(&ns, ResolveResult::Unknown(_))
                    && (depth == 0 || (depth == 1 && matches!(local.as_ref(), b"Relationship" | b"Override" | b"Default")));
                if inventory_complete {
                    inventory_complete = !matches!(&ns, ResolveResult::Unknown(_))
                        && valid_element_name(e.name().as_ref())
                        && opc_attributes_valid(res, &e, &mut namespace_work);
                }
                if depth == 0 {
                    roots += 1;
                    valid_root = recognized && local.as_ref() == container;
                } else if valid_root && recognized {
                    if depth == 1 {
                        inventory_complete &= visit(&e);
                    } else if container == b"Relationships" && local.as_ref() == b"Relationship" {
                        // A known declaration in the wrong location was discarded.
                        inventory_complete = false;
                    }
                }
                depth += usize::from(opens);
            }
            Event::End(_) => {
                guard.leave();
                depth = depth.saturating_sub(1);
            }
            Event::Text(e) => {
                inventory_complete &= if depth == 0 { crate::scan::is_whitespace(&e) } else { !e.windows(3).any(|bytes| bytes == b"]]>") };
            }
            Event::GeneralRef(e) => {
                let defined = matches!(e.as_ref(), b"lt" | b"gt" | b"amp" | b"apos" | b"quot");
                unknown_namespace |= !defined && !e.as_ref().starts_with(b"#");
                inventory_complete &= depth > 0 && (defined || e.resolve_char_ref().is_ok_and(|c| c.is_some_and(craft_xml::is_xml_char)));
            }
            Event::CData(_) => inventory_complete &= depth > 0,
            Event::Comment(e) => inventory_complete &= !e.ends_with(b"-") && !e.windows(2).any(|bytes| bytes == b"--"),
            Event::PI(e) => {
                let target = e.target();
                inventory_complete &= !target.eq_ignore_ascii_case(b"xml")
                    && target.iter().all(|&b| b != b':')
                    && std::str::from_utf8(target).is_ok_and(craft_xml::is_name);
            }
            Event::Decl(e) => inventory_complete &= at_start && opc_xml_decl_valid(&e),
            // An unevaluated DTD can change declarations or present replacement markup
            // that this walk does not traverse.
            Event::DocType(e) => {
                inventory_complete = false;
                unknown_namespace |= !crate::scan::parse_doctype_entities(e.as_ref(), 4096).0.is_complete();
            }
            Event::Eof => return (depth == 0 && !unknown_namespace, depth == 0 && roots == 1 && valid_root && inventory_complete),
        }
        at_start = false;
        buf.clear();
    }
}

/// Whether raw start-tag attribute bytes contain a reference to anything but a predefined entity or a character.
fn references_unexpanded_entity(raw: &[u8]) -> bool {
    raw.split(|&byte| byte == b'&')
        .skip(1)
        .any(|rest| !(rest.starts_with(b"#") || [&b"lt;"[..], b"gt;", b"amp;", b"apos;", b"quot;"].iter().any(|name| rest.starts_with(name))))
}

/// Validate the lexical QName as well as its in-scope prefix, which the resolver checks separately.
fn valid_qname(raw: &[u8]) -> bool {
    std::str::from_utf8(raw).is_ok_and(|name| {
        let mut parts = name.split(':');
        parts.next().is_some_and(craft_xml::is_name) && parts.next().is_none_or(craft_xml::is_name) && parts.next().is_none()
    })
}

/// An element name is a legal QName whose prefix is not `xmlns`. quick-xml pre-installs the `xmlns`
/// binding, so the resolver reports `xmlns:x` as bound, but Namespaces in XML 1.0 (and expat) reject it.
/// The `xml` prefix is pre-bound to its own URI, which is legal.
fn valid_element_name(raw: &[u8]) -> bool {
    valid_qname(raw) && !raw.starts_with(b"xmlns:")
}

/// Whether a namespace declaration binds a reserved spelling illegally: `xmlns` is never declared,
/// `xml` is bound only to its own URI, and no other prefix or the default namespace is bound to the
/// `xml` or `xmlns` namespace URIs. (Attributes never carry the `xmlns` prefix except as declarations.)
fn illegal_binding(prefix: &PrefixDeclaration<'_>, value: &str) -> bool {
    const XMLNS_NS: &str = "http://www.w3.org/2000/xmlns/";
    match prefix {
        PrefixDeclaration::Default => matches!(value, craft_xml::XML_NS | XMLNS_NS),
        PrefixDeclaration::Named(b"xmlns") => true,
        PrefixDeclaration::Named(b"xml") => value != craft_xml::XML_NS,
        PrefixDeclaration::Named(_) => value.is_empty() || matches!(value, craft_xml::XML_NS | XMLNS_NS),
    }
}

/// quick-xml reports malformed attributes but accepts adjacent quoted attributes.
/// Consume the corresponding XML grammar from the original bytes as well, so
/// even the ignored attributes of foreign elements count towards inventory loss.
fn opc_attribute_tail<'a>(raw: &'a [u8], attr: &quick_xml::events::attributes::Attribute<'_>) -> Option<&'a [u8]> {
    let trim = |bytes: &'a [u8]| bytes.get(bytes.iter().position(|byte| !xml_space(byte)).unwrap_or(bytes.len())..);
    if !matches!(raw, [b' ' | b'\t' | b'\r' | b'\n', ..]) {
        return None;
    }
    let rest = trim(trim(raw)?.strip_prefix(attr.key.as_ref())?)?.strip_prefix(b"=")?;
    let (&quote, rest) = trim(rest)?.split_first()?;
    if !matches!(quote, b'\'' | b'"') {
        return None;
    }
    rest.strip_prefix(attr.value.as_ref())?.strip_prefix(&[quote])
}

fn xml_space(byte: &u8) -> bool {
    matches!(byte, b' ' | b'\t' | b'\r' | b'\n')
}

/// Ensure raw, unqualified and expanded names are unique and all values are observable.
fn opc_attributes_valid(res: &NamespaceResolver, element: &BytesStart, work: &mut usize) -> bool {
    observation_contract! {
        rules: "-";
        collections: "type.HashSet*1";
        scope: "attributes on one byte-bounded OPC element";
        loss: "malformed names or values, unresolved prefixes, duplicate expanded names, or namespace work budget";
        fallback: "return inventory loss; retain declarations for independent positive checks";
        package_loss: "independent";
    }

    let mut names = HashSet::new();
    let mut raw = element.attributes_raw();
    for attr in element.attributes().with_checks(false) {
        let Ok(attr) = attr else { return false };
        let Some(tail) = opc_attribute_tail(raw, &attr) else { return false };
        raw = tail;
        let key = attr.key.into_inner();
        if !valid_qname(key) || attr.value.split(|&byte| byte == b'<').nth(1).is_some() {
            return false;
        }
        let Ok(value) = attr.normalized_value(quick_xml::XmlVersion::Implicit1_0) else { return false };
        if !value.chars().all(craft_xml::is_xml_char) {
            return false;
        }
        if let Some(prefix) = attr.key.as_namespace_binding() {
            if illegal_binding(&prefix, value.as_ref()) || !names.insert((None, key)) {
                return false;
            }
            continue;
        }
        let (ns, local) = res.resolve_attribute(attr.key);
        let uri = match ns {
            ResolveResult::Unbound => None,
            ResolveResult::Unknown(_) => return false,
            ResolveResult::Bound(uri) => {
                let Some(left) = work.checked_sub(uri.as_ref().len()) else { return false };
                *work = left;
                Some(uri.into_inner())
            }
        };
        if !names.insert((uri, local.into_inner())) {
            return false;
        }
    }
    raw.iter().all(xml_space)
}

fn opc_xml_decl_valid(decl: &BytesDecl) -> bool {
    let Ok(raw) = std::str::from_utf8(decl.as_ref()) else { return false };
    let declaration = BytesStart::from_content(raw, 3);
    let mut tail = declaration.attributes_raw();
    for attr in declaration.attributes().take(3) {
        let Ok(attr) = attr else { return false };
        let Some(rest) = opc_attribute_tail(tail, &attr) else { return false };
        tail = rest;
    }
    if !tail.iter().all(xml_space) {
        return false;
    }
    let mut attrs = declaration.attributes();
    let Some(Ok(version)) = attrs.next() else { return false };
    if version.key.as_ref() != b"version" || version.value.as_ref() != b"1.0" {
        return false;
    }
    let mut next = attrs.next();
    if let Some(Ok(encoding)) = &next
        && encoding.key.as_ref() == b"encoding"
    {
        let mut bytes = encoding.value.iter();
        if !bytes.next().is_some_and(u8::is_ascii_alphabetic) || !bytes.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-')) {
            return false;
        }
        next = attrs.next();
    }
    if let Some(Ok(standalone)) = &next
        && standalone.key.as_ref() == b"standalone"
        && matches!(standalone.value.as_ref(), b"yes" | b"no")
    {
        next = attrs.next();
    }
    next.is_none()
}

/// Extract and record an `Override` or `Default` content type declaration from an XML element.
fn record_content_type(e: &BytesStart, ct: &mut ContentTypes) {
    observation_contract! {
        rules: "-";
        collections: "field.defaults*1,field.dup_defaults*1,field.dup_overrides*1,field.overrides*1";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    let local = e.local_name();
    let l = local.as_ref();
    if l != b"Override" && l != b"Default" {
        return;
    }
    let key = attr_plain(e, b"PartName").or_else(|| attr_plain(e, b"Extension"));
    let Some(key) = key else { return };
    let Some(value) = attr_plain(e, b"ContentType") else { return };
    let key = key.trim_start_matches('/').to_ascii_lowercase();
    let (map, dups) = if l == b"Override" { (&mut ct.overrides, &mut ct.dup_overrides) } else { (&mut ct.defaults, &mut ct.dup_defaults) };
    if map.insert(key.clone(), value).is_some() {
        dups.insert(key);
    }
}

/// Parse a `.rels` part. Returns `(relationships, capped, complete, inventory_complete)` where `capped` is set when the budget
/// stopped further relationships from being recorded. The depth bound is tracked like every other
/// parser (J1), so a deeply nested relationships part stops before a later (possibly dangling)
/// relationship is read.
pub(super) fn parse_rels(dir: &str, text: &str, cap: usize, guard: &mut ParseGuard) -> (Vec<Rel>, bool, bool, bool) {
    observation_contract! {
        rules: "-";
        collections: "parser.parse_opc_children*1,parser.parse_rels*1,type.Vec*2";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    let mut rels = Vec::new();
    let mut capped = false;
    let (complete, inventory_complete) =
        parse_opc_children(text, b"Relationships", b"http://schemas.openxmlformats.org/package/2006/relationships", guard, |e| {
            push_rel(dir, e, &mut rels, cap, &mut capped)
        });
    (rels, capped, complete && !capped, inventory_complete)
}

/// Record one `<Relationship>` element, returning false when a declaration is lost or partial.
fn push_rel(dir: &str, e: &BytesStart, rels: &mut Vec<Rel>, cap: usize, capped: &mut bool) -> bool {
    observation_contract! {
        rules: "-";
        collections: "parser.parse_rel*1,type.Vec*1";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    if e.local_name().as_ref() != b"Relationship" {
        return true;
    }
    let Some((rel, complete)) = parse_rel(dir, e) else { return false };
    if rels.len() >= cap {
        *capped = true;
        return false;
    }
    rels.push(rel);
    complete
}

/// Parse attributes of a `<Relationship>` element into a [`Rel`] struct, resolving internal targets.
fn parse_rel(dir: &str, e: &BytesStart) -> Option<(Rel, bool)> {
    observation_contract! {
        rules: "-";
        collections: "parser.parse_rel*1";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    let id = attr_plain(e, b"Id")?;
    let kind = attr_plain(e, b"Type").unwrap_or_default();
    let target = attr_plain(e, b"Target").unwrap_or_default();
    // A value this walk could not read (an entity it does not expand) is unknown, not absent: neither the mode nor the
    // target of such a declaration is established, so the declaration is not recorded (the part is then incomplete).
    let unread = |name: &[u8]| {
        e.attributes().any(|a| a.is_ok_and(|a| a.key.as_ref() == name && a.normalized_value(quick_xml::XmlVersion::Implicit1_0).is_err()))
    };
    if unread(b"TargetMode") || unread(b"Target") {
        return None;
    }
    let complete = !id.is_empty() && !kind.is_empty() && !target.is_empty();
    let external = attr_plain(e, b"TargetMode").is_some_and(|m| m.eq_ignore_ascii_case("External"));
    let target_abs = (!external).then(|| resolve(dir, &target));
    Some((Rel { id: id.into(), role: RelationKind::parse(&kind), kind, target_abs, external }, complete))
}

/// An unqualified OPC attribute; foreign qualified lookalikes never declare OPC metadata.
fn attr_plain(e: &BytesStart, name: &[u8]) -> Option<String> {
    for a in e.attributes() {
        let a = a.ok()?;
        if a.key.as_ref() == name {
            return a.normalized_value(quick_xml::XmlVersion::Implicit1_0).ok().map(|c| c.into_owned());
        }
    }
    None
}
