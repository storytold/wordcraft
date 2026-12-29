//! Package model: bounded zip loading, content-type resolution, relationship parsing and the
//! reachability graph shared by the checks.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::io::{Cursor, Read};

use crate::xml::XmlReader;
use quick_xml::events::{BytesDecl, BytesStart, Event};
use quick_xml::name::{NamespaceResolver, PrefixDeclaration, ResolveResult};

use crate::Acc;
use crate::resolution::Resolution;
use crate::scan::ParseGuard;

/// The main document part's content type (ECMA-376 Part 1 §11.3.10).
pub(crate) const MAIN_CONTENT_TYPE: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml";
/// The template main-document content type (ECMA-376 Part 1 §11.3.10).
pub(crate) const TEMPLATE_MAIN_CONTENT_TYPE: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.template.main+xml";
/// The macro-enabled main-document content type (`.docm`), lowercased to match manifest identity normalization.
pub(crate) const MACRO_MAIN_CONTENT_TYPE: &str = "application/vnd.ms-word.document.macroenabled.main+xml";
/// The macro-enabled template main-document content type (`.dotm`), lowercased to match manifest identity normalization.
pub(crate) const MACRO_TEMPLATE_MAIN_CONTENT_TYPE: &str = "application/vnd.ms-word.template.macroenabled.main+xml";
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
/// The commentsExtended part's content type (lowercased for normalized matching).
pub(crate) const COMMENTS_EXTENDED_CONTENT_TYPE: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.commentsextended+xml";
/// The commentsIds part's content type (lowercased for normalized matching).
pub(crate) const COMMENTS_IDS_CONTENT_TYPE: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.commentsids+xml";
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
/// The font table part's content type (lowercased for normalized matching).
pub(crate) const FONT_TABLE_CONTENT_TYPE: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.fonttable+xml";
/// The theme part's content type.
pub(crate) const THEME_CONTENT_TYPE: &str = "application/vnd.openxmlformats-officedocument.theme+xml";
/// The glossary document part's content type.
pub(crate) const GLOSSARY_CONTENT_TYPE: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.document.glossary+xml";
/// The web-settings part's content type (ECMA-376 Part 1 §11.3.13; lowercased for normalized matching).
pub(crate) const WEB_SETTINGS_CONTENT_TYPE: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.websettings+xml";
/// The people part's content type (MS-DOCX; absent from ECMA-376 Part 1).
pub(crate) const PEOPLE_CONTENT_TYPE: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.people+xml";
/// The chart part's content type (ECMA-376 Part 1 §14.2.1).
pub(crate) const CHART_CONTENT_TYPE: &str = "application/vnd.openxmlformats-officedocument.drawingml.chart+xml";
/// The plain-XML content type a custom XML item and a bibliography part require
/// (ECMA-376 Part 1 §§15.2.5, 15.2.3).
pub(crate) const XML_CONTENT_TYPE: &str = "application/xml";
/// A custom-XML item-properties part's content type (lowercased for normalized matching).
pub(crate) const CUSTOM_XML_PROPS_CONTENT_TYPE: &str = "application/vnd.openxmlformats-officedocument.customxmlproperties+xml";
/// Standard spellings of the lowercased catalogue types above, for messages only: the lowercase
/// constants are comparison keys, but the standard writes these types in camelCase.
const CONTENT_TYPE_DISPLAY: &[(&str, &str)] = &[
    (COMMENTS_EXTENDED_CONTENT_TYPE, "application/vnd.openxmlformats-officedocument.wordprocessingml.commentsExtended+xml"),
    (COMMENTS_IDS_CONTENT_TYPE, "application/vnd.openxmlformats-officedocument.wordprocessingml.commentsIds+xml"),
    (FONT_TABLE_CONTENT_TYPE, "application/vnd.openxmlformats-officedocument.wordprocessingml.fontTable+xml"),
    (WEB_SETTINGS_CONTENT_TYPE, "application/vnd.openxmlformats-officedocument.wordprocessingml.webSettings+xml"),
    (CUSTOM_XML_PROPS_CONTENT_TYPE, "application/vnd.openxmlformats-officedocument.customXmlProperties+xml"),
];

/// The standard spelling of a catalogue content type's comparison key, for display in messages;
/// a type with no distinct spelling is returned as given.
pub(crate) fn display_content_type(key: &str) -> &str {
    CONTENT_TYPE_DISPLAY.iter().find(|(k, _)| *k == key).map_or(key, |(_, shown)| shown)
}
/// The custom document-properties part's content type (docProps/custom.xml).
pub(crate) const CUSTOM_PROPERTIES_CONTENT_TYPE: &str = "application/vnd.openxmlformats-officedocument.custom-properties+xml";
/// The OPC package-level core-properties relationship type (ECMA-376 Part 2 §11.1).
pub(crate) const CORE_PROPERTIES_REL_TYPE: &str = "http://schemas.openxmlformats.org/package/2006/relationships/metadata/core-properties";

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

/// One validated manifest entry: the normalized content-type string (`type/subtype` lowercased,
/// `;...` parameters preserved verbatim) and whether its essence denotes XML (`+xml`, `text/xml`,
/// or `application/xml`), computed once at parse time.
struct ContentTypeEntry {
    value: String,
    is_xml: bool,
}

/// `[Content_Types].xml`: Override by part name, else Default by extension (both case-insensitive).
/// Recorded content-type values have their `type/subtype` essence lowercased once at parse time
/// while preserving any `;...` parameter text verbatim.
/// Duplicate declarations are recorded too, for `CT-DUP-DEFAULT`/`CT-DUP-OVERRIDE`.
#[derive(Default)]
pub(crate) struct ContentTypes {
    overrides: HashMap<String, ContentTypeEntry>,
    /// Every (normalized) value declared by an Override for a part name, including conflicting
    /// ones: a conflicted declaration may still carry a type a lookup asks for.
    override_values: HashMap<String, HashSet<String>>,
    /// Later declarations were not examined; absence and Default fallbacks are unestablished.
    pub incomplete: bool,
    defaults: HashMap<String, ContentTypeEntry>,
    /// Every (normalized) value declared by a Default for an extension, including conflicting ones.
    default_values: HashMap<String, HashSet<String>>,
    /// Extensions with more than one Default entry (lowercased).
    pub dup_defaults: BTreeSet<String>,
    /// Part names with more than one Override entry (lowercased, leading `/` stripped).
    pub dup_overrides: BTreeSet<String>,
}

impl ContentTypes {
    /// Shared effective-entry lookup: Override by part name, else Default by extension when complete.
    fn entry(&self, part: &str) -> Option<&ContentTypeEntry> {
        observation_contract! {
            rules: "-";
            collections: "field.defaults*1,field.incomplete*1,field.overrides*1";
            scope: "source-local bounded extraction; no implicit document owner";
            loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
            fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
            package_loss: "independent";
        }

        let part = part.trim_start_matches('/').to_ascii_lowercase();
        if let Some(entry) = self.overrides.get(&part) {
            return Some(entry);
        }
        // An unexamined Override can supersede any recorded Default.
        if self.incomplete {
            return None;
        }
        let ext = part.rsplit_once('.').map(|(_, e)| e)?;
        self.defaults.get(ext)
    }

    /// The effective content type of `part` (a package path, leading `/` ignored).
    pub fn of(&self, part: &str) -> Option<&str> {
        self.entry(part).map(|e| e.value.as_str())
    }

    /// Whether the effective content type of `part` denotes XML (`+xml`, `text/xml`, or
    /// `application/xml`), using the flag precomputed when the manifest entry was recorded.
    pub fn of_is_xml(&self, part: &str) -> bool {
        self.entry(part).is_some_and(|e| e.is_xml)
    }

    /// Whether `ct` is among the values declared for `part`'s selecting
    /// declaration (its Override when one exists, else the Default for its
    /// extension), even when those declarations conflict: a conflicted
    /// candidate may still carry the requested type, so absence must not be
    /// concluded from it.
    pub fn could_be(&self, part: &str, ct: &str) -> bool {
        observation_contract! {
            rules: "-";
            collections: "field.default_values*1,field.incomplete*1,field.override_values*1";
            scope: "declared content type candidates for one package part";
            loss: "unexamined content-type declarations";
            fallback: "withhold absence conclusions that require an established effective type";
            package_loss: "independent";
        }

        let part = part.trim_start_matches('/').to_ascii_lowercase();
        if let Some(values) = self.override_values.get(&part) {
            return values.contains(ct);
        }
        // An unexamined Override can supersede any recorded Default, so on
        // an incomplete manifest a Default makes nothing possible either
        // (mirroring `of`): the unknown is unexamined discovery, not a
        // conflict among declarations that were never fully read.
        if self.incomplete {
            return false;
        }
        let Some(ext) = part.rsplit_once('.').map(|(_, e)| e) else { return false };
        self.default_values.get(ext).is_some_and(|values| values.contains(ct))
    }

