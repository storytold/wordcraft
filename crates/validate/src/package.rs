//! Package model: bounded zip loading, content-type resolution, relationship parsing and the
//! reachability graph shared by the checks.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::io::{Cursor, Read};

use crate::xml::{AttrValue, XmlReader};
use quick_xml::events::{BytesDecl, BytesStart, Event};
use quick_xml::name::{NamespaceResolver, PrefixDeclaration, ResolveResult};

use crate::Acc;
use crate::resolution::Resolution;
use crate::scan::ParseGuard;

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

/// One zip entry, held once for every check.
pub(crate) struct Entry {
    pub name: String,
    /// `None` when the part is a directory, too large, or could not be decompressed.
    pub bytes: Option<Vec<u8>>,
    pub is_dir: bool,
    /// The strictly-decoded text of an XML or `.rels` part; every consumer reads this, never the
    /// raw bytes.
    pub decoded: Option<String>,
    /// Why decoding failed, when it did.
    pub decode_error: Option<crate::scan::DecodeError>,
    /// The part is present in the package but its content could not be read (a blank entry, or one
    /// that failed strict decoding). Cross-part checks that would conclude *absence* from this
    /// part's content must skip instead: absence is not established from unavailable content.
    pub content_unavailable: bool,
}

/// `[Content_Types].xml`: Override by part name, else Default by extension (both case-insensitive).
/// Duplicate declarations are recorded too, for `CT-DUP-DEFAULT`/`CT-DUP-OVERRIDE`.
///
/// Explicitly separates two views:
/// - **Operative view** ([`operative_complete`](Self::operative_complete), [`of_value`](Self::of_value),
///   [`of_operative`](Self::of_operative)): populated **if and only if** `[Content_Types].xml`
///   satisfied the closed part-level `opc_part_operative_clean` predicate on its original,
///   unexpanded XML bytes (no DOCTYPE, no general entities, full XML 1.0 + Namespaces 1.0
///   well-formedness, zero truncation, and only `<Override>`/`<Default>` children with their
///   required attributes present). When unclean, both operative maps are cleared and all operative
///   lookups withhold (`None`).
/// - **Legacy view** ([`of`](Self::of), [`incomplete`](Self::incomplete),
///   [`dup_defaults`](Self::dup_defaults), [`dup_overrides`](Self::dup_overrides)): prefix-survival
///   manifest view preserved for unmigrated callers (`CT-*`, reachability, XML classification).
///   Skips insertions under unmodelled DOCTYPEs (`ATTLIST`, `%pe;`, external DTD) and marks
///   `incomplete = true` on unreadable keys/values.
#[derive(Default)]
pub(crate) struct ContentTypes {
    legacy_overrides: HashMap<String, String>,
    /// Later declarations were not examined; absence and Default fallbacks are unestablished
    /// in the legacy manifest view.
    pub incomplete: bool,
    legacy_defaults: HashMap<String, String>,
    /// Extensions with more than one Default entry (lowercased).
    pub dup_defaults: BTreeSet<String>,
    /// Part names with more than one Override entry (lowercased, leading `/` stripped).
    pub dup_overrides: BTreeSet<String>,
    operative_overrides: HashMap<String, AttrValue>,
    operative_defaults: HashMap<String, AttrValue>,
    operative_complete: bool,
}

impl ContentTypes {
    /// Whether `[Content_Types].xml` satisfied the closed `opc_part_operative_clean` predicate in
    /// full. When `false`, the entire operative manifest view is withheld.
    pub(crate) fn operative_complete(&self) -> bool {
        self.operative_complete
    }

    /// Clear the legacy manifest maps (used when an unmodelled DOCTYPE makes all manifest entries
    /// unestablished for legacy consumers as well).
    fn clear_legacy(&mut self) {
        observation_contract! {
            rules: "-";
            collections: "field.legacy_defaults*1,field.legacy_overrides*1";
            scope: "legacy manifest tables under an unmodelled DOCTYPE";
            loss: "unmodelled DOCTYPE (ATTLIST, parameter entity, external subset)";
            fallback: "clear legacy tables so legacy ContentTypes::of withholds";
            package_loss: "independent";
        }

        self.legacy_overrides.clear();
        self.legacy_defaults.clear();
    }

    /// Clear the entire operative manifest view so all operative lookups withhold (`None`).
    fn clear_operative(&mut self) {
        observation_contract! {
            rules: "-";
            collections: "field.operative_defaults*1,field.operative_overrides*1";
            scope: "operative manifest tables gated by opc_part_operative_clean";
            loss: "any opc_part_operative_clean clause failure";
            fallback: "clear operative tables so all operative lookups withhold";
            package_loss: "independent";
        }

        self.operative_complete = false;
        self.operative_overrides.clear();
        self.operative_defaults.clear();
    }

    /// The operative content type of `part` (a package path, leading `/` ignored), preserving
    /// parse-level reference taint (`Clean` vs `Escaped(_, PREDEFINED_XML | CHAR_REF)`).
    /// Returns `None` whenever [`operative_complete`](Self::operative_complete) is `false`.
    pub(crate) fn of_value(&self, part: &str) -> Option<&AttrValue> {
        observation_contract! {
            rules: "-";
            collections: "field.operative_defaults*1,field.operative_overrides*1";
            scope: "source-local bounded extraction; no implicit document owner";
            loss: "source unavailable or malformed; DOCTYPE/entity/WFC/schema violation; XML event/depth/entry budget";
            fallback: "withhold the entire operative manifest view when opc_part_operative_clean fails";
            package_loss: "independent";
        }

        if !self.operative_complete {
            return None;
        }
        let part = part.trim_start_matches('/').to_ascii_lowercase();
        if let Some(t) = self.operative_overrides.get(&part) {
            return Some(t);
        }
        let ext = part.rsplit_once('.').map(|(_, e)| e)?;
        self.operative_defaults.get(ext)
    }

    /// The operative content type string of `part` when `[Content_Types].xml` satisfied
    /// `opc_part_operative_clean`, or `None` when withheld or undeclared.
    pub(crate) fn of_operative(&self, part: &str) -> Option<&str> {
        self.of_value(part).and_then(AttrValue::operative)
    }

    /// **Legacy manifest view** for unmigrated callers: the effective content type of `part`
    /// (a package path, leading `/` ignored). Delegates to [`of_operative`](Self::of_operative)
    /// when `[Content_Types].xml` is clean, and otherwise falls back to the legacy prefix-survival
    /// tables (`legacy_overrides` / `legacy_defaults` gated by `incomplete`). New checks must use
    /// [`operative_complete`](Self::operative_complete), [`of_value`](Self::of_value), or
    /// [`of_operative`](Self::of_operative).
    pub fn of(&self, part: &str) -> Option<&str> {
        observation_contract! {
            rules: "-";
            collections: "field.incomplete*1,field.legacy_defaults*1,field.legacy_overrides*1";
            scope: "source-local bounded extraction; no implicit document owner";
            loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
            fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
            package_loss: "independent";
        }

        if self.operative_complete() {
            return self.of_operative(part);
        }
        let part = part.trim_start_matches('/').to_ascii_lowercase();
        if let Some(t) = self.legacy_overrides.get(&part) {
            return Some(t.as_str());
        }
        // An unexamined Override can supersede any recorded Default.
        if self.incomplete {
            return None;
        }
        let ext = part.rsplit_once('.').map(|(_, e)| e)?;
        self.legacy_defaults.get(ext).map(String::as_str)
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

/// Mode of a `<Relationship>` declaration in the operative view.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum RelTargetMode {
    /// No `TargetMode` attribute was present in a clean DOCTYPE-free `.rels` part satisfying
    /// `opc_part_operative_clean`; OPC Part 2 §9.3 defaults this to Internal.
    DefaultInternal,
    /// Explicit `TargetMode` attribute in a clean `.rels` part, carrying parse-level reference
    /// taint (`Clean` vs `Escaped(_, PREDEFINED_XML | CHAR_REF)`).
    Explicit(AttrValue),
    /// The enclosing `.rels` part failed `opc_part_operative_clean` (any DOCTYPE, general entity,
    /// XML/namespace well-formedness error, budget cap, or structural schema violation), so the
    /// entire part's operative view is withheld.
    Unknown,
}

impl RelTargetMode {
    /// Whether this target mode is operatively `External` (`Some(true)`), operatively internal
    /// (`Some(false)`), or unknown/withheld (`None`).
    pub(crate) fn operative_is_external(&self) -> Option<bool> {
        match self {
            Self::DefaultInternal => Some(false),
            Self::Explicit(val) => val.operative().map(|m| m.eq_ignore_ascii_case("External")),
            Self::Unknown => None,
        }
    }
}

/// One relationship.
///
/// Explicitly separates two views:
/// - **Operative view** (`id_value`, `kind_value`, `target_value`, `target_mode`,
///   `external_operative`, `target_abs_operative`): populated **if and only if** the enclosing
///   [`RelsPart`] satisfied `opc_part_operative_clean` in full (`RelsPart::operative_complete()`).
///   When the enclosing part is unclean, every `Rel` in it has `id_value == None`,
///   `kind_value == None`, `target_value == None`, and `target_mode == RelTargetMode::Unknown`.
/// - **Legacy view** (`id`, `kind`, `role`, `external_legacy`, `target_abs_legacy`): prefix-survival
///   view populated from entity-expanded relationships and empty-string placeholders for omitted
///   attributes, preserved for unmigrated consumers pending Word measurement.
pub(crate) struct Rel {
    /// Legacy lexical `Id` string (includes entity-expanded declarations).
    pub id: crate::scan::RelId,
    /// Legacy `Type` string (includes entity-expanded declarations and `""` when omitted).
    pub kind: String,
    /// Legacy derived role parsed from `kind` (inherits entity-expanded and placeholder `kind`).
    pub role: RelationKind,
    /// Resolved package path for internal targets (legacy view); `None` for external ones.
    target_abs: Option<String>,
    external: bool,
    /// Parse-level taint-carrying attribute values populated iff the enclosing `.rels` part
    /// satisfied `opc_part_operative_clean`; otherwise cleared to `None` / `RelTargetMode::Unknown`.
    id_value: Option<AttrValue>,
    kind_value: Option<AttrValue>,
    target_value: Option<AttrValue>,
    target_mode: RelTargetMode,
}

impl Rel {
    /// Withhold all operative fields on this relationship (used when the enclosing `.rels` part
    /// fails `opc_part_operative_clean`).
    fn clear_operative(&mut self) {
        self.id_value = None;
        self.kind_value = None;
        self.target_value = None;
        self.target_mode = RelTargetMode::Unknown;
    }

    /// The operative `Id` attribute value with parse-level taint (`None` when the enclosing
    /// `.rels` part failed `opc_part_operative_clean`).
    pub(crate) fn id_value(&self) -> Option<&AttrValue> {
        self.id_value.as_ref()
    }

    /// The operative `Type` attribute value with parse-level taint (`None` when the enclosing
    /// `.rels` part failed `opc_part_operative_clean`).
    pub(crate) fn kind_value(&self) -> Option<&AttrValue> {
        self.kind_value.as_ref()
    }

    /// The operative `Target` attribute value with parse-level taint (`None` when the enclosing
    /// `.rels` part failed `opc_part_operative_clean`).
    pub(crate) fn target_value(&self) -> Option<&AttrValue> {
        self.target_value.as_ref()
    }

    /// The operative `TargetMode` state (`RelTargetMode::Unknown` when the enclosing `.rels` part
    /// failed `opc_part_operative_clean`).
    pub(crate) fn target_mode(&self) -> &RelTargetMode {
        &self.target_mode
    }

    /// Whether this relationship is operatively external (`Some(true)`), operatively internal
    /// (`Some(false)`), or withheld (`None`) when the enclosing `.rels` part failed
    /// `opc_part_operative_clean`.
    pub(crate) fn external_operative(&self) -> Option<bool> {
        let id_ok = self.id_value().is_some_and(AttrValue::is_operative);
        let kind_ok = self.kind_value().is_some_and(AttrValue::is_operative);
        let target_ok = self.target_value().is_some_and(AttrValue::is_operative);
        if !id_ok || !kind_ok || !target_ok {
            return None;
        }
        self.target_mode().operative_is_external()
    }

    /// Legacy external flag for unmigrated consumers. Preserves pre-PR-3 behaviour on
    /// entity-expanded relationships and omitted `TargetMode` under an unmodelled DOCTYPE
    /// (follow-up measurement owed). New checks must use [`external_operative`](Self::external_operative).
    pub(crate) fn external_legacy(&self) -> bool {
        self.external_operative().unwrap_or(self.external)
    }

    /// Resolved internal target path when the enclosing `.rels` part satisfied
    /// `opc_part_operative_clean` and the relationship is internal; `None` when external or when
    /// the part's operative view is withheld. New checks must use this accessor.
    pub(crate) fn target_abs_operative(&self) -> Option<&str> {
        match self.external_operative() {
            Some(false) => self.target_abs.as_deref(),
            Some(true) | None => None,
        }
    }

    /// Legacy resolved internal target path for unmigrated consumers. Preserves pre-PR-3 behaviour
    /// on entity-expanded relationships and omitted `TargetMode` under an unmodelled DOCTYPE
    /// (follow-up measurement owed). New checks must use [`target_abs_operative`](Self::target_abs_operative).
    pub(crate) fn target_abs_legacy(&self) -> Option<&str> {
        self.target_abs_operative().or(self.target_abs.as_deref())
    }
}

/// Bind lexical relationship IDs consistently: the first declaration in XML order wins.
/// Duplicate declarations still produce REL-DUP-ID, and every declaration retains its
/// independent target/type checks. Reordering duplicate declarations changes binding evidence.
///
/// Note: this index is a **legacy view** over `Rel::id` (including entity-expanded declarations)
/// and `RelsPart::incomplete`. Callers requiring operative-only provenance must check each
/// resolved [`Rel`]'s operative accessors and must not infer target absence from an
/// operative-filtered subset.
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
    let rels = rp.operative_rels().unwrap_or(rp.rels.as_slice());
    for rel in rels {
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
///
/// Explicitly separates the clean-part **operative view** ([`operative_complete`](Self::operative_complete),
/// [`operative_rels`](Self::operative_rels)) from the **legacy view** (`rels`, `incomplete`,
/// `inventory_complete`) preserved for unmigrated consumers.
pub(crate) struct RelsPart {
    pub name: String,
    /// Legacy relationship list (may contain entity-expanded declarations and placeholder fields).
    pub rels: Vec<Rel>,
    /// Later relationships were not examined, so missing IDs/kinds are unknown (legacy traversal bit).
    pub incomplete: bool,
    /// Legacy inventory-completeness bit for negative package-wide target lookups over the legacy
    /// relationship view. Can be `true` on a part whose internal entities were expanded by
    /// `scan::expand_content_entities`; callers must NOT combine `inventory_complete` with an
    /// operative-filtered subset (such as `Rel::target_abs_operative()`) to infer target absence.
    pub inventory_complete: bool,
    /// Whether this `.rels` part's original, unexpanded XML bytes satisfied the closed
    /// `opc_part_operative_clean` predicate in full. When `false`, [`operative_rels`](Self::operative_rels)
    /// returns `None` and every [`Rel`] in `rels` has all operative fields withheld.
    operative_complete: bool,
}

impl RelsPart {
    /// Whether this `.rels` part satisfied `opc_part_operative_clean` in full.
    pub(crate) fn operative_complete(&self) -> bool {
        self.operative_complete
    }

    /// Operative relationship declarations when [`operative_complete`](Self::operative_complete)
    /// is `true`, or `None` when the entire part's operative view was withheld.
    pub(crate) fn operative_rels(&self) -> Option<&[Rel]> {
        observation_contract! {
            rules: "-";
            collections: "field.rels*1";
            scope: "one relationships part gated by opc_part_operative_clean";
            loss: "source unavailable or malformed; DOCTYPE/entity/WFC/schema violation; XML event/depth/entry budget";
            fallback: "return None so operative consumers withhold the entire part";
            package_loss: "independent";
        }

        self.operative_complete().then_some(self.rels.as_slice())
    }
}

/// Everything loaded from a package once.
pub(crate) struct Package {
    pub entries: Vec<Entry>,
    /// Decoded, leading-slash-trimmed names with unexamined competing records.
    pub collapsed_names: HashSet<String>,
    pub content_types: ContentTypes,
    pub content_types_present: bool,
    pub rels: Vec<RelsPart>,
    pub main: Resolution<String>,
    /// The uniquely selected glossary, from the main document's relationships or content type.
    pub glossary: Resolution<String>,
    /// Competing document roots leave owner-dependent checks without an established scope.
    pub roots_ambiguous: bool,
    /// Lowercased names of parts reachable from the package root.
    pub reachable: HashSet<String>,
    /// Lowercased names of parts classified as XML by the single classification shared by loading,
    /// decoding and the XML pass (J4).
    pub xml_parts: HashSet<String>,
    /// The archive declared more entries than the entry budget: the
    /// examined entry list is a prefix, so a part absent from
    /// `entries` is not proven absent from the archive.
    pub entries_truncated: bool,
    /// An unreadable archive entry had no recoverable identity and could be any source.
    pub identity_incomplete: bool,
    /// The raw central directory held more records than the entry budget (or was unavailable),
    /// so duplicate entry checking stopped early and later archive records were not checked.
    pub directory_truncated: bool,
}

/// Load a zip into the package model. Returns `None` only when the input is not a readable zip
/// (after a `PKG-NOT-ZIP` finding): every other problem becomes a finding or a coverage note.
pub(crate) fn load(bytes: &[u8], acc: &mut Acc) -> Option<Package> {
    observation_contract! {
        rules: "PKG-NO-CONTENT-TYPES,PKG-NO-MAIN,PKG-NOT-ZIP";
        collections: "field.bytes*1,field.entries*4,field.incomplete*2,field.rels*1,type.Vec*2";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "PKG-NO-CONTENT-TYPES,PKG-NO-MAIN";
    }

    acc.ran("PKG-NOT-ZIP");
    let Ok(mut zip) = zip::ZipArchive::new(Cursor::new(bytes)) else {
        acc.add("PKG-NOT-ZIP", None, "the input is not a readable zip archive".to_string());
        return None;
    };
    let limits = acc.limits;
    let entries_truncated = zip.len() > limits.entries;
    if entries_truncated {
        acc.note(format!("the archive declares {} entries; only the first {} were examined", zip.len(), limits.entries));
        acc.set_incomplete();
    }
    let limit = zip.len().min(limits.entries);
    let mut entries = Vec::new();
    let mut total: u64 = 0;
    // Set when an entry that failed to open could not be named at all. Its identity is unknown, so
    // nothing can be concluded about what is absent from the package while it is set.
    let mut unknown_unreadable = false;
    for i in 0..limit {
        // The identity is read before opening: `by_index` holds a mutable borrow of the archive for
        // the whole match, so the name must be cloned first. Both come from the same table, keyed by
        // the same index, so the recovered name can never disagree with the entry that failed.
        let name = zip.name_for_index(i).map(|n| n.trim_start_matches('/').to_string());
        let mut f = match zip.by_index(i) {
            Ok(f) => f,
            Err(_) => {
                let described = match &name {
                    Some(n) => format!("entry {i} ({n})"),
                    None => format!("entry {i}"),
                };
                acc.note(format!("{described} could not be read from the archive and was not checked"));
                acc.set_incomplete();
                match name {
                    // A directory entry: never register it as a part (the readable path skips
                    // directories too, and the unreadable path must not invent one).
                    Some(n) if n.ends_with('/') => entries.push(blank_entry(n, true)),
                    // Register the part as present-but-unchecked. Its content is marked unavailable,
                    // which is what makes every cross-part check that would conclude absence from it
                    // skip; the marker, not the mere registration, is the mechanism.
                    Some(n) => entries.push(blank_entry(n, false)),
                    // `name_for_index` and `by_index` index the same table and the loop is bounded
                    // by `zip.len()`, so this should be unreachable. If it happens, an entry of
                    // unknown identity exists: it could be any part, so no absence conclusion is
                    // established (see `Acc::set_unknown_unreadable` and `ABSENCE_RULES`).
                    None => unknown_unreadable = true,
                }
                continue;
            }
        };
        let name = f.name().trim_start_matches('/').to_string();
        if f.is_dir() {
            entries.push(blank_entry(name, true));
            continue;
        }
        let size = f.size();
        if size > limits.part_bytes {
            acc.note(format!("part {name} is larger than the {}-byte per-part limit and was not checked", limits.part_bytes));
            acc.set_incomplete();
            entries.push(blank_entry(name, false));
            continue;
        }
        if total.saturating_add(size) > limits.total_bytes {
            acc.note(format!("part {name} would take the package past the {}-byte total limit and was not checked", limits.total_bytes));
            acc.set_incomplete();
            entries.push(blank_entry(name, false));
            continue;
        }
        let remaining_total = limits.total_bytes.saturating_sub(total);
        let read_cap = limits.part_bytes.min(remaining_total);
        let mut buf = Vec::with_capacity(size.min(read_cap).min(1 << 20) as usize);
        match (&mut f).take(read_cap.saturating_add(1)).read_to_end(&mut buf) {
            Ok(_) if buf.len() as u64 > limits.part_bytes => {
                total = total.saturating_add(buf.len() as u64);
                acc.note(format!("part {name} decompresses past the {}-byte per-part limit and was not checked", limits.part_bytes));
                acc.set_incomplete();
                entries.push(blank_entry(name, false));
            }
            Ok(_) if total.saturating_add(buf.len() as u64) > limits.total_bytes => {
                total = total.saturating_add(buf.len() as u64);
                acc.note(format!("part {name} would take the package past the {}-byte total limit and was not checked", limits.total_bytes));
                acc.set_incomplete();
                entries.push(blank_entry(name, false));
            }
            Ok(_) => {
                total = total.saturating_add(buf.len() as u64);
                entries.push(text_entry(name, buf));
            }
            Err(_) => {
                // Count partially decompressed bytes from corrupt streams against the package
                // decompression budget so repeated failing entries cannot exceed total_bytes.
                total = total.saturating_add(buf.len() as u64);
                // Any part whose content could not be read leaves the run INCOMPLETE: a check that
                // depended on it could not run. (This subsumes the old main-part special case.)
                acc.note(format!("part {name} could not be decompressed and was not checked"));
                acc.set_incomplete();
                entries.push(blank_entry(name, false));
            }
        }
    }

    let (cd, directory_disagreement) = reader_checked_directory(bytes, &zip, acc.limits.entries, acc);
    unknown_unreadable |= directory_disagreement;
    if directory_disagreement {
        // The reader may have retained an arbitrary decoded-name twin. Even a
        // source-local finding would attribute that record's contents to an
        // unproven part identity, so do not inspect the selected bodies.
        acc.note("the selected entry bodies were not checked because their directory identities could not be established".to_string());
        acc.set_unknown_unreadable();
        acc.set_incomplete();
        return None;
    }
    let directory_truncated = cd.as_ref().is_none_or(|dir| dir.truncated);
    let (collapsed_names, unexplained) = check_duplicate_entries(cd.as_ref(), zip.len(), acc);
    unknown_unreadable |= unexplained;
    if unknown_unreadable {
        acc.set_unknown_unreadable();
    }
    check_case_collisions(cd.as_ref(), &entries, acc);

    let ct_at = entries.iter().position(|e| !e.is_dir && e.name.eq_ignore_ascii_case("[Content_Types].xml"));
    acc.ran("PKG-NO-CONTENT-TYPES");
    let content_types_present = ct_at.is_some();
    // The archive suffix may hold the manifest; a prefix cannot establish its absence.
    if !content_types_present && !entries_truncated {
        acc.add("PKG-NO-CONTENT-TYPES", None, "the package has no [Content_Types].xml part, so part content types cannot be resolved".to_string());
    }
    let mut content_types = ContentTypes { incomplete: !content_types_present && entries_truncated, ..ContentTypes::default() };
    if let Some(e) = ct_at.and_then(|i| entries.get(i)) {
        load_content_types_entry(e, &mut content_types, acc);
    }
    if content_types.incomplete {
        // Parser errors suppress manifest-dependent checks just as budget stops do.
        acc.note("[Content_Types].xml declarations were not fully examined; dependent absence checks were skipped".to_string());
        acc.set_incomplete();
    }

    let rels = load_rels(&entries, acc);

    // Classify XML parts once (J4) and decode every classified part, whichever its file name, so a
    // supporting or story part with an unconventional name still has its checks run (H5). The
    // classification is content type (+xml / text/xml / the rels type) OR a recognised relationship
    // role.
    let xml_parts = classified_xml_parts(&entries, &content_types, &rels);
    for e in entries.iter_mut().filter(|e| !e.is_dir) {
        if e.decoded.is_some() || e.decode_error.is_some() || e.bytes.is_none() {
            continue;
        }
        if xml_parts.contains(&e.name.to_ascii_lowercase()) {
            decode_entry(e);
        }
    }

    acc.ran("PKG-NO-MAIN");
    let package_rels = rels.iter().find(|r| r.name.eq_ignore_ascii_case("_rels/.rels"));
    let package_rels_collapsed = collapsed_names.iter().any(|name| name.eq_ignore_ascii_case("_rels/.rels"));
    let main_ambiguous = package_rels_collapsed || competing_targets(package_rels, is_office_document_relationship);
    let main_loss = match (package_rels_collapsed, main_ambiguous) {
        (true, _) => Some("the package main is unproven because _rels/.rels is duplicated; the other record was not examined"),
        (false, true) => Some(
            "ambiguous officeDocument selection for the package: distinct official targets compete; owner-dependent document checks were skipped",
        ),
        (false, false) => None,
    };
    if let Some(note) = main_loss {
        acc.note(note.to_string());
        acc.set_incomplete();
    }
    let main = package_rels
        .and_then(|rp| rp.rels.iter().find(|r| !r.external_legacy() && is_office_document_relationship(&r.kind)))
        .and_then(Rel::target_abs_legacy)
        .and_then(|t| canonical(&entries, t));
    let package_rels_unavailable = entries.iter().any(|e| !e.is_dir && e.name.eq_ignore_ascii_case("_rels/.rels") && e.content_unavailable);
    let discovery_complete = !entries_truncated && !unknown_unreadable && !package_rels_unavailable && !package_rels.is_some_and(|rp| rp.incomplete);
    let main = main_selection(main, package_rels_collapsed, main_ambiguous, discovery_complete);
    if matches!(main, Resolution::Absent) {
        acc.add("PKG-NO-MAIN", None, no_main_message(package_rels));
    }
    let main_name = match &main {
        Resolution::One(name) => Some(name.as_str()),
        Resolution::Absent | Resolution::Ambiguous(_) | Resolution::Unknown(_) => None,
    };
    let glossary = if main_ambiguous {
        Resolution::Unknown("package main is ambiguous")
    } else {
        glossary_part(&entries, &content_types, &rels, main_name, !entries_truncated && !unknown_unreadable)
    };
    let glossary_ambiguous = matches!(glossary, Resolution::Ambiguous(_));
    if let Resolution::Ambiguous(reason) = &glossary {
        acc.note(format!("ambiguous glossaryDocument selection: {reason}; owner-dependent document checks were skipped"));
        acc.set_incomplete();
    } else if let Resolution::Unknown(reason) = &glossary {
        acc.note(format!(
            "unknown glossaryDocument selection: {reason}; no owner was established by selection; independently typed roots remain checkable"
        ));
        acc.set_incomplete();
    }
    let roots_ambiguous = main_ambiguous || glossary_ambiguous;
    let reachable = reachability(&rels, main_name);
    Some(Package {
        entries,
        collapsed_names,
        content_types,
        content_types_present,
        rels,
        main,
        glossary,
        roots_ambiguous,
        reachable,
        xml_parts,
        entries_truncated,
        identity_incomplete: unknown_unreadable,
        directory_truncated,
    })
}

fn main_selection(main: Option<String>, package_rels_collapsed: bool, main_ambiguous: bool, discovery_complete: bool) -> Resolution<String> {
    if package_rels_collapsed {
        Resolution::Unknown("_rels/.rels is duplicated")
    } else if main_ambiguous {
        Resolution::Ambiguous("distinct official targets compete")
    } else if !discovery_complete {
        // A retained target proves presence, not uniqueness: an unseen declaration
        // may select a competing document owner.
        Resolution::Unknown("officeDocument selection was not fully examined")
    } else {
        Resolution::discovered(main, discovery_complete)
    }
}

/// Whether official relationships for one singleton role name distinct internal target parts.
/// Normalized paths identify parts case-insensitively; repeated edges to one part are harmless.
/// Missing or unreadable targets still compete, independently of their own package/XML findings.
fn competing_targets(rp: Option<&RelsPart>, matches: impl Fn(&str) -> bool) -> bool {
    observation_contract! {
        rules: "-";
        collections: "field.rels*1";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    let Some(rp) = rp else { return false };
    let mut target: Option<&str> = None;
    for r in &rp.rels {
        if r.external_legacy() || !matches(&r.kind) {
            continue;
        }
        if let Some(t) = r.target_abs_legacy() {
            if target.is_some_and(|first| !first.eq_ignore_ascii_case(t)) {
                return true;
            }
            target = Some(t);
        }
    }
    false
}

/// Select the main document's official glossary target, else the unique glossary-content-typed
/// part. Multiple fallback candidates are unknown selection, never a ZIP-order tie-break.
fn glossary_part(entries: &[Entry], ct: &ContentTypes, rels: &[RelsPart], main: Option<&str>, entries_complete: bool) -> Resolution<String> {
    observation_contract! {
        rules: "-";
        collections: "field.incomplete*3,field.rels*1";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    if let Some(main) = main {
        let want = rels_part_name(main);
        let rp = rels.iter().find(|r| r.name.eq_ignore_ascii_case(&want));
        if competing_targets(rp, |kind| relationship_kind(kind) == Some("glossaryDocument")) {
            return Resolution::Ambiguous("distinct official targets compete");
        }
        if rp.is_some_and(|r| r.incomplete) {
            return Resolution::Unknown("glossaryDocument relationships were not fully examined");
        }
        if let Some(rp) = rp
            && let Some(r) = rp.rels.iter().find(|r| !r.external_legacy() && r.role.kind() == Some("glossaryDocument"))
            && let Some(t) = r.target_abs_legacy()
            && let Some(name) = canonical(entries, t)
        {
            return Resolution::One(name);
        }
    }
    let mut candidates = entries.iter().filter(|e| !e.is_dir && ct.of(&e.name) == Some(GLOSSARY_CONTENT_TYPE));
    let Some(first) = candidates.next() else {
        let complete = entries_complete
            && !ct.incomplete
            && !entries.iter().any(|e| e.name.eq_ignore_ascii_case("[Content_Types].xml") && e.content_unavailable)
            && main.is_none_or(|owner| {
                let want = rels_part_name(owner);
                !rels.iter().any(|r| r.name.eq_ignore_ascii_case(&want) && r.incomplete)
                    && !entries.iter().any(|e| e.name.eq_ignore_ascii_case(&want) && e.content_unavailable)
            });
        return Resolution::discovered(None, complete);
    };
    if candidates.next().is_some() {
        return Resolution::Ambiguous("multiple glossary-content-typed fallback candidates compete");
    }
    Resolution::One(first.name.clone())
}

/// A directory entry, or one whose bytes were skipped. A skipped file entry's content is
/// unavailable (a directory has no content to be unavailable).
fn blank_entry(name: String, is_dir: bool) -> Entry {
    Entry { name, bytes: None, is_dir, decoded: None, decode_error: None, content_unavailable: !is_dir }
}

/// A file entry whose bytes are held: text parts are decoded once, strictly. A decode failure means
/// the content is present but unreadable, so its text is unavailable to any consumer.
fn text_entry(name: String, bytes: Vec<u8>) -> Entry {
    observation_contract! {
        rules: "-";
        collections: "type.Vec*1";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    let (decoded, decode_error) = if is_text_part(&name) {
        match crate::scan::decode_strict(&bytes) {
            Ok(t) => (Some(t), None),
            Err(e) => (None, Some(e)),
        }
    } else {
        (None, None)
    };
    let content_unavailable = decode_error.is_some();
    Entry { name, bytes: Some(bytes), is_dir: false, decoded, decode_error, content_unavailable }
}

/// Decode a part identified as XML by its effective content type, whichever its file name (H5).
fn decode_entry(e: &mut Entry) {
    observation_contract! {
        rules: "-";
        collections: "field.bytes*1";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    let Some(bytes) = e.bytes.as_deref() else { return };
    let (decoded, decode_error) = match crate::scan::decode_strict(bytes) {
        Ok(t) => (Some(t), None),
        Err(err) => (None, Some(err)),
    };
    e.content_unavailable = decode_error.is_some();
    e.decoded = decoded;
    e.decode_error = decode_error;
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
fn is_xml_relationship_kind(kind: &str) -> bool {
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

/// The single classification of XML parts (J4), used by loading, decoding and `check_xml`: a part
/// whose effective content type is XML (`+xml` / `text/xml` / `application/xml`), a `.rels`
/// relationship part, or a part reached through a recognised XML relationship role. Returns the
/// lowercased names.
fn classified_xml_parts(entries: &[Entry], ct: &ContentTypes, rels: &[RelsPart]) -> HashSet<String> {
    observation_contract! {
        rules: "-";
        collections: "field.rels*1,type.HashSet*5";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    let mut role_targets: HashSet<String> = HashSet::new();
    for rp in rels {
        for r in &rp.rels {
            if is_xml_relationship_kind(&r.kind)
                && let Some(t) = r.target_abs_legacy()
            {
                role_targets.insert(t.trim_start_matches('/').to_ascii_lowercase());
            }
        }
    }
    // The manifest is always XML-classified, independently of its own declarations (K1): an
    // Override-only manifest has no effective content type and no relationship role, so without
    // this it would never reach the XML scanner and an illegal reference or malformed syntax
    // inside it would go unreported.
    let mut set: HashSet<String> = HashSet::from(["[content_types].xml".to_string()]);
    for e in entries.iter().filter(|e| !e.is_dir) {
        let l = e.name.to_ascii_lowercase();
        if ct.of(&e.name).is_some_and(is_xml_content_type) || l.ends_with(".rels") || role_targets.contains(&l) {
            set.insert(l);
        }
    }
    set
}

/// Whether `name` is an XML part, by the classification stored on the package (J4).
pub(crate) fn is_xml_part(pkg: &Package, name: &str) -> bool {
    observation_contract! {
        rules: "-";
        collections: "field.xml_parts*1";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    pkg.xml_parts.contains(&name.to_ascii_lowercase())
}

/// Format an explanatory error message when the package lacks a valid main document part.
fn no_main_message(package_rels: Option<&RelsPart>) -> String {
    observation_contract! {
        rules: "-";
        collections: "field.rels*1";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    let Some(rp) = package_rels else {
        return "the package has no _rels/.rels part, so it has no main document part".to_string();
    };
    match rp.rels.iter().find(|r| !r.external_legacy() && is_office_document_relationship(&r.kind)) {
        None => "the package's _rels/.rels has no officeDocument relationship".to_string(),
        Some(r) => format!("the officeDocument relationship targets {}, which is not in the package", r.target_abs_legacy().unwrap_or("")),
    }
}

/// Strip leading ASCII slash bytes (`/`) from a raw entry name.
fn trim_leading_slash(mut b: &[u8]) -> &[u8] {
    while let Some(rest) = b.strip_prefix(b"/") {
        b = rest;
    }
    b
}

/// Inspect the raw zip central directory for duplicate entry names and report `PKG-DUP-ENTRY` findings.
fn check_duplicate_entries(dir: Option<&CentralDirectory>, unique_count: usize, acc: &mut Acc) -> (HashSet<String>, bool) {
    observation_contract! {
        rules: "PKG-DUP-ENTRY";
        collections: "field.decoded_names*1,field.entries*1,type.HashMap*2,type.HashSet*3,type.Vec*1";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    // The zip reader collapses duplicate names into one entry, so the central directory itself is
    // read to see every stored name (a package may legally list the same name twice). The parse is
    // bounded by the entry budget, exactly as the entry loop is.
    let Some(dir) = dir else {
        // The selection helper has already distinguished unparsed from disputed bytes in
        // its note. Neither path ran duplicate checking, so neither may claim a clean PASS.
        acc.set_incomplete();
        return (HashSet::new(), false);
    };
    acc.ran("PKG-DUP-ENTRY");
    let mut counts: HashMap<&str, usize> = HashMap::new();
    for n in &dir.decoded_names {
        *counts.entry(n.trim_start_matches('/')).or_default() += 1;
    }
    let excess = counts.values().map(|c| c.saturating_sub(1) as u64).sum();
    let mut dups: Vec<&str> = counts.into_iter().filter(|(_, c)| *c > 1).map(|(n, _)| n).collect();
    dups.sort_unstable();
    let mut collapsed_names = HashSet::new();
    for n in dups {
        acc.add("PKG-DUP-ENTRY", None, format!("the entry {n} appears more than once in the archive"));
        acc.note(format!("duplicate records for {n}: the other record's content was not examined; dependent absence checks were skipped"));
        collapsed_names.insert(n.to_string());
    }
    let unexplained = directory_residual(dir.total, unique_count, excess, dir.truncated).is_some_and(|n| n != 0);
    if unexplained {
        acc.note(
            "the zip directory record count disagrees with the reader after decoded duplicates; unaccounted records were not examined".to_string(),
        );
        acc.set_incomplete();
    }
    // The raw directory holds more records than the budget allowed the parse to examine. The
    // unexamined records' names (and so any duplicate among them) are unknown, so duplicate
    // checking did not cover the whole directory: mark it incomplete rather than let a truncated
    // scan return a clean PASS. This is where the loader's deduplicated `zip.len()` check cannot
    // see the truncation: a directory whose duplicates deduplicate to the entry budget passes that
    // check while raw records remain.
    if dir.truncated {
        acc.note(format!(
            "the zip central directory holds {} records, more than the {} examined; duplicate entry checking stopped early and later names were not checked",
            dir.total, acc.limits.entries
        ));
        acc.set_incomplete();
    }
    (collapsed_names, unexplained)
}

/// A complete directory must account for every reader entry and decoded duplicate.
/// A capped prefix cannot establish a count disagreement about its unexamined suffix.
fn directory_residual(total: u64, unique_count: usize, excess: u64, truncated: bool) -> Option<i128> {
    if truncated { None } else { Some(i128::from(total) - unique_count as i128 - i128::from(excess)) }
}

/// IEEE CRC32 for the Info-ZIP Unicode Path field (APPNOTE 4.6.9).
/// Names and extra fields are bounded by their 16-bit central-directory lengths.
fn name_crc32(bytes: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &byte in bytes {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xEDB8_8320u32 & 0u32.wrapping_sub(crc & 1));
        }
    }
    !crc
}

/// Decode a central name as zip 3.0.0 does, before the package's leading-slash trim.
/// Unicode Path fields replace the current raw name in order, even with the UTF-8 flag.
/// Bad CRCs and non-UTF-8 replacements are rejected, never treated as fallback names.
fn decode_zip_name<'a>(mut raw: &'a [u8], utf8: bool, extra: &'a [u8]) -> Option<String> {
    let mut unicode = false;
    let mut offset = 0usize;
    while offset < extra.len() {
        let tag = u16_at(extra, offset)?;
        let len = usize::from(u16_at(extra, offset + 2)?);
        offset = offset.checked_add(4)?;
        let end = offset.checked_add(len)?;
        let field = extra.get(offset..end)?;
        if tag == 0x7075 {
            // The version byte is deliberately unvalidated, matching the archive reader.
            let content = field.get(5..)?;
            if u32_at(field, 1)? != name_crc32(raw) {
                return None;
            }
            std::str::from_utf8(content).ok()?;
            raw = content;
            unicode = true;
        }
        offset = end;
    }
    if utf8 || unicode {
        Some(String::from_utf8_lossy(raw).into_owned())
    } else {
        Some(raw.iter().map(|&b| if b < 128 { char::from(b) } else { CP437_HIGH.get(usize::from(b - 128)).copied().unwrap_or('�') }).collect())
    }
}

/// Reject records the reader cannot include in its central table, returning the resolved
/// `(local_header_offset, compressed_size)` pair on acceptance. `by_index_raw` would parse local
/// headers, initialize data-start caches and seek the archive; do not make directory identity
/// depend on opening a part a second time. The walk already bounds these fields to their 16-bit
/// lengths. Reader-rejected metadata leaves identity unknown rather than allowing a retry to
/// invent duplicates.
fn reader_accepts_central_record(header: &[u8], extra: &[u8], comment: &[u8], directory_start: u64) -> Option<(u64, u64)> {
    let mut local = u64::from(u32_at(header, 42)?);
    let mut compressed = u64::from(u32_at(header, 20)?);
    let mut uncompressed = u64::from(u32_at(header, 24)?);
    let mut method = u16_at(header, 10)?;
    let mut aes = false;
    let mut decoded_comment = None;
    let mut offset = 0usize;
    'extras: while offset < extra.len() {
        let tag = u16_at(extra, offset)?;
        let len = u16_at(extra, offset + 2)?;
        offset = offset.checked_add(4)?;
        let end = offset.checked_add(usize::from(len))?;
        let field = extra.get(offset..end)?;
        match tag {
            0x0001 => {
                // ZIP64 consumes each sentinel field, or all three for len >= 24.
                let mut at = 0usize;
                for value in [&mut uncompressed, &mut compressed, &mut local] {
                    if len >= 24 || *value == u64::from(u32::MAX) {
                        // The reader ignores extra-parser I/O errors, retaining
                        // any ZIP64 values read before the short read.
                        let Some(next) = u64_at(extra, offset.checked_add(at)?) else { break 'extras };
                        *value = next;
                        at = at.checked_add(8)?;
                    }
                }
                field.get(at..)?;
            }
            0x000a => match zip::extra_fields::Ntfs::try_from_reader(&mut Cursor::new(extra.get(offset..)?), len) {
                Ok(_) => {}
                Err(zip::result::ZipError::Io(_)) => break,
                Err(_) => return None,
            },
            0x9901 => {
                if len != 7 || u16_at(field, 2)? != 0x4541 || !matches!(u16_at(field, 0)?, 1 | 2) || !matches!(*field.get(4)?, 1..=3) {
                    return None;
                }
                aes = true;
                method = u16_at(field, 5)?;
            }
            0x5455 => match zip::extra_fields::ExtendedTimestamp::try_from_reader(&mut Cursor::new(extra.get(offset..)?), len) {
                Ok(_) => {}
                Err(zip::result::ZipError::Io(_)) => break,
                Err(_) => return None,
            },
            0x6375 => {
                // Unicode Comment checks the current decoded comment, unlike Path,
                // which checks raw name bytes in decode_zip_name.
                // Its version and CRC are read before the length is validated;
                // a short read ends extra parsing without rejecting the record.
                if extra.get(offset..offset.checked_add(5)?).is_none() {
                    break;
                }
                let current = match decoded_comment.take() {
                    Some(current) => current,
                    None => decode_zip_name(comment, u16_at(header, 8)? & 0x800 != 0, &[])?,
                };
                if u32_at(field, 1)? != name_crc32(current.as_bytes()) {
                    return None;
                }
                decoded_comment = Some(std::str::from_utf8(field.get(5..)?).ok()?.to_string());
            }
            _ => {}
        }
        offset = end;
    }
    // The reader checks the final method after applying AES extra fields and the
    // final ZIP64 local offset before accepting this record into its table.
    if (method == 99 && !aes) || local >= directory_start { None } else { Some((local, compressed)) }
}

/// CP437's upper half; ASCII/control bytes in the lower half keep their byte values.
const CP437_HIGH: [char; 128] = [
    'Ç', 'ü', 'é', 'â', 'ä', 'à', 'å', 'ç', 'ê', 'ë', 'è', 'ï', 'î', 'ì', 'Ä', 'Å', 'É', 'æ', 'Æ', 'ô', 'ö', 'ò', 'û', 'ù', 'ÿ', 'Ö', 'Ü', '¢', '£',
    '¥', '₧', 'ƒ', 'á', 'í', 'ó', 'ú', 'ñ', 'Ñ', 'ª', 'º', '¿', '⌐', '¬', '½', '¼', '¡', '«', '»', '░', '▒', '▓', '│', '┤', '╡', '╢', '╖', '╕', '╣',
    '║', '╗', '╝', '╜', '╛', '┐', '└', '┴', '┬', '├', '─', '┼', '╞', '╟', '╚', '╔', '╩', '╦', '╠', '═', '╬', '╧', '╨', '╤', '╥', '╙', '╘', '╒', '╓',
    '╫', '╪', '┘', '┌', '█', '▄', '▌', '▐', '▀', 'α', 'ß', 'Γ', 'π', 'Σ', 'σ', 'µ', 'τ', 'Φ', 'Θ', 'Ω', 'δ', '∞', 'φ', 'ε', '∩', '≡', '±', '≥', '≤',
    '⌠', '⌡', '÷', '≈', '°', '∙', '·', '√', 'ⁿ', '²', '■', ' ',
];

/// Read an unsigned 16-bit little-endian integer at byte offset `i`.
fn u16_at(b: &[u8], i: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(i..i + 2)?.try_into().ok()?))
}

/// Read an unsigned 32-bit little-endian integer at byte offset `i`.
fn u32_at(b: &[u8], i: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(i..i + 4)?.try_into().ok()?))
}

/// Read an unsigned 64-bit little-endian integer at byte offset `i`.
fn u64_at(b: &[u8], i: usize) -> Option<u64> {
    Some(u64::from_le_bytes(b.get(i..i + 8)?.try_into().ok()?))
}

/// The parsed zip central directory: the raw records examined within the entry budget, and
/// whether the budget stopped the parse before the last raw record.
struct CentralDirectory<'a> {
    /// Absolute byte offset actually used by the bounded parser (archive offset zero).
    start: u64,
    /// The selected footer's disk and count fields are consistent.
    consistent: bool,
    /// The raw entry names examined, in stored order, including duplicate names.
    names: Vec<&'a [u8]>,
    /// Reader-equivalent decoded names, in the same bounded directory order.
    decoded_names: Vec<String>,
    /// The total raw record count the directory declares.
    total: u64,
    /// True when fewer than `total` records were examined because the entry budget stopped the
    /// parse; duplicates among the unexamined records are then unknown.
    truncated: bool,
}

/// Reject disputed directory identities before deriving duplicates or absence from them.
fn reader_checked_directory<'a>(
    bytes: &'a [u8],
    zip: &zip::ZipArchive<Cursor<&[u8]>>,
    limit: usize,
    acc: &mut Acc,
) -> (Option<CentralDirectory<'a>>, bool) {
    let selection = find_eocd(bytes);
    let cd = selection.as_ref().and_then(|selected| central_directory(bytes, limit, selected));
    let reader_matches = cd.as_ref().is_some_and(|dir| dir.consistent && directory_matches_reader(dir, zip));
    let disputed = selection.as_ref().is_some_and(|selected| {
        selected.disputed
            && !(selected.exact_end
                && reader_matches
                && cd.as_ref().is_some_and(|dir| !dir.truncated && competing_footers_unreachable(bytes, selected, dir)))
    });
    let structural_disagreement = disputed
        || selection.as_ref().is_some_and(|selected| {
            cd.is_none()
                && selected
                    .directory
                    .as_ref()
                    .is_some_and(|directory| usize::try_from(directory.start).ok().and_then(|start| u32_at(bytes, start)) == Some(0x0201_4B50))
        });
    if structural_disagreement || cd.as_ref().is_some_and(|_| !reader_matches) {
        // A different directory or an inconsistent count can invent duplicates even when
        // decoded names and the residual agree. No finding may rely on those identities.
        acc.note("the zip central directory's selection or decoded names disagree with the reader; entry identities are unknown and dependent absence checks were skipped".to_string());
        (None, true)
    } else if cd.is_none() {
        // Retain the unsupported-layout path, including trailing data and prepended stubs.
        // Unknown multiplicity can conceal a competing source, so suppress absence too.
        acc.note("the zip central directory could not be parsed; duplicate entry names were not checked".to_string());
        (None, true)
    } else {
        (cd, false)
    }
}

/// Compare the reader's exact decoded-name keys, before the package's slash trim.
/// The reader retains one record per decoded name; collapse that same multiplicity here.
fn directory_matches_reader(dir: &CentralDirectory, zip: &zip::ZipArchive<Cursor<&[u8]>>) -> bool {
    observation_contract! {
        rules: "-";
        collections: "field.decoded_names*1,type.HashSet*1";
        scope: "bounded directory identities compared with the reader's decoded-name table";
        loss: "directory selection or decoded-name disagreement";
        fallback: "unknown entry identity; no duplicate finding from the disputed directory; global absence suppression";
        package_loss: "independent";
    }

    // Both starts are absolute: read.rs adds zip.offset() to the footer's relative
    // offset before exposing central_directory_start(). This parser uses footer offsets
    // as absolute and assumes archive offset zero; do not add the reader offset twice.
    // Check selection even for capped prefixes, whose names cannot prove suffix equality.
    if dir.start != zip.central_directory_start() || zip.offset() != 0 {
        return false;
    }
    // A capped prefix cannot establish equality with the unexamined suffix. Its existing
    // truncation handling retains prefix duplicate checks and reports incomplete coverage.
    if dir.truncated {
        return true;
    }
    let mut names: HashSet<&str> = dir.decoded_names.iter().map(String::as_str).collect();
    if names.len() != zip.len() {
        return false;
    }
    (0..zip.len()).all(|i| zip.name_for_index(i).is_some_and(|name| names.remove(name))) && names.is_empty()
}

/// The raw entry name bytes in the zip central directory, in stored order, including duplicates,
/// stopping after `limit` names (the entry budget), together with whether any raw record remained
/// unexamined. `None` when the directory cannot be parsed (not a zip, or a layout this reader does
/// not understand), in which case duplicate names are simply not checked.
///
/// Raw bytes remain available for the separate ASCII case-collision check. The duplicate key
/// decodes non-flagged names as CP437 (never lossy UTF-8), flagged names as lossy UTF-8,
/// and applies Unicode Path overrides exactly as the reader does. Records past the entry budget
/// remain unexamined and report INCOMPLETE rather than claiming coverage.
fn central_directory<'a>(bytes: &'a [u8], limit: usize, selected: &EocdSelection) -> Option<CentralDirectory<'a>> {
    observation_contract! {
        rules: "-";
        collections: "type.Vec*2";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; reader-rejected central record; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    let directory = selected.directory.as_ref()?;
    let count = directory.count;
    let cd_off = directory.start;
    if count > 1_000_000 {
        return None;
    }
    let limit = u64::try_from(limit).unwrap_or(u64::MAX);
    let truncated = count > limit;
    let examined = count.min(limit);
    let mut names = Vec::with_capacity(examined.min(1 << 16) as usize);
    let mut decoded_names = Vec::with_capacity(examined.min(1 << 16) as usize);
    let mut i = usize::try_from(cd_off).ok()?;
    for _ in 0..examined {
        if u32_at(bytes, i)? != 0x0201_4B50 {
            return None;
        }
        let name_len = usize::from(u16_at(bytes, i + 28)?);
        let extra_len = usize::from(u16_at(bytes, i + 30)?);
        let comment_len = usize::from(u16_at(bytes, i + 32)?);
        let name = bytes.get(i + 46..i + 46 + name_len)?;
        let extra = bytes.get(i + 46 + name_len..i + 46 + name_len + extra_len)?;
        let comment = bytes.get(i + 46 + name_len + extra_len..i + 46 + name_len + extra_len + comment_len)?;
        reader_accepts_central_record(bytes.get(i..i + 46)?, extra, comment, cd_off)?;
        // Validate the name metadata against the reader before trusting this directory record.
        decoded_names.push(decode_zip_name(name, u16_at(bytes, i + 8)? & 0x800 != 0, extra)?);
        names.push(name);
        i = i.checked_add(46 + name_len + extra_len + comment_len)?;
        bytes.get(..i)?;
    }
    // Only the declared count selects records: directory size and bytes before the
    // footer do not bound the reader's walk. A capped prefix keeps its duplicate policy.
    let consistent = directory.footer_consistent && (truncated || u64::try_from(names.len()).ok()? == count);
    Some(CentralDirectory { start: cd_off, consistent, names, decoded_names, total: count, truncated })
}

/// A footer's count-driven directory selection. Size is not a reader selection parameter.
struct DirectoryView {
    start: u64,
    count: u64,
    zip64: bool,
    footer_consistent: bool,
}
impl DirectoryView {
    fn tuple(&self) -> (u64, u64, bool) {
        (self.start, self.count, self.zip64)
    }
}

struct EocdCandidate {
    /// Start of the footer span (the adjacent ZIP64 EOCD record when present, else the ZIP64
    /// locator 20 bytes before the EOCD when attached, else the EOCD itself).
    span_start: usize,
    /// Exclusive end of the EOCD comment (`eocd + 22 + comment_len`).
    comment_end: usize,
    directory: Option<DirectoryView>,
}

struct EocdSelection {
    directory: Option<DirectoryView>,
    /// Whether the first (latest) selected candidate's comment ended at EOF.
    exact_end: bool,
    disputed: bool,
}

/// Outer-file offset of an adjacent ZIP64 EOCD record referenced by `locator`.
fn zip64_adjacent_record_start(bytes: &[u8], locator: usize) -> Option<usize> {
    if u32_at(bytes, locator)? != 0x0706_4B50 {
        return None;
    }
    let off = usize::try_from(u64_at(bytes, locator + 8)?).ok()?;
    let expected = u64::try_from(locator.checked_sub(off)?).ok()?;
    if u32_at(bytes, off)? != 0x0606_4B50 {
        return None;
    }
    let size = u64_at(bytes, off + 4)?;
    // The locator is only a hint to the reader. A non-adjacent record can steer this
    // parser to a decoy; reject it rather than following the reader's forward scan.
    (size >= 44 && size.checked_add(12)? == expected).then_some(off)
}

/// The locator-targeted ZIP64 record only; never follow the reader's forward scan.
fn zip64_directory(bytes: &[u8], locator: usize, off: usize) -> Option<DirectoryView> {
    let count = u64_at(bytes, off + 32)?;
    let cd_off = u64_at(bytes, off + 48)?;
    if u32_at(bytes, locator + 16)? > 1
        || u32_at(bytes, off + 20)? != u32_at(bytes, locator + 4)?
        || u32_at(bytes, off + 16)? != u32_at(bytes, off + 20)?
        || u64_at(bytes, off + 24)? > count
        || u16_at(bytes, off + 14)? > u16_at(bytes, off + 12)?
        || u64::try_from(off).ok()? < count.saturating_mul(46).saturating_add(cd_off)
    {
        return None;
    }
    Some(DirectoryView { start: cd_off, count, zip64: true, footer_consistent: true })
}

/// Inspect a single EOCD signature at `i`, advancing `last_header` backward as needed.
/// Returns `None` when `i` is not a finder-acceptable candidate.
fn eocd_candidate_at(bytes: &[u8], i: usize, last_header: &mut Option<usize>) -> Option<EocdCandidate> {
    const CDFH: [u8; 4] = [0x50, 0x4B, 0x01, 0x02];
    let comment_end = i.checked_add(22)?.checked_add(usize::from(u16_at(bytes, i + 20)?))?;
    if comment_end > bytes.len() {
        return None;
    }
    if last_header.is_some_and(|header| header.checked_add(4).is_none_or(|after| after > i)) {
        *last_header = bytes.get(..i)?.windows(4).rposition(|w| w == CDFH);
    }
    let total = u64::from(u16_at(bytes, i + 10)?);
    let offset = u64::from(u32_at(bytes, i + 16)?);
    let locator =
        (total == 0xFFFF || offset == 0xFFFF_FFFF).then(|| i.checked_sub(20)).flatten().filter(|&loc| u32_at(bytes, loc) == Some(0x0706_4B50));
    let (directory, span_start) = if let Some(loc) = locator {
        // An unsupported locator target is not permission to choose an earlier
        // footer: the reader may accept it by scanning. Keep identity unknown.
        match zip64_adjacent_record_start(bytes, loc) {
            Some(record_off) => (zip64_directory(bytes, loc, record_off), record_off),
            None => (None, loc),
        }
    } else {
        if total != 0
            && (offset >= u64::try_from(i).ok()? || !last_header.is_some_and(|header| u64::try_from(header).is_ok_and(|header| header >= offset)))
        {
            return None;
        }
        // read.rs uses files-on-this-disk for ZIP32, not the total field.
        let count = u64::from(u16_at(bytes, i + 8)?);
        let dir = DirectoryView {
            start: offset,
            count,
            zip64: false,
            // Disk mismatch is rejected only after spec.rs selects this footer.
            // Reject its identities rather than silently selecting an earlier one.
            footer_consistent: count == total && u16_at(bytes, i + 4)? == u16_at(bytes, i + 6)?,
        };
        (Some(dir), i)
    };
    Some(EocdCandidate { span_start, comment_end, directory })
}

/// Resolve the local header's compressed size, following the local ZIP64 extra field
/// when the 32-bit field holds the `0xFFFF_FFFF` sentinel.
fn local_compressed_size(local_header: &[u8], local_extra: &[u8]) -> Option<u64> {
    let raw = u32_at(local_header, 18)?;
    if raw != u32::MAX {
        return Some(u64::from(raw));
    }
    let mut offset = 0usize;
    while offset < local_extra.len() {
        let tag = u16_at(local_extra, offset)?;
        let len = usize::from(u16_at(local_extra, offset + 2)?);
        offset = offset.checked_add(4)?;
        let end = offset.checked_add(len)?;
        let field = local_extra.get(offset..end)?;
        if tag == 0x0001 {
            // APPNOTE §4.5.3: local ZIP64 extra field stores uncompressed (0..8) then compressed (8..16).
            return u64_at(field, 8);
        }
        offset = end;
    }
    None
}

/// Verified `[data_start, data_end)` payload range for one central-directory record.
/// Confirms local header signature, filename bytes, compression method, data-descriptor flag
/// consistency, and compressed-size agreement (allowing zeroed local sizes when the
/// data-descriptor flag is set), while permitting legitimate local vs central extra-field
/// differences. Bounded strictly before the central directory.
fn entry_payload_span(
    bytes: &[u8],
    local_offset: u64,
    compressed_size: u64,
    central_header: &[u8],
    central_name: &[u8],
    directory_start: u64,
) -> Option<(usize, usize)> {
    let local = usize::try_from(local_offset).ok()?;
    let local_header = bytes.get(local..local.checked_add(30)?)?;
    if u32_at(local_header, 0)? != 0x0403_4B50 {
        return None;
    }
    let name_len = usize::from(u16_at(local_header, 26)?);
    let extra_len = usize::from(u16_at(local_header, 28)?);
    let name_start = local.checked_add(30)?;
    let name_end = name_start.checked_add(name_len)?;
    if bytes.get(name_start..name_end)? != central_name {
        return None;
    }
    let data_start = name_end.checked_add(extra_len)?;
    let local_extra = bytes.get(name_end..data_start)?;
    if u16_at(local_header, 8)? != u16_at(central_header, 10)? {
        return None;
    }
    let local_dd = u16_at(local_header, 6)? & 0x0008 != 0;
    let central_dd = u16_at(central_header, 8)? & 0x0008 != 0;
    if local_dd != central_dd {
        return None;
    }
    if local_dd {
        let zeroed_local = u32_at(local_header, 18)? == 0 && u32_at(local_header, 22)? == 0;
        if !zeroed_local && local_compressed_size(local_header, local_extra)? != compressed_size {
            return None;
        }
    } else if local_compressed_size(local_header, local_extra)? != compressed_size {
        return None;
    }
    let compressed = usize::try_from(compressed_size).ok()?;
    let data_end = data_start.checked_add(compressed)?;
    let cd_start = usize::try_from(directory_start).ok()?;
    (data_end <= cd_start && data_end <= bytes.len()).then_some((data_start, data_end))
}

/// Verified payload interval of the final record in a complete central directory, provided it is
/// also physically last: every preceding central record must have a verified local-header payload
/// ending at or before this entry's local header (so no other entry extends past its payload end
/// or overlaps it). Only that central-and-physically-last record may shield a competing earlier
/// footer.
fn final_entry_payload_span(bytes: &[u8], dir: &CentralDirectory) -> Option<(usize, usize)> {
    if dir.total == 0 {
        return None;
    }
    let mut i = usize::try_from(dir.start).ok()?;
    let mut max_other_end = 0usize;
    for idx in 0..dir.total {
        if u32_at(bytes, i)? != 0x0201_4B50 {
            return None;
        }
        let name_len = usize::from(u16_at(bytes, i + 28)?);
        let extra_len = usize::from(u16_at(bytes, i + 30)?);
        let comment_len = usize::from(u16_at(bytes, i + 32)?);
        let header = bytes.get(i..i + 46)?;
        let name = bytes.get(i + 46..i + 46 + name_len)?;
        let extra = bytes.get(i + 46 + name_len..i + 46 + name_len + extra_len)?;
        let comment = bytes.get(i + 46 + name_len + extra_len..i + 46 + name_len + extra_len + comment_len)?;
        let next = i.checked_add(46 + name_len + extra_len + comment_len)?;
        bytes.get(..next)?;
        let (local, compressed) = reader_accepts_central_record(header, extra, comment, dir.start)?;
        let (data_start, data_end) = entry_payload_span(bytes, local, compressed, header, name, dir.start)?;
        if idx + 1 == dir.total {
            let local_start = usize::try_from(local).ok()?;
            return (max_other_end <= local_start).then_some((data_start, data_end));
        }
        max_other_end = max_other_end.max(data_end);
        i = next;
    }
    None
}

/// Whether every competing earlier EOCD candidate is provably unreachable: the first (latest)
/// candidate already ends at EOF and matched the reader across its full central directory, and
/// every disagreeing earlier candidate ends before EOF and lies entirely within the verified
/// local-header payload of the central-and-physically-last entry (e.g. a trailing stored nested
/// ZIP).
fn competing_footers_unreachable(bytes: &[u8], selected: &EocdSelection, dir: &CentralDirectory) -> bool {
    const SIG: [u8; 4] = [0x50, 0x4B, 0x05, 0x06];
    const CDFH: [u8; 4] = [0x50, 0x4B, 0x01, 0x02];
    let Some(first_tuple) = selected.directory.as_ref().map(DirectoryView::tuple) else {
        return false;
    };
    let Some((payload_start, payload_end)) = final_entry_payload_span(bytes, dir) else {
        return false;
    };
    let start = bytes.len().saturating_sub(22 + 0xFFFF);
    let Some(end) = bytes.len().checked_sub(22) else {
        return false;
    };
    let mut last_header = bytes.get(..end).and_then(|prefix| prefix.windows(4).rposition(|w| w == CDFH));
    let mut seen_first = false;
    for i in (start..=end).rev() {
        if bytes.get(i..i + 4) != Some(&SIG) {
            continue;
        }
        let Some(candidate) = eocd_candidate_at(bytes, i, &mut last_header) else {
            continue;
        };
        if !seen_first {
            seen_first = true;
            continue;
        }
        if candidate.directory.as_ref().map(DirectoryView::tuple) == Some(first_tuple) {
            continue;
        }
        if candidate.comment_end >= bytes.len() || candidate.span_start < payload_start || candidate.comment_end > payload_end {
            return false;
        }
    }
    seen_first
}

/// Select in the reader's backward order, then reject competing selection tuples.
/// Exact-comment-end remains a layout eligibility guard, never a selection rule:
/// removing it would newly parse trailing-data archives frozen as unsupported.
fn find_eocd(bytes: &[u8]) -> Option<EocdSelection> {
    const SIG: [u8; 4] = [0x50, 0x4B, 0x05, 0x06];
    const CDFH: [u8; 4] = [0x50, 0x4B, 0x01, 0x02];
    let start = bytes.len().saturating_sub(22 + 0xFFFF);
    let end = bytes.len().checked_sub(22)?;
    let mut exact_end = false;
    let mut selected: Option<EocdSelection> = None;
    // Existence of a CDFH in [relative offset, EOCD) is the ZIP32 finder predicate.
    // Move this cursor only backward so many footer candidates cannot multiply a
    // whole-file signature scan. We do not use the found position to parse records.
    let mut last_header = bytes.get(..end)?.windows(4).rposition(|w| w == CDFH);
    for i in (start..=end).rev() {
        if bytes.get(i..i + 4) != Some(&SIG) {
            continue;
        }
        let comment_end = i.checked_add(22)?.checked_add(usize::from(u16_at(bytes, i + 20)?))?;
        exact_end |= comment_end == bytes.len();
        let Some(candidate) = eocd_candidate_at(bytes, i, &mut last_header) else {
            continue;
        };
        if let Some(first) = selected.as_mut() {
            // No tuple can be established for an unsupported ZIP64 target. It
            // cannot certify agreement with another candidate either.
            if first.directory.as_ref().map(DirectoryView::tuple) != candidate.directory.as_ref().map(DirectoryView::tuple)
                || candidate.directory.is_none()
            {
                first.disputed = true;
            }
        } else {
            selected = Some(EocdSelection { directory: candidate.directory, exact_end: candidate.comment_end == bytes.len(), disputed: false });
        }
    }
    if exact_end { selected } else { None }
}

/// Check for package entries that differ only by ASCII case and report `PKG-CASE-COLLISION` findings.
///
/// Groups the raw central-directory names, folding ASCII case on the bytes,
/// so legacy-encoded names are compared as stored. When the central
/// directory cannot be parsed, falls back to the zip reader's entry list
/// (whose names the reader decoded) rather than not checking at all; the
/// run is already INCOMPLETE in that case via the duplicate check.
fn check_case_collisions(dir: Option<&CentralDirectory>, entries: &[Entry], acc: &mut Acc) {
    observation_contract! {
        rules: "PKG-CASE-COLLISION";
        collections: "field.decoded_names*1,field.names*1,type.HashMap*4,type.Vec*4";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    acc.ran("PKG-CASE-COLLISION");
    let mut collisions: Vec<Vec<String>> = match dir {
        Some(dir) => {
            let mut groups: HashMap<String, Vec<(&str, &[u8])>> = HashMap::new();
            for (&raw, decoded) in dir.names.iter().zip(&dir.decoded_names) {
                let decoded_trimmed = decoded.trim_start_matches('/');
                if decoded_trimmed.ends_with('/') {
                    continue;
                }
                groups.entry(decoded_trimmed.to_ascii_lowercase()).or_default().push((decoded_trimmed, trim_leading_slash(raw)));
            }
            groups
                .into_values()
                .filter_map(|mut v| {
                    v.sort_unstable_by(|a, b| a.0.cmp(b.0).then_with(|| a.1.cmp(b.1)));
                    v.dedup_by(|a, b| a.0 == b.0);
                    (v.len() > 1).then(|| v.into_iter().map(|(_, raw)| String::from_utf8_lossy(raw).into_owned()).collect())
                })
                .collect()
        }
        None => {
            let mut groups: HashMap<String, Vec<&str>> = HashMap::new();
            for e in entries.iter().filter(|e| !e.is_dir) {
                groups.entry(e.name.to_ascii_lowercase()).or_default().push(e.name.as_str());
            }
            groups
                .into_values()
                .filter_map(|mut v| {
                    v.sort_unstable();
                    v.dedup();
                    (v.len() > 1).then(|| v.into_iter().map(str::to_string).collect())
                })
                .collect()
        }
    };
    collisions.sort();
    for v in collisions {
        acc.add("PKG-CASE-COLLISION", None, format!("part names differ only by ASCII case: {}", v.join(", ")));
    }
}

/// Parse the located `[Content_Types].xml` entry up to configured resource limits.
fn load_content_types_entry(e: &Entry, content_types: &mut ContentTypes, acc: &mut Acc) {
    observation_contract! {
        rules: "-";
        collections: "field.entries*2,field.incomplete*3,parser.parse_content_types*1";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    let limits = acc.limits;
    let mut ct_guard = ParseGuard::new(limits.events, limits.depth);
    if let Some(text) = &e.decoded
        && parse_content_types(text, content_types, limits.entries, &mut ct_guard)
    {
        content_types.incomplete = true;
        acc.note(format!("[Content_Types].xml declares more than {} entries; later ones were not recorded", limits.entries));
        acc.set_incomplete();
    }
    if ct_guard.exhausted() {
        content_types.incomplete = true;
        acc.note(format!("[Content_Types].xml exceeded the XML {} budget; later declarations were not recorded", ct_guard.budget()));
        acc.set_incomplete();
    }
    content_types.incomplete |= e.content_unavailable;
    if e.content_unavailable || ct_guard.exhausted() {
        content_types.clear_operative();
    }
}

/// Parse all `.rels` relationship parts within the package entries up to configured resource limits.
fn load_rels(entries: &[Entry], acc: &mut Acc) -> Vec<RelsPart> {
    observation_contract! {
        rules: "-";
        collections: "field.entries*1,field.rels*2,parser.parse_rels*1,type.Vec*3";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    let cap = acc.limits.entries;
    let limits = acc.limits;
    let mut rels = Vec::new();
    for e in entries.iter().filter(|e| !e.is_dir) {
        if !e.name.to_ascii_lowercase().ends_with(".rels") {
            continue;
        }
        let Some(dir) = rels_dir(&e.name) else { continue };
        let Some(text) = &e.decoded else {
            // An unreadable declaration source disables relationship-dependent joins too.
            acc.note(format!("{} declarations could not be read; dependent absence checks were skipped", e.name));
            acc.set_incomplete();
            rels.push(RelsPart { name: e.name.clone(), rels: Vec::new(), incomplete: true, inventory_complete: false, operative_complete: false });
            continue;
        };
        let mut guard = ParseGuard::new(limits.events, limits.depth);
        // For legacy consumers, a DOCTYPE relationships part with plain internal entities is read
        // after `expand_content_entities`. Because any DOCTYPE fails `opc_part_operative_clean`,
        // an expanded part always withholds its entire operative view.
        let expanded = crate::scan::expand_content_entities(text);
        let had_expanded_doctype = expanded.is_some();
        let parse_text = expanded.as_deref().unwrap_or(text.as_str());
        let mut parsed = parse_rels(&dir, parse_text, cap, &mut guard);
        if had_expanded_doctype || e.content_unavailable {
            parsed.operative_clean = false;
            for rel in &mut parsed.rels {
                rel.clear_operative();
            }
        }
        if parsed.capped {
            acc.note(format!("{} declares more than {cap} relationships; later ones were not recorded", e.name));
            acc.set_incomplete();
        }
        if guard.exhausted() {
            acc.note(format!("{} exceeded the XML {} budget; later relationships were not recorded", e.name, guard.budget()));
            acc.set_incomplete();
        }
        if !parsed.complete {
            // Suppression without report-level incompleteness would manufacture PASS.
            acc.note(format!("{} declarations were not fully examined; dependent absence checks were skipped", e.name));
            acc.set_incomplete();
        }
        rels.push(RelsPart {
            name: e.name.clone(),
            rels: parsed.rels,
            incomplete: !parsed.complete,
            inventory_complete: parsed.inventory_complete,
            operative_complete: parsed.operative_clean,
        });
    }
    rels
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

/// Find the stored case-preserving entry name matching `name` (case-insensitive, leading slash stripped).
fn canonical(entries: &[Entry], name: &str) -> Option<String> {
    observation_contract! {
        rules: "-";
        collections: "-";
        scope: "internal presence-only entry-name extraction; only package lookup and reader assembly may call canonical";
        loss: "raw entries may be an examined prefix";
        fallback: "None is no observed candidate, never established package absence";
        package_loss: "independent";
    }

    let n = name.trim_start_matches('/');
    entries.iter().find(|e| !e.is_dir && e.name.eq_ignore_ascii_case(n)).map(|e| e.name.clone())
}

/// The stored spelling of the part at `name` (case-insensitive, leading `/` ignored).
/// A missing candidate is Absent only after complete entry-identity discovery; otherwise Unknown.
pub(crate) fn canonical_entry(pkg: &Package, name: &str) -> Resolution<String> {
    observation_contract! {
        rules: "-";
        collections: "field.entries*1";
        scope: "package entry identity and stored spelling; named unreadable entries remain present";
        loss: "archive entry cap or unreadable entry with unrecoverable identity; named byte/decode loss preserves presence";
        fallback: "One for observed identity; Absent only after complete entry discovery; otherwise Unknown";
        package_loss: "independent";
    }

    Resolution::discovered(canonical(&pkg.entries, name), !pkg.entries_truncated && !pkg.identity_incomplete)
}

/// The entry at `name` (case-insensitive, leading `/` ignored), with entry-identity completeness.
/// Named unreadable entries remain One; an unexamined suffix or unnamed entry prevents Absent.
pub(crate) fn entry_by_name<'a>(pkg: &'a Package, name: &str) -> Resolution<&'a Entry> {
    observation_contract! {
        rules: "-";
        collections: "field.entries*1";
        scope: "package entry identity and retained entry reference; named unreadable entries remain present";
        loss: "archive entry cap or unreadable entry with unrecoverable identity; named byte/decode loss preserves presence";
        fallback: "One for observed identity; Absent only after complete entry discovery; otherwise Unknown";
        package_loss: "independent";
    }

    let n = name.trim_start_matches('/');
    Resolution::discovered(
        pkg.entries.iter().find(|e| !e.is_dir && e.name.eq_ignore_ascii_case(n)),
        !pkg.entries_truncated && !pkg.identity_incomplete,
    )
}

/// Whether the part at `name` is present in the package but its content could not be read. A
/// cross-part check that would conclude *absence* from this part's content must skip instead:
/// absence is not established from unavailable content. Part identity is matched exactly as part
/// lookup does (OPC names are case-insensitive), so `_RELS/.RELS` is recognised the same way.
/// One(false) is observed readability, One(true) observed unavailability, Absent a fully searched
/// missing entry, and Unknown neither readability nor unavailability. Callers must distinguish them.
pub(crate) fn content_unavailable(pkg: &Package, name: &str) -> Resolution<bool> {
    observation_contract! {
        rules: "-";
        collections: "lookup.entry_by_name*1";
        scope: "entry content availability; missing entries retain package completeness";
        loss: "archive entry cap; unknown entry identity; unreadable or undecodable bytes";
        fallback: "Unknown supplies neither availability nor unavailability";
        package_loss: "independent";
    }

    match entry_by_name(pkg, name) {
        Resolution::One(entry) => Resolution::One(entry.content_unavailable),
        Resolution::Absent => Resolution::discovered(None, !pkg.entries_truncated && !pkg.identity_incomplete),
        Resolution::Unknown(reason) => Resolution::Unknown(reason),
        Resolution::Ambiguous(reason) => Resolution::Ambiguous(reason),
    }
}

/// Compute the set of lowercased package part paths reachable from the package relationships root and main document.
fn reachability(rels: &[RelsPart], main: Option<&str>) -> HashSet<String> {
    observation_contract! {
        rules: "-";
        collections: "field.rels*2,type.HashMap*1,type.HashSet*4,type.Vec*2";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    let by_name: HashMap<String, usize> = rels.iter().enumerate().map(|(i, r)| (r.name.to_ascii_lowercase(), i)).collect();
    let mut seen = HashSet::new();
    seen.insert("[content_types].xml".to_string());
    seen.insert("_rels/.rels".to_string());
    let mut queue: Vec<String> = Vec::new();
    let mut visited: HashSet<String> = HashSet::new();
    for rp in rels.iter().filter(|r| r.name.eq_ignore_ascii_case("_rels/.rels")) {
        for r in &rp.rels {
            if let Some(t) = r.target_abs_legacy() {
                seen.insert(t.to_ascii_lowercase());
                queue.push(t.to_string());
            }
        }
    }
    if let Some(m) = main {
        queue.push(m.to_string());
    }
    while let Some(part) = queue.pop() {
        if !visited.insert(part.to_ascii_lowercase()) {
            continue;
        }
        if let Some(i) = by_name.get(&rels_part_name(&part).to_ascii_lowercase()) {
            for r in &rels[*i].rels {
                if let Some(t) = r.target_abs_legacy() {
                    seen.insert(t.to_ascii_lowercase());
                    queue.push(t.to_string());
                }
            }
        }
    }
    seen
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
fn is_office_document_relationship(kind: &str) -> bool {
    matches!(
        kind,
        "http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument"
            | "http://purl.oclc.org/ooxml/officeDocument/relationships/officeDocument"
    )
}

/// Whether an owner's relationship declarations are unavailable or only partially examined.
pub(crate) fn relationships_incomplete(pkg: &Package, part: &str) -> bool {
    observation_contract! {
        rules: "-";
        collections: "field.incomplete*1,field.rels*1,lookup.content_unavailable*1";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    let name = rels_part_name(part);
    // An unexamined archive suffix may hold the missing relationships part.
    (match content_unavailable(pkg, &name) {
        Resolution::One(unavailable) => unavailable,
        Resolution::Absent => false,
        Resolution::Unknown(_) => true,
        Resolution::Ambiguous(_) => true,
    }) || pkg.rels.iter().any(|rp| rp.name.eq_ignore_ascii_case(&name) && rp.incomplete)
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

/// Resolve the profile across all recognized internal entry points, without choosing a target.
/// Repeated targets cannot excuse profile disagreement: first-match scanning could manufacture
/// a Transitional verdict for an uncertain package. The relationship loader bounds this walk.
/// Recognition remains separate from supported kind classification and Strict markup support.
pub(crate) fn entry_point_profile(pkg: &Package) -> Resolution<EntryPointProfile> {
    observation_contract! {
        rules: "-";
        collections: "field.incomplete*1,field.rels*3,lookup.content_unavailable*1";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    let complete = !pkg.entries_truncated
        && !pkg.identity_incomplete
        && (match content_unavailable(pkg, "_rels/.rels") {
            Resolution::One(unavailable) => !unavailable,
            Resolution::Absent => true,
            Resolution::Unknown(_) => false,
            Resolution::Ambiguous(_) => false,
        })
        && !pkg.rels.iter().any(|rp| rp.name.eq_ignore_ascii_case("_rels/.rels") && rp.incomplete);
    let Some(rp) = pkg.rels.iter().find(|rp| rp.name.eq_ignore_ascii_case("_rels/.rels")) else {
        return Resolution::discovered(None, complete);
    };
    let mut transitional = false;
    let mut strict = false;
    for r in rp.rels.iter().filter(|r| !r.external_legacy() && is_office_document_relationship(&r.kind)) {
        if r.kind == "http://purl.oclc.org/ooxml/officeDocument/relationships/officeDocument" {
            strict = true;
        } else {
            transitional = true;
        }
    }
    match (transitional, strict) {
        (true, true) => Resolution::Ambiguous("mixed Transitional/Strict entry points"),
        (true, false) => Resolution::One(EntryPointProfile::Transitional),
        (false, true) => Resolution::One(EntryPointProfile::Strict),
        (false, false) => Resolution::discovered(None, complete),
    }
}

/// Summary returned by [`parse_opc_children`].
struct OpcWalkOutcome {
    /// Legacy traversal completeness (`depth == 0 && !unknown_namespace`).
    complete: bool,
    /// Legacy inventory completeness (for negative lookups over legacy views).
    inventory_complete: bool,
    /// Whether the walked XML stream satisfied every XML/Namespaces/structural clause of
    /// `opc_part_operative_clean`.
    operative_clean: bool,
    /// Whether any `Event::DocType` in the part was unmodelled (`ATTLIST`, `%pe;`, external DTD).
    doctype_unmodelled: bool,
}

impl OpcWalkOutcome {
    const fn aborted() -> Self {
        Self { complete: false, inventory_complete: false, operative_clean: false, doctype_unmodelled: false }
    }
}

/// Per-child outcome returned by the visitor callback passed to [`parse_opc_children`].
struct OpcVisit {
    /// Whether this child kept legacy `inventory_complete` intact.
    legacy_ok: bool,
    /// Whether this child satisfied the strict OPC schema completeness clause of
    /// `opc_part_operative_clean`.
    operative_ok: bool,
}

/// Final part-level clean-context gate (`opc_part_operative_clean`) combining the XML/schema walk
/// with declaration-cap and event/depth-budget completeness.
fn opc_part_operative_clean(walk: &OpcWalkOutcome, capped: bool, guard: &ParseGuard) -> bool {
    walk.operative_clean && !capped && !guard.exhausted()
}

/// Clause helper for `Event::Text`: returns `(inventory_ok, operative_ok)`.
fn opc_text_clean(e: &quick_xml::events::BytesText<'_>, depth: usize) -> (bool, bool) {
    let inventory_ok = if depth == 0 { crate::scan::is_whitespace(e) } else { !e.windows(3).any(|bytes| bytes == b"]]>") };
    let operative_ok =
        inventory_ok && !e.iter().any(|&byte| matches!(byte, b'&' | b'<')) && (depth < 2 || crate::scan::is_whitespace(e));
    (inventory_ok, operative_ok)
}

/// Clause helper for `Event::GeneralRef`: returns `(unknown_entity, inventory_ok, operative_ok)`.
fn opc_general_ref_clean(e: &quick_xml::events::BytesRef<'_>, depth: usize) -> (bool, bool, bool) {
    let defined = matches!(e.as_ref(), b"lt" | b"gt" | b"amp" | b"apos" | b"quot");
    let char_ref = e.resolve_char_ref().ok().flatten().filter(|&c| craft_xml::is_xml_char(c));
    let unknown_entity = !defined && !e.as_ref().starts_with(b"#");
    let inventory_ok = depth > 0 && (defined || char_ref.is_some());
    let operative_ok = match depth {
        0 => false,
        1 => defined || char_ref.is_some(),
        _ => char_ref.is_some_and(|c| matches!(c, ' ' | '\t' | '\r' | '\n')),
    };
    (unknown_entity, inventory_ok, operative_ok)
}

/// Clause helper for `Event::CData`: returns `(inventory_ok, operative_ok)`.
fn opc_cdata_clean(e: &quick_xml::events::BytesCData<'_>, depth: usize) -> (bool, bool) {
    let inventory_ok = depth > 0;
    let operative_ok = depth == 1 || (depth >= 2 && e.as_ref().iter().all(xml_space));
    (inventory_ok, operative_ok)
}

/// Clause helper for `Event::Comment`.
fn opc_comment_valid(e: &quick_xml::events::BytesText<'_>) -> bool {
    !e.ends_with(b"-") && !e.windows(2).any(|bytes| bytes == b"--")
}

/// Clause helper for `Event::PI`.
fn opc_pi_valid(e: &quick_xml::events::BytesPI<'_>) -> bool {
    let target = e.target();
    !target.eq_ignore_ascii_case(b"xml") && target.iter().all(|&b| b != b':') && std::str::from_utf8(target).is_ok_and(craft_xml::is_name)
}

/// Parse `[Content_Types].xml`. Returns `true` when the declaration budget stopped it early.
fn parse_content_types(text: &str, ct: &mut ContentTypes, cap: usize, guard: &mut ParseGuard) -> bool {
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
    let mut lost = false;
    let walk = parse_opc_children(text, b"Types", b"http://schemas.openxmlformats.org/package/2006/content-types", guard, |e, doctype_unmodelled| {
        if !matches!(e.local_name().as_ref(), b"Default" | b"Override") {
            return OpcVisit { legacy_ok: true, operative_ok: false };
        }
        if count >= cap {
            capped = true;
            return OpcVisit { legacy_ok: false, operative_ok: false };
        }
        let legacy_ok = record_legacy_content_type(e, doctype_unmodelled, ct);
        let operative_ok = record_operative_content_type(e, ct);
        lost |= !legacy_ok;
        count += 1;
        OpcVisit { legacy_ok: true, operative_ok }
    });
    if walk.doctype_unmodelled {
        ct.clear_legacy();
        lost = true;
    }
    ct.incomplete |= capped || !walk.complete || lost;
    if opc_part_operative_clean(&walk, capped, guard) {
        ct.operative_complete = true;
    } else {
        ct.clear_operative();
    }
    capped
}

/// Visit only namespace-qualified direct children of the expected OPC root container.
/// All XML events still consume the guard, including ignored foreign or nested elements.
/// Returns legacy traversal/inventory completeness alongside the closed `opc_part_operative_clean`
/// walk outcome.
fn parse_opc_children(
    text: &str,
    container: &[u8],
    namespace: &[u8],
    guard: &mut ParseGuard,
    mut visit: impl FnMut(&BytesStart, bool) -> OpcVisit,
) -> OpcWalkOutcome {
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
    let all_xml_chars = text.chars().all(craft_xml::is_xml_char);
    let mut inventory_complete = all_xml_chars;
    let mut operative_clean = all_xml_chars;
    let mut at_start = true;
    // An element whose namespace is unknown may be a declaration the walk did not visit, so a traversal
    // that met one (by a declaration's local name) is not complete.
    // The same holds for content the walk cannot read as expat delivers it: a DOCTYPE declaring more than plain
    // internal entities (an ATTLIST default changes attributes without any reference), a reference to an entity
    // this walk does not expand, and an attribute value that uses one. Nothing absent from an unexamined part
    // is established.
    let mut unknown_namespace = false;
    let mut doctype_unmodelled = false;
    // Hashing expanded attribute names can rescan an inherited URI. Bound that work
    // separately from reading namespace declarations, which are expanded once.
    let mut namespace_work = text.len().saturating_mul(16);
    loop {
        if !guard.tick() {
            return OpcWalkOutcome::aborted();
        }
        let Ok(event) = reader.read_event_into(&mut buf) else { return OpcWalkOutcome::aborted() };
        let opens = matches!(event, Event::Start(_));
        match event {
            Event::Start(e) | Event::Empty(e) => {
                if opens && !guard.enter() {
                    return OpcWalkOutcome::aborted();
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
                if inventory_complete || operative_clean {
                    let elem_valid = !matches!(&ns, ResolveResult::Unknown(_))
                        && valid_element_name(e.name().as_ref())
                        && opc_attributes_valid(res, &e, &mut namespace_work);
                    inventory_complete &= elem_valid;
                    operative_clean &= elem_valid;
                }
                match depth {
                    0 => {
                        roots += 1;
                        valid_root = recognized && local.as_ref() == container;
                        operative_clean &= roots == 1 && valid_root;
                    }
                    1 if valid_root && recognized => {
                        let v = visit(&e, doctype_unmodelled);
                        inventory_complete &= v.legacy_ok;
                        operative_clean &= v.operative_ok;
                    }
                    1 => operative_clean = false,
                    _ => {
                        operative_clean = false;
                        if valid_root && recognized && container == b"Relationships" && local.as_ref() == b"Relationship" {
                            // A known declaration in the wrong location was discarded.
                            inventory_complete = false;
                        }
                    }
                }
                depth += usize::from(opens);
            }
            Event::End(_) => {
                guard.leave();
                depth = depth.saturating_sub(1);
            }
            Event::Text(e) => {
                let (inv_ok, op_ok) = opc_text_clean(&e, depth);
                inventory_complete &= inv_ok;
                operative_clean &= op_ok;
            }
            Event::GeneralRef(e) => {
                let (unk, inv_ok, op_ok) = opc_general_ref_clean(&e, depth);
                unknown_namespace |= unk;
                inventory_complete &= inv_ok;
                operative_clean &= op_ok;
            }
            Event::CData(e) => {
                let (inv_ok, op_ok) = opc_cdata_clean(&e, depth);
                inventory_complete &= inv_ok;
                operative_clean &= op_ok;
            }
            Event::Comment(e) => {
                let ok = opc_comment_valid(&e);
                inventory_complete &= ok;
                operative_clean &= ok;
            }
            Event::PI(e) => {
                let ok = opc_pi_valid(&e);
                inventory_complete &= ok;
                operative_clean &= ok;
            }
            Event::Decl(e) => {
                let ok = at_start && opc_xml_decl_valid(&e);
                inventory_complete &= ok;
                operative_clean &= ok;
            }
            // Any DOCTYPE fails `opc_part_operative_clean` and disables legacy inventory certification.
            Event::DocType(e) => {
                inventory_complete = false;
                operative_clean = false;
                let unmodelled = !crate::scan::parse_doctype_entities(e.as_ref(), 4096).0.is_complete();
                unknown_namespace |= unmodelled;
                doctype_unmodelled |= unmodelled;
            }
            Event::Eof => {
                let root_ok = depth == 0 && roots == 1 && valid_root;
                return OpcWalkOutcome {
                    complete: depth == 0 && !unknown_namespace,
                    inventory_complete: root_ok && inventory_complete,
                    operative_clean: root_ok && operative_clean,
                    doctype_unmodelled,
                };
            }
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
        let Some(value) = crate::xml::attr_value_legacy(&attr) else { return false };
        if !value.chars().all(craft_xml::is_xml_char) {
            return false;
        }
        if let Some(prefix) = attr.key.as_namespace_binding() {
            if illegal_binding(&prefix, value.as_str()) || !names.insert((None, key)) {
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

/// Record an `Override` or `Default` entry into the legacy manifest tables (`legacy_overrides` /
/// `legacy_defaults` + duplicate tracking). Returns `false` when an unreadable/entity-obscured key
/// or value, attribute iterator error, or unmodelled DOCTYPE leaves the entry unestablished
/// (marking `ct.incomplete = true`).
fn record_legacy_content_type(e: &BytesStart, doctype_unmodelled: bool, ct: &mut ContentTypes) -> bool {
    observation_contract! {
        rules: "-";
        collections: "field.dup_defaults*1,field.dup_overrides*1,field.legacy_defaults*1,field.legacy_overrides*1";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    if doctype_unmodelled || e.attributes().any(|a| a.is_err()) {
        return false;
    }
    // When `PartName` is present on the element (even if obscured by a general entity or
    // malformed), never fall through to `Extension`. The absent-`PartName` branch preserves
    // pre-PR-3 legacy fallback on non-entity inputs.
    let key = match attr_plain_presence(e, b"PartName") {
        PlainAttrPresence::Found(Some(val)) => match val.into_operative() {
            Some(k) => k,
            None => return false,
        },
        PlainAttrPresence::Found(None) => return false,
        PlainAttrPresence::Missing => match attr_plain_presence(e, b"Extension") {
            PlainAttrPresence::Found(Some(val)) => match val.into_operative() {
                Some(k) => k,
                None => return false,
            },
            PlainAttrPresence::Found(None) => return false,
            PlainAttrPresence::Missing => return true,
        },
    };
    let value = match attr_plain_presence(e, b"ContentType") {
        PlainAttrPresence::Found(Some(val)) => match val.into_operative() {
            Some(v) => v,
            None => return false,
        },
        PlainAttrPresence::Found(None) => return false,
        PlainAttrPresence::Missing => return true,
    };
    let key = key.trim_start_matches('/').to_ascii_lowercase();
    let (map, dups) = if e.local_name().as_ref() == b"Override" {
        (&mut ct.legacy_overrides, &mut ct.dup_overrides)
    } else {
        (&mut ct.legacy_defaults, &mut ct.dup_defaults)
    };
    if map.insert(key.clone(), value).is_some() {
        dups.insert(key);
    }
    true
}

/// Record an `Override` or `Default` entry into the operative manifest tables.
/// Enforces strict OPC schema completeness: `<Override>` requires both `PartName` and
/// `ContentType` (never falling back to `Extension`), and `<Default>` requires both `Extension`
/// and `ContentType` (never reading `PartName`).
fn record_operative_content_type(e: &BytesStart, ct: &mut ContentTypes) -> bool {
    observation_contract! {
        rules: "-";
        collections: "field.operative_defaults*1,field.operative_overrides*1";
        scope: "operative manifest declarations inside a clean OPC part";
        loss: "missing or non-operative required attribute";
        fallback: "return false so the caller clears the entire operative manifest view";
        package_loss: "independent";
    }

    let is_override = e.local_name().as_ref() == b"Override";
    let key_attr = if is_override { b"PartName".as_slice() } else { b"Extension".as_slice() };
    let Some(key) = attr_plain_value(e, key_attr).and_then(AttrValue::into_operative) else {
        return false;
    };
    let Some(value) = attr_plain_value(e, b"ContentType") else {
        return false;
    };
    if !value.is_operative() {
        return false;
    }
    let key = key.trim_start_matches('/').to_ascii_lowercase();
    let map = if is_override { &mut ct.operative_overrides } else { &mut ct.operative_defaults };
    map.insert(key, value);
    true
}

/// Result of parsing a `.rels` part.
struct ParsedRels {
    rels: Vec<Rel>,
    capped: bool,
    complete: bool,
    inventory_complete: bool,
    operative_clean: bool,
}

/// Parse a `.rels` part. `capped` is set when the declaration budget stopped further relationships
/// from being recorded. When `opc_part_operative_clean` fails, every [`Rel`] in `rels` has all
/// operative fields cleared and `operative_clean` is `false`.
fn parse_rels(dir: &str, text: &str, cap: usize, guard: &mut ParseGuard) -> ParsedRels {
    observation_contract! {
        rules: "-";
        collections: "parser.parse_opc_children*1,parser.parse_rels*1,type.Vec*1";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    let mut rels = Vec::new();
    let mut capped = false;
    let walk = parse_opc_children(
        text,
        b"Relationships",
        b"http://schemas.openxmlformats.org/package/2006/relationships",
        guard,
        |e, _| push_rel(dir, e, &mut rels, cap, &mut capped),
    );
    let operative_clean = opc_part_operative_clean(&walk, capped, guard);
    if !operative_clean {
        for rel in &mut rels {
            rel.clear_operative();
        }
    }
    ParsedRels { rels, capped, complete: walk.complete && !capped, inventory_complete: walk.inventory_complete, operative_clean }
}

/// Record one `<Relationship>` element, returning legacy and operative completeness flags.
fn push_rel(dir: &str, e: &BytesStart, rels: &mut Vec<Rel>, cap: usize, capped: &mut bool) -> OpcVisit {
    observation_contract! {
        rules: "-";
        collections: "parser.parse_rel*1,type.Vec*1";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    if e.local_name().as_ref() != b"Relationship" {
        return OpcVisit { legacy_ok: true, operative_ok: false };
    }
    let Some((rel, legacy_complete, operative_ok)) = parse_rel(dir, e) else {
        return OpcVisit { legacy_ok: false, operative_ok: false };
    };
    if rels.len() >= cap {
        *capped = true;
        return OpcVisit { legacy_ok: false, operative_ok: false };
    }
    rels.push(rel);
    OpcVisit { legacy_ok: legacy_complete, operative_ok }
}

/// Parse attributes of a `<Relationship>` element into a [`Rel`] struct plus legacy and operative
/// completeness flags. Tentative operative fields are cleared by [`parse_rels`] / [`load_rels`]
/// whenever the enclosing `.rels` part fails `opc_part_operative_clean`.
fn parse_rel(dir: &str, e: &BytesStart) -> Option<(Rel, bool, bool)> {
    observation_contract! {
        rules: "-";
        collections: "parser.parse_rel*1";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    let id_raw = attr_plain_value(e, b"Id")?;
    let id = id_raw.operative()?.to_string();
    let kind_raw = attr_plain_value(e, b"Type");
    let kind = kind_raw.as_ref().and_then(AttrValue::operative).unwrap_or_default().to_string();
    let target_raw = attr_plain_value(e, b"Target");
    let target = target_raw.as_ref().and_then(AttrValue::operative).unwrap_or_default().to_string();
    // A value this walk could not read (an entity it does not expand) is unknown, not absent: neither the mode nor the
    // target of such a declaration is established, so the declaration is not recorded (the part is then incomplete).
    let unread = |name: &[u8]| e.attributes().any(|a| a.is_ok_and(|a| a.key.as_ref() == name && crate::xml::attr_value_legacy(&a).is_none()));
    if unread(b"TargetMode") || unread(b"Target") {
        return None;
    }
    let mode_presence = attr_plain_presence(e, b"TargetMode");
    let mode_raw = match &mode_presence {
        PlainAttrPresence::Found(Some(v)) => Some(v),
        PlainAttrPresence::Found(None) | PlainAttrPresence::Missing => None,
    };
    let legacy_complete = !id.is_empty() && !kind.is_empty() && !target.is_empty();
    let external = mode_raw.and_then(AttrValue::operative).is_some_and(|m| m.eq_ignore_ascii_case("External"));
    let target_abs = (!external).then(|| resolve(dir, &target));

    let (target_mode, mode_ok) = match mode_presence {
        PlainAttrPresence::Missing => (RelTargetMode::DefaultInternal, true),
        PlainAttrPresence::Found(Some(v)) if v.is_operative() => (RelTargetMode::Explicit(v), true),
        PlainAttrPresence::Found(_) => (RelTargetMode::Unknown, false),
    };
    let operative_ok = mode_ok
        && !e.attributes().any(|a| a.is_err())
        && kind_raw.as_ref().is_some_and(AttrValue::is_operative)
        && target_raw.as_ref().is_some_and(AttrValue::is_operative);
    let rel = Rel {
        id: id.into(),
        role: RelationKind::parse(&kind),
        kind,
        target_abs,
        external,
        id_value: Some(id_raw),
        kind_value: kind_raw,
        target_value: target_raw,
        target_mode,
    };
    Some((rel, legacy_complete, operative_ok))
}

/// Presence of an unqualified OPC attribute, distinguishing a missing attribute from a found
/// attribute whose value is obscured by a general entity or malformed.
enum PlainAttrPresence {
    Missing,
    Found(Option<AttrValue>),
}

/// Look up an unqualified OPC attribute while distinguishing absence from an unreadable value.
fn attr_plain_presence(e: &BytesStart, name: &[u8]) -> PlainAttrPresence {
    for a in e.attributes() {
        let Ok(a) = a else { return PlainAttrPresence::Found(None) };
        if a.key.as_ref() == name {
            return PlainAttrPresence::Found(crate::xml::attr_value(&a));
        }
    }
    PlainAttrPresence::Missing
}

/// An unqualified OPC attribute with parse-level reference taint; foreign qualified lookalikes
/// never declare OPC metadata.
pub(crate) fn attr_plain_value(e: &BytesStart, name: &[u8]) -> Option<AttrValue> {
    for a in e.attributes() {
        let a = a.ok()?;
        if a.key.as_ref() == name {
            return crate::xml::attr_value(&a);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    include!("zip_name_tests.rs");

    use crate::xml::{AttrValue, RefKindMask};
    use quick_xml::XmlVersion;
    use std::borrow::Cow;

    fn first_start_event(xml: &str) -> Option<BytesStart<'static>> {
        let mut reader = XmlReader::new(xml);
        let mut buf = Vec::new();
        loop {
            match reader.read_event_into(&mut buf) {
                Ok(Event::Start(e) | Event::Empty(e)) => return Some(e.into_owned()),
                Ok(Event::Eof) | Err(_) => return None,
                Ok(_) => buf.clear(),
            }
        }
    }

    fn pre_change_attr_plain(e: &BytesStart, name: &[u8]) -> Option<String> {
        for a in e.attributes() {
            let a = a.ok()?;
            if a.key.as_ref() == name {
                return a.normalized_value(XmlVersion::Implicit1_0).ok().map(Cow::into_owned);
            }
        }
        None
    }

    #[test]
    fn opc_attr_plain_value_and_legacy_preserve_taint_and_match_pre_change() {
        let pre = RefKindMask::PREDEFINED_XML;
        let chr = RefKindMask::CHAR_REF;
        let ent = RefKindMask::GENERAL_ENTITY;

        let xml = concat!(
            r#"<Relationship"#,
            r#" Clean="rId1""#,
            r#" Pre="a&amp;b""#,
            r#" Chr="r&#x49;d1""#,
            r#" Ent="&hid;""#,
            r#" PreChr="&lt;&#x49;""#,
            r#" PreEnt="&amp;&hid;""#,
            r#" ChrEnt="&#x49;&hid;""#,
            r#" All="&gt;&#x49;&hid;""#,
            r#" Bad="&#0;""#,
            r#"/>"#,
        );
        let start = first_start_event(xml);
        assert!(start.is_some(), "expected empty Relationship element");
        let Some(e) = start else { return };

        assert_eq!(attr_plain_value(&e, b"Clean"), Some(AttrValue::Clean("rId1".to_string())));
        assert_eq!(attr_plain_value(&e, b"Pre"), Some(AttrValue::Escaped("a&b".to_string(), pre)));
        assert_eq!(attr_plain_value(&e, b"Chr"), Some(AttrValue::Escaped("rId1".to_string(), chr)));
        assert_eq!(attr_plain_value(&e, b"Ent"), Some(AttrValue::Escaped("&hid;".to_string(), ent)));
        assert_eq!(attr_plain_value(&e, b"PreChr"), Some(AttrValue::Escaped("<I".to_string(), pre | chr)));
        assert_eq!(attr_plain_value(&e, b"PreEnt"), Some(AttrValue::Escaped("&&hid;".to_string(), pre | ent)));
        assert_eq!(attr_plain_value(&e, b"ChrEnt"), Some(AttrValue::Escaped("I&hid;".to_string(), chr | ent)));
        assert_eq!(attr_plain_value(&e, b"All"), Some(AttrValue::Escaped(">I&hid;".to_string(), pre | chr | ent)));
        assert_eq!(attr_plain_value(&e, b"Bad"), None);
        assert_eq!(attr_plain_value(&e, b"Missing"), None);

        for name in [b"Clean" as &[u8], b"Pre", b"Chr", b"Ent", b"PreChr", b"PreEnt", b"ChrEnt", b"All", b"Bad", b"Missing"] {
            assert_eq!(
                attr_plain_value(&e, name).and_then(AttrValue::into_operative),
                pre_change_attr_plain(&e, name),
                "operative mismatch on {:?}",
                std::str::from_utf8(name),
            );
        }
    }

    #[test]
    fn content_types_of_value_preserves_taint_while_of_matches_legacy() {
        let xml = concat!(
            r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">"#,
            r#"<Default Extension="xml" ContentType="application/xml"/>"#,
            r#"<Override PartName="/word/clean.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>"#,
            r#"<Override PartName="/word/charref.xml" ContentType="application/&#x78;ml"/>"#,
            r#"<Override PartName="/word/combo.xml" ContentType="application/&#x78;ml+a&amp;b"/>"#,
            r#"<Override PartName="/word/entity.xml" ContentType="&ct;"/>"#,
            r#"</Types>"#,
        );
        let mut ct = ContentTypes::default();
        let mut guard = ParseGuard::new(1000, 64);
        let capped = parse_content_types(xml, &mut ct, 100, &mut guard);
        assert!(!capped);
        assert!(ct.incomplete, "general entity in Override marks ContentTypes incomplete");

        assert_eq!(ct.of_value("word/clean.xml"), Some(&AttrValue::Clean(MAIN_CONTENT_TYPE.to_string())));
        assert_eq!(ct.of("word/clean.xml"), Some(MAIN_CONTENT_TYPE));

        assert_eq!(ct.of_value("word/charref.xml"), Some(&AttrValue::Escaped("application/xml".to_string(), RefKindMask::CHAR_REF)));
        assert_eq!(ct.of("word/charref.xml"), Some("application/xml"));

        assert_eq!(
            ct.of_value("word/combo.xml"),
            Some(&AttrValue::Escaped("application/xml+a&b".to_string(), RefKindMask::CHAR_REF | RefKindMask::PREDEFINED_XML))
        );
        assert_eq!(ct.of("word/combo.xml"), Some("application/xml+a&b"));

        // Entity-obscured ContentType retains GENERAL_ENTITY provenance in `of_value`
        // (distinguishable from a part with no recorded Override), while legacy `of` withholds.
        assert_eq!(ct.of_value("word/entity.xml"), Some(&AttrValue::Escaped("&ct;".to_string(), RefKindMask::GENERAL_ENTITY)));
        assert_eq!(ct.of("word/entity.xml"), None);
        assert_eq!(ct.of_value("word/no-override.xml"), None);
        assert_eq!(ct.of("word/no-override.xml"), None);
    }

    #[test]
    fn parse_rels_withholds_tainted_target_and_tainted_target_mode() {
        let rels_ns = "http://schemas.openxmlformats.org/package/2006/relationships";
        let rel_type = "http://schemas.openxmlformats.org/officeDocument/2006/relationships/image";

        // Directly obscured Target is withheld and drops completeness.
        let obscured_target = format!(r#"<Relationships xmlns="{rels_ns}"><Relationship Id="r1" Type="{rel_type}" Target="&t;"/></Relationships>"#);
        let mut guard = ParseGuard::new(1000, 64);
        let (rels, capped, complete, inventory_complete) = parse_rels("word", &obscured_target, &[], 100, &mut guard);
        assert!(!capped);
        assert!(rels.is_empty(), "entity-obscured Target must be withheld");
        assert!(!complete);
        assert!(!inventory_complete);

        // Directly obscured TargetMode is withheld (never treated as omitted Internal).
        let obscured_mode = format!(
            r#"<Relationships xmlns="{rels_ns}"><Relationship Id="r1" Type="{rel_type}" Target="media/a.png" TargetMode="&mode;"/></Relationships>"#
        );
        let mut guard = ParseGuard::new(1000, 64);
        let (rels, capped, complete, inventory_complete) = parse_rels("word", &obscured_mode, &[], 100, &mut guard);
        assert!(!capped);
        assert!(rels.is_empty(), "entity-obscured TargetMode must be withheld");
        assert!(!complete);
        assert!(!inventory_complete);

        // Character references in Id, Target, and TargetMode remain operative.
        let charref_rels = format!(
            concat!(
                r#"<Relationships xmlns="{ns}">"#,
                r#"<Relationship Id="r&#x31;" Type="{ty}" Target="media/&#x61;.png" TargetMode="Ext&#x65;rnal"/>"#,
                r#"<Relationship Id="r2" Type="{ty}" Target="media/&#x62;.png" TargetMode="Int&#x65;rnal"/>"#,
                r#"</Relationships>"#,
            ),
            ns = rels_ns,
            ty = rel_type,
        );
        let mut guard = ParseGuard::new(1000, 64);
        let (rels, capped, complete, inventory_complete) = parse_rels("word", &charref_rels, &[], 100, &mut guard);
        assert!(!capped);
        assert!(complete);
        assert!(inventory_complete);
        assert_eq!(rels.len(), 2);

        assert_eq!(rels[0].id_value(), Some(&AttrValue::Escaped("r1".to_string(), RefKindMask::CHAR_REF)));
        assert_eq!(rels[0].target_value(), Some(&AttrValue::Escaped("media/a.png".to_string(), RefKindMask::CHAR_REF)));
        assert_eq!(rels[0].target_mode(), &RelTargetMode::Explicit(AttrValue::Escaped("External".to_string(), RefKindMask::CHAR_REF)));
        assert_eq!(rels[0].external_operative(), Some(true));
        assert_eq!(rels[0].target_abs_operative(), None);

        assert_eq!(rels[1].target_mode(), &RelTargetMode::Explicit(AttrValue::Escaped("Internal".to_string(), RefKindMask::CHAR_REF)));
        assert_eq!(rels[1].external_operative(), Some(false));
        assert_eq!(rels[1].target_abs_operative(), Some("word/media/b.png"));
    }

    fn parse_rels_via_loader(xml: &str) -> (Vec<Rel>, bool, bool, bool) {
        let expanded = crate::scan::expand_content_entities(xml);
        let text = expanded.as_deref().unwrap_or(xml);
        let mut guard = ParseGuard::new(1000, 64);
        parse_rels("word", text, &[], 100, &mut guard)
    }

    #[test]
    fn load_rels_preserves_entity_expansion_taint_on_substituted_elements() {
        let rels_ns = "http://schemas.openxmlformats.org/package/2006/relationships";
        let rel_type = "http://schemas.openxmlformats.org/officeDocument/2006/relationships/image";

        // Entity-supplied Relationship (both omitted and explicit TargetMode) plus a literal
        // Relationship in the same part: only entity-supplied ones carry GENERAL_ENTITY taint.
        let mixed = format!(
            concat!(
                r#"<!DOCTYPE Relationships ["#,
                r#"<!ENTITY ent_int '<Relationship Id="rEntInt" Type="{ty}" Target="media/drawn.png"/>'>"#,
                r#"<!ENTITY ent_ext '<Relationship Id="rEntExt" Type="{ty}" Target="https://example.com/" TargetMode="External"/>'>"#,
                r#"]>"#,
                r#"<Relationships xmlns="{ns}">"#,
                r#"<Relationship Id="rLit" Type="{ty}" Target="media/lit.png"/>"#,
                r#"&ent_int;&ent_ext;"#,
                r#"</Relationships>"#,
            ),
            ns = rels_ns,
            ty = rel_type,
        );
        let (rels, _, _, _) = parse_rels_via_loader(&mixed);
        assert_eq!(rels.len(), 3);

        // Literal relationship stays Clean and operative.
        assert_eq!(rels[0].id_value(), Some(&AttrValue::Clean("rLit".to_string())));
        assert_eq!(rels[0].target_value(), Some(&AttrValue::Clean("media/lit.png".to_string())));
        assert_eq!(rels[0].target_mode(), &RelTargetMode::DefaultInternal);
        assert_eq!(rels[0].external_operative(), Some(false));
        assert_eq!(rels[0].target_abs_operative(), Some("word/media/lit.png"));

        // Entity-supplied relationship with omitted TargetMode carries GENERAL_ENTITY and withholds.
        assert_eq!(rels[1].id_value(), Some(&AttrValue::Escaped("rEntInt".to_string(), RefKindMask::GENERAL_ENTITY)));
        assert_eq!(rels[1].kind_value(), Some(&AttrValue::Escaped(rel_type.to_string(), RefKindMask::GENERAL_ENTITY)));
        assert_eq!(rels[1].target_value(), Some(&AttrValue::Escaped("media/drawn.png".to_string(), RefKindMask::GENERAL_ENTITY)));
        assert_eq!(rels[1].target_mode(), &RelTargetMode::Unknown);
        assert_eq!(rels[1].external_operative(), None);
        assert_eq!(rels[1].target_abs_operative(), None);
        assert_eq!(rels[1].target_abs_legacy(), Some("word/media/drawn.png"));

        // Entity-supplied relationship with explicit TargetMode also carries GENERAL_ENTITY.
        assert_eq!(rels[2].target_mode(), &RelTargetMode::Explicit(AttrValue::Escaped("External".to_string(), RefKindMask::GENERAL_ENTITY)));
        assert_eq!(rels[2].external_operative(), None);
        assert_eq!(rels[2].target_abs_operative(), None);
    }

    #[test]
    fn load_rels_marks_omitted_target_mode_unknown_under_attlist() {
        let rels_ns = "http://schemas.openxmlformats.org/package/2006/relationships";
        let rel_type = "http://schemas.openxmlformats.org/officeDocument/2006/relationships/image";

        // Unused DOCTYPE entity leaves literal relationships Clean and operative.
        let unused = format!(
            r#"<!DOCTYPE Relationships [<!ENTITY greeting "hello">]><Relationships xmlns="{rels_ns}"><Relationship Id="r1" Type="{rel_type}" Target="media/note.png"/></Relationships>"#
        );
        let (rels, _, complete, inventory_complete) = parse_rels_via_loader(&unused);
        assert!(complete);
        assert!(inventory_complete);
        assert_eq!(rels.len(), 1);
        assert_eq!(rels[0].id_value(), Some(&AttrValue::Clean("r1".to_string())));
        assert_eq!(rels[0].target_mode(), &RelTargetMode::DefaultInternal);
        assert_eq!(rels[0].target_abs_operative(), Some("word/media/note.png"));

        // Unmodelled ATTLIST default prevents silently defaulting omitted TargetMode to Internal,
        // while an explicit TargetMode in source bytes remains operative.
        let attlist = format!(
            concat!(
                r#"<!DOCTYPE Relationships [<!ATTLIST Relationship TargetMode CDATA "External">]>"#,
                r#"<Relationships xmlns="{ns}">"#,
                r#"<Relationship Id="rOmitted" Type="{ty}" Target="https://example.com/"/>"#,
                r#"<Relationship Id="rExplicit" Type="{ty}" Target="https://example.com/" TargetMode="External"/>"#,
                r#"</Relationships>"#,
            ),
            ns = rels_ns,
            ty = rel_type,
        );
        let (rels, _, complete, inventory_complete) = parse_rels_via_loader(&attlist);
        assert!(!complete);
        assert!(!inventory_complete);
        assert_eq!(rels.len(), 2);

        assert_eq!(rels[0].target_mode(), &RelTargetMode::Unknown);
        assert_eq!(rels[0].external_operative(), None);
        assert_eq!(rels[0].target_abs_operative(), None);

        assert_eq!(rels[1].target_mode(), &RelTargetMode::Explicit(AttrValue::Clean("External".to_string())));
        assert_eq!(rels[1].external_operative(), Some(true));
        assert_eq!(rels[1].target_abs_operative(), None);
    }

    #[test]
    fn opc_inventory_withholds_on_obscured_attribute_and_allows_char_ref() {
        let rels_ns = "http://schemas.openxmlformats.org/package/2006/relationships";
        let rel_type = "http://schemas.openxmlformats.org/officeDocument/2006/relationships/image";

        // General entity in an ignored extra attribute drops OPC inventory certification.
        let obscured = format!(
            r#"<Relationships xmlns="{rels_ns}"><Relationship Id="r1" Type="{rel_type}" Target="media/a.png" extra="&ent;"/></Relationships>"#
        );
        let mut guard = ParseGuard::new(1000, 64);
        let (_, _, complete, inventory_complete) = parse_rels("word", &obscured, &[], 100, &mut guard);
        assert!(!complete);
        assert!(!inventory_complete);

        // Character reference in the same extra attribute preserves OPC inventory certification.
        let charref = format!(
            r#"<Relationships xmlns="{rels_ns}"><Relationship Id="r1" Type="{rel_type}" Target="media/a.png" extra="&#x61;"/></Relationships>"#
        );
        let mut guard = ParseGuard::new(1000, 64);
        let (_, _, complete, inventory_complete) = parse_rels("word", &charref, &[], 100, &mut guard);
        assert!(complete);
        assert!(inventory_complete);
    }

    #[test]
    fn content_types_obscured_partname_does_not_fall_through_to_extension_and_preserves_dups() {
        let xml = concat!(
            r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">"#,
            r#"<Override PartName="&p;" Extension="/word/document.xml" ContentType="application/xml"/>"#,
            r#"<Override Extension="/word/second.xml" PartName="&p;" ContentType="application/xml"/>"#,
            r#"<Override PartName="/word/mixed.xml" ContentType="application/xml"/>"#,
            r#"<Override PartName="/word/mixed.xml" ContentType="&ct;"/>"#,
            r#"</Types>"#,
        );
        let mut ct = ContentTypes::default();
        let mut guard = ParseGuard::new(1000, 64);
        let capped = parse_content_types(xml, &mut ct, 100, &mut guard);
        assert!(!capped);
        assert!(ct.incomplete);

        // Obscured PartName never binds the Extension attribute's value in either lookup.
        assert_eq!(ct.of_value("word/document.xml"), None);
        assert_eq!(ct.of("word/document.xml"), None);
        assert_eq!(ct.of_value("word/second.xml"), None);
        assert_eq!(ct.of("word/second.xml"), None);

        // An obscured duplicate does not overwrite an operative Override or add a duplicate error.
        assert_eq!(ct.of_value("word/mixed.xml"), Some(&AttrValue::Clean("application/xml".to_string())));
        assert_eq!(ct.of("word/mixed.xml"), Some("application/xml"));
        assert!(ct.dup_overrides.is_empty());
    }

    fn build_test_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
        use std::io::Write;
        let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
        for (name, data) in entries {
            assert!(writer.start_file(*name, opts).is_ok());
            assert!(writer.write_all(data).is_ok());
        }
        writer.finish().map(Cursor::into_inner).unwrap_or_default()
    }

    fn load_doc_rels(doc_rels: &str, limits: crate::Limits) -> Option<RelsPart> {
        let ct = format!(
            concat!(
                r#"<?xml version="1.0" encoding="UTF-8"?>"#,
                r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">"#,
                r#"<Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>"#,
                r#"<Default Extension="xml" ContentType="application/xml"/>"#,
                r#"<Override PartName="/word/document.xml" ContentType="{main}"/>"#,
                r#"</Types>"#,
            ),
            main = MAIN_CONTENT_TYPE,
        );
        let root_rels = concat!(
            r#"<?xml version="1.0" encoding="UTF-8"?>"#,
            r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">"#,
            r#"<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>"#,
            r#"</Relationships>"#,
        );
        let doc_xml = r#"<?xml version="1.0" encoding="UTF-8"?><w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body/></w:document>"#;
        let zip_bytes = build_test_zip(&[
            ("[Content_Types].xml", ct.as_bytes()),
            ("_rels/.rels", root_rels.as_bytes()),
            ("word/document.xml", doc_xml.as_bytes()),
            ("word/_rels/document.xml.rels", doc_rels.as_bytes()),
        ]);
        let mut acc = Acc::with_limits(limits);
        let pkg = load(&zip_bytes, &mut acc)?;
        pkg.rels.into_iter().find(|r| r.name == "word/_rels/document.xml.rels")
    }

    #[test]
    fn load_rels_monotonic_cursor_bounds_many_substitutions_and_literals() {
        let rels_ns = "http://schemas.openxmlformats.org/package/2006/relationships";
        let rel_type = "http://schemas.openxmlformats.org/officeDocument/2006/relationships/image";
        // 400 disjoint substitutions (`&sp;` separated by a literal space so ranges stay distinct),
        // followed by a single entity supplying two Relationships, followed by 400 literal
        // Relationships. A quadratic scan would perform >160,000 span checks; the monotonic cursor
        // charges O(spans + events) and stays well inside `events: 1500`.
        let mut body = String::new();
        for _ in 0..400 {
            body.push_str("&sp; ");
        }
        body.push_str("&pair;");
        for i in 0..400 {
            body.push_str(&format!(r#"<Relationship Id="rL{i}" Type="{rel_type}" Target="media/l{i}.png"/>"#));
        }
        let doc_rels = format!(
            concat!(
                r#"<!DOCTYPE Relationships ["#,
                r#"<!ENTITY sp " ">"#,
                r#"<!ENTITY pair '<Relationship Id="rP1" Type="{ty}" Target="media/p1.png"/><Relationship Id="rP2" Type="{ty}" Target="media/p2.png"/>'>"#,
                r#"]>"#,
                r#"<Relationships xmlns="{ns}">{body}</Relationships>"#,
            ),
            ns = rels_ns,
            ty = rel_type,
            body = body,
        );

        let rp = load_doc_rels(&doc_rels, crate::Limits { events: 1500, ..crate::Limits::default() });
        assert!(rp.is_some(), "expected word/_rels/document.xml.rels");
        let Some(rp) = rp else { return };
        assert!(!rp.incomplete, "O(spans + events) walk must complete within 1500 event budget");
        assert_eq!(rp.rels.len(), 402);

        // Both elements from `&pair;` share one substituted range and both remain tainted.
        for pair_idx in [0, 1] {
            assert!(rp.rels[pair_idx].target_value().is_some_and(AttrValue::is_obscured), "pair[{pair_idx}] must be GENERAL_ENTITY tainted");
            assert_eq!(rp.rels[pair_idx].target_mode(), &RelTargetMode::Unknown);
            assert_eq!(rp.rels[pair_idx].target_abs_operative(), None);
        }
        // All 400 following literal declarations stay Clean and operative.
        assert_eq!(rp.rels[2].target_abs_operative(), Some("word/media/l0.png"));
        assert_eq!(rp.rels[401].target_abs_operative(), Some("word/media/l399.png"));

        // Proves the event budget actually charges span matching work: 400 prior spans + 1 literal
        // element only produces ~5 XML events, yet exceeds a 200-tick budget when spans are charged.
        let mut few_events_body = String::new();
        for _ in 0..400 {
            few_events_body.push_str("&sp; ");
        }
        few_events_body.push_str(&format!(r#"<Relationship Id="rOnly" Type="{rel_type}" Target="media/only.png"/>"#));
        let few_events_rels =
            format!(r#"<!DOCTYPE Relationships [<!ENTITY sp " ">]><Relationships xmlns="{rels_ns}">{few_events_body}</Relationships>"#);
        let tight_rp = load_doc_rels(&few_events_rels, crate::Limits { events: 200, ..crate::Limits::default() });
        assert!(tight_rp.is_some_and(|r| r.incomplete && r.rels.is_empty()), "event budget must charge provenance span cursor work");
    }

    #[test]
    fn load_rels_withholds_omitted_or_unreadable_required_attributes() {
        let rels_ns = "http://schemas.openxmlformats.org/package/2006/relationships";
        let rel_type = "http://schemas.openxmlformats.org/officeDocument/2006/relationships/image";

        // ATTLIST default for omitted Target with explicit TargetMode="Internal":
        // operative view must withhold (None), never fabricate Clean("") or resolve to "word".
        let omitted_target_attlist = format!(
            concat!(
                r#"<!DOCTYPE Relationships [<!ATTLIST Relationship Target CDATA "media/real.png">]>"#,
                r#"<Relationships xmlns="{ns}">"#,
                r#"<Relationship Id="rNoTarget" Type="{ty}" TargetMode="Internal"/>"#,
                r#"</Relationships>"#,
            ),
            ns = rels_ns,
            ty = rel_type,
        );
        let rp = load_doc_rels(&omitted_target_attlist, crate::Limits::default());
        assert!(rp.is_some());
        let Some(rp) = rp else { return };
        assert!(rp.incomplete);
        assert_eq!(rp.rels.len(), 1);
        assert_eq!(rp.rels[0].target_value(), None);
        assert_eq!(rp.rels[0].external_operative(), None);
        assert_eq!(rp.rels[0].target_abs_operative(), None);
        // Legacy path stays pinned.
        assert_eq!(rp.rels[0].target_abs_legacy(), Some("word"));

        // ATTLIST default for omitted Type with explicit Target and TargetMode="Internal":
        // kind_value() must be None and operative target must withhold.
        let omitted_type_attlist = format!(
            concat!(
                r#"<!DOCTYPE Relationships [<!ATTLIST Relationship Type CDATA "{ty}">]>"#,
                r#"<Relationships xmlns="{ns}">"#,
                r#"<Relationship Id="rNoType" Target="media/a.png" TargetMode="Internal"/>"#,
                r#"</Relationships>"#,
            ),
            ns = rels_ns,
            ty = rel_type,
        );
        let rp = load_doc_rels(&omitted_type_attlist, crate::Limits::default());
        assert!(rp.is_some());
        let Some(rp) = rp else { return };
        assert_eq!(rp.rels.len(), 1);
        assert_eq!(rp.rels[0].kind_value(), None);
        assert_eq!(rp.rels[0].external_operative(), None);
        assert_eq!(rp.rels[0].target_abs_operative(), None);

        // Even without a DOCTYPE, omitted Target is None (not Clean("")), while an explicitly
        // present empty Target="" stays Clean(""), and a malformed Type="&#0;" withholds.
        let plain = format!(
            concat!(
                r#"<Relationships xmlns="{ns}">"#,
                r#"<Relationship Id="rOmit" Type="{ty}" TargetMode="Internal"/>"#,
                r#"<Relationship Id="rEmpty" Type="{ty}" Target="" TargetMode="Internal"/>"#,
                r#"<Relationship Id="rBadType" Type="&#0;" Target="media/a.png" TargetMode="Internal"/>"#,
                r#"</Relationships>"#,
            ),
            ns = rels_ns,
            ty = rel_type,
        );
        let rp = load_doc_rels(&plain, crate::Limits::default());
        assert!(rp.is_some());
        let Some(rp) = rp else { return };
        assert_eq!(rp.rels.len(), 3);
        assert_eq!(rp.rels[0].target_value(), None);
        assert_eq!(rp.rels[0].target_abs_operative(), None);
        assert_eq!(rp.rels[1].target_value(), Some(&AttrValue::Clean(String::new())));
        assert_eq!(rp.rels[2].kind_value(), None);
        assert_eq!(rp.rels[2].target_abs_operative(), None);
    }

    #[test]
    fn load_rels_rejects_and_taints_substituted_container_markup() {
        let rels_ns = "http://schemas.openxmlformats.org/package/2006/relationships";
        let rel_type = "http://schemas.openxmlformats.org/officeDocument/2006/relationships/image";

        // Separate entity references supplying opening and closing Relationships tags around a
        // literal Relationship: unbalanced entity replacement markup must not certify the child.
        let split_container = format!(
            concat!(
                r#"<!DOCTYPE Relationships ["#,
                r#"<!ENTITY open '<Relationships xmlns="{ns}">'>"#,
                r#"<!ENTITY close '</Relationships>'>"#,
                r#"]>"#,
                r#"&open;<Relationship Id="rLit" Type="{ty}" Target="media/a.png"/>&close;"#,
            ),
            ns = rels_ns,
            ty = rel_type,
        );
        let rp = load_doc_rels(&split_container, crate::Limits::default());
        assert!(rp.is_some());
        let Some(rp) = rp else { return };
        assert!(rp.rels.is_empty(), "split substituted container must not certify a literal child");
        assert!(rp.incomplete);
        assert!(!rp.inventory_complete);

        // Unbalanced closing tag inside an entity closing a literal wrapper before a literal child
        // must also be rejected rather than elevating the child to depth 1.
        let unbalanced_wrapper = format!(
            concat!(
                r#"<!DOCTYPE Relationships [<!ENTITY close '</Wrapper>'>]>"#,
                r#"<Relationships xmlns="{ns}"><Wrapper>&close;"#,
                r#"<Relationship Id="rLit" Type="{ty}" Target="media/a.png"/>"#,
                r#"</Relationships>"#,
            ),
            ns = rels_ns,
            ty = rel_type,
        );
        let rp = load_doc_rels(&unbalanced_wrapper, crate::Limits::default());
        assert!(rp.is_some());
        let Some(rp) = rp else { return };
        assert!(rp.rels.is_empty(), "unbalanced wrapper-closing entity must not certify a child");
        assert!(rp.incomplete);

        // A balanced entity supplying the entire <Relationships> container still taints its child.
        let whole_container = format!(
            concat!(
                r#"<!DOCTYPE Relationships ["#,
                r#"<!ENTITY all '<Relationships xmlns="{ns}"><Relationship Id="rIn" Type="{ty}" Target="media/a.png"/></Relationships>'>"#,
                r#"]>&all;"#,
            ),
            ns = rels_ns,
            ty = rel_type,
        );
        let rp = load_doc_rels(&whole_container, crate::Limits::default());
        assert!(rp.is_some());
        let Some(rp) = rp else { return };
        assert_eq!(rp.rels.len(), 1);
        assert!(rp.rels[0].target_value().is_some_and(AttrValue::is_obscured));
        assert_eq!(rp.rels[0].target_mode(), &RelTargetMode::Unknown);
        assert_eq!(rp.rels[0].target_abs_operative(), None);

        // Defense-in-depth at `parse_rels`: even if a substituted span covers only the root start
        // tag while the child bytes are outside the span, `root_from_entity` taints the child.
        let open_tag = format!(r#"<Relationships xmlns="{rels_ns}">"#);
        let xml = format!(r#"{open_tag}<Relationship Id="rLit" Type="{rel_type}" Target="media/a.png"/></Relationships>"#);
        let mut guard = ParseGuard::new(1000, 64);
        let (rels, _, _, _) = parse_rels("word", &xml, &[(0, open_tag.len())], 100, &mut guard);
        assert_eq!(rels.len(), 1);
        assert_eq!(rels[0].id_value(), Some(&AttrValue::Escaped("rLit".to_string(), RefKindMask::GENERAL_ENTITY)));
        assert_eq!(rels[0].target_mode(), &RelTargetMode::Unknown);
        assert_eq!(rels[0].target_abs_operative(), None);
    }

    #[test]
    fn load_rels_withholds_dtd_normalized_and_unreadable_target_mode() {
        let rels_ns = "http://schemas.openxmlformats.org/package/2006/relationships";
        let rel_type = "http://schemas.openxmlformats.org/officeDocument/2006/relationships/image";

        // (a) DTD NMTOKEN normalization turns " External " / "&#x20;External&#x20;" / "\tExternal\n"
        // into "External" in Expat; operative view must withhold (Unknown), never deliver Internal.
        let nmtoken_rels = format!(
            concat!(
                r#"<!DOCTYPE Relationships [<!ATTLIST Relationship TargetMode NMTOKEN #IMPLIED Target NMTOKEN #IMPLIED>]>"#,
                r#"<Relationships xmlns="{ns}">"#,
                r#"<Relationship Id="rSpaced" Type="{ty}" Target="https://example.com/" TargetMode=" External "/>"#,
                r#"<Relationship Id="rCharSpaced" Type="{ty}" Target="https://example.com/" TargetMode="&#x20;External&#x20;"/>"#,
                "<Relationship Id=\"rRawTab\" Type=\"{ty}\" Target=\"https://example.com/\" TargetMode=\"\tExternal\n\"/>",
                r#"<Relationship Id="rSpacedTarget" Type="{ty}" Target=" media/a.png " TargetMode="Internal"/>"#,
                r#"<Relationship Id="rCleanExplicit" Type="{ty}" Target="https://example.com/" TargetMode="External"/>"#,
                r#"</Relationships>"#,
            ),
            ns = rels_ns,
            ty = rel_type,
        );
        let rp = load_doc_rels(&nmtoken_rels, crate::Limits::default());
        assert!(rp.is_some());
        let Some(rp) = rp else { return };
        assert_eq!(rp.rels.len(), 5);

        // " External ", "&#x20;External&#x20;", and literal "\tExternal\n" are DTD-normalized -> Unknown.
        for idx in [0, 1, 2] {
            assert_eq!(rp.rels[idx].target_mode(), &RelTargetMode::Unknown, "rels[{idx}] must withhold under NMTOKEN");
            assert_eq!(rp.rels[idx].external_operative(), None);
            assert_eq!(rp.rels[idx].target_abs_operative(), None);
        }
        // Spaced Target under unmodelled ATTLIST withholds target_value() and target_abs_operative().
        assert_eq!(rp.rels[3].target_value(), None);
        assert_eq!(rp.rels[3].external_operative(), None);
        assert_eq!(rp.rels[3].target_abs_operative(), None);
        // Clean explicit "External" (no leading/trailing/repeated spaces) stays operative External.
        assert_eq!(rp.rels[4].target_mode(), &RelTargetMode::Explicit(AttrValue::Clean("External".to_string())));
        assert_eq!(rp.rels[4].external_operative(), Some(true));
        assert_eq!(rp.rels[4].target_abs_operative(), None);

        // (b) No DOCTYPE: unquoted TargetMode or duplicate TargetMode causes attribute iterator
        // error; operative view must report Unknown and withhold, never DefaultInternal.
        let unquoted = format!(
            concat!(
                r#"<Relationships xmlns="{ns}">"#,
                r#"<Relationship Id="rUnq" Type="{ty}" Target="media/a.png" TargetMode=External/>"#,
                r#"<Relationship Id="rDup" Type="{ty}" Target="media/b.png" TargetMode="Internal" TargetMode="External"/>"#,
                r#"</Relationships>"#,
            ),
            ns = rels_ns,
            ty = rel_type,
        );
        let rp = load_doc_rels(&unquoted, crate::Limits::default());
        assert!(rp.is_some());
        let Some(rp) = rp else { return };
        assert_eq!(rp.rels.len(), 2);
        for idx in [0, 1] {
            assert_eq!(rp.rels[idx].target_mode(), &RelTargetMode::Unknown, "rels[{idx}] must not default internal");
            assert_eq!(rp.rels[idx].external_operative(), None);
            assert_eq!(rp.rels[idx].target_abs_operative(), None);
        }
    }

    #[test]
    fn load_content_types_withholds_default_on_rejected_unreadable_or_dtd_normalized_override() {
        let root_rels = concat!(
            r#"<?xml version="1.0" encoding="UTF-8"?>"#,
            r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">"#,
            r#"<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>"#,
            r#"</Relationships>"#,
        );
        let doc_xml = r#"<?xml version="1.0" encoding="UTF-8"?><w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body/></w:document>"#;

        let make_zip = |ct: &str| {
            build_test_zip(&[
                ("[Content_Types].xml", ct.as_bytes()),
                ("_rels/.rels", root_rels.as_bytes()),
                ("word/document.xml", doc_xml.as_bytes()),
            ])
        };

        // Reviewer probe: malformed PartName="&#0;" with extra Extension and xml Default must
        // keep ct.incomplete = true so neither of_value/of nor CT-MAIN-TYPE certifies the Default.
        let malformed_key_ct = format!(
            concat!(
                r#"<?xml version="1.0" encoding="UTF-8"?>"#,
                r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">"#,
                r#"<Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>"#,
                r#"<Default Extension="xml" ContentType="application/xml"/>"#,
                r#"<Override PartName="&#0;" Extension="/word/document.xml" ContentType="{main}"/>"#,
                r#"</Types>"#,
            ),
            main = MAIN_CONTENT_TYPE,
        );
        // Same shape with an unquoted PartName attribute (iterator error).
        let unquoted_key_ct = format!(
            concat!(
                r#"<?xml version="1.0" encoding="UTF-8"?>"#,
                r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">"#,
                r#"<Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>"#,
                r#"<Default Extension="xml" ContentType="application/xml"/>"#,
                r#"<Override PartName=/word/document.xml ContentType="{main}"/>"#,
                r#"</Types>"#,
            ),
            main = MAIN_CONTENT_TYPE,
        );
        // Malformed ContentType="&#0;" on Override must also mark manifest incomplete.
        let malformed_val_ct = concat!(
            r#"<?xml version="1.0" encoding="UTF-8"?>"#,
            r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">"#,
            r#"<Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>"#,
            r#"<Default Extension="xml" ContentType="application/xml"/>"#,
            r#"<Override PartName="/word/document.xml" ContentType="&#0;"/>"#,
            r#"</Types>"#,
        )
        .to_string();
        // Surface-audit sixth escape: DTD NMTOKEN normalization on Override/@ContentType must
        // never store an un-normalized Clean value or trigger CT-MAIN-TYPE.
        let dtd_norm_val_ct = format!(
            concat!(
                r#"<?xml version="1.0" encoding="UTF-8"?>"#,
                r#"<!DOCTYPE Types [<!ATTLIST Override ContentType NMTOKEN #IMPLIED>]>"#,
                r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">"#,
                r#"<Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>"#,
                r#"<Default Extension="xml" ContentType="application/xml"/>"#,
                r#"<Override PartName="/word/document.xml" ContentType=" {main} "/>"#,
                r#"</Types>"#,
            ),
            main = MAIN_CONTENT_TYPE,
        );

        for (label, ct_xml) in [
            ("malformed_key", malformed_key_ct),
            ("unquoted_key", unquoted_key_ct),
            ("malformed_val", malformed_val_ct),
            ("dtd_norm_val", dtd_norm_val_ct),
        ] {
            let zip_bytes = make_zip(&ct_xml);
            let mut acc = Acc::with_limits(crate::Limits::default());
            let pkg = load(&zip_bytes, &mut acc);
            assert!(pkg.is_some(), "{label}: package should load");
            let Some(pkg) = pkg else { continue };
            assert!(pkg.content_types.incomplete, "{label}: manifest must be marked incomplete");
            assert_eq!(pkg.content_types.of_value("word/document.xml"), None, "{label}: of_value must withhold");
            assert_eq!(pkg.content_types.of("word/document.xml"), None, "{label}: of must withhold");

            let report = crate::validate_bytes(&zip_bytes);
            assert!(
                !report.findings.iter().any(|f| f.rule == "CT-MAIN-TYPE"),
                "{label}: CT-MAIN-TYPE must not fire from Default over an unestablished Override: {report:?}"
            );
        }
    }
}