    /// Whether `ct` is the ESTABLISHED content type of `part`: every value
    /// its selecting declaration carries (its Override when one exists, else
    /// the Default for its extension) is `ct`. A declaration whose values
    /// disagree establishes no type, however the last-wins [`ContentTypes::of`]
    /// happens to land; identical duplicates agree. Defaults are not
    /// consulted on an incomplete manifest, mirroring `of`: an unexamined
    /// Override can supersede any recorded Default.
    pub fn established(&self, part: &str, ct: &str) -> bool {
        observation_contract! {
            rules: "-";
            collections: "field.default_values*1,field.incomplete*1,field.override_values*1";
            scope: "declared content type candidates for one package part";
            loss: "unexamined content-type declarations or disagreeing selecting values";
            fallback: "withhold roles and grades that require a unique effective type";
            package_loss: "independent";
        }

        let part = part.trim_start_matches('/').to_ascii_lowercase();
        if let Some(values) = self.override_values.get(&part) {
            return values.len() == 1 && values.contains(ct);
        }
        if self.incomplete {
            return false;
        }
        let Some(ext) = part.rsplit_once('.').map(|(_, e)| e) else { return false };
        self.default_values.get(ext).is_some_and(|values| values.len() == 1 && values.contains(ct))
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

/// Explicit or defaulted `TargetMode` on an OPC `<Relationship>` element (ECMA-376 Part 2 §9.3,
/// Annex D.4 `ST_TargetMode`: exact case-sensitive spellings `Internal` and `External`).
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum TargetMode {
    /// Omitted `TargetMode` or exact `TargetMode="Internal"`.
    Internal,
    /// Exact `TargetMode="External"`.
    External,
    /// Present `TargetMode` attribute with any other spelling (empty, case variant, or unrecognized).
    Invalid,
}

/// One relationship.
pub(crate) struct Rel {
    pub id: crate::scan::RelId,
    pub kind: String,
    pub role: RelationKind,
    /// Resolved package path for internal targets; `None` for external ones.
    pub target_abs: Option<String>,
    /// The same path as `target_abs`, but as spelled in the relationship (percent-escapes kept);
    /// `None` for external targets. Matched against stored entry names, which are never decoded.
    pub target_spelled: Option<String>,
    pub external: bool,
    pub target_mode: TargetMode,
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

/// Non-directory entry lookup slot: first matching index preserves existing first-wins
/// resolution while `unique` records whether only one non-directory entry matches case-insensitively.
#[derive(Clone, Copy)]
struct EntrySlot {
    first: usize,
    unique: bool,
}

/// Case-insensitive `.rels` part lookup preserving declaration order for both first-wins
/// lookups and live completeness checks across every matching record.
enum RelIndices {
    One(usize),
    Many(Vec<usize>),
}

impl RelIndices {
    fn first(&self) -> usize {
        observation_contract! {
            rules: "-";
            collections: "field.first*1";
            scope: "first declaration index stored in a RelIndices bucket";
            loss: "none";
            fallback: "returns 0 only if a Many bucket were ever empty (never constructed)";
            package_loss: "independent";
        }

        match self {
            Self::One(i) => *i,
            Self::Many(indices) => indices.first().copied().unwrap_or(0),
        }
    }

    fn any(&self, mut predicate: impl FnMut(usize) -> bool) -> bool {
        match self {
            Self::One(i) => predicate(*i),
            Self::Many(indices) => indices.iter().copied().any(predicate),
        }
    }
}

/// Everything loaded from a package once.
pub(crate) struct Package {
    pub entries: Vec<Entry>,
    /// Case-insensitive index of non-directory entries in `entries`, built once at load time.
    entry_index: HashMap<String, EntrySlot>,
    /// Decoded, leading-slash-trimmed names with unexamined competing records.
    pub collapsed_names: HashSet<String>,
    /// Lowercased view of `collapsed_names`, populated only when `collapsed_names` is non-empty.
    collapsed_names_lower: HashSet<String>,
    pub content_types: ContentTypes,
    pub content_types_present: bool,
    pub rels: Vec<RelsPart>,
    /// Case-insensitive index of `rels` by part name, built once at load time.
    rels_index: HashMap<String, RelIndices>,
    pub main: Resolution<String>,
    /// The uniquely selected glossary, from the main document's relationships or content type.
    pub glossary: Resolution<String>,
    /// Competing document roots leave owner-dependent checks without an established scope.
    pub roots_ambiguous: bool,
    /// Lowercased names of parts reachable from the package root.
    pub reachable: HashSet<String>,
    /// Leading-slash-trimmed view of `reachable`, populated only when any entry starts with `/`.
    pub reachable_trimmed: HashSet<String>,
    /// Lowercased names of the non-directory entries, for single-lookup existence checks.
    pub entry_names: HashSet<String>,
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

#[cfg(test)]
impl Package {
    /// Rebuild `entry_index` after a test mutates `entries` in place (e.g. `retain`).
    pub(crate) fn rebuild_entry_index(&mut self) {
        observation_contract! {
            rules: "-";
            collections: "field.entries*1,field.entry_index*1";
            scope: "test-only refresh after in-place entry mutation";
            loss: "none beyond the underlying entries vector";
            fallback: "rebuilds the exact same index as package::load";
            package_loss: "independent";
        }

        self.entry_index = build_entry_index(&self.entries);
    }
}

fn build_entry_index(entries: &[Entry]) -> HashMap<String, EntrySlot> {
    observation_contract! {
        rules: "-";
        collections: "type.HashMap*3";
        scope: "internal once-per-package case-insensitive index of non-directory entries";
        loss: "raw entries may be an examined prefix";
        fallback: "callers retain Package completeness flags; missing key is never established absence by itself";
        package_loss: "independent";
    }

    let mut index: HashMap<String, EntrySlot> = HashMap::new();
    for (i, e) in entries.iter().enumerate() {
        if e.is_dir {
            continue;
        }
        let key = e.name.to_ascii_lowercase();
        index.entry(key).and_modify(|slot| slot.unique = false).or_insert(EntrySlot { first: i, unique: true });
    }
    index
}

fn build_rels_index(rels: &[RelsPart]) -> HashMap<String, RelIndices> {
    observation_contract! {
        rules: "-";
        collections: "type.HashMap*3";
        scope: "internal once-per-package case-insensitive index of parsed relationships parts";
        loss: "none beyond the underlying rels slice";
        fallback: "declaration order preserved for first-wins lookups and all matching records checked for completeness";
        package_loss: "independent";
    }

    let mut index: HashMap<String, RelIndices> = HashMap::new();
    for (i, rp) in rels.iter().enumerate() {
        let key = rp.name.to_ascii_lowercase();
        match index.entry(key) {
            std::collections::hash_map::Entry::Vacant(slot) => {
                slot.insert(RelIndices::One(i));
            }
            std::collections::hash_map::Entry::Occupied(mut slot) => match slot.get_mut() {
                RelIndices::One(first) => {
                    let first = *first;
                    *slot.get_mut() = RelIndices::Many(vec![first, i]);
                }
                RelIndices::Many(indices) => indices.push(i),
            },
        }
    }
    index
}

fn build_collapsed_names_lower(collapsed_names: &HashSet<String>) -> HashSet<String> {
    observation_contract! {
        rules: "-";
        collections: "type.HashSet*3";
        scope: "internal once-per-package lowercased view of collapsed_names";
        loss: "none beyond collapsed_names";
        fallback: "empty when collapsed_names is empty";
        package_loss: "independent";
    }

    if collapsed_names.is_empty() { HashSet::new() } else { collapsed_names.iter().map(|name| name.to_ascii_lowercase()).collect() }
}

fn build_reachable_trimmed(reachable: &HashSet<String>) -> HashSet<String> {
    observation_contract! {
        rules: "-";
        collections: "type.HashSet*3";
        scope: "internal once-per-package leading-slash-trimmed view of reachable";
        loss: "none beyond reachable";
        fallback: "empty unless reachable holds a leading-slash spelling";
        package_loss: "independent";
    }

    if reachable.iter().any(|name| name.starts_with('/')) {
        reachable.iter().map(|name| name.trim_start_matches('/').to_string()).collect()
    } else {
        HashSet::new()
    }
}

/// Is the input a compound file holding a complete `EncryptedPackage` stream (an encrypted package:
/// password-protected or rights-managed)? A file cut short can still open as a compound file, but it
/// is damage. So the stream must be there in full, and so must `EncryptionInfo` when present (a
/// rights-managed package has none). Any error means "not known to be encrypted". Streams are walked
/// into a sink, never allocated; `craft_cfb` bounds every chain by the input's length.
fn is_encrypted_package(bytes: &[u8]) -> bool {
    observation_contract! {
        rules: "-";
        collections: "field.bytes*1";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }
    let Ok(cf) = craft_cfb::CompoundFile::open(bytes) else {
        return false;
    };
    // `craft_cfb` opens a file cut inside its directory, without the entries after the cut, which
    // could include `EncryptionInfo`. Without the partial last sector, such a file no longer opens.
    // A last sector of whole directory entries (128 bytes) may be one its writer did not pad, or a
    // cut between two entries. `craft_cfb` ignores a link to a missing entry, so pad the sector with
    // zeros: a lost entry that is still linked then reads as one linking to the root, and the open fails.
    const ENTRY: usize = 128;
    let sector = cf.sector_size();
    let last = bytes.len() % sector;
    let opens = |b: &[u8]| craft_cfb::CompoundFile::open(b).is_ok();
    let directory_whole = last == 0
        || bytes.get(..bytes.len() - last).is_some_and(opens)
        || (last.is_multiple_of(ENTRY) && opens(&[bytes, &vec![0; sector - last]].concat()));
    let complete = |name: &str, least: u64| {
        let stream = cf.find(name).ok().and_then(|id| Some((id, cf.entry(id)?.size)));
        stream.is_some_and(|(id, size)| size >= least && cf.copy_stream_range(id, 0, size, std::io::sink()).is_ok())
    };
    // An `EncryptedPackage` starts with the size of what it holds, 8 bytes.
    directory_whole && complete("EncryptedPackage", 8) && (cf.find("EncryptionInfo").is_err() || complete("EncryptionInfo", 0))
}

/// Report an input that is not a readable zip: an encrypted package is only unexamined
/// (Incomplete), anything else is `PKG-NOT-ZIP`.
fn report_not_zip(bytes: &[u8], acc: &mut Acc) {
    observation_contract! {
        rules: "PKG-NOT-ZIP";
        collections: "-";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }
    if is_encrypted_package(bytes) {
        acc.note("the file is encrypted (an encrypted package); its contents were not examined".to_string());
        acc.set_incomplete();
        return;
    }
    acc.add(&crate::PKG_NOT_ZIP, None, "the input is not a readable zip archive".to_string());
}

/// Whether any `_rels/.rels` (case-insensitive) entry was blanked as an exact duplicate inside a
/// case-colliding group while reading the archive.
#[derive(Clone, PartialEq, Eq)]
enum PackageRelsBlanking {
    None,
    /// At least one `_rels/.rels` exact entry name (sorted, deduplicated) was blanked while
    /// another spelling in the case group was attempted.
    Partial(Vec<String>),
    /// Every `_rels/.rels` spelling in the examined entry prefix was blanked.
    All,
}

/// Everything read from the archive once, before any name is resolved.
pub(crate) struct ReadPackage {
    pub entries: Vec<Entry>,
    collapsed_names: HashSet<String>,
    entries_truncated: bool,
    unknown_unreadable: bool,
    directory_truncated: bool,
    package_rels_blanking: PackageRelsBlanking,
}

/// Load a zip into the package model. Returns `None` only when the input is not a readable zip
/// (after a `PKG-NOT-ZIP` finding, or a coverage note for an encrypted package): every
/// other problem becomes a finding or a coverage note.
#[cfg(test)]
pub(crate) fn load(bytes: &[u8], acc: &mut Acc) -> Option<Package> {
    let read = read(bytes, acc)?;
    Some(assemble(read, acc))
}

/// Visit order for the examined entry prefix: archive order when no non-directory names collide by
/// ASCII case; otherwise the whole examined prefix (`0..limit`) is sorted by ASCII-folded trimmed
/// name (so folded-name order decides read order and `total_bytes`/finding/note budget skips for
/// unrelated entries too). Within a colliding group, the canonical manifest spelling
/// `[Content_Types].xml` ranks first and remaining names sort descending by trimmed and raw
/// spelling (so `word/footnotes.xml` precedes `word/Footnotes.xml` and `word/x` precedes
/// `/word/x`), while entries sharing a non-colliding folded key keep their relative archive order
/// via stable sort.
fn read_order(zip: &zip::ZipArchive<Cursor<&[u8]>>, limit: usize) -> (Vec<usize>, HashSet<String>) {
    observation_contract! {
        rules: "-";
        collections: "type.HashMap*2,type.HashSet*2,type.Vec*2";
        scope: "examined entry prefix visit order; no absence is concluded";
        loss: "raw entries may be an examined prefix";
        fallback: "non-colliding archives keep archive order; colliding archives sort the whole examined prefix by folded name, with [Content_Types].xml first in its group, colliding spellings in fixed order, and non-colliding folded-key ties in relative archive order";
        package_loss: "independent";
    }

    let mut order: Vec<usize> = (0..limit).collect();
    let mut seen: HashMap<String, &str> = HashMap::new();
    let mut collided = HashSet::new();
    for i in 0..limit {
        let Some(name) = zip.name_for_index(i).map(|n| n.trim_start_matches('/')) else { continue };
        if name.ends_with('/') {
            continue;
        }
        let key = name.to_ascii_lowercase();
        if *seen.entry(key.clone()).or_insert(name) != name {
            collided.insert(key);
        }
    }
    if !collided.is_empty() {
        order.sort_by_cached_key(|&i| {
            let raw = zip.name_for_index(i).unwrap_or("");
            let trimmed = raw.trim_start_matches('/');
            let key = trimmed.to_ascii_lowercase();
            let spelling =
                collided.contains(&key).then(|| (trimmed != "[Content_Types].xml", std::cmp::Reverse((trimmed.to_string(), raw.to_string()))));
            (key, spelling)
        });
    }
    (order, collided)
}

/// Exact decoded entry names that appear more than once in the examined central-directory prefix
/// and belong to a case-colliding group. Because the zip reader retains whichever copy appeared
/// last, these bodies depend on archive order and are treated as unavailable.
fn unstable_collided_names(dir: &CentralDirectory, collided_names: &HashSet<String>) -> HashSet<String> {
    observation_contract! {
        rules: "-";
        collections: "field.decoded_names*1,type.HashMap*2,type.HashSet*3";
        scope: "examined central-directory prefix exact duplicates inside case-colliding groups";
        loss: "raw central directory may be truncated";
        fallback: "only proven prefix duplicates are marked unstable; directory checks handle truncation or disagreement";
        package_loss: "independent";
    }

    if collided_names.is_empty() {
        return HashSet::new();
    }
    let mut counts: HashMap<&str, usize> = HashMap::new();
    for name in &dir.decoded_names {
        *counts.entry(name.as_str()).or_default() += 1;
    }
    counts
        .into_iter()
        .filter(|(name, count)| *count > 1 && collided_names.contains(&name.trim_start_matches('/').to_ascii_lowercase()))
        .map(|(name, _)| name.to_string())
        .collect()
}

/// Read the archive entries and run package-directory checks (`PKG-NOT-ZIP`, `PKG-DUP-ENTRY`,
/// `PKG-CASE-COLLISION`) before resolving any part name.
pub(crate) fn read(bytes: &[u8], acc: &mut Acc) -> Option<ReadPackage> {
    observation_contract! {
        rules: "PKG-NOT-ZIP";
        collections: "field.entries*5,type.HashMap*2,type.HashSet*2,type.Vec*3";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    acc.ran("PKG-NOT-ZIP");
    let Ok(mut zip) = zip::ZipArchive::new(Cursor::new(bytes)) else {
        report_not_zip(bytes, acc);
        return None;
    };
    let limits = acc.limits;
    let entries_truncated = zip.len() > limits.entries;
    if entries_truncated {
        acc.note(format!("the archive declares {} entries; only the first {} were examined", zip.len(), limits.entries));
        acc.set_incomplete();
    }
    let limit = zip.len().min(limits.entries);
    let (order, collided_names) = read_order(&zip, limit);
    let collided = !collided_names.is_empty();
    let prechecked_cd = if collided {
        // Verify the central directory before opening entries on colliding archives so an
        // unparseable or disputed directory cannot leak survivor-specific read notes from the
        // reader's last-duplicate slot before returning Incomplete.
        let (cd, directory_disagreement) = reader_checked_directory(bytes, &zip, limits.entries, acc);
        if directory_disagreement {
            acc.note("the selected entry bodies were not checked because their directory identities could not be established".to_string());
            acc.set_unknown_unreadable();
            acc.set_incomplete();
            return None;
        }
        Some(cd)
    } else {
        None
    };
    let unstable = prechecked_cd.as_ref().and_then(Option::as_ref).map(|dir| unstable_collided_names(dir, &collided_names)).unwrap_or_default();
    let mut entries = Vec::new();
    let mut blanked_by_trimmed: HashMap<String, Vec<String>> = HashMap::new();
    let mut attempted_trimmed: HashSet<String> = HashSet::new();
    let mut total: u64 = 0;
    // Set when an entry that failed to open could not be named at all. Its identity is unknown, so
    // nothing can be concluded about what is absent from the package while it is set.
    let mut unknown_unreadable = false;
    for i in order {
        if let Some(raw) = zip.name_for_index(i).filter(|name| unstable.contains(*name)) {
            let trimmed = raw.trim_start_matches('/').to_string();
            blanked_by_trimmed.entry(trimmed.clone()).or_default().push(raw.to_string());
            acc.set_incomplete();
            entries.push(blank_entry(trimmed, raw.ends_with(['/', '\\'])));
            continue;
        }
        // The identity is read before opening: `by_index` holds a mutable borrow of the archive for
        // the whole match, so the name must be cloned first. Both come from the same table, keyed by
        // the same index, so the recovered name can never disagree with the entry that failed.
        let name = zip.name_for_index(i).map(|n| n.trim_start_matches('/').to_string());
        if !unstable.is_empty()
            && let Some(trimmed) = &name
        {
            attempted_trimmed.insert(trimmed.clone());
        }
        let mut f = match zip.by_index(i) {
            Ok(f) => f,
            Err(_) => {
                let described = match &name {
                    Some(n) if collided => format!("entry ({n})"),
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

    let cd = if let Some(cd) = prechecked_cd {
        cd
    } else {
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
        cd
    };
    let directory_truncated = cd.as_ref().is_none_or(|dir| dir.truncated);
    let (collapsed_names, unexplained) = check_duplicate_entries(cd.as_ref(), zip.len(), &blanked_by_trimmed, &attempted_trimmed, acc);
    unknown_unreadable |= unexplained;
    if unknown_unreadable {
        acc.set_unknown_unreadable();
    }
    check_case_collisions(cd.as_ref(), &entries, acc);
    let package_rels_blanking = package_rels_blanking(&blanked_by_trimmed, &attempted_trimmed);
    Some(ReadPackage { entries, collapsed_names, entries_truncated, unknown_unreadable, directory_truncated, package_rels_blanking })
}

/// Resolve manifest, relationships, alignment, root parts, reachability, and lookup indexes over
/// the already-read entries in their current order.
pub(crate) fn assemble(read: ReadPackage, acc: &mut Acc) -> Package {
    observation_contract! {
        rules: "PKG-NO-CONTENT-TYPES,PKG-NO-MAIN";
        collections: "field.bytes*1,field.collapsed_names*1,field.entries*3,field.incomplete*6,field.rels*1,parser.parse_content_types*1";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "PKG-NO-CONTENT-TYPES,PKG-NO-MAIN";
    }

    let mut entries = read.entries;
    let collapsed_names = read.collapsed_names;
    let entries_truncated = read.entries_truncated;
    let unknown_unreadable = read.unknown_unreadable;
    let directory_truncated = read.directory_truncated;
    let limits = acc.limits;

    let ct_at = entries.iter().position(|e| !e.is_dir && e.name.eq_ignore_ascii_case("[Content_Types].xml"));
    acc.ran("PKG-NO-CONTENT-TYPES");
    let content_types_present = ct_at.is_some();
    // The archive suffix may hold the manifest; a prefix cannot establish its absence.
    if !content_types_present && !entries_truncated {
        acc.add(
            &crate::PKG_NO_CONTENT_TYPES,
            None,
            "the package has no [Content_Types].xml part, so part content types cannot be resolved".to_string(),
        );
    }
    let mut content_types = ContentTypes { incomplete: !content_types_present && entries_truncated, ..ContentTypes::default() };
    let mut ct_guard = ParseGuard::new(limits.events, limits.depth);
    if let Some(e) = ct_at.and_then(|i| entries.get(i))
        && let Some(text) = &e.decoded
        && parse_content_types(text, &mut content_types, limits.entries, &mut ct_guard)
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

    content_types.incomplete |= ct_at.and_then(|i| entries.get(i)).is_some_and(|e| e.content_unavailable);
    if content_types.incomplete {
        // Parser errors suppress manifest-dependent checks just as budget stops do.
        acc.note("[Content_Types].xml declarations were not fully examined; dependent absence checks were skipped".to_string());
        acc.set_incomplete();
    }

    let mut rels = load_rels(&entries, acc);
    align_targets_with_entries(&entries, &mut rels, !entries_truncated && !unknown_unreadable);

    // Classify XML parts once (J4) and decode every classified part, whichever its file name, so a
    // supporting or story part with an unconventional name still has its checks run (H5). The
    // classification is content type (+xml / text/xml / the rels type) OR a recognised relationship
    // role.
    let package_rels = rels
        .iter()
        .filter(|r| r.name.eq_ignore_ascii_case("_rels/.rels"))
        .find(|r| r.incomplete)
        .or_else(|| rels.iter().find(|r| r.name.eq_ignore_ascii_case("_rels/.rels")));
    let package_rels_unavailable = entries.iter().any(|e| !e.is_dir && e.name.eq_ignore_ascii_case("_rels/.rels") && e.content_unavailable);
    let discovery_complete = !entries_truncated
        && !unknown_unreadable
        && !directory_truncated
        && !package_rels_unavailable
        && !package_rels.is_some_and(|rp| rp.incomplete);
    let xml_parts = classified_xml_parts(&entries, &content_types, &rels, discovery_complete);
    for e in entries.iter_mut().filter(|e| !e.is_dir) {
        if e.decoded.is_some() || e.decode_error.is_some() || e.bytes.is_none() {
            continue;
        }
        if xml_parts.contains(&e.name.to_ascii_lowercase()) {
            decode_entry(e);
        }
    }

    acc.ran("PKG-NO-MAIN");
    let package_rels_collapsed = collapsed_names.iter().any(|name| name.eq_ignore_ascii_case("_rels/.rels"));
    let main_ambiguous = package_rels_collapsed
        || competing_targets(rels.iter().filter(|r| r.name.eq_ignore_ascii_case("_rels/.rels")), is_office_document_relationship);
    let main_loss = package_rels_main_loss(package_rels_collapsed, &read.package_rels_blanking, main_ambiguous);
    if let Some(note) = main_loss {
        acc.note(note);
        acc.set_incomplete();
    }
    let main = rels
        .iter()
        .filter(|r| r.name.eq_ignore_ascii_case("_rels/.rels"))
        .flat_map(|rp| rp.rels.iter())
        .find(|r| !r.external && is_office_document_relationship(&r.kind))
        .and_then(|r| r.target_abs.as_deref())
        .and_then(|t| canonical(&entries, t));
    let main = main_selection(main, package_rels_collapsed, main_ambiguous, discovery_complete);
    if matches!(main, Resolution::Absent) {
        acc.add(&crate::PKG_NO_MAIN, None, no_main_message(&rels));
    }
    let main_name = match &main {
        Resolution::One(name) => Some(name.as_str()),
        Resolution::Absent | Resolution::Ambiguous(_) | Resolution::Unknown(_) => None,
    };
    let glossary = if main_ambiguous {
        Resolution::Unknown("package main is ambiguous")
    } else {
        glossary_part(&entries, &content_types, &rels, main_name, !entries_truncated && !unknown_unreadable && !directory_truncated)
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
    let reachable_trimmed = build_reachable_trimmed(&reachable);
    let entry_index = build_entry_index(&entries);
    let collapsed_names_lower = build_collapsed_names_lower(&collapsed_names);
    let rels_index = build_rels_index(&rels);
    let entry_names = entries.iter().filter(|e| !e.is_dir).map(|e| e.name.to_ascii_lowercase()).collect();
    Package {
        entries,
        entry_index,
        collapsed_names,
        collapsed_names_lower,
        content_types,
        content_types_present,
        rels,
        rels_index,
        main,
        glossary,
        roots_ambiguous,
        reachable,
        reachable_trimmed,
        entry_names,
        xml_parts,
        entries_truncated,
        identity_incomplete: unknown_unreadable,
        directory_truncated,
    }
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
fn competing_targets<'a>(rps: impl IntoIterator<Item = &'a RelsPart>, matches: impl Fn(&str) -> bool) -> bool {
    observation_contract! {
        rules: "-";
        collections: "field.rels*1";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    let mut target: Option<&str> = None;
    for rp in rps {
        for r in &rp.rels {
            if r.external || !matches(&r.kind) {
                continue;
            }
            if let Some(t) = r.target_abs.as_deref() {
                if target.is_some_and(|first| !first.eq_ignore_ascii_case(t)) {
                    return true;
                }
                target = Some(t);
            }
        }
    }
    false
}

/// Select the main document's official glossary target, else the unique glossary-content-typed
/// part. Multiple fallback candidates are unknown selection, never a ZIP-order tie-break.
pub(crate) fn glossary_part(
    entries: &[Entry],
    ct: &ContentTypes,
    rels: &[RelsPart],
    main: Option<&str>,
    entries_complete: bool,
) -> Resolution<String> {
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
        let mut matching_rels = rels.iter().filter(|r| r.name.eq_ignore_ascii_case(&want));
        let rp = matching_rels.next();
        let duplicate_rels = matching_rels.next().is_some();
        if competing_targets(rp, |kind| relationship_kind(kind) == Some("glossaryDocument")) {
            return Resolution::Ambiguous("distinct official targets compete");
        }
        if duplicate_rels || rp.is_some_and(|r| r.incomplete) {
            return Resolution::Unknown("glossaryDocument relationships were not fully examined");
        }
        if let Some(rp) = rp
            && let Some(r) = rp.rels.iter().find(|r| !r.external && r.role.kind() == Some("glossaryDocument"))
            && let Some(t) = &r.target_abs
            && let Some(name) = canonical(entries, t)
        {
            if !entries_complete {
                return Resolution::Unknown("glossaryDocument relationships were not fully examined");
            }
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
    if !entries_complete {
        return Resolution::Unknown("glossaryDocument candidates were not fully examined");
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

/// Whether a part is XML text (a part the XML pass decodes and parses).
pub(crate) fn is_text_part(name: &str) -> bool {
    let l = name.to_ascii_lowercase();
    l.ends_with(".xml") || l.ends_with(".rels")
}

/// Relationship kinds whose target is an XML part, for the single XML-part classification (J4).
/// Package-level `core-properties` is handled separately in [`classified_xml_parts`] so only
/// `_rels/.rels` can grant that role.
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
fn classified_xml_parts(entries: &[Entry], ct: &ContentTypes, rels: &[RelsPart], discovery_complete: bool) -> HashSet<String> {
    observation_contract! {
        rules: "-";
        collections: "field.bytes*1,field.incomplete*1,field.rels*1,type.HashSet*9";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    let mut role_targets: HashSet<String> = HashSet::new();
    let mut alt_chunk_targets: HashSet<String> = HashSet::new();
    let mut office_document_targets: HashSet<String> = HashSet::new();
    // An unreadable or partly examined relationships part, or an archive whose entries were not all
    // examined (truncation, an unidentifiable unreadable entry, an unavailable `_rels/.rels`), leaves
    // officeDocument and XML-role membership unknown, so no part may be excluded on the strength of
    // not being the main document or not being an XML role target.
    let exclusion_sound = discovery_complete && !rels.iter().any(|rp| rp.incomplete);
    for rp in rels {
        let is_package_rels = rp.name.eq_ignore_ascii_case("_rels/.rels");
        for r in &rp.rels {
            if is_package_rels
                && !r.external
                && is_office_document_relationship(&r.kind)
                && let Some(t) = &r.target_abs
            {
                office_document_targets.insert(t.trim_start_matches('/').to_ascii_lowercase());
            }
            if r.role.kind() == Some("aFChunk")
                && let Some(t) = &r.target_abs
            {
                alt_chunk_targets.insert(t.trim_start_matches('/').to_ascii_lowercase());
            }
            let xml_role = is_xml_relationship_kind(&r.kind)
                || (is_package_rels && r.target_mode == TargetMode::Internal && is_core_properties_relationship(&r.kind));
            if xml_role && let Some(t) = &r.target_abs {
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
        // A whole package embedded through an altChunk is a zip whatever its `+xml` type says. A
        // part an XML relationship role also reaches (the officeDocument target among them) stays
        // XML-classified so `check_xml` still validates it, and so does every part while
        // package or relationship discovery is incomplete.
        if alt_chunk_targets.contains(&l)
            && exclusion_sound
            && !office_document_targets.contains(&l)
            && !role_targets.contains(&l)
            && e.bytes.as_deref().is_some_and(is_zip_package)
        {
            continue;
        }
        if ct.of_is_xml(&e.name) || l.ends_with(".rels") || role_targets.contains(&l) {
            set.insert(l);
        }
    }
    set
}

/// Whether `bytes` begin with a zip local file header, the mark of an embedded package.
pub(crate) fn is_zip_package(bytes: &[u8]) -> bool {
    bytes.starts_with(b"PK\x03\x04")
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
fn no_main_message(rels: &[RelsPart]) -> String {
    observation_contract! {
        rules: "-";
        collections: "field.rels*1";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    let mut package_rels = rels.iter().filter(|r| r.name.eq_ignore_ascii_case("_rels/.rels"));
    let Some(first) = package_rels.next() else {
        return "the package has no _rels/.rels part, so it has no main document part".to_string();
    };
    match std::iter::once(first).chain(package_rels).flat_map(|rp| rp.rels.iter()).find(|r| !r.external && is_office_document_relationship(&r.kind)) {
        None => "the package's _rels/.rels has no officeDocument relationship".to_string(),
        Some(r) => format!("the officeDocument relationship targets {}, which is not in the package", r.target_abs.as_deref().unwrap_or("")),
    }
}

/// Strip leading ASCII slash bytes (`/`) from a raw entry name.
fn trim_leading_slash(mut b: &[u8]) -> &[u8] {
    while let Some(rest) = b.strip_prefix(b"/") {
        b = rest;
    }
    b
}

/// Summarize whether `_rels/.rels` (case-insensitive) was blanked in whole or in part during
/// package reading so `assemble` avoids claiming only "the other record was not examined" when no
/// copy of the duplicated spelling was opened.
fn package_rels_blanking(blanked_by_trimmed: &HashMap<String, Vec<String>>, attempted_trimmed: &HashSet<String>) -> PackageRelsBlanking {
    observation_contract! {
        rules: "-";
        collections: "type.HashMap*1,type.HashSet*1,type.Vec*2";
        scope: "read-loop blanking summary for _rels/.rels coverage-note wording";
        loss: "raw entries may be an examined prefix";
        fallback: "returns None unless a _rels/.rels spelling was blanked as an exact duplicate in a case-colliding group; Partial carries the sorted blanked exact entry names";
        package_loss: "independent";
    }

    let mut blanked: Vec<String> =
        blanked_by_trimmed.iter().filter(|(name, _)| name.eq_ignore_ascii_case("_rels/.rels")).flat_map(|(_, raws)| raws.iter().cloned()).collect();
    if blanked.is_empty() {
        PackageRelsBlanking::None
    } else if attempted_trimmed.iter().any(|name| name.eq_ignore_ascii_case("_rels/.rels")) {
        blanked.sort_unstable();
        blanked.dedup();
        PackageRelsBlanking::Partial(blanked)
    } else {
        PackageRelsBlanking::All
    }
}

/// Coverage note explaining why package-main selection is unproven or ambiguous.
fn package_rels_main_loss(package_rels_collapsed: bool, blanking: &PackageRelsBlanking, main_ambiguous: bool) -> Option<String> {
    match (package_rels_collapsed, blanking, main_ambiguous) {
        (true, PackageRelsBlanking::All, _) => {
            Some("the package main is unproven because _rels/.rels is duplicated in a case-colliding group; no copy was examined".to_string())
        }
        (true, PackageRelsBlanking::Partial(spellings), _) => {
            let skipped = spellings.join(", ");
            if spellings.len() == 1 {
                Some(format!(
                    "the package main is unproven because _rels/.rels is duplicated in a case-colliding group; no copy with exact entry name {skipped} was examined"
                ))
            } else {
                Some(format!(
                    "the package main is unproven because _rels/.rels is duplicated in a case-colliding group; no copy with exact entry names {skipped} was examined"
                ))
            }
        }
        (true, PackageRelsBlanking::None, _) => {
            Some("the package main is unproven because _rels/.rels is duplicated; the other record was not examined".to_string())
        }
        (false, _, true) => Some(
            "ambiguous officeDocument selection for the package: distinct official targets compete; owner-dependent document checks were skipped"
                .to_string(),
        ),
        (false, _, false) => None,
    }
}

/// Coverage note for a duplicate trimmed entry name reported by `PKG-DUP-ENTRY`.
///
/// Exact duplicates inside a case-colliding group are blanked during reading before opening the
/// retained copy. Report that no copy was examined instead of claiming only "the other record's
/// content was not examined". When an unblanked slash alias with the same trimmed name was still
/// attempted, identify the blanked exact entry name(s) explicitly so the note stays accurate.
fn duplicate_record_note(name: &str, blanked_by_trimmed: &HashMap<String, Vec<String>>, attempted_trimmed: &HashSet<String>) -> String {
    observation_contract! {
        rules: "-";
        collections: "type.HashMap*1,type.HashSet*1,type.Vec*2";
        scope: "coverage-note wording for duplicate archive records from read-loop blanking metadata";
        loss: "raw entries may be an examined prefix";
        fallback: "non-blanked duplicates keep the existing note; blanked names state that no copy was examined";
        package_loss: "independent";
    }

    let Some(blanked_spellings) = blanked_by_trimmed.get(name) else {
        return format!("duplicate records for {name}: the other record's content was not examined; dependent absence checks were skipped");
    };
    if !attempted_trimmed.contains(name) {
        return format!(
            "duplicate records for {name}: no copy was examined because it is duplicated in a case-colliding group; dependent absence checks were skipped"
        );
    }
    let mut spellings: Vec<&str> = blanked_spellings.iter().map(String::as_str).collect();
    spellings.sort_unstable();
    let skipped = spellings.join(", ");
    if spellings.len() == 1 {
        format!(
            "duplicate records for {name}: no copy with exact entry name {skipped} was examined because it is duplicated in a case-colliding group; dependent absence checks were skipped"
        )
    } else {
        format!(
            "duplicate records for {name}: no copy with exact entry names {skipped} was examined because they are duplicated in a case-colliding group; dependent absence checks were skipped"
        )
    }
}

/// Inspect the raw zip central directory for duplicate entry names and report `PKG-DUP-ENTRY` findings.
fn check_duplicate_entries(
    dir: Option<&CentralDirectory>,
    unique_count: usize,
    blanked_by_trimmed: &HashMap<String, Vec<String>>,
    attempted_trimmed: &HashSet<String>,
    acc: &mut Acc,
) -> (HashSet<String>, bool) {
    observation_contract! {
        rules: "PKG-DUP-ENTRY";
        collections: "field.decoded_names*1,field.entries*1,type.HashMap*3,type.HashSet*4,type.Vec*2";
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
        acc.add(&crate::PKG_DUP_ENTRY, None, format!("the entry {n} appears more than once in the archive"));
        acc.note(duplicate_record_note(n, blanked_by_trimmed, attempted_trimmed));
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
        acc.add(&crate::PKG_CASE_COLLISION, None, format!("part names differ only by ASCII case: {}", v.join(", ")));
    }
}

/// Parse all `.rels` relationship parts within the package entries up to configured resource limits.
fn load_rels(entries: &[Entry], acc: &mut Acc) -> Vec<RelsPart> {
    observation_contract! {
        rules: "-";
        collections: "field.entries*1,parser.parse_rels*1,type.Vec*3";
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
            rels.push(RelsPart { name: e.name.clone(), rels: Vec::new(), incomplete: true, inventory_complete: false });
            continue;
        };
        let mut guard = ParseGuard::new(limits.events, limits.depth);
        // A relationships part is read as expat delivers it: an internal entity whose replacement text is a
        // declaration is that declaration. The expansion is a read-only view for this walk; the part's decoded
        // source (what the XML diagnostics and the duplicate-DOCTYPE check read) stays the original.
        let expanded = crate::scan::expand_content_entities(text);
        let (parsed, c, complete, inventory_complete) = parse_rels(&dir, expanded.as_deref().unwrap_or(text), cap, &mut guard);
        if c {
            acc.note(format!("{} declares more than {cap} relationships; later ones were not recorded", e.name));
            acc.set_incomplete();
        }
        if guard.exhausted() {
            acc.note(format!("{} exceeded the XML {} budget; later relationships were not recorded", e.name, guard.budget()));
            acc.set_incomplete();
        }
        if !complete {
            // Suppression without report-level incompleteness would manufacture PASS.
            acc.note(format!("{} declarations were not fully examined; dependent absence checks were skipped", e.name));
            acc.set_incomplete();
        }
        rels.push(RelsPart { name: e.name.clone(), rels: parsed, incomplete: !complete, inventory_complete });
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

/// Indexed lookup of the stored case-preserving entry name matching `name` (case-insensitive,
/// leading slash stripped).
fn canonical_indexed(pkg: &Package, name: &str) -> Option<String> {
    observation_contract! {
        rules: "-";
        collections: "field.entries*1,field.entry_index*1,field.first*1";
        scope: "internal presence-only indexed entry-name lookup matching canonical";
        loss: "raw entries may be an examined prefix";
        fallback: "None is no observed candidate, never established package absence";
        package_loss: "independent";
    }

    let key = name.trim_start_matches('/').to_ascii_lowercase();
    let slot = pkg.entry_index.get(&key)?;
    pkg.entries.get(slot.first).map(|e| e.name.clone())
}

/// Whether exactly one non-directory entry matches `name` (case-insensitive, leading `/` ignored).
pub(crate) fn has_unique_entry(pkg: &Package, name: &str) -> bool {
    observation_contract! {
        rules: "-";
        collections: "field.entry_index*1";
        scope: "case-insensitive uniqueness check against the package entry index";
        loss: "raw entries may be an examined prefix; callers check Package completeness flags";
        fallback: "false when absent or duplicated";
        package_loss: "independent";
    }

    let key = name.trim_start_matches('/').to_ascii_lowercase();
    pkg.entry_index.get(&key).is_some_and(|slot| slot.unique)
}

/// Whether `name` matches any collapsed duplicate entry name (case-insensitive, leading `/` ignored).
pub(crate) fn has_collapsed_name(pkg: &Package, name: &str) -> bool {
    observation_contract! {
        rules: "-";
        collections: "field.collapsed_names_lower*2";
        scope: "case-insensitive membership check against collapsed duplicate entry names";
        loss: "central directory truncation or unreadable directory leaves callers to guard completeness";
        fallback: "false when collapsed_names is empty or name is absent";
        package_loss: "independent";
    }

    !pkg.collapsed_names_lower.is_empty() && pkg.collapsed_names_lower.contains(&name.trim_start_matches('/').to_ascii_lowercase())
}

/// The first parsed relationships part matching `name` (ASCII case-insensitive).
pub(crate) fn rels_part<'a>(pkg: &'a Package, name: &str) -> Option<&'a RelsPart> {
    observation_contract! {
        rules: "-";
        collections: "field.first*1,field.rels*1,field.rels_index*1";
        scope: "case-insensitive lookup of the first parsed relationships part matching name";
        loss: "none beyond the underlying rels slice";
        fallback: "None means no parsed relationships part with that name was observed";
        package_loss: "independent";
    }

    let key = name.to_ascii_lowercase();
    let slot = pkg.rels_index.get(&key)?;
    pkg.rels.get(slot.first())
}

/// Whether any parsed relationships part matching `name` (ASCII case-insensitive) is incomplete.
fn rels_incomplete_named(pkg: &Package, name: &str) -> bool {
    observation_contract! {
        rules: "-";
        collections: "field.incomplete*1,field.rels*1,field.rels_index*1";
        scope: "case-insensitive check across all parsed relationships parts matching name";
        loss: "none beyond the underlying rels slice";
        fallback: "reads rp.incomplete live on every matching record";
        package_loss: "independent";
    }

    let key = name.to_ascii_lowercase();
    pkg.rels_index.get(&key).is_some_and(|indices| indices.any(|i| pkg.rels.get(i).is_some_and(|rp| rp.incomplete)))
}

/// The stored spelling of the part at `name` (case-insensitive, leading `/` ignored).
/// A missing candidate is Absent only after complete entry-identity discovery; otherwise Unknown.
pub(crate) fn canonical_entry(pkg: &Package, name: &str) -> Resolution<String> {
    observation_contract! {
        rules: "-";
        collections: "-";
        scope: "package entry identity and stored spelling; named unreadable entries remain present";
        loss: "archive entry cap or unreadable entry with unrecoverable identity; named byte/decode loss preserves presence";
        fallback: "One for observed identity; Absent only after complete entry discovery; otherwise Unknown";
        package_loss: "independent";
    }

    Resolution::discovered(canonical_indexed(pkg, name), !pkg.entries_truncated && !pkg.identity_incomplete)
}

/// The entry at `name` (case-insensitive, leading `/` ignored), with entry-identity completeness.
/// Named unreadable entries remain One; an unexamined suffix or unnamed entry prevents Absent.
pub(crate) fn entry_by_name<'a>(pkg: &'a Package, name: &str) -> Resolution<&'a Entry> {
    observation_contract! {
        rules: "-";
        collections: "field.entries*1,field.entry_index*1,field.first*1";
        scope: "package entry identity and retained entry reference; named unreadable entries remain present";
        loss: "archive entry cap or unreadable entry with unrecoverable identity; named byte/decode loss preserves presence";
        fallback: "One for observed identity; Absent only after complete entry discovery; otherwise Unknown";
        package_loss: "independent";
    }

    let key = name.trim_start_matches('/').to_ascii_lowercase();
    Resolution::discovered(pkg.entry_index.get(&key).and_then(|slot| pkg.entries.get(slot.first)), !pkg.entries_truncated && !pkg.identity_incomplete)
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
        collections: "field.rels*2,type.HashMap*2,type.HashSet*4,type.Vec*2";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    // First-wins across case twins (matching `rels_part`), while keeping last-wins for repeated
    // records with the exact same trimmed name (slash aliases).
    let mut by_name: HashMap<String, usize> = HashMap::new();
    for (i, r) in rels.iter().enumerate() {
        let key = r.name.to_ascii_lowercase();
        match by_name.entry(key) {
            std::collections::hash_map::Entry::Vacant(slot) => {
                slot.insert(i);
            }
            std::collections::hash_map::Entry::Occupied(mut slot) => {
                if rels.get(*slot.get()).is_some_and(|prev| prev.name == r.name) {
                    slot.insert(i);
                }
            }
        }
    }
    let mut seen = HashSet::new();
    seen.insert("[content_types].xml".to_string());
    seen.insert("_rels/.rels".to_string());
    let mut queue: Vec<String> = Vec::new();
    let mut visited: HashSet<String> = HashSet::new();
    for rp in rels.iter().filter(|r| r.name.eq_ignore_ascii_case("_rels/.rels")) {
        for r in &rp.rels {
            if let Some(t) = &r.target_abs {
                seen.insert(t.to_ascii_lowercase());
                queue.push(t.clone());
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
                if let Some(t) = &r.target_abs {
                    seen.insert(t.to_ascii_lowercase());
                    queue.push(t.clone());
                }
            }
        }
    }
    seen
}

/// Rewrite each resolved internal target to the stored spelling of its entry when the entry
/// matches the target only as spelled. Relationship targets are URIs and `resolve` decodes them,
/// but a zip item name is never decoded: an entry `word/media/my%20image.png` is the part named
/// with those literal escapes, and only a target spelled with the same escapes
/// (`media/my%20image.png`) refers to it; the unescaped `media/my image.png` is a different name.
/// Likewise, a literal `%20` in the target does not match a literal space in a stored entry name
/// (Word requires repair for that mismatch): when the target carries a `%20`, only an entry spelled
/// the same matches, and otherwise a hit on the decoded space name is rewritten back to the
/// as-spelled target so it dangles. Other percent-escapes keep the existing behaviour.
/// Rewriting once, here, lets every later comparison of a target against an entry name (dangling,
/// reachability, ownership, content type) agree. Without a `%20`, a decoded target that matches an
/// entry as stored always wins and is left alone; otherwise the as-spelled target is matched
/// against the stored names and, on a hit, replaces the decoded one. Matching is ASCII
/// case-insensitive. The match is on the spelling, never on a decoded entry name, so a target whose
/// escapes did not decode to valid UTF-8 (`caf%E9.png`) or that encoded a separator (`a%2Fb.png`)
/// is aligned only with an entry spelled the same, and is never folded onto the replacement text or
/// folder its decoding invents. When entry discovery is incomplete nothing is rewritten: the exact
/// spelling may sit beyond the examined prefix.
fn align_targets_with_entries(entries: &[Entry], rels: &mut [RelsPart], entries_complete: bool) {
    observation_contract! {
        rules: "-";
        collections: "field.rels*1,type.HashMap*2";
        scope: "internal part-name spelling alignment of resolved relationship targets; no absence is concluded";
        loss: "raw entries may be an examined prefix";
        fallback: "an unmatched target, or any target while entry discovery is incomplete, keeps its resolved spelling";
        package_loss: "independent";
    }

    if !entries_complete {
        return;
    }
    let stored: HashMap<String, &str> = entries.iter().filter(|e| !e.is_dir).fold(HashMap::new(), |mut map, e| {
        map.entry(e.name.to_ascii_lowercase()).or_insert(e.name.as_str());
        map
    });
    for rel in rels.iter_mut().flat_map(|rp| rp.rels.iter_mut()) {
        let (Some(target), Some(spelled)) = (rel.target_abs.as_mut(), rel.target_spelled.as_ref()) else { continue };
        let target_key = target.to_ascii_lowercase();
        if has_literal_percent20(spelled) {
            if let Some(name) = stored.get(&spelled.to_ascii_lowercase()) {
                *target = (*name).to_string();
            } else if stored.contains_key(target_key.trim_start_matches('/')) {
                *target = spelled.clone();
            }
            continue;
        }
        if stored.contains_key(&target_key) {
            continue;
        }
        if let Some(name) = stored.get(&spelled.to_ascii_lowercase()) {
            *target = (*name).to_string();
        }
    }
}

/// Resolve an internal relationship target against a source directory into a package path,
/// following the OPC resolution steps: strip any query/fragment (OPC §§6.3.2, 6.4),
/// percent-decode each segment, and root-clamp `..` segments (a leading `/` is
/// package-absolute). Part-name equivalence itself is ASCII case-insensitive (§6.2.2.3) and is
/// applied by the caller when it looks the result up. Returns the decoded path (an escape that is not
/// valid UTF-8 decodes to replacement text) and the same path as spelled, with the escapes kept;
/// `.` and `..` are decided on the decoded segment.
pub(crate) fn resolve(dir: &str, target: &str) -> (String, String) {
    observation_contract! {
        rules: "-";
        collections: "type.Vec*4";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    let decode = |seg: &str| match String::from_utf8(percent_decode_bytes(seg)) {
        Ok(s) => s,
        Err(e) => String::from_utf8_lossy(e.as_bytes()).into_owned(),
    };
    let target = target.split(['?', '#']).next().unwrap_or(target);
    let mut parts: Vec<String> = Vec::new();
    let mut spelled: Vec<&str> = Vec::new();
    if !target.starts_with('/') {
        for seg in dir.split('/').filter(|s| !s.is_empty()) {
            parts.push(decode(seg));
            spelled.push(seg);
        }
    }
    for raw in target.split('/') {
        let seg = decode(raw);
        match seg.as_str() {
            "" | "." => {}
            ".." => {
                parts.pop();
                spelled.pop();
            }
            _ => {
                parts.push(seg);
                spelled.push(raw);
            }
        }
    }
    (parts.join("/"), spelled.join("/"))
}

/// Percent-decode a URI path segment to raw bytes; invalid escapes are left as written.
fn percent_decode_bytes(s: &str) -> Vec<u8> {
    observation_contract! {
        rules: "-";
        collections: "type.Vec*2";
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
    out
}

/// Whether `s` contains a `%20` escape that `percent_decode_bytes` decodes to an ASCII space
/// (ignoring escaped percents such as `%2520`).
fn has_literal_percent20(s: &str) -> bool {
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && let (Some(hi), Some(lo)) = (b.get(i + 1).and_then(|c| hex(*c)), b.get(i + 2).and_then(|c| hex(*c)))
        {
            if hi * 16 + lo == b' ' {
                return true;
            }
            i += 3;
            continue;
        }
        i += 1;
    }
    false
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

/// Whether `kind` is the official OPC package-level core-properties relationship type.
pub(crate) fn is_core_properties_relationship(kind: &str) -> bool {
    kind == CORE_PROPERTIES_REL_TYPE
}

/// Whether an owner's relationship declarations are unavailable or only partially examined.
pub(crate) fn relationships_incomplete(pkg: &Package, part: &str) -> bool {
    observation_contract! {
        rules: "-";
        collections: "lookup.content_unavailable*1";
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
    }) || rels_incomplete_named(pkg, &name)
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

/// Reason returned by [`entry_point_profile`] when a lone Transitional entry point is observed
/// while the raw directory held records beyond the examined entry set, so an unexamined
/// duplicate-named record could declare Strict.
pub(crate) const ENTRY_POINT_PROFILE_UNCERTAIN: crate::resolution::Reason = "entry-point profile agreement was not fully examined";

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
        && !pkg.directory_truncated
        && (match content_unavailable(pkg, "_rels/.rels") {
            Resolution::One(unavailable) => !unavailable,
            Resolution::Absent => true,
            Resolution::Unknown(_) => false,
            Resolution::Ambiguous(_) => false,
        })
        && !pkg.rels.iter().any(|rp| rp.name.eq_ignore_ascii_case("_rels/.rels") && rp.incomplete);
    let mut package_rels = pkg.rels.iter().filter(|rp| rp.name.eq_ignore_ascii_case("_rels/.rels"));
    let Some(first) = package_rels.next() else {
        return Resolution::discovered(None, complete);
    };
    let mut transitional = false;
    let mut strict = false;
    for rp in std::iter::once(first).chain(package_rels) {
        for r in rp.rels.iter().filter(|r| !r.external && is_office_document_relationship(&r.kind)) {
            if r.kind == "http://purl.oclc.org/ooxml/officeDocument/relationships/officeDocument" {
                strict = true;
            } else {
                transitional = true;
            }
        }
    }
    match (transitional, strict) {
        (true, true) => Resolution::Ambiguous("mixed Transitional/Strict entry points"),
        (true, false) if pkg.directory_truncated && !pkg.entries_truncated => Resolution::Unknown(ENTRY_POINT_PROFILE_UNCERTAIN),
        (true, false) => Resolution::One(EntryPointProfile::Transitional),
        // Either completion of a lone Strict entry point (all Strict, or mixed) stops document checks.
        (false, true) => Resolution::One(EntryPointProfile::Strict),
        (false, false) => Resolution::discovered(None, complete),
    }
}

/// Parse `[Content_Types].xml`. Returns `true` when the declaration budget stopped it early.
///
/// Uses a dedicated walk (leaving `parse_opc_children` / `parse_rels` unchanged) so paired
/// `<Override>` / `<Default>` elements are committed only when their `Event::End` arrives without
/// disqualifying content: XML-whitespace-only `Event::Text` (space, tab, CR, LF — ignorable
/// whitespace used by real-world manifests such as `<Default ...> </Default>`), well-formed XML
/// comments, and well-formed processing instructions are permitted, whereas child elements,
/// non-whitespace text, character/entity references, malformed comments/PIs, `Decl`/`DocType`, and
/// any CDATA section (including whitespace-only CDATA, because CDATA is explicit character data
/// rather than ignorable whitespace) disqualify the pending entry.
fn parse_content_types(text: &str, ct: &mut ContentTypes, cap: usize, guard: &mut ParseGuard) -> bool {
    observation_contract! {
        rules: "-";
        collections: "access.is_complete*1,field.incomplete*1,parser.parse_content_types*1,parser.parse_doctype_entities*1,type.Vec*1";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    let mut reader = XmlReader::new(text);
    let mut buf = Vec::new();
    let mut walk = ContentTypesWalk::default();
    let mut complete = false;
    loop {
        if !guard.tick() {
            break;
        }
        let Ok(event) = reader.read_event_into(&mut buf) else { break };
        let opens = matches!(event, Event::Start(_));
        match event {
            Event::Start(e) | Event::Empty(e) => {
                if opens && !guard.enter() {
                    break;
                }
                walk.on_open(reader.resolver(), &e, opens, cap, ct);
            }
            Event::End(_) => {
                guard.leave();
                if walk.depth == 2
                    && let Some(entry) = walk.pending.take()
                {
                    record_content_type(entry, ct);
                }
                walk.depth = walk.depth.saturating_sub(1);
            }
            Event::Text(e) => {
                // XML-whitespace-only character content (space, tab, CR, LF) is ignorable
                // whitespace in paired `<Default>` / `<Override>` elements.
                if !crate::scan::is_whitespace(&e) {
                    walk.pending = None;
                }
            }
            Event::GeneralRef(e) => {
                walk.pending = None;
                let defined = matches!(e.as_ref(), b"lt" | b"gt" | b"amp" | b"apos" | b"quot");
                walk.unknown_namespace |= !defined && !e.as_ref().starts_with(b"#");
            }
            // Any CDATA section (including whitespace-only) is explicit character data and disqualifies.
            Event::CData(_) | Event::Decl(_) => walk.pending = None,
            Event::Comment(e) => {
                if !valid_xml_comment(e.as_ref()) {
                    walk.pending = None;
                }
            }
            Event::PI(e) => {
                if !valid_xml_pi_target(e.target()) || !std::str::from_utf8(e.as_ref()).is_ok_and(|s| s.chars().all(craft_xml::is_xml_char)) {
                    walk.pending = None;
                }
            }
            Event::DocType(e) => {
                walk.pending = None;
                walk.unknown_namespace |= !crate::scan::parse_doctype_entities(e.as_ref(), 4096).0.is_complete();
            }
            Event::Eof => {
                complete = walk.depth == 0 && !walk.unknown_namespace;
                break;
            }
        }
        buf.clear();
    }
    ct.incomplete |= walk.capped || !complete;
    walk.capped
}

#[derive(Default)]
struct ContentTypesWalk {
    depth: usize,
    valid_root: bool,
    unknown_namespace: bool,
    count: usize,
    capped: bool,
    pending: Option<PendingContentType>,
}

impl ContentTypesWalk {
    fn on_open(&mut self, res: &NamespaceResolver, e: &BytesStart, opens: bool, cap: usize, ct: &mut ContentTypes) {
        const CT_NS: &[u8] = b"http://schemas.openxmlformats.org/package/2006/content-types";
        let ns = crate::xml::resolve_element(res, e.name()).0;
        let local = e.local_name();
        self.unknown_namespace |= references_unexpanded_entity(e.attributes_raw());
        let recognized = matches!(&ns, ResolveResult::Bound(uri) if uri.as_ref() == CT_NS);
        self.unknown_namespace |= matches!(&ns, ResolveResult::Unknown(_))
            && (self.depth == 0 || (self.depth == 1 && matches!(local.as_ref(), b"Relationship" | b"Override" | b"Default")));
        if self.depth == 0 {
            self.valid_root = recognized && local.as_ref() == b"Types";
        } else if self.depth == 1 && self.valid_root && recognized && matches!(local.as_ref(), b"Default" | b"Override") {
            if self.count >= cap {
                self.capped = true;
            } else {
                // Count recognized declarations at their opening event even when later rejected.
                self.count += 1;
                let candidate = extract_content_type_entry(e);
                if opens {
                    self.pending = candidate;
                } else if let Some(entry) = candidate {
                    record_content_type(entry, ct);
                }
            }
        } else if self.depth >= 2 {
            self.pending = None;
        }
        self.depth += usize::from(opens);
    }
}

fn valid_xml_comment(raw: &[u8]) -> bool {
    !raw.ends_with(b"-")
        && !raw.windows(2).any(|bytes| bytes == b"--")
        && std::str::from_utf8(raw).is_ok_and(|s| s.chars().all(craft_xml::is_xml_char))
}

fn valid_xml_pi_target(target: &[u8]) -> bool {
    !target.eq_ignore_ascii_case(b"xml") && target.iter().all(|&b| b != b':') && std::str::from_utf8(target).is_ok_and(craft_xml::is_name)
}

/// Initial namespace-resolution work budget for an OPC XML container (`.rels`).
/// Parts with no `<` markup cannot open elements or attributes and receive a zero budget so
/// derived limits agree across BOM multiplicity on no-markup parts (R3).
pub(crate) fn opc_namespace_work_limit(text: &str) -> usize {
    let counted = crate::scan::reader_counted_str(text);
    if counted.find('<').is_some() { counted.len().saturating_mul(16) } else { 0 }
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

    let counted = crate::scan::reader_counted_str(text);
    // A no-markup part (no `<` or `&`) contains no elements, attributes, DOCTYPE, or entity
    // references; return immediately without spending guard ticks or namespace work (R3).
    if counted.find(['<', '&']).is_none() {
        return (!guard.exhausted(), false);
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
    let mut namespace_work = opc_namespace_work_limit(text);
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
                        && opc_attributes_valid(res, &e, &mut namespace_work) == OpcAttributesStatus::Valid;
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
pub(crate) fn valid_element_name(raw: &[u8]) -> bool {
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

/// Result of checking one OPC element's attributes and namespace resolution work.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum OpcAttributesStatus {
    Valid,
    Malformed,
    BudgetExhausted,
}

/// Ensure raw, unqualified and expanded names are unique and all values are observable.
pub(crate) fn opc_attributes_valid(res: &NamespaceResolver, element: &BytesStart, work: &mut usize) -> OpcAttributesStatus {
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
        let Ok(attr) = attr else { return OpcAttributesStatus::Malformed };
        let Some(tail) = opc_attribute_tail(raw, &attr) else { return OpcAttributesStatus::Malformed };
        raw = tail;
        let key = attr.key.into_inner();
        if !valid_qname(key) || attr.value.split(|&byte| byte == b'<').nth(1).is_some() {
            return OpcAttributesStatus::Malformed;
        }
        let Ok(value) = attr.normalized_value(quick_xml::XmlVersion::Implicit1_0) else { return OpcAttributesStatus::Malformed };
        if !value.chars().all(craft_xml::is_xml_char) {
            return OpcAttributesStatus::Malformed;
        }
        if let Some(prefix) = attr.key.as_namespace_binding() {
            if illegal_binding(&prefix, value.as_ref()) || !names.insert((None, key)) {
                return OpcAttributesStatus::Malformed;
            }
            continue;
        }
        let (ns, local) = res.resolve_attribute(attr.key);
        let uri = match ns {
            ResolveResult::Unbound => None,
            ResolveResult::Unknown(_) => return OpcAttributesStatus::Malformed,
            ResolveResult::Bound(uri) => {
                let Some(left) = work.checked_sub(uri.as_ref().len()) else { return OpcAttributesStatus::BudgetExhausted };
                *work = left;
                Some(uri.into_inner())
            }
        };
        if !names.insert((uri, local.into_inner())) {
            return OpcAttributesStatus::Malformed;
        }
    }
    if raw.iter().all(xml_space) { OpcAttributesStatus::Valid } else { OpcAttributesStatus::Malformed }
}

pub(crate) fn opc_xml_decl_valid(decl: &BytesDecl) -> bool {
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

struct PendingContentType {
    is_override: bool,
    key: String,
    entry: ContentTypeEntry,
}

/// Record a validated `Override` or `Default` content type declaration once its empty content
/// model is established (immediately for self-closing elements, or at `Event::End` for paired ones).
fn record_content_type(pending: PendingContentType, ct: &mut ContentTypes) {
    observation_contract! {
        rules: "-";
        collections: "field.default_values*1,field.defaults*1,field.dup_defaults*1,field.dup_overrides*1,field.override_values*1,field.overrides*1";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    let (map, dups, values) = if pending.is_override {
        (&mut ct.overrides, &mut ct.dup_overrides, &mut ct.override_values)
    } else {
        (&mut ct.defaults, &mut ct.dup_defaults, &mut ct.default_values)
    };
    values.entry(pending.key.clone()).or_default().insert(pending.entry.value.clone());
    if map.insert(pending.key.clone(), pending.entry).is_some() {
        dups.insert(pending.key);
    }
}

/// Validate and normalize one `<Override>` or `<Default>` element from `[Content_Types].xml`.
/// Enforces element QName validity, local attribute syntax (separating whitespace and trailing
/// bytes), attribute value readability (including `xmlns` bindings), legal/unique `xmlns`
/// declarations, exact non-namespace attribute set, key grammar, and `ST_ContentType` syntax.
fn extract_content_type_entry(e: &BytesStart) -> Option<PendingContentType> {
    observation_contract! {
        rules: "-";
        collections: "type.HashSet*1";
        scope: "attributes on one byte-bounded [Content_Types].xml declaration element";
        loss: "malformed names, syntax or values, illegal or duplicate bindings, or schema-invalid manifest fields";
        fallback: "omit only the invalid declaration; valid sibling declarations remain observable";
        package_loss: "independent";
    }

    if !valid_element_name(e.name().as_ref()) {
        return None;
    }
    let is_override = match e.local_name().as_ref() {
        b"Override" => true,
        b"Default" => false,
        _ => return None,
    };
    let expected_key: &[u8] = if is_override { b"PartName" } else { b"Extension" };
    let mut key: Option<String> = None;
    let mut content_type: Option<String> = None;
    let mut seen_ns = HashSet::new();
    let mut raw = e.attributes_raw();
    for attr in e.attributes().with_checks(false) {
        let attr = attr.ok()?;
        raw = opc_attribute_tail(raw, &attr)?;
        let raw_key = attr.key.into_inner();
        if !valid_qname(raw_key) || attr.value.split(|&byte| byte == b'<').nth(1).is_some() {
            return None;
        }
        let value = attr.normalized_value(quick_xml::XmlVersion::Implicit1_0).ok()?;
        if !value.chars().all(craft_xml::is_xml_char) {
            return None;
        }
        if let Some(prefix) = attr.key.as_namespace_binding() {
            if illegal_binding(&prefix, value.as_ref()) || !seen_ns.insert(raw_key) {
                return None;
            }
            continue;
        }
        let slot = if raw_key == expected_key {
            &mut key
        } else if raw_key == b"ContentType" {
            &mut content_type
        } else {
            return None;
        };
        if slot.replace(value.into_owned()).is_some() {
            return None;
        }
    }
    if !raw.iter().all(xml_space) {
        return None;
    }
    let key = normalize_manifest_key(is_override, &key?)?;
    let entry = normalize_content_type(&content_type?)?;
    Some(PendingContentType { is_override, key, entry })
}

/// Validate and normalize a manifest entry key (`PartName` for `Override`, `Extension` for `Default`).
///
/// Extensions must match the full ECMA-376 Part 2 `ST_Extension` grammar
/// `([!$&'\(\)\*\+,:=]|(%[0-9a-fA-F][0-9a-fA-F])|[:@]|[a-zA-Z0-9\-_~])+`:
/// a non-empty sequence of those literal characters or complete `%HH` percent-encodings
/// (so `;`, `.`, `/`, whitespace and a bare or truncated `%` are all rejected).
fn normalize_manifest_key(is_override: bool, raw: &str) -> Option<String> {
    if is_override {
        let trimmed = raw.trim_start_matches('/');
        (!trimmed.is_empty()).then(|| trimmed.to_ascii_lowercase())
    } else {
        valid_extension(raw).then(|| raw.to_ascii_lowercase())
    }
}

/// Whether `raw` matches ECMA-376 Part 2 `ST_Extension` (see `normalize_manifest_key`).
fn valid_extension(raw: &str) -> bool {
    let bytes = raw.as_bytes();
    if bytes.is_empty() {
        return false;
    }
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'%' {
            if bytes.len() - i < 3 || !bytes[i + 1].is_ascii_hexdigit() || !bytes[i + 2].is_ascii_hexdigit() {
                return false;
            }
            i += 3;
        } else if b.is_ascii_alphanumeric()
            || matches!(b, b'!' | b'$' | b'&' | b'\'' | b'(' | b')' | b'*' | b'+' | b',' | b':' | b'=' | b'@' | b'-' | b'_' | b'~')
        {
            i += 1;
        } else {
            return false;
        }
    }
    true
}

/// Whether a validated `type/subtype` essence denotes XML (`+xml` suffix, `text/xml`, or
/// `application/xml`), evaluated once at manifest parse time.
fn is_xml_media_type(ty: &str, subtype: &str) -> bool {
    subtype.as_bytes().last_chunk::<4>().is_some_and(|s| s.eq_ignore_ascii_case(b"+xml"))
        || (subtype.eq_ignore_ascii_case("xml") && (ty.eq_ignore_ascii_case("text") || ty.eq_ignore_ascii_case("application")))
}

/// Validate an OPC `ST_ContentType` value, lowercase its `type/subtype` essence while preserving
/// any `;...` parameter text verbatim, and precompute whether the essence denotes XML.
fn normalize_content_type(raw: &str) -> Option<ContentTypeEntry> {
    let (media_raw, params_raw) = match raw.find(';') {
        Some(semi) => (&raw[..semi], Some(&raw[semi..])),
        None => (raw, None),
    };
    let media = if params_raw.is_some() { media_raw.trim_end_matches(|c: char| c.is_ascii_whitespace()) } else { media_raw };
    let (ty, subtype) = media.split_once('/')?;
    if !is_media_token(ty) || !is_media_token(subtype) {
        return None;
    }
    let is_xml = is_xml_media_type(ty, subtype);
    let value = if let Some(params) = params_raw {
        if !valid_media_params(params) {
            return None;
        }
        let mut out = String::with_capacity(raw.len());
        out.extend(media_raw.chars().map(|c| c.to_ascii_lowercase()));
        out.push_str(params);
        out
    } else {
        media_raw.to_ascii_lowercase()
    };
    Some(ContentTypeEntry { value, is_xml })
}

/// Whether `b` is a legal HTTP / OPC `ST_ContentType` token character.
fn is_media_token_byte(b: u8) -> bool {
    b.is_ascii_graphic()
        && !matches!(b, b'(' | b')' | b'<' | b'>' | b'@' | b',' | b';' | b':' | b'\\' | b'"' | b'/' | b'[' | b']' | b'?' | b'=' | b'{' | b'}')
}

fn is_media_token(s: &str) -> bool {
    !s.is_empty() && s.as_bytes().iter().all(|&b| is_media_token_byte(b))
}

/// Validate zero or more `; name=value` parameter segments starting at the leading `;`,
/// against the parameter grammar of ECMA-376 Part 2 `ST_ContentType`:
/// `((\s+)*;(\s+)* name = (token | quoted-string))*`, where a quoted string is a
/// double quote, then any sequence of ordinary quoted characters, whitespace, and
/// backslash escapes, then a closing double quote.
///
/// Inside a quoted string a backslash is ambiguous in the schema grammar: it is
/// itself an ordinary quoted character (Basic Latin or Latin-1 Supplement other than Cc and `"`)
/// and also the start of a `\` + Basic Latin escape, so `"\é"` and `"abc\"` are
/// valid alongside `"a\"b"`. Validity is therefore existential. A left-to-right
/// finite-state simulation tracks all live parses in a fixed set of modes,
/// taking linear time and constant auxiliary memory.
fn valid_media_params(params: &str) -> bool {
    observation_contract! {
        rules: "-";
        collections: "-";
        scope: "one [Content_Types].xml ContentType parameter suffix";
        loss: "malformed parameter grammar";
        fallback: "reject the declaration; valid sibling declarations remain observable";
        package_loss: "independent";
    }

    #[derive(Default)]
    struct Modes {
        at_boundary: bool,
        boundary_ws: bool,
        after_semi: bool,
        in_name: bool,
        expect_value: bool,
        in_token_value: bool,
        in_quote: bool,
        in_quote_after_backslash: bool,
    }

    let mut live = Modes { at_boundary: true, ..Modes::default() };
    for c in params.chars() {
        let ascii = c.is_ascii();
        let whitespace = c.is_ascii_whitespace();
        let token = ascii && is_media_token_byte(c as u8);
        let backslash = c == '\\';
        let can_separate = live.at_boundary || live.boundary_ws || live.in_token_value;

        // A preceding backslash can be ordinary content or can escape this ASCII character.
        let read_quoted = live.in_quote || live.in_quote_after_backslash;
        let escaped = live.in_quote_after_backslash && ascii;
        let ordinary_quoted = read_quoted && !backslash && (matches!(c, ' ' | '\t' | '\n' | '\r') || valid_quoted_char(c));

        live = Modes {
            at_boundary: read_quoted && c == '"',
            boundary_ws: can_separate && whitespace,
            after_semi: (can_separate && c == ';') || (live.after_semi && whitespace),
            in_name: (live.after_semi || live.in_name) && token,
            expect_value: live.in_name && c == '=',
            in_token_value: (live.expect_value || live.in_token_value) && token,
            in_quote: (live.expect_value && c == '"') || escaped || ordinary_quoted,
            in_quote_after_backslash: read_quoted && backslash,
        };
    }
    live.at_boundary || live.in_token_value
}

/// Whether `c` may appear unescaped inside an `ST_ContentType` quoted parameter value:
/// a Basic Latin or Latin-1 Supplement character that is neither a Cc control nor `"`.
/// (Whitespace reaches this check only as space; tab/newline/CR are handled by the
/// caller's whitespace arm, per the schema's separate `(\s+)` alternative.)
fn valid_quoted_char(c: char) -> bool {
    !c.is_control() && c != '"' && (c as u32) <= 0xFF
}

/// Parse a `.rels` part. Returns `(relationships, capped, complete, inventory_complete)` where `capped` is set when the budget
/// stopped further relationships from being recorded. The depth bound is tracked like every other
/// parser (J1), so a deeply nested relationships part stops before a later (possibly dangling)
/// relationship is read.
fn parse_rels(dir: &str, text: &str, cap: usize, guard: &mut ParseGuard) -> (Vec<Rel>, bool, bool, bool) {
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
    let raw_target_mode = attr_plain(e, b"TargetMode");
    let target_mode = match raw_target_mode.as_deref() {
        None | Some("Internal") => TargetMode::Internal,
        Some("External") => TargetMode::External,
        Some(_) => TargetMode::Invalid,
    };
    // Preserve the legacy case-insensitive external Boolean for unrelated callers while keeping
    // `target_mode` strictly aligned with ECMA-376 `ST_TargetMode`.
    let external = raw_target_mode.as_deref().is_some_and(|m| m.eq_ignore_ascii_case("External"));
    let (target_abs, target_spelled) = match (!external).then(|| resolve(dir, &target)) {
        Some((abs, spelled)) => (Some(abs), Some(spelled)),
        None => (None, None),
    };
    Some((Rel { id: id.into(), role: RelationKind::parse(&kind), kind, target_abs, target_spelled, external, target_mode }, complete))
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

#[cfg(test)]
mod tests {
    include!("zip_name_tests.rs");

    /// #8182 M2: `ContentTypes::of_is_xml` returns the XML flag precomputed at manifest parse time,
    /// handling parameter-bearing `+xml`, case-insensitive `TEXT/XML` / `Application/Xml`, non-XML
    /// types (even with `+xml` inside a parameter), Override precedence, and `incomplete` semantics.
    #[test]
    fn content_types_of_is_xml_uses_precomputed_flag() {
        let manifest = r#"<?xml version="1.0"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="chart" ContentType="application/vnd.openxmlformats-officedocument.drawingml.chart+XML; Charset=UTF-8"/>
  <Default Extension="txt" ContentType="TEXT/XML"/>
  <Default Extension="app" ContentType="Application/Xml; version=1"/>
  <Default Extension="png" ContentType="image/png"/>
  <Default Extension="fake" ContentType="text/plain; note=foo+xml"/>
  <Override PartName="/word/overridden.png" ContentType="application/custom+XML; k=V"/>
  <Override PartName="/word/overridden.txt" ContentType="application/octet-stream"/>
</Types>"#;
        let mut ct = ContentTypes::default();
        let mut guard = ParseGuard::new(1024, 32);
        assert!(!parse_content_types(manifest, &mut ct, 64, &mut guard));
        assert!(!ct.incomplete);

        // Parameter-bearing +XML and TEXT/XML / Application/Xml classify as XML via the precomputed flag.
        assert!(ct.of_is_xml("word/c1.chart"));
        assert_eq!(ct.of("word/c1.chart"), Some("application/vnd.openxmlformats-officedocument.drawingml.chart+xml; Charset=UTF-8"));
        assert!(ct.of_is_xml("word/note.txt"));
        assert_eq!(ct.of("word/note.txt"), Some("text/xml"));
        assert!(ct.of_is_xml("word/doc.app"));

        // Non-XML types (including a parameter containing `+xml`) do not classify as XML.
        assert!(!ct.of_is_xml("word/media/img.png"));
        assert!(!ct.of_is_xml("word/data.fake"));
        assert!(!ct.of_is_xml("word/undeclared.bin"));

        // Override precedence over Default in both directions.
        assert!(ct.of_is_xml("word/overridden.png"));
        assert!(!ct.of_is_xml("word/overridden.txt"));

        // Incomplete manifest withholds Defaults while preserving recorded Overrides (same as `of`).
        ct.incomplete = true;
        assert!(ct.of_is_xml("word/overridden.png"));
        assert!(!ct.of_is_xml("word/c1.chart"));
        assert!(!ct.of_is_xml("word/note.txt"));
    }

    /// #8182 CR 6319079053 item 1: `Default` extensions must be accepted over the full
    /// ECMA-376 Part 2 `ST_Extension` grammar, not the `[A-Za-z0-9_+-]` subset: `foo~`
    /// types `word/data.foo~`, as do the other literal characters and complete `%HH`
    /// encodings. Malformed extensions (`;`, `.`, `/`, whitespace, bare/truncated `%`)
    /// still drop only their own declaration.
    #[test]
    fn content_types_accept_full_st_extension_grammar() {
        let manifest = r#"<?xml version="1.0"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="foo~" ContentType="application/octet-stream"/>
  <Default Extension="a!b" ContentType="text/plain"/>
  <Default Extension="x@y" ContentType="text/plain"/>
  <Default Extension="a:b" ContentType="text/plain"/>
  <Default Extension="a%20B" ContentType="text/plain"/>
  <Default Extension="UP~" ContentType="text/plain"/>
  <Default Extension="chart;bad" ContentType="text/plain"/>
  <Default Extension="a%2" ContentType="text/plain"/>
  <Default Extension="a%zz" ContentType="text/plain"/>
  <Default Extension="a b" ContentType="text/plain"/>
  <Default Extension="a.b" ContentType="text/plain"/>
</Types>"#;
        let mut ct = ContentTypes::default();
        let mut guard = ParseGuard::new(1024, 32);
        assert!(!parse_content_types(manifest, &mut ct, 64, &mut guard));
        assert!(!ct.incomplete);

        assert_eq!(ct.of("word/data.foo~"), Some("application/octet-stream"));
        assert_eq!(ct.of("word/data.a!b"), Some("text/plain"));
        assert_eq!(ct.of("word/data.x@y"), Some("text/plain"));
        assert_eq!(ct.of("word/data.a:b"), Some("text/plain"));
        assert_eq!(ct.of("word/data.a%20b"), Some("text/plain"));
        assert_eq!(ct.of("word/data.up~"), Some("text/plain"));

        // Malformed extensions confer no type.
        assert_eq!(ct.of("word/data.chart;bad"), None);
        assert_eq!(ct.of("word/data.a%2"), None);
        assert_eq!(ct.of("word/data.a%zz"), None);
        assert_eq!(ct.of("word/data.a b"), None);
    }

    /// #8182 CR 6319079053 item 2: quoted parameter values accept the ECMA-376 Part 2
    /// `ST_ContentType` quoted-string repertoire (Basic Latin + Latin-1 Supplement minus
    /// Cc controls and the quote), so `note="café"` is preserved verbatim and the entry
    /// still types its part. Characters above U+00FF, unescaped Cc controls, and
    /// non-ASCII characters in unquoted token values still invalidate the entry.
    #[test]
    fn content_types_preserve_latin1_quoted_params() {
        let manifest = r#"<?xml version="1.0"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Override PartName="/word/doc.xml" ContentType='application/xml; note="café"'/>
  <Default Extension="bin" ContentType='application/octet-stream; note="café"'/>
  <Default Extension="esc" ContentType='application/octet-stream; note="a\"b"'/>
  <Default Extension="euro" ContentType='application/octet-stream; note="caf€"'/>
  <Default Extension="tok" ContentType="application/octet-stream; note=café"/>
</Types>"#;
        let nel_manifest =
            manifest.replace("</Types>", "  <Default Extension=\"nel\" ContentType='application/octet-stream; note=\"a\u{85}b\"'/>\n</Types>");
        let mut ct = ContentTypes::default();
        let mut guard = ParseGuard::new(1024, 32);
        assert!(!parse_content_types(&nel_manifest, &mut ct, 64, &mut guard));
        assert!(!ct.incomplete);

        assert_eq!(ct.of("word/doc.xml"), Some(r#"application/xml; note="café""#));
        assert!(ct.of_is_xml("word/doc.xml"));
        assert_eq!(ct.of("word/data.bin"), Some(r#"application/octet-stream; note="café""#));
        assert_eq!(ct.of("word/data.esc"), Some(r#"application/octet-stream; note="a\"b""#));

        // Out-of-repertoire quoted characters and non-ASCII token values confer no type.
        assert_eq!(ct.of("word/data.euro"), None);
        assert_eq!(ct.of("word/data.nel"), None);
        assert_eq!(ct.of("word/data.tok"), None);
    }
    /// #8182 Astra delta on c6e011ffd: inside an `ST_ContentType` quoted string a
    /// backslash is both an ordinary quoted character and an escape starter, so
    /// validity is existential — `note="\é"` (ordinary backslash) and `note="abc\"`
    /// (backslash before the closing quote) are schema-valid, as is the escape parse
    /// `note="a\"b"` followed by further parameters. Unterminated strings, including
    /// a trailing backslash with no closing quote, still invalidate the entry.
    #[test]
    fn content_types_quoted_param_backslash_is_existential() {
        let manifest = r#"<?xml version="1.0"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="bs1" ContentType='text/plain; note="\é"'/>
  <Default Extension="bs2" ContentType='text/plain; note="abc\"'/>
  <Default Extension="bs3" ContentType='text/plain; note="a\"b"; x=1'/>
  <Default Extension="bs4" ContentType='text/plain; note="abc'/>
  <Default Extension="bs5" ContentType='text/plain; note="a\'/>
</Types>"#;
        let mut ct = ContentTypes::default();
        let mut guard = ParseGuard::new(1024, 32);
        assert!(!parse_content_types(manifest, &mut ct, 64, &mut guard));
        assert!(!ct.incomplete);

        assert_eq!(ct.of("word/data.bs1"), Some(r#"text/plain; note="\é""#));
        assert_eq!(ct.of("word/data.bs2"), Some(r#"text/plain; note="abc\""#));
        assert_eq!(ct.of("word/data.bs3"), Some(r#"text/plain; note="a\"b"; x=1"#));

        // Unterminated quoted strings confer no type.
        assert_eq!(ct.of("word/data.bs4"), None);
        assert_eq!(ct.of("word/data.bs5"), None);
    }
    /// #8182 Astra delta round 2 on c5b7978d1: the suffix-table check must stay
    /// linear on pathological whitespace runs (a 10,000-space quoted value is
    /// schema-valid and must type its part, without rescanning the run per
    /// position), and long whitespace before a `;` segment separator is admitted
    /// exactly as the grammar's `(\s+)*` allows.
    #[test]
    fn content_types_params_long_whitespace_runs_stay_valid() {
        let spaces = " ".repeat(10_000);
        let manifest = format!(
            r#"<?xml version="1.0"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="big" ContentType='text/plain; note="{spaces}"'/>
  <Default Extension="gap" ContentType="text/plain; x=1 ; y=2"/>
</Types>"#
        );
        let mut ct = ContentTypes::default();
        let mut guard = ParseGuard::new(1024, 32);
        assert!(!parse_content_types(&manifest, &mut ct, 64, &mut guard));
        assert!(!ct.incomplete);
        assert_eq!(ct.of("word/data.big"), Some(format!("text/plain; note=\"{spaces}\"").as_str()));
        assert_eq!(ct.of("word/data.gap"), Some("text/plain; x=1 ; y=2"));
    }

    #[test]
    fn media_params_accept_complete_segments() {
        for params in ["", r#"; note="café""#, r#"; a="\é""#, r#"; a="abc\""#, r#"; a="a\"b""#, "; a=b ; c=d", "; a=\"\\\x0c\""] {
            assert!(valid_media_params(params), "rejected {params:?}");
        }
        for params in ["; a=b ", r#"; a="b" "#, " \t\n\x0c\r", "; a=\"\x0c\""] {
            assert!(!valid_media_params(params), "accepted {params:?}");
        }
    }

    #[test]
    fn media_params_large_quoted_value_must_close() {
        let mut params = format!("; a=\"{}\"", "x".repeat(1024 * 1024));
        assert!(valid_media_params(&params));
        params.pop();
        assert!(!valid_media_params(&params));
    }

    fn parse_ct(body: &str) -> ContentTypes {
        let xml = format!(r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">{body}</Types>"#);
        let mut ct = ContentTypes::default();
        let mut guard = ParseGuard::new(100_000, 512);
        let capped = parse_content_types(&xml, &mut ct, 10_000, &mut guard);
        assert!(!capped);
        assert!(!ct.incomplete);
        ct
    }

    #[test]
    fn content_types_default_identical_and_conflicting_duplicates() {
        let ct_a = XML_CONTENT_TYPE;
        let ct_b = MAIN_CONTENT_TYPE;
        let ct_c = HEADER_CONTENT_TYPE;
        let part = "word/document.xml";

        let identical = parse_ct(&format!(r#"<Default Extension="xml" ContentType="{ct_a}"/><Default Extension="xml" ContentType="{ct_a}"/>"#));
        assert_eq!(identical.of(part), Some(ct_a));
        assert!(identical.established(part, ct_a));
        assert!(identical.could_be(part, ct_a));
        assert!(!identical.could_be(part, ct_b));

        let conflicting = parse_ct(&format!(r#"<Default Extension="xml" ContentType="{ct_a}"/><Default Extension="xml" ContentType="{ct_b}"/>"#));
        assert_eq!(conflicting.of(part), Some(ct_b));
        assert!(!conflicting.established(part, ct_a));
        assert!(!conflicting.established(part, ct_b));
        assert!(conflicting.could_be(part, ct_a));
        assert!(conflicting.could_be(part, ct_b));
        assert!(!conflicting.could_be(part, ct_c));
    }

    #[test]
    fn content_types_override_identical_and_conflicting_duplicates() {
        let ct_a = MAIN_CONTENT_TYPE;
        let ct_b = HEADER_CONTENT_TYPE;
        let ct_c = FOOTER_CONTENT_TYPE;
        let part = "word/document.xml";

        let identical = parse_ct(&format!(
            r#"<Override PartName="/word/document.xml" ContentType="{ct_a}"/><Override PartName="/word/document.xml" ContentType="{ct_a}"/>"#
        ));
        assert_eq!(identical.of(part), Some(ct_a));
        assert!(identical.established(part, ct_a));
        assert!(identical.could_be(part, ct_a));
        assert!(!identical.could_be(part, ct_b));

        let conflicting = parse_ct(&format!(
            r#"<Override PartName="/word/document.xml" ContentType="{ct_a}"/><Override PartName="/word/document.xml" ContentType="{ct_b}"/>"#
        ));
        assert_eq!(conflicting.of(part), Some(ct_b));
        assert!(!conflicting.established(part, ct_a));
        assert!(!conflicting.established(part, ct_b));
        assert!(conflicting.could_be(part, ct_a));
        assert!(conflicting.could_be(part, ct_b));
        assert!(!conflicting.could_be(part, ct_c));
    }

    fn aligned(names: &[&str], target: &str, entries_complete: bool) -> String {
        let entries: Vec<Entry> = names.iter().map(|n| blank_entry((*n).to_string(), false)).collect();
        let (target_abs, target_spelled) = resolve("word", target);
        let rel = Rel {
            id: crate::scan::RelId::from("rId1".to_string()),
            kind: String::new(),
            role: RelationKind::Other,
            target_abs: Some(target_abs),
            target_spelled: Some(target_spelled),
            external: false,
            target_mode: TargetMode::Internal,
        };
        let mut rels =
            vec![RelsPart { name: "word/_rels/document.xml.rels".to_string(), rels: vec![rel], incomplete: false, inventory_complete: true }];
        align_targets_with_entries(&entries, &mut rels, entries_complete);
        rels[0].rels[0].target_abs.clone().unwrap()
    }

    #[test]
    fn decoded_fallback_aligns_only_for_complete_discovery() {
        assert_eq!(aligned(&["word/media/my%20image.png"], "media/my%20image.png", true), "word/media/my%20image.png");
        assert_eq!(aligned(&["word/media/my%20image.png"], "media/my%20image.png", false), "word/media/my image.png");
        // An encoded entry is not the unescaped name.
        assert_eq!(aligned(&["word/media/my%20image.png"], "media/my image.png", true), "word/media/my image.png");
    }

    #[test]
    fn invalid_utf8_escapes_never_collapse_onto_a_decoded_fallback() {
        assert_eq!(aligned(&["word/media/a%FF.png"], "media/a%FE.png", true), resolve("word", "media/a%FE.png").0);
        // The same invalid escapes, spelled alike, name the same stored part.
        assert_eq!(aligned(&["word/media/a%FF.png", "word/media/a%FE.png"], "media/a%FE.png", true), "word/media/a%FE.png");
        assert_eq!(aligned(&["word/media/caf%C3%A9.png"], "media/caf%C3%A9.png", true), "word/media/caf%C3%A9.png");
    }

    #[test]
    fn invalid_target_escapes_never_match_a_decoded_replacement_character() {
        // `%FF` is lossily decoded to U+FFFD, which `%EF%BF%BD` encodes validly; they are distinct parts.
        assert_eq!(aligned(&["word/media/a%EF%BF%BD.png"], "media/a%FF.png", true), resolve("word", "media/a%FF.png").0);
        assert_eq!(aligned(&["word/media/a%EF%BF%BD.png"], "media/a%EF%BF%BD.png", true), "word/media/a%EF%BF%BD.png");
    }

    #[test]
    fn targets_with_an_encoded_separator_never_take_a_decoded_fallback() {
        // `a%2Fb%20c.png` names one segment; decoding its `%2F` would invent a folder `a`.
        assert_eq!(aligned(&["word/media/a/b%20c.png"], "media/a%2Fb%20c.png", true), resolve("word", "media/a%2Fb%20c.png").0);
        assert_eq!(aligned(&["word/media/a\\b%20c.png"], "media/a%5Cb%20c.png", true), resolve("word", "media/a%5Cb%20c.png").0);
        // The same encoded separator, spelled alike, names the stored part.
        assert_eq!(aligned(&["word/media/a%2Fb%20c.png"], "media/a%2Fb%20c.png", true), "word/media/a%2Fb%20c.png");
        // Ordinary escapes still align.
        assert_eq!(aligned(&["word/media/a/b%20c.png"], "media/a/b%20c.png", true), "word/media/a/b%20c.png");
    }

    #[test]
    fn has_collapsed_name_is_ascii_case_insensitive_and_ignores_leading_slash() {
        let chart_body = b"<?xml version=\"1.0\"?><c:chartSpace xmlns:c=\"http://schemas.openxmlformats.org/drawingml/2006/chart\"/>";
        let raw = build(&[Record::new("word/charts/chart1.xml", 0, chart_body), Record::new("word/charts/chart1.xml", 0, chart_body)]);
        let pkg = load(&raw, &mut Acc::with_limits(crate::Limits::default())).unwrap();
        assert!(has_collapsed_name(&pkg, "/WORD/charts/CHART1.xml"));
        assert!(!has_collapsed_name(&pkg, "word/charts/chart2.xml"));
    }

    #[test]
    fn space_entry_never_matches_percent20_target() {
        assert_eq!(aligned(&["word/media/my image.png"], "media/my%20image.png", true), "word/media/my%20image.png");
        assert_eq!(aligned(&["word/media/my image.png", "word/media/my%20image.png"], "media/my%20image.png", true), "word/media/my%20image.png");
        assert_eq!(aligned(&["word/media/my image.png", "word/media/my%20image.png"], "media/my image.png", true), "word/media/my image.png");
        assert_eq!(aligned(&["word/media/a%20b.png"], "media/a%2520b.png", true), "word/media/a%20b.png");
        assert_eq!(aligned(&["word/media/a/b c.png", "word/media/a/b%20c.png"], "media/a%2Fb%20c.png", true), "word/media/a%2Fb%20c.png");
        assert_eq!(aligned(&["word/media/café.png"], "media/caf%C3%A9.png", true), "word/media/café.png");
        assert_eq!(aligned(&["word/media/café image.png"], "media/caf%C3%A9%20image.png", true), "word/media/caf%C3%A9%20image.png");
    }

    #[test]
    fn opc_rels_counters_agree_across_bom_multiplicity() {
        // R3 / F4 + round-8 Findings 1–3 & 6: pin OPC relationships guard ticks and namespace work
        // limits across BOM multiplicity for no-markup parts (including signature-preemption
        // controls, all 0 across 0..=3 BOMs), F1 / round-8 Finding 1 UTF-8 tripwire payloads,
        // Finding 2 PI-prefixed relationships, Finding 3 `<1>` (48 across all 9), and non-at-0
        // U+0100 (6,608 across UTF-8 0/1/2 + marked UTF-16 1/2, raw UTF-8 fallback at bom=0 UTF-16).
        const UTF8_BOM: &[u8] = &[0xEF, 0xBB, 0xBF];
        let encode_variants = |s: &str, bom_count: usize| -> [(&'static str, Vec<u8>); 3] {
            let utf8 = UTF8_BOM.repeat(bom_count).into_iter().chain(s.bytes()).collect();
            let utf16_le = [0xFFu8, 0xFE].repeat(bom_count).into_iter().chain(s.encode_utf16().flat_map(u16::to_le_bytes)).collect();
            let utf16_be = [0xFEu8, 0xFF].repeat(bom_count).into_iter().chain(s.encode_utf16().flat_map(u16::to_be_bytes)).collect();
            [("utf8", utf8), ("utf16le", utf16_le), ("utf16be", utf16_be)]
        };
        let limits = crate::Limits::default();
        let measure_raw = |raw: &[u8]| -> (usize, usize, bool) {
            match crate::scan::decode_strict(raw) {
                Ok(text) => {
                    let mut guard = ParseGuard::new(limits.events, limits.depth);
                    let _ = parse_rels("", &text, limits.entries, &mut guard);
                    (guard.events(), opc_namespace_work_limit(&text), guard.exhausted())
                }
                Err(crate::scan::DecodeError::Malformed(_)) => (0, 0, false),
                Err(other) => panic!("unexpected decode error {other:?}"),
            }
        };
        let long_ws = " \r".repeat(37);
        for sample in [
            "",
            "\n",
            "\r",
            "\t",
            " ",
            "\r\n\t ",
            " \t\r\n",
            long_ws.as_str(),
            "a",
            "\0",
            "\u{4141}",
            "\u{00A0}",
            "\u{2003}",
            "\u{EFBB}\u{BFA0}",
            "\u{EFBB}\u{BF20}",
            "\u{FFFE}",
        ] {
            for bom_count in 0..=3 {
                for (enc, raw) in encode_variants(sample, bom_count) {
                    let (guard_events, ns_limit) = match crate::scan::decode_strict(&raw) {
                        Ok(text) => {
                            let mut guard = ParseGuard::new(limits.events, limits.depth);
                            let (_, _, complete, inventory_complete) = parse_rels("", &text, limits.entries, &mut guard);
                            assert!(complete, "no-markup rels complete sample={sample:?} ({enc}, bom={bom_count})");
                            assert!(!inventory_complete, "no-markup rels inventory sample={sample:?} ({enc}, bom={bom_count})");
                            (guard.events(), opc_namespace_work_limit(&text))
                        }
                        Err(crate::scan::DecodeError::Malformed(_)) => (0, 0),
                        Err(other) => panic!("unexpected decode error {other:?} on sample={sample:?} ({enc}, bom={bom_count})"),
                    };
                    assert_eq!(guard_events, 0, "no-markup rels guard events sample={sample:?} ({enc}, bom={bom_count})");
                    assert_eq!(ns_limit, 0, "no-markup rels namespace limit sample={sample:?} ({enc}, bom={bom_count})");
                }
            }
        }

        // F1 26-byte payload + round-8 Finding 1 tripwire shapes: identical ticks and namespace
        // limits across 0/1/2 UTF-8 BOMs.
        for (label, payload, expected_ticks, expected_ns) in [
            ("F1 26-byte", &b" \0<!DOCTYPE r><r/>xx<\0a\0>\0"[..], 7usize, 416usize),
            ("R8-F1 0x<a", b"\0x<\0a\0>\0", 4, 128),
            ("R8-F1 x00<a", b"x\0\0<\0a\0>", 3, 128),
            ("R8-F1 0&amp;<a", b"\0&amp;<\0a\0>\0", 5, 192),
            ("R8-F1 x0&amp;y0<a", b"x\0&amp;y\0<\0a\0>\0", 6, 240),
        ] {
            for bom_count in 0..=2 {
                let raw = [UTF8_BOM.repeat(bom_count), payload.to_vec()].concat();
                assert_eq!(measure_raw(&raw), (expected_ticks, expected_ns, false), "{label} bom={bom_count}");
            }
        }

        // Round-8 Finding 3 `<1>` at byte 0: 2 ticks and 48 namespace limit across all 9 variants.
        for bom_count in 0..=2 {
            for (enc, raw) in encode_variants("<1>", bom_count) {
                assert_eq!(measure_raw(&raw), (2, 48, false), "F3 <1> ({enc}, bom={bom_count})");
            }
        }

        // Round-8 Finding 2 PI-prefixed relationships at byte 0: identical guard ticks and
        // namespace limit across all 9 variants.
        let rels_two = concat!(
            r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">"#,
            r#"<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>"#,
            r#"<Relationship Id="rId2" Type="http://schemas.openxmlformats.org/package/2006/relationships/metadata/core-properties" Target="docProps/core.xml"/>"#,
            r#"</Relationships>"#,
        );
        for (label, pi) in [("PI-013C", "<?\u{013C}\u{4141}?>"), ("PI-3C01", "<?\u{3C01}\u{4141}?>")] {
            let xml = format!("{pi}{rels_two}");
            let base = measure_raw(xml.as_bytes());
            for bom_count in 0..=2 {
                for (enc, raw) in encode_variants(&xml, bom_count) {
                    assert_eq!(measure_raw(&raw), base, "F2 {label} ({enc}, bom={bom_count})");
                }
            }
        }

        // Non-at-0 post-0 markup prefixes (delta-7 m5 & delta-8 Finding 5): the 411-byte ASCII
        // DOCTYPE + two-relationship body gives prefix-dependent counted lengths (412 for ASCII `x`,
        // 413 for U+0100, 414 for U+2000), so `opc_namespace_work_limit` (`counted.len() * 16`)
        // yields 6,592 / 6,608 / 6,624 across the 7 explicit/UTF-8 forms (all 7 ticks), whereas
        // unmarked UTF-16LE/BE fall back to 824 raw UTF-8 bytes (13,184 namespace limit; 12 LE / 11 BE
        // ticks), matching prepending a UTF-8 BOM to those raw bytes.
        for (prefix_label, prefix, expected_ns) in [("ASCII x", "x", 6_592usize), ("U+0100", "\u{0100}", 6_608), ("U+2000", "\u{2000}", 6_624)] {
            let f2_rels = format!("{prefix}<!DOCTYPE Relationships>{rels_two}");
            let f2_base = measure_raw(f2_rels.as_bytes());
            assert_eq!(f2_base, (7, expected_ns, false), "post-0 {prefix_label} baseline");
            for bom_count in 0..=2 {
                for (enc, raw) in encode_variants(&f2_rels, bom_count) {
                    if bom_count == 0 && enc != "utf8" {
                        let expected_ticks = if enc == "utf16le" { 12 } else { 11 };
                        assert_eq!(measure_raw(&raw), (expected_ticks, 13_184, false), "m5 {prefix_label} fallback ({enc}, bom=0)");
                        assert_eq!(measure_raw(&raw), measure_raw(&[UTF8_BOM, &raw].concat()), "non-at-0 {prefix_label} fallback ({enc}, bom=0)");
                    } else {
                        assert_eq!(measure_raw(&raw), f2_base, "{prefix_label} ({enc}, bom={bom_count})");
                    }
                }
            }
        }
    }

    #[test]
    fn opc_rels_r9_m1_and_m3_counter_pins() {
        const UTF8_BOM: &[u8] = &[0xEF, 0xBB, 0xBF];
        let limits = crate::Limits::default();
        let measure_raw = |raw: &[u8]| -> (usize, usize, bool) {
            match crate::scan::decode_strict(raw) {
                Ok(text) => {
                    let mut guard = ParseGuard::new(limits.events, limits.depth);
                    let _ = parse_rels("", &text, limits.entries, &mut guard);
                    (guard.events(), opc_namespace_work_limit(&text), guard.exhausted())
                }
                Err(crate::scan::DecodeError::Malformed(_)) => (0, 0, false),
                Err(other) => panic!("unexpected decode error {other:?}"),
            }
        };
        let rels_two = concat!(
            r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">"#,
            r#"<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>"#,
            r#"<Relationship Id="rId2" Type="http://schemas.openxmlformats.org/package/2006/relationships/metadata/core-properties" Target="docProps/core.xml"/>"#,
            r#"</Relationships>"#,
        );

        // Delta-7 Finding 1 (M1): U+2020-led 390-byte two-relationship body spends 7 OPC ticks and
        // 6,240 namespace limit in the matching unmarked UTF-16 order vs 0 / 0 on marked forms.
        let padded_rels = format!("  {rels_two} ").into_bytes();
        assert_eq!(padded_rels.len(), 390);
        for (is_le, bom_bytes) in [(true, [0xFFu8, 0xFE]), (false, [0xFEu8, 0xFF])] {
            let units: Vec<u16> =
                padded_rels.as_chunks::<2>().0.iter().map(|&p| if is_le { u16::from_le_bytes(p) } else { u16::from_be_bytes(p) }).collect();
            let logical = String::from_utf16(&units).expect("valid BMP");
            assert!(logical.starts_with('\u{2020}'));
            for bom_count in 0..=2 {
                let raw: Vec<u8> = bom_bytes
                    .repeat(bom_count)
                    .into_iter()
                    .chain(logical.encode_utf16().flat_map(|u| if is_le { u.to_le_bytes() } else { u.to_be_bytes() }))
                    .collect();
                let expected = if bom_count == 0 { (7, 6_240, false) } else { (0, 0, false) };
                assert_eq!(measure_raw(&raw), expected, "M1 rels is_le={is_le} bom={bom_count}");
            }
        }

        // Delta-7 Finding 3 (m3): leading-NUL duplicate-ID (388 bytes) and missing-target (377
        // bytes) rels parts spend 6 OPC ticks at 1/2 UTF-8 BOMs vs 1 / 0 ticks at 0 BOMs.
        let dup_rels = format!("\0{}", rels_two.replacen("rId2", "rId1", 1)).into_bytes();
        assert_eq!(dup_rels.len(), 388);
        assert_eq!(measure_raw(&dup_rels).0, 1, "m3 dup-id bom=0 ticks");
        for bom_count in 1..=2 {
            assert_eq!(measure_raw(&[UTF8_BOM.repeat(bom_count), dup_rels.clone()].concat()).0, 6, "m3 dup-id bom={bom_count} ticks");
        }
        let dangling_rels = format!("\0{}", rels_two.replacen("docProps/core.xml", "no.xml", 1)).into_bytes();
        assert_eq!(dangling_rels.len(), 377);
        assert_eq!(measure_raw(&dangling_rels).0, 0, "m3 dangling bom=0 ticks");
        for bom_count in 1..=2 {
            assert_eq!(measure_raw(&[UTF8_BOM.repeat(bom_count), dangling_rels.clone()].concat()).0, 6, "m3 dangling bom={bom_count} ticks");
        }
    }

    #[test]
    fn opc_rels_reference_only_guard_ticks_and_budget_bound() {
        // Round-8 Finding 5 (pre-existing residual retained with the 2,000,000 event bound kept):
        // there is no UTF-16 reference detector and `parse_opc_children` retains `&` in the XML
        // event walk so reference-only parts remain bounded by `limits.events` (`2,000,000`).
        // Pin the exact OPC `ParseGuard` ticks across all 9 variants for the reviewer's table and
        // the `999,999` / `1,000,000` x `&x;` budget transition.
        const UTF8_BOM: &[u8] = &[0xEF, 0xBB, 0xBF];
        let encode_variants = |s: &str, bom_count: usize| -> [(&'static str, Vec<u8>); 3] {
            let utf8 = UTF8_BOM.repeat(bom_count).into_iter().chain(s.bytes()).collect();
            let utf16_le = [0xFFu8, 0xFE].repeat(bom_count).into_iter().chain(s.encode_utf16().flat_map(u16::to_le_bytes)).collect();
            let utf16_be = [0xFEu8, 0xFF].repeat(bom_count).into_iter().chain(s.encode_utf16().flat_map(u16::to_be_bytes)).collect();
            [("utf8", utf8), ("utf16le", utf16_le), ("utf16be", utf16_be)]
        };
        let limits = crate::Limits::default();
        assert_eq!(limits.events, 2_000_000);
        let measure_raw = |raw: &[u8]| -> (usize, usize, bool) {
            match crate::scan::decode_strict(raw) {
                Ok(text) => {
                    let mut guard = ParseGuard::new(limits.events, limits.depth);
                    let _ = parse_rels("", &text, limits.entries, &mut guard);
                    (guard.events(), opc_namespace_work_limit(&text), guard.exhausted())
                }
                Err(crate::scan::DecodeError::Malformed(_)) => (0, 0, false),
                Err(other) => panic!("unexpected decode error {other:?}"),
            }
        };

        for (label, sample, le0_ticks, be0_ticks, other_ticks, le_be_ns) in [
            ("&amp;", "&amp;", 3usize, 3usize, 2usize, 0usize),
            ("&foo;", "&foo;", 3, 3, 2, 0),
            (" &amp;", " &amp;", 4, 3, 3, 0),
            ("&amp;&amp;", "&amp;&amp;", 5, 5, 3, 0),
            ("&aNBSP;", "&a\u{00A0};", 0, 0, 2, 0),
            ("x0&x;", "x\0&x;", 4, 3, 3, 0),
            ("U+2600", "\u{2600}", 2, 1, 0, 0),
            // Delta-7 Finding 1 (M1): lone U+413C gives raw `<A` (LE, 1 tick) / `A<` (BE, 2 ticks)
            // with namespace limit 32 vs 0 on the other seven — belongs to F5's class, not the
            // two-view no-markup exception.
            ("U+413C", "\u{413C}", 1, 2, 0, 32),
        ] {
            for bom_count in 0..=2 {
                for (enc, raw) in encode_variants(sample, bom_count) {
                    let (expected_ticks, expected_ns) = match (bom_count, enc) {
                        (0, "utf16le") => (le0_ticks, le_be_ns),
                        (0, "utf16be") => (be0_ticks, le_be_ns),
                        _ => (other_ticks, 0),
                    };
                    assert_eq!(measure_raw(&raw), (expected_ticks, expected_ns, false), "F5 {label} ({enc}, bom={bom_count})");
                    if bom_count == 0 && enc != "utf8" {
                        assert_eq!(measure_raw(&raw), measure_raw(&[UTF8_BOM, &raw].concat()), "F5 {label} raw fallback ({enc})");
                    }
                }
            }
        }

        // Budget transition at 999,999 vs 1,000,000 repetitions of `&x;` against limits.events = 2,000,000:
        // unmarked LE/BE spend 1,999,999 (unexhausted) vs 2,000,000 (exhausted), while the other 7
        // spend 1,000,000 vs 1,000,001 (both unexhausted).
        for (count, le_be_expected, other_expected) in [
            (999_999usize, (1_999_999usize, 0usize, false), (1_000_000usize, 0usize, false)),
            (1_000_000, (2_000_000, 0, true), (1_000_001, 0, false)),
        ] {
            let s = "&x;".repeat(count);
            for bom_count in 0..=2 {
                for (enc, raw) in encode_variants(&s, bom_count) {
                    let expected = if bom_count == 0 && enc != "utf8" { le_be_expected } else { other_expected };
                    assert_eq!(measure_raw(&raw), expected, "F5 {count}x&x; ({enc}, bom={bom_count})");
                }
            }
        }
    }

    #[test]
    fn core_properties_role_classification_vs_extension_decoding() {
        // Delta-8 Finding 7: distinguish loader extension decoding (`text_entry`, which already
        // decodes readable `.xml`/`.rels` entries) from XML classification (`classified_xml_parts`).
        // With an `application/octet-stream` override and only a part-level core-properties
        // relationship, `docProps/core.xml` is decoded=true, classified=false, while
        // `docProps/core.bin` is decoded=false, classified=false. A package-level internal
        // core-properties relationship makes both true for both names.
        use std::io::{Cursor, Write as _};
        use zip::CompressionMethod;
        use zip::write::SimpleFileOptions;

        const REL_CORE: &str = "http://schemas.openxmlformats.org/package/2006/relationships/metadata/core-properties";
        const REL_DOC: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument";
        let build_pkg = |target: &str, package_level: bool| -> Package {
            let ct = format!(
                concat!(
                    r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#,
                    r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">"#,
                    r#"<Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>"#,
                    r#"<Default Extension="xml" ContentType="application/xml"/>"#,
                    r#"<Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>"#,
                    r#"<Override PartName="/{target}" ContentType="application/octet-stream"/>"#,
                    r#"</Types>"#,
                ),
                target = target,
            );
            let pkg_rels = if package_level {
                format!(
                    r#"<?xml version="1.0"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="{REL_DOC}" Target="word/document.xml"/><Relationship Id="rId2" Type="{REL_CORE}" Target="{target}"/></Relationships>"#
                )
            } else {
                format!(
                    r#"<?xml version="1.0"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="{REL_DOC}" Target="word/document.xml"/></Relationships>"#
                )
            };
            let doc_rels = if package_level {
                r#"<?xml version="1.0"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"/>"#.to_string()
            } else {
                format!(
                    r#"<?xml version="1.0"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rCore" Type="{REL_CORE}" Target="/{target}"/></Relationships>"#
                )
            };
            let doc_xml = r#"<?xml version="1.0"?><w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p/></w:body></w:document>"#;
            let core_body = r#"<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties"/>"#;

            let mut w = zip::ZipWriter::new(Cursor::new(Vec::new()));
            let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
            for (name, data) in [
                ("[Content_Types].xml", ct.as_bytes()),
                ("_rels/.rels", pkg_rels.as_bytes()),
                ("word/document.xml", doc_xml.as_bytes()),
                ("word/_rels/document.xml.rels", doc_rels.as_bytes()),
                (target, core_body.as_bytes()),
            ] {
                w.start_file(name, opts).expect("start file");
                w.write_all(data).expect("write file");
            }
            let bytes = w.finish().expect("finish zip").into_inner();
            let mut acc = Acc::with_limits(crate::Limits::default());
            load(&bytes, &mut acc).expect("package loads")
        };

        for (target, part_level_decoded) in [("docProps/core.xml", true), ("docProps/core.bin", false)] {
            let part_pkg = build_pkg(target, false);
            let entry = part_pkg.entries.iter().find(|e| e.name == target).expect("target present");
            assert_eq!(entry.decoded.is_some(), part_level_decoded, "part-level decoded for {target}");
            assert!(!is_xml_part(&part_pkg, target), "part-level classified for {target}");

            let root_pkg = build_pkg(target, true);
            let entry = root_pkg.entries.iter().find(|e| e.name == target).expect("target present");
            assert!(entry.decoded.is_some(), "package-level decoded for {target}");
            assert!(is_xml_part(&root_pkg, target), "package-level classified for {target}");
        }
    }

    fn stored_zip_with_raw_records(records: &[(&[u8], &[u8])]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut locals = Vec::with_capacity(records.len());
        for &(name, body) in records {
            let offset = u32::try_from(out.len()).unwrap();
            let size = u32::try_from(body.len()).unwrap();
            let crc = name_crc32(body);
            let n = u16::try_from(name.len()).unwrap();
            out.extend(0x0403_4b50u32.to_le_bytes());
            for value in [20u16, 0, 0, 0, 0] {
                out.extend(value.to_le_bytes());
            }
            for value in [crc, size, size] {
                out.extend(value.to_le_bytes());
            }
            for value in [n, 0u16] {
                out.extend(value.to_le_bytes());
            }
            out.extend(name);
            out.extend(body);
            locals.push((offset, size, crc));
        }
        let cd_offset = u32::try_from(out.len()).unwrap();
        let mut central = Vec::new();
        for (idx, &(name, _)) in records.iter().enumerate() {
            let (offset, size, crc) = locals[idx];
            let n = u16::try_from(name.len()).unwrap();
            central.extend(0x0201_4b50u32.to_le_bytes());
            for value in [20u16, 20, 0, 0, 0, 0] {
                central.extend(value.to_le_bytes());
            }
            for value in [crc, size, size] {
                central.extend(value.to_le_bytes());
            }
            for value in [n, 0u16, 0, 0, 0] {
                central.extend(value.to_le_bytes());
            }
            central.extend(0u32.to_le_bytes());
            central.extend(offset.to_le_bytes());
            central.extend(name);
        }
        let cd_size = u32::try_from(central.len()).unwrap();
        out.extend(central);
        out.extend(0x0605_4b50u32.to_le_bytes());
        let count = u16::try_from(records.len()).unwrap();
        for value in [0u16, 0, count, count] {
            out.extend(value.to_le_bytes());
        }
        for value in [cd_size, cd_offset] {
            out.extend(value.to_le_bytes());
        }
        out.extend(0u16.to_le_bytes());
        out
    }

    /// When a central directory hits `limits.entries` after seeing an exact duplicate `word/A.xml`
    /// twice while an unblanked slash alias `/word/A.xml` sits past the CD cap (yet inside
    /// `zip.len() <= limits.entries` and therefore examined), the duplicate coverage note must
    /// name the blanked exact spelling `word/A.xml` instead of claiming no copy was examined.
    #[test]
    fn blanked_duplicate_note_names_exact_spelling_when_unblanked_alias_sits_past_cd_cap() {
        let ct = concat!(
            r#"<?xml version="1.0" encoding="UTF-8"?>"#,
            r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">"#,
            r#"<Default Extension="xml" ContentType="application/xml"/>"#,
            r#"</Types>"#,
        );
        let out = stored_zip_with_raw_records(&[
            (b"[Content_Types].xml", ct.as_bytes()),
            (b"word/a.xml", b"<ok/>"),
            (b"word/A.xml", b"<ok/>"),
            (b"word/A.xml", b"<ok/>"),
            (b"/word/A.xml", b"<broken>"),
        ]);

        let report = crate::validate_bytes_limited(&out, crate::Limits { entries: 4, ..crate::Limits::default() });
        assert!(
            report.findings.iter().any(|f| f.rule == "XML-MALFORMED" && f.part.as_deref() == Some("word/A.xml")),
            "unblanked /word/A.xml within zip.len() <= 4 must be examined: {:?}",
            report
        );
        assert!(
            report.coverage_notes.iter().any(|n| {
                n == "duplicate records for word/A.xml: no copy with exact entry name word/A.xml was examined because it is duplicated in a case-colliding group; dependent absence checks were skipped"
            }),
            "truncated CD with examined slash alias must name blanked exact entry name: {:?}",
            report.coverage_notes
        );
    }

    /// Under a capped central-directory scan (`limits.entries = 4`), `_rels/.rels` is proven
    /// duplicated in the examined prefix and blanked, while `_RELS/.RELS` is duplicated only past
    /// the cap so its retained survivor is still opened. The package-main coverage note must name
    /// only the blanked spelling `_rels/.rels`, not claim that no copy of any exact-duplicate
    /// spelling was examined.
    #[test]
    fn capped_cd_package_rels_partial_note_names_only_blanked_spelling() {
        let ct = concat!(
            r#"<?xml version="1.0" encoding="UTF-8"?>"#,
            r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">"#,
            r#"<Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>"#,
            r#"</Types>"#,
        );
        let rels_ok = concat!(
            r#"<?xml version="1.0" encoding="UTF-8"?>"#,
            r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"/>"#,
        );
        let out = stored_zip_with_raw_records(&[
            (b"_rels/.rels", rels_ok.as_bytes()),
            (b"_rels/.rels", rels_ok.as_bytes()),
            (b"_RELS/.RELS", rels_ok.as_bytes()),
            (b"[Content_Types].xml", ct.as_bytes()),
            (b"_RELS/.RELS", b"<broken>"),
        ]);

        let report = crate::validate_bytes_limited(&out, crate::Limits { entries: 4, ..crate::Limits::default() });
        assert!(
            report.findings.iter().any(|f| f.rule == "XML-MALFORMED" && f.part.as_deref() == Some("_RELS/.RELS")),
            "retained _RELS/.RELS survivor past CD cap must still be examined: {:?}",
            report
        );
        assert!(
            report.coverage_notes.iter().any(|n| {
                n == "the package main is unproven because _rels/.rels is duplicated in a case-colliding group; no copy with exact entry name _rels/.rels was examined"
            }),
            "capped-CD partial note must name only blanked _rels/.rels: {:?}",
            report.coverage_notes
        );
        assert!(
            !report.coverage_notes.iter().any(|n| n.contains("any exact-duplicate spelling")),
            "partial note must not overclaim across unexamined CD suffix: {:?}",
            report.coverage_notes
        );
    }

    /// Once any non-directory pair collides (`A.dat`/`a.dat`), `read_order` sorts the whole
    /// examined prefix by folded name, so folded-name order (not archive order) decides which
    /// unrelated parts fit under `limits.total_bytes` and which are skipped as over budget.
    /// Removing the collision restores archive-order budget consumption.
    #[test]
    fn colliding_archive_sorts_whole_prefix_for_total_bytes_budget() {
        let ct = concat!(
            r#"<?xml version="1.0" encoding="UTF-8"?>"#,
            r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">"#,
            r#"<Default Extension="xml" ContentType="application/xml"/>"#,
            r#"<Default Extension="dat" ContentType="application/octet-stream"/>"#,
            r#"</Types>"#,
        );
        let pad_a = vec![b'a'; 128];
        let pad_z = vec![b'z'; 128];
        let tight = crate::Limits { total_bytes: ct.len() as u64 + 140, ..crate::Limits::default() };

        // Colliding: regardless of whether word/z.dat or word/a.dat appears first in the archive,
        // folded-name order reads word/a.dat first and skips word/z.dat as over total_bytes.
        let z_first = stored_zip_with_raw_records(&[
            (b"[Content_Types].xml", ct.as_bytes()),
            (b"A.dat", b"1"),
            (b"a.dat", b"2"),
            (b"word/z.dat", &pad_z),
            (b"word/a.dat", &pad_a),
        ]);
        let a_first = stored_zip_with_raw_records(&[
            (b"[Content_Types].xml", ct.as_bytes()),
            (b"a.dat", b"2"),
            (b"A.dat", b"1"),
            (b"word/a.dat", &pad_a),
            (b"word/z.dat", &pad_z),
        ]);
        let r_z_first = crate::validate_bytes_limited(&z_first, tight);
        let r_a_first = crate::validate_bytes_limited(&a_first, tight);
        assert_eq!(r_z_first, r_a_first, "colliding budget skips must follow folded-name order identically");
        assert!(
            r_z_first.coverage_notes.iter().any(|n| n.contains("part word/z.dat would take the package past the")),
            "expected folded-later word/z.dat to be skipped over budget: {:?}",
            r_z_first.coverage_notes
        );
        assert!(
            !r_z_first.coverage_notes.iter().any(|n| n.contains("part word/a.dat would take the package past the")),
            "folded-earlier word/a.dat must fit within budget: {:?}",
            r_z_first.coverage_notes
        );

        // Non-colliding control: archive order decides which part is skipped.
        let non_colliding_z_first = stored_zip_with_raw_records(&[
            (b"[Content_Types].xml", ct.as_bytes()),
            (b"a.dat", b"2"),
            (b"word/z.dat", &pad_z),
            (b"word/a.dat", &pad_a),
        ]);
        let r_control = crate::validate_bytes_limited(&non_colliding_z_first, tight);
        assert!(
            r_control.coverage_notes.iter().any(|n| n.contains("part word/a.dat would take the package past the")),
            "non-colliding archive must keep archive order and skip later word/a.dat: {:?}",
            r_control.coverage_notes
        );
        assert!(
            !r_control.coverage_notes.iter().any(|n| n.contains("part word/z.dat would take the package past the")),
            "non-colliding archive must read archive-earlier word/z.dat first: {:?}",
            r_control.coverage_notes
        );
    }
}
