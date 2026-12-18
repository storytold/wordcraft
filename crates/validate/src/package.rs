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
#[derive(Default)]
pub(crate) struct ContentTypes {
    overrides: HashMap<String, String>,
    /// Later declarations were not examined; absence and Default fallbacks are unestablished.
    pub incomplete: bool,
    /// The part is not a certifiable OPC inventory (a second root, a bad declaration, ...). Diagnostics
    /// still use the declarations it delivered, but it cannot certify a standalone package.
    pub inventory_invalid: bool,
    /// An `Override` without `PartName` or a `Default` without `Extension` was declared. Single-archive
    /// diagnostics still use the lenient key; only certifying a standalone slice refuses it.
    pub malformed_declaration: bool,
    defaults: HashMap<String, String>,
    /// Extensions with more than one Default entry (lowercased).
    pub dup_defaults: BTreeSet<String>,
    /// Part names with more than one Override entry (lowercased, leading `/` stripped).
    pub dup_overrides: BTreeSet<String>,
    /// Override keys (lowercased, leading `/` stripped) whose surviving declaration was malformed.
    malformed_override_keys: BTreeSet<String>,
    /// Default keys (lowercased) whose surviving declaration was malformed.
    malformed_default_keys: BTreeSet<String>,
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

    /// The effective content type of `part` from a valid declaration (an `Override` keyed by
    /// `PartName`, or a `Default` keyed by `Extension` without `PartName`).
    pub fn of_valid(&self, part: &str) -> Option<&str> {
        observation_contract! {
            rules: "-";
            collections: "field.defaults*1,field.incomplete*1,field.malformed_default_keys*1,field.malformed_override_keys*1,field.overrides*1";
            scope: "source-local bounded extraction; no implicit document owner";
            loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
            fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
            package_loss: "independent";
        }

        let part = part.trim_start_matches('/').to_ascii_lowercase();
        if let Some(t) = self.overrides.get(&part) {
            if self.malformed_override_keys.contains(&part) {
                return None;
            }
            return Some(t);
        }
        // An unexamined Override can supersede any recorded Default.
        if self.incomplete {
            return None;
        }
        let ext = part.rsplit_once('.').map(|(_, e)| e)?;
        if self.malformed_default_keys.contains(ext) {
            return None;
        }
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
    /// The same path as `target_abs`, but as spelled in the relationship (percent-escapes kept);
    /// `None` for external targets. Matched against stored entry names, which are never decoded.
    pub target_spelled: Option<String>,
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

fn open_archive<'a>(bytes: &'a [u8], inspect_boundary: bool, acc: &mut Acc) -> zip::result::ZipResult<zip::ZipArchive<Cursor<&'a [u8]>>> {
    let archive = zip::ZipArchive::new(Cursor::new(bytes));
    if inspect_boundary && !(archive.is_err() && is_encrypted_package(bytes)) {
        check_concatenated_archives(bytes, archive.is_ok(), acc);
    }
    archive
}

/// Is the input a compound file holding an `EncryptedPackage` stream (a password-protected
/// package)? A storage of that name does not count. Any open error means "not known to be encrypted". `craft_cfb` bounds its allocations.
fn is_encrypted_package(bytes: &[u8]) -> bool {
    observation_contract! {
        rules: "-";
        collections: "-";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }
    let Ok(cf) = craft_cfb::CompoundFile::open(bytes) else {
        return false;
    };
    cf.has_stream("EncryptedPackage")
}

/// Report an input that is not a readable zip: a password-protected package is only unexamined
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
        acc.note("the file is password-protected (an encrypted package); its contents were not examined".to_string());
        acc.set_incomplete();
        return;
    }
    acc.add(&crate::PKG_NOT_ZIP, None, "the input is not a readable zip archive".to_string());
}

/// Load a zip into the package model. Returns `None` only when the input is not a readable zip
/// (after a `PKG-NOT-ZIP` finding, or a coverage note for a password-protected package): every
/// other problem becomes a finding or a coverage note.
pub(crate) fn load(bytes: &[u8], acc: &mut Acc) -> Option<Package> {
    observation_contract! {
        rules: "PKG-NO-CONTENT-TYPES,PKG-NO-MAIN,PKG-NOT-ZIP";
        collections: "field.bytes*1,field.entries*6,field.incomplete*5,field.rels*1,parser.parse_content_types*1,type.Vec*2";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "PKG-NO-CONTENT-TYPES,PKG-NO-MAIN";
    }

    acc.ran("PKG-NOT-ZIP");
    let Ok(mut zip) = open_archive(bytes, acc.expected_footer.is_none(), acc) else {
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

    let (cd, directory_disagreement) = reader_checked_directory(bytes, &zip, acc.limits.entries, acc.expected_footer, acc);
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
    let package_rels = rels.iter().find(|r| r.name.eq_ignore_ascii_case("_rels/.rels"));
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
        .and_then(|rp| rp.rels.iter().find(|r| !r.external && is_office_document_relationship(&r.kind)))
        .and_then(|r| r.target_abs.as_deref())
        .and_then(|t| canonical(&entries, t));
    let main = main_selection(main, package_rels_collapsed, main_ambiguous, discovery_complete);
    if matches!(main, Resolution::Absent) {
        acc.add(&crate::PKG_NO_MAIN, None, no_main_message(package_rels));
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
        for r in &rp.rels {
            if rp.name.eq_ignore_ascii_case("_rels/.rels")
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
            if is_xml_relationship_kind(&r.kind)
                && let Some(t) = &r.target_abs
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
        if ct.of(&e.name).is_some_and(is_xml_content_type) || l.ends_with(".rels") || role_targets.contains(&l) {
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
    match rp.rels.iter().find(|r| !r.external && is_office_document_relationship(&r.kind)) {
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
        acc.add(&crate::PKG_DUP_ENTRY, None, format!("the entry {n} appears more than once in the archive"));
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
    Some(u16::from_le_bytes(b.get(i..i.checked_add(2)?)?.try_into().ok()?))
}

/// Read an unsigned 32-bit little-endian integer at byte offset `i`.
fn u32_at(b: &[u8], i: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(i..i.checked_add(4)?)?.try_into().ok()?))
}

/// Read an unsigned 64-bit little-endian integer at byte offset `i`.
fn u64_at(b: &[u8], i: usize) -> Option<u64> {
    Some(u64::from_le_bytes(b.get(i..i.checked_add(8)?)?.try_into().ok()?))
}

/// The parsed zip central directory: the raw records examined within the entry budget, and
/// whether the budget stopped the parse before the last raw record.
struct CentralDirectory<'a> {
    /// Absolute byte offset actually used by the bounded parser (archive offset zero).
    start: u64,
    /// End of the walked directory records.
    end: usize,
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

/// A forward-only cursor over the EOCD signature starts of one input. The
/// scan's overlap queries arrive with non-decreasing lower bounds (its
/// candidate footers move forward), so all queries together advance the
/// cursor once across the input: checking whether a declared comment holds a
/// footer-like record costs one pass in total, never a rescan per footer.
struct SigStarts<'a> {
    bytes: &'a [u8],
    /// The first signature start at or after the last query's lower bound,
    /// once found; later queries reuse it while it stays in range.
    pending: Option<usize>,
    /// No signature start exists at or after the point the cursor reached.
    drained: bool,
    /// Scanning resumes at this offset when no start is pending.
    resume: usize,
}

impl<'a> SigStarts<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, pending: None, drained: false, resume: 0 }
    }

    /// Whether a 22-byte EOCD record starts in `[lo, hi)`: a signature at
    /// `at` with the whole record in bounds (`at + 22 <= len`).
    fn any_in(&mut self, lo: usize, hi: usize) -> bool {
        observation_contract! {
            rules: "-";
            collections: "field.bytes*2";
            scope: "one forward pass over the input's EOCD signature starts, shared by every overlap query of the scan";
            loss: "none; a signature start is only ever reported, never owned";
            fallback: "report a start only when the pass reaches it in bounds";
            package_loss: "independent";
        }

        if let Some(at) = self.pending {
            if at >= lo {
                return at < hi;
            }
            // The pending start is behind this query; resume after it.
            self.pending = None;
            self.resume = at + 1;
        }
        if self.drained {
            return false;
        }
        let mut at = self.resume.max(lo);
        while at + 22 <= self.bytes.len() {
            if u32_at(self.bytes, at) == Some(0x0605_4B50) {
                self.pending = Some(at);
                return at < hi;
            }
            at += 1;
        }
        self.drained = true;
        false
    }
}

/// Look for an EOCD whose comment ends immediately before another local header.
fn check_concatenated_archives(bytes: &[u8], readable: bool, acc: &mut Acc) {
    observation_contract! {
        rules: "PKG-CONCATENATED";
        collections: "field.entries*4,field.first*1";
        scope: "input-budgeted EOCD scan respecting declared comments and at most two candidate archive splits";
        loss: "split budget, an unsupported boundary layout, or incomplete isolated package loading";
        fallback: "report incomplete coverage for unresolved candidate boundaries";
        package_loss: "independent";
    }

    const CANDIDATE_LIMIT: usize = 2;
    let exact_ends = exact_end_footers(bytes);
    if readable {
        acc.ran("PKG-CONCATENATED");
    } else if exact_ends.is_empty() {
        return;
    }
    let mut remaining = CANDIDATE_LIMIT;
    let mut unresolved = false;
    let mut blocked_end = 0;
    let mut sig_starts = SigStarts::new(bytes);
    let mut walks = FooterWalks::new(acc.limits.entries);
    for (footer, byte) in bytes.iter().enumerate() {
        if *byte != b'P' || u32_at(bytes, footer) != Some(0x0605_4B50) {
            continue;
        }
        let Some(comment) = u16_at(bytes, footer + 20) else {
            continue;
        };
        let boundary = footer + 22 + usize::from(comment);
        // A footer starting inside an earlier footer's unresolved comment span can never
        // certify a split. When its own declared comment ends within that span it can neither
        // certify nor extend the span, so it is skipped outright; when its comment reaches
        // past the span it is still walked below, so a non-Rejected outcome transitively
        // extends the blocked span across its own comment — an overlapped outer footer is
        // never silently dropped from the blocking it is owed.
        let blocked = footer < blocked_end;
        if blocked && boundary <= blocked_end {
            continue;
        }
        // A trailing archive normally starts with a local header; a supported stub prefix puts other bytes first,
        // so a later footer-like record that ends the input keeps the boundary in play, as for the first archive.
        let header_follows = u32_at(bytes, boundary) == Some(0x0403_4B50);
        let stub_candidate = !header_follows && boundary < bytes.len() && exact_ends.first().is_some_and(|&last| last >= boundary);
        // Comment ownership is never adjudicated. A declared comment that itself holds an EOCD
        // signature start makes the boundary unresolvable: the record inside the comment cannot be
        // told apart from a footer the comment hides, so no split is certified from this footer or
        // from any record starting inside its comment span, and the boundary is reported
        // unresolved below. A comment holding no signature start hides no candidate — the scan
        // only ever reacts to signature starts — so nothing is skipped for it either. The one
        // exception is a comment consisting of exactly one record that declares this footer's
        // own directory (see `duplicate_pointer_comment`): whichever of the two records a
        // reader believes, it selects the same directory, so the comment hides no alternative
        // boundary and the footer is treated as if the record were not there.
        let in_bounds_comment = comment != 0 && boundary <= bytes.len();
        let overlaps_eocd = in_bounds_comment && sig_starts.any_in(footer + 22, boundary) && !duplicate_pointer_comment(bytes, footer, comment);
        // A footer whose comment holds no footer-like record anchors nothing when nothing follows
        // it, and its walk only matters when something follows.
        if !overlaps_eocd && !header_follows && !stub_candidate {
            continue;
        }
        let first_count = match walks.footer(bytes, footer, acc.limits.entries) {
            Footer::Verified(count) | Footer::PrefixAnchored(count) | Footer::Unanchored(count) => {
                if overlaps_eocd {
                    unresolved = true;
                    blocked_end = blocked_end.max(boundary);
                    continue;
                }
                Some(count)
            }
            Footer::Undecided(count) => {
                // Too large to walk within the entry budget: neither trusted nor dismissed.
                if overlaps_eocd {
                    unresolved = true;
                    blocked_end = blocked_end.max(boundary);
                    continue;
                }
                unresolved |= in_bounds_comment;
                Some(count)
            }
            Footer::Rejected => None,
        };
        if blocked {
            continue;
        }
        if !header_follows && !stub_candidate {
            continue;
        }
        let (first, second) = bytes.split_at(boundary);
        // The second archive's own footer is among the exact-end records whose directory is plausible in the
        // second slice. A lookalike inside its comment can be plausible too, so every plausible candidate is
        // tried in decreasing offset order, each attempt charged to the shared budget; the first one before the
        // boundary ends the list.
        let mut next = walks.plausible(&exact_ends, boundary, second, 0);
        if (first_count.is_none() || !header_follows) && next.is_none() {
            continue;
        }
        if remaining == 0 {
            unresolved = true;
            break;
        }
        if !readable && remaining == CANDIDATE_LIMIT {
            acc.ran("PKG-CONCATENATED");
        }
        remaining -= 1;
        let first_rels =
            if first_count.is_some_and(|count| count <= acc.limits.entries as u64) { standalone_opc(first, footer, acc.limits) } else { None };
        // The claim is two complete OPC packages: the first slice must clear the same bar as the
        // second — loaded with its package relationships read cleanly, not merely loaded.
        if first_rels != Some(true) {
            unresolved = true;
            continue;
        }
        // An attempt is fully charged and completed before any successor is searched for: the lookahead runs
        // only when another attempt is actually needed, so it cannot spend the budget the attempt in hand needs.
        while let Some((at, last, count)) = next {
            if count > acc.limits.entries as u64 {
                next = walks.plausible_successor(&exact_ends, boundary, second, at);
                continue;
            }
            // No trailing load remains: a further candidate cannot certify, so stop retrying the
            // slice instead of repeating refused work; the boundary stays unresolved below.
            if first != second && walks.loads_left == 0 {
                break;
            }
            // The claim is that the second archive is complete, so its package relationships must have been read
            // cleanly whichever way it was loaded. Identical slices share one load.
            let second_rels = if first == second { first_rels } else { standalone_trailing(second, last, acc.limits, &mut walks) };
            if second_rels == Some(true) {
                acc.add(&crate::PKG_CONCATENATED, None, format!("a second complete OPC archive starts at byte {boundary}"));
                return;
            }
            // Identical slices were just loaded; a refused charge is reported through the spent flag below.
            if first == second {
                break;
            }
            next = walks.plausible_successor(&exact_ends, boundary, second, at);
        }
        unresolved = true;
    }
    unresolved |= walks.spent;
    if unresolved {
        acc.note("concatenated archive checking could not resolve a candidate boundary within the ZIP layout and examination limits".to_string());
        acc.set_incomplete();
    }
}

/// Package loads of trailing slices one scan may perform: a whole-slice load for each candidate
/// attempt across the two candidate splits. Further attempts are refused, never silently passed.
const TRAILING_LOADS: usize = 4;

/// Scan-wide accounting for central-record walks. Every walk of a directory is charged its declared record
/// count against one budget, and a walk already done for the same directory is reused, so many footer-like
/// records aimed at one directory cost one walk. Two archives at the entry limit, each with its footer, fit
/// the budget with room for lookalikes inside entry data.
struct FooterWalks {
    budget: usize,
    /// A walk was refused because the budget ran out; the scan must report incomplete coverage.
    spent: bool,
    /// Whole or bounded package loads of a trailing slice still allowed in this scan. Loads are the expensive
    /// work (extraction and XML), so they share one aggregate allowance across every candidate attempt.
    loads_left: usize,
    /// Package loads of a trailing slice performed so far in this scan.
    loads: usize,
    /// (directory start, record count) -> the footer position walked from and its outcome. A walk that
    /// found the directory consistent holds for any later footer, since a later footer only adds room.
    walked_footers: HashMap<(usize, u64), (usize, Footer)>,
}

impl FooterWalks {
    fn new(entries: usize) -> Self {
        observation_contract! {
            rules: "-";
            collections: "type.HashMap*1";
            scope: "empty per-scan memo of walked directories, filled at most once per charged walk";
            loss: "none; an empty memo only forgoes reuse";
            fallback: "walk the directory again, charged against the scan-wide budget";
            package_loss: "independent";
        }

        Self { budget: entries.saturating_mul(4), spent: false, loads_left: TRAILING_LOADS, loads: 0, walked_footers: HashMap::new() }
    }

    /// Spend `cost` units of the scan-wide budget; false (and `spent`) when it is exhausted.
    fn charge(&mut self, cost: usize) -> bool {
        match self.budget.checked_sub(cost) {
            Some(rest) => {
                self.budget = rest;
                true
            }
            None => {
                self.spent = true;
                false
            }
        }
    }

    /// Spend one trailing-slice package load; false (and `spent`) when the scan's load allowance is used up.
    fn charge_load(&mut self) -> bool {
        match self.loads_left.checked_sub(1) {
            Some(rest) => {
                self.loads_left = rest;
                self.loads += 1;
                true
            }
            None => {
                self.spent = true;
                false
            }
        }
    }

    /// Load a trailing slice in isolation, charged to the scan's shared load allowance. A refused charge
    /// reports no archive and leaves `spent` set, so the scan keeps its incomplete-coverage note.
    fn load_trailing(&mut self, bytes: &[u8], footer: usize, limits: crate::Limits) -> Option<bool> {
        if self.charge_load() { standalone_opc(bytes, footer, limits) } else { None }
    }

    fn footer(&mut self, bytes: &[u8], footer: usize, limit: usize) -> Footer {
        observation_contract! {
            rules: "-";
            collections: "field.walked_footers*2";
            scope: "memo lookup and insert keyed by directory start and count, one insert per budget-charged walk";
            loss: "a refused walk (budget spent), or a cached rejected walk, which is never reused";
            fallback: "a refused charge reports the footer unanchored so the scan records incomplete coverage; a cached rejection is charged again and, when the charge succeeds, verified afresh under the new footer's upper bound, returning that result";
            package_loss: "independent";
        }

        let Some((start, count)) = directory_at(bytes, footer) else {
            return Footer::Rejected;
        };
        // Checked before the memo: a consistent footer's walk must not vouch for an inconsistent one.
        if zip32_inconsistent(bytes, footer) {
            return Footer::Rejected;
        }
        if count > limit as u64 {
            return Footer::Undecided(count);
        }
        if let Some(&(walked_from, outcome)) = self.walked_footers.get(&(start, count))
            && footer >= walked_from
            && !matches!(outcome, Footer::Rejected)
        {
            return outcome;
        }
        if !self.charge(usize::try_from(count).unwrap_or(usize::MAX)) {
            return Footer::Unanchored(count);
        }
        let outcome = verify_footer(bytes, footer, limit);
        self.walked_footers.insert((start, count), (footer, outcome));
        outcome
    }

    /// The next plausible second-archive footer among the exact-end candidates
    /// from index `from`: each candidate examined is charged to the scan-wide
    /// budget. `boundary` is where the second slice starts in the whole input;
    /// `second` is that slice. Returns the candidate's exact-end index, its
    /// position within the slice, and its entry count.
    fn plausible(&mut self, exact_ends: &[usize], boundary: usize, second: &[u8], from: usize) -> Option<(usize, usize, u64)> {
        exact_ends[from..]
            .iter()
            .enumerate()
            .map_while(|(at, &last)| last.checked_sub(boundary).map(|last| (from + at, last)))
            .take_while(|_| self.charge(1))
            .find_map(|(at, last)| archive_count_at(second, last).map(|count| (at, last, count)))
    }

    /// The successor of the candidate at index `at`. A successor search is
    /// charged work like the search it extends, and once the load allowance is
    /// exhausted no candidate it could return can certify — so it returns None
    /// without charging, rather than spending layout budget on a search whose
    /// result could never be attempted.
    fn plausible_successor(&mut self, exact_ends: &[usize], boundary: usize, second: &[u8], at: usize) -> Option<(usize, usize, u64)> {
        if self.loads_left == 0 {
            return None;
        }
        self.plausible(exact_ends, boundary, second, at + 1)
    }
}

/// Every EOCD-like record with a comment ending exactly at EOF, within its 16-bit comment window, last first.
fn exact_end_footers(bytes: &[u8]) -> Vec<usize> {
    observation_contract! {
        rules: "-";
        collections: "type.Vec*2";
        scope: "footer-like records inside the last 16-bit comment window of the input, at most one per byte offset";
        loss: "input shorter than a footer, or no record whose comment ends at the end of the input";
        fallback: "an empty list: no exact-end candidate, so the scan reports nothing for an unreadable input";
        package_loss: "independent";
    }

    let Some(last) = bytes.len().checked_sub(22) else {
        return Vec::new();
    };
    (last.saturating_sub(0xFFFF)..=last)
        .rev()
        .filter(|&footer| {
            u32_at(bytes, footer) == Some(0x0605_4B50)
                && u16_at(bytes, footer + 20).is_some_and(|comment| footer + 22 + usize::from(comment) == bytes.len())
        })
        .collect()
}

/// The outcome of checking whether an EOCD-like record is the footer of an archive starting at byte zero.
#[derive(Clone, Copy)]
enum Footer {
    Verified(u64),
    /// The directory passes the preflight but is larger than the entry budget, so it was not walked.
    Undecided(u64),
    /// The records are consistent with the bytes but do not prove the archive's extent (a prepended stub,
    /// unresolved ZIP64 fields). It can warrant an isolated-load attempt but never skips input.
    Unanchored(u64),
    /// The records describe one contiguous archive whose entries abut from the end of a stub prefix
    /// to the directory: the archive is genuine, so the footer owns its declared comment, but its
    /// extent does not begin at byte zero.
    PrefixAnchored(u64),
    Rejected,
}

/// Walk the directory the record declares and require it to describe the bytes before it as an archive
/// that starts at byte zero: each record's name and size agree with the local header it points at, and the
/// entries abut from offset zero to the directory (a data descriptor may follow an entry). A record copied
/// into entry data cannot satisfy this without being a consistent archive of its own.
fn verify_footer(bytes: &[u8], footer: usize, limit: usize) -> Footer {
    observation_contract! {
        rules: "-";
        collections: "field.first*1,type.Vec*2";
        scope: "entry-budgeted central records of one candidate footer";
        loss: "a directory larger than the entry budget, or records that do not describe the preceding bytes";
        fallback: "reject the footer, or leave it undecided so the caller records incomplete coverage";
        package_loss: "independent";
    }

    let Some((start, count)) = directory_at(bytes, footer) else {
        return Footer::Rejected;
    };
    // The reader refuses a ZIP32 footer whose disks or counts disagree, so it cannot anchor its comment.
    if zip32_inconsistent(bytes, footer) {
        return Footer::Rejected;
    }
    if count > limit as u64 {
        return Footer::Undecided(count);
    }
    // (local offset, end of entry data, descriptor lengths proven to follow it as a bit set, bit n for n bytes; zero when none)
    let mut spans: Vec<(usize, usize, u32)> = Vec::new();
    // Every record's identity was established: its ZIP64 fields (central and local) resolved and compared.
    let mut identified = true;
    let mut at = start;
    for _ in 0..count {
        let walked = (|| {
            if u32_at(bytes, at)? != 0x0201_4B50 {
                return None;
            }
            let flags = u16_at(bytes, at + 8)?;
            let compressed = u32_at(bytes, at + 20)?;
            let uncompressed = u32_at(bytes, at + 24)?;
            let name_len = usize::from(u16_at(bytes, at + 28)?);
            let extra_len = usize::from(u16_at(bytes, at + 30)?);
            let lengths = name_len + extra_len + usize::from(u16_at(bytes, at + 32)?);
            let offset = u32_at(bytes, at + 42)?;
            let next = at.checked_add(46)?.checked_add(lengths)?;
            if name_len == 0 || next > footer {
                return None;
            }
            let extra = bytes.get(at + 46 + name_len..at + 46 + name_len + extra_len)?;
            // A ZIP64 record keeps its sizes or offset in the extra field; without them it proves nothing.
            let Some((size, full_size, local)) = central_fields(extra, uncompressed, compressed, offset) else {
                return Some((next, false));
            };
            let local = usize::try_from(local).ok()?;
            if local >= start || u32_at(bytes, local)? != 0x0403_4B50 || usize::from(u16_at(bytes, local + 26)?) != name_len {
                return None;
            }
            if bytes.get(local + 30..local + 30 + name_len)? != bytes.get(at + 46..at + 46 + name_len)? {
                return None;
            }
            let local_extra_len = usize::from(u16_at(bytes, local + 28)?);
            let local_extra = bytes.get(local + 30 + name_len..local + 30 + name_len + local_extra_len)?;
            // The local header may use a different size representation than the directory; compare resolved values.
            let Some(local_size) = local_compressed(local_extra, u32_at(bytes, local + 22)?, u32_at(bytes, local + 18)?) else {
                return Some((next, false));
            };
            // Descriptor status needs both records to agree; the directory alone never establishes it.
            let descriptor = flags & 0x8 != 0;
            if (u16_at(bytes, local + 6)? & 0x8 != 0) != descriptor {
                return Some((next, false));
            }
            if descriptor {
                // A streamed local header carries no sizes (or the same ones); anything else contradicts the directory.
                if local_size != 0 && local_size != size {
                    return Some((next, false));
                }
            } else if local_size != size {
                return None;
            }
            let end = local.checked_add(30 + name_len + local_extra_len)?.checked_add(usize::try_from(size).ok()?)?;
            let lengths = if descriptor {
                // The descriptor must sit at the end of the data and repeat the directory's checksum and sizes.
                let found = descriptor_lengths(bytes, end, u32_at(bytes, at + 16)?, size, full_size);
                if found == 0 {
                    return Some((next, false));
                }
                found
            } else {
                0
            };
            spans.push((local, end, lengths));
            Some((next, true))
        })();
        match walked {
            Some((next, known)) => {
                identified &= known;
                at = next;
            }
            None => return Footer::Rejected,
        }
    }
    // Entries must abut to the directory from the archive's first entry: byte zero for an ordinary
    // archive, or the end of a stub prefix. Otherwise the records are consistent but the archive's
    // extent is unproven (gaps between entries, or ZIP64 fields that could not be resolved).
    if identified {
        spans.sort_unstable();
        let base = spans.first().map_or(0, |span| span.0);
        let (mut cursor, mut lengths) = (base, 0u32);
        for (local, end, next_lengths) in spans {
            // The gap is empty, or exactly one validated descriptor.
            if local < cursor || (local != cursor && !descriptor_fits(lengths, local - cursor)) {
                return Footer::Unanchored(count);
            }
            cursor = end;
            lengths = next_lengths;
        }
        if start < cursor || (start != cursor && !descriptor_fits(lengths, start - cursor)) {
            return Footer::Unanchored(count);
        }
        if base == 0 { Footer::Verified(count) } else { Footer::PrefixAnchored(count) }
    } else {
        Footer::Unanchored(count)
    }
}

/// The ZIP64 extended-information body (header id 1) of an extra field, when the field is well formed.
fn zip64_body(extra: &[u8]) -> Option<&[u8]> {
    let mut at = 0;
    while at + 4 <= extra.len() {
        let id = u16_at(extra, at)?;
        let len = usize::from(u16_at(extra, at + 2)?);
        let body = extra.get(at + 4..at + 4 + len)?;
        if id == 1 {
            return Some(body);
        }
        at += 4 + len;
    }
    None
}

/// Resolve a central record's compressed size and local header offset, reading each saturated field from
/// the ZIP64 extra in the order uncompressed size, compressed size, offset.
fn central_fields(extra: &[u8], uncompressed: u32, compressed: u32, offset: u32) -> Option<(u64, u64, u64)> {
    if uncompressed != u32::MAX && compressed != u32::MAX && offset != u32::MAX {
        return Some((u64::from(compressed), u64::from(uncompressed), u64::from(offset)));
    }
    let body = zip64_body(extra)?;
    let mut cursor = 0;
    let mut take = |saturated: u32| -> Option<u64> {
        if saturated != u32::MAX {
            return Some(u64::from(saturated));
        }
        let value = u64_at(body, cursor)?;
        cursor += 8;
        Some(value)
    };
    let uncompressed = take(uncompressed)?;
    let compressed = take(compressed)?;
    let offset = take(offset)?;
    Some((compressed, uncompressed, offset))
}

/// Whether a gap of `gap` bytes is exactly one of the descriptor lengths in the bit set.
fn descriptor_fits(lengths: u32, gap: usize) -> bool {
    gap < 32 && lengths & (1 << gap) != 0
}

/// The byte lengths (as a bit set) a data descriptor at `at` may have, keeping only layouts whose checksum
/// and sizes equal the central record's. Covers 32- and 64-bit sizes, each with and without the signature.
fn descriptor_lengths(bytes: &[u8], at: usize, crc: u32, compressed: u64, uncompressed: u64) -> u32 {
    let mut found = 0;
    // `at` can lie anywhere a hostile directory's sizes point, so every offset is computed checked.
    for signed in [true, false] {
        let body = if signed {
            if u32_at(bytes, at) != Some(0x0807_4B50) {
                continue;
            }
            let Some(body) = at.checked_add(4) else {
                continue;
            };
            body
        } else {
            at
        };
        if u32_at(bytes, body) != Some(crc) {
            continue;
        }
        let field = |offset: usize| body.checked_add(offset);
        let narrow = field(4)
            .zip(field(8))
            .and_then(|(c, u)| u32_at(bytes, c).zip(u32_at(bytes, u)))
            .is_some_and(|(c, u)| u64::from(c) == compressed && u64::from(u) == uncompressed);
        let wide = field(4)
            .zip(field(12))
            .and_then(|(c, u)| u64_at(bytes, c).zip(u64_at(bytes, u)))
            .is_some_and(|(c, u)| c == compressed && u == uncompressed);
        let head = body - at + 4;
        if narrow {
            found |= 1 << (head + 8);
        }
        if wide {
            found |= 1 << (head + 16);
        }
    }
    found
}

/// Resolve a local header's compressed size independently of the directory's representation. A local
/// ZIP64 extra carries the uncompressed then the compressed size.
fn local_compressed(extra: &[u8], uncompressed: u32, compressed: u32) -> Option<u64> {
    if uncompressed != u32::MAX && compressed != u32::MAX {
        return Some(u64::from(compressed));
    }
    let body = zip64_body(extra)?;
    if body.len() >= 16 {
        return u64_at(body, 8);
    }
    // A short body holds only the saturated fields, uncompressed first.
    let compressed_at = if uncompressed == u32::MAX { 8 } else { 0 };
    if compressed == u32::MAX { u64_at(body, compressed_at) } else { Some(u64::from(compressed)) }
}

/// Preflight relative directory offsets before asking the package loader to verify a split.
/// Size is deliberately ignored, matching the existing directory walk's count-driven policy.
fn archive_count_at(bytes: &[u8], footer: usize) -> Option<u64> {
    directory_at(bytes, footer).map(|(_, count)| count)
}

/// True when the footer is a ZIP32 record whose this-disk count differs from its total or whose disk numbers
/// differ: the consistency rule `find_eocd` applies. A footer resolved through a ZIP64 locator keeps its own path.
fn zip32_inconsistent(bytes: &[u8], footer: usize) -> bool {
    let (Some(total), Some(start)) = (u16_at(bytes, footer + 10), u32_at(bytes, footer + 16)) else {
        return false;
    };
    if (total == u16::MAX || start == u32::MAX) && footer.checked_sub(20).and_then(|locator| u32_at(bytes, locator)) == Some(0x0706_4B50) {
        return false;
    }
    u16_at(bytes, footer + 8) != Some(total) || u16_at(bytes, footer + 4) != u16_at(bytes, footer + 6)
}

/// The directory start and record count a footer declares, when the start holds a central header.
fn directory_at(bytes: &[u8], footer: usize) -> Option<(usize, u64)> {
    let count = u16_at(bytes, footer + 10)?;
    let start = u32_at(bytes, footer + 16)?;
    let (start, count) =
        if (count == u16::MAX || start == u32::MAX) && footer.checked_sub(20).and_then(|locator| u32_at(bytes, locator)) == Some(0x0706_4B50) {
            let directory = zip64_directory_for_footer(bytes, footer)?;
            (directory.start, directory.count)
        } else {
            (u64::from(start), u64::from(count))
        };
    let start = usize::try_from(start).ok()?;
    if count == 0 || start >= footer || count > ((footer - start) / 46) as u64 || u32_at(bytes, start) != Some(0x0201_4B50) {
        return None;
    }
    Some((start, count))
}

/// The locator-targeted ZIP64 record only; never follow the reader's forward scan.
fn zip64_directory_for_footer(bytes: &[u8], eocd: usize) -> Option<DirectoryView> {
    let locator = eocd.checked_sub(20)?;
    if u32_at(bytes, locator)? != 0x0706_4B50 {
        return None;
    }
    let off = usize::try_from(u64_at(bytes, locator + 8)?).ok()?;
    let expected = u64::try_from(locator.checked_sub(off)?).ok()?;
    if u32_at(bytes, off)? != 0x0606_4B50 {
        return None;
    }
    let size = u64_at(bytes, off + 4)?;
    let count = u64_at(bytes, off + 32)?;
    let cd_off = u64_at(bytes, off + 48)?;
    // The locator is only a hint to the reader. A non-adjacent record can steer this
    // parser to a decoy; reject it rather than following the reader's forward scan.
    if size < 44
        || size.checked_add(12)? != expected
        || u32_at(bytes, locator + 16)? > 1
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

/// Load the trailing slice of a split. The slice is read whole: no shortened
/// view is built, so a record copied into the trailing archive's declared
/// comment can never be made to disappear. When that comment itself holds an
/// EOCD signature start, the real footer cannot be told apart from the copy,
/// so certification is withheld and the caller reports the candidate boundary
/// unresolved rather than guessing which record owns the comment — unless the
/// comment is exactly one record declaring the footer's own directory (see
/// `duplicate_pointer_comment`), a duplicate pointer that selects the same
/// directory as the real footer.
fn standalone_trailing(bytes: &[u8], footer: usize, limits: crate::Limits, walks: &mut FooterWalks) -> Option<bool> {
    observation_contract! {
        rules: "-";
        collections: "-";
        scope: "one whole-slice load of the trailing archive, charged to the scan's shared load allowance";
        loss: "a trailing comment holding an EOCD signature start other than a lone record declaring the footer's own directory, a candidate starting inside such a comment, a directory larger than the entry budget, or an exhausted load allowance";
        fallback: "withhold certification; the caller reports the candidate boundary unresolved";
        package_loss: "independent";
    }

    let comment = u16_at(bytes, footer + 20).unwrap_or(0);
    if (eocd_start_in(bytes, footer + 22, bytes.len()) && !duplicate_pointer_comment(bytes, footer, comment))
        || in_enclosing_eocd_comment(bytes, footer)
    {
        return None;
    }
    walks.load_trailing(bytes, footer, limits)
}

/// Whether `footer` starts inside an earlier EOCD record's in-bounds comment span
/// `[g + 22, g + 22 + comment_g)` that holds an EOCD signature start and is not a
/// duplicate-pointer comment. Only offsets within `[footer.saturating_sub(22 + 0xFFFF), footer)`
/// can reach `footer` with a 16-bit comment length, so the scan is bounded.
fn in_enclosing_eocd_comment(bytes: &[u8], footer: usize) -> bool {
    let Some(hi) = footer.checked_sub(22) else {
        return false;
    };
    let lo = footer.saturating_sub(22 + usize::from(u16::MAX));
    (lo..=hi).any(|g| {
        u32_at(bytes, g) == Some(0x0605_4B50)
            && u16_at(bytes, g + 20).is_some_and(|comment| {
                let start = g + 22;
                start.checked_add(usize::from(comment)).is_some_and(|end| {
                    end > footer && end <= bytes.len() && eocd_start_in(bytes, start, end) && !duplicate_pointer_comment(bytes, g, comment)
                })
            })
    })
}

/// Whether `[start, end)` holds the start of a 22-byte EOCD record: its
/// signature, with the whole record in bounds. The span a trailing archive's
/// comment can cover is bounded by the 16-bit comment length, so this scan is
/// bounded too.
fn eocd_start_in(bytes: &[u8], start: usize, end: usize) -> bool {
    (start..end).any(|at| at + 22 <= bytes.len() && u32_at(bytes, at) == Some(0x0605_4B50))
}

/// Whether the footer at `footer` declares a comment consisting of exactly
/// one EOCD record that selects the same directory as the footer itself.
/// Such a comment is a duplicate pointer to the directory the footer already
/// selects: it is not a second archive, it introduces no alternative
/// boundary, and a reader selecting either record lands on the same
/// directory, so the comment does not make a boundary unresolved. The pair
/// must be consistent single-disk ZIP32 records in which only the directory
/// size field may differ — the one field a reader ignores when both records
/// agree on start and count. Neither count nor start may be a ZIP64
/// sentinel: a sentinel record is resolved through a locator the comment
/// copy does not carry, so raw field equality would not imply the same
/// selection. The this-disk count (the count a reader selects by) must
/// equal the total on both records, both disk numbers must be zero, the
/// copied record must declare no comment of its own (a nonzero inner
/// comment would end it at a different boundary than the footer's), and no
/// second EOCD signature may start inside the comment — one could hide in
/// the size field. Any other EOCD-bearing comment — a record declaring a
/// different directory, bytes before or after the record, or more than one
/// record — is not a duplicate pointer; its ownership is never adjudicated.
fn duplicate_pointer_comment(bytes: &[u8], footer: usize, comment: u16) -> bool {
    if comment != 22 || footer + 44 > bytes.len() {
        return false;
    }
    let inner = footer + 22;
    let Some(count) = u16_at(bytes, footer + 10) else {
        return false;
    };
    let Some(start) = u32_at(bytes, footer + 16) else {
        return false;
    };
    u32_at(bytes, footer) == Some(0x0605_4B50)
        && u32_at(bytes, inner) == Some(0x0605_4B50)
        && u16_at(bytes, footer + 4) == Some(0)
        && u16_at(bytes, footer + 6) == Some(0)
        && u16_at(bytes, inner + 4) == Some(0)
        && u16_at(bytes, inner + 6) == Some(0)
        && count != u16::MAX
        && u16_at(bytes, footer + 8) == Some(count)
        && u16_at(bytes, inner + 8) == Some(count)
        && u16_at(bytes, inner + 10) == Some(count)
        && start != u32::MAX
        && u32_at(bytes, inner + 16) == Some(start)
        && u16_at(bytes, inner + 20) == Some(0)
        && !eocd_start_in(bytes, inner + 1, footer + 44)
}

/// Isolated loading reuses the normal entry, decompression and XML budgets. `None` when the slice is not a
/// complete OPC archive; otherwise whether its package-level relationships part was read cleanly.
fn standalone_opc(bytes: &[u8], footer: usize, limits: crate::Limits) -> Option<bool> {
    observation_contract! {
        rules: "-";
        collections: "field.content_types*3,field.incomplete*1,field.rels*1";
        scope: "isolated ZIP slice with its own directory and loadable Word main";
        loss: "unreadable package or incomplete package loading";
        fallback: "do not infer a complete OPC archive";
        package_loss: "independent";
    }

    let mut probe = Acc::with_limits(limits);
    probe.expected_footer = Some(footer);
    // The probe's report is discarded, including its doctype and XML scans: its shapes must not
    // be traced as shapes of the input under validation.
    #[cfg(test)]
    let _shape_trace_suspension = crate::evidence_audit_tests::suspend_shape_tracing();
    let pkg = load(bytes, &mut probe)?;
    if probe.is_incomplete() || !pkg.content_types_present || pkg.content_types.inventory_invalid || pkg.content_types.malformed_declaration {
        return None;
    }
    // A malformed or partly read package-level relationships part does not make the slice incomplete, but it
    // cannot certify an archive as the complete one.
    let rels_clean = !pkg.rels.iter().any(|part| part.name.eq_ignore_ascii_case("_rels/.rels") && (part.incomplete || !part.inventory_complete));
    match &pkg.main {
        Resolution::One(main) => {
            (pkg.content_types.of(main).is_some_and(is_main_content_type) && main_xml_loadable(&pkg, main, probe)).then_some(rels_clean)
        }
        Resolution::Absent | Resolution::Unknown(_) | Resolution::Ambiguous(_) => None,
    }
}

/// Apply the standalone XML scanner and prolog grading to the isolated main part.
fn main_xml_loadable(pkg: &Package, main: &str, mut probe: Acc) -> bool {
    observation_contract! {
        rules: "XML-DOCTYPE";
        collections: "field.findings*1,field.unknown_prefixes*1,lookup.entry_by_name*1";
        scope: "resolved main entry and its bounded XML scan";
        loss: "unsupported profile, unreadable XML, syntax errors, or exhausted scan budget";
        fallback: "leave independent document loadability undecided";
        package_loss: "independent";
    }

    if !matches!(entry_point_profile(pkg), Resolution::One(EntryPointProfile::Transitional)) || !crate::owner_roots_supported(pkg, &mut probe) {
        return false;
    }
    let Resolution::One(entry) = entry_by_name(pkg, main) else {
        return false;
    };
    let Some(text) = entry.decoded.as_deref() else {
        return false;
    };
    crate::check_doctypes(pkg, &mut probe);
    let scan = crate::scan::scan_part(&entry.name, text, crate::scan::PartRole::Main, &mut probe);
    let incomplete = probe.is_incomplete();
    let report = probe.finish();
    scan.syntax_complete
        && scan.unknown_prefixes.is_empty()
        && crate::scan::invalid_literal_char(text).is_none()
        && !incomplete
        && !report.findings.iter().any(|finding| {
            finding.part.as_deref() == Some(entry.name.as_str())
                && (finding.severity == crate::Severity::Corrupt || (finding.rule == "XML-DOCTYPE" && finding.severity == crate::Severity::Error))
        })
}

/// Reject disputed directory identities before deriving duplicates or absence from them.
fn reader_checked_directory<'a>(
    bytes: &'a [u8],
    zip: &zip::ZipArchive<Cursor<&[u8]>>,
    limit: usize,
    expected_footer: Option<usize>,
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
            // The reader can select a later copy of the footer inside the comment.
            // An undisputed selection still has to describe a directory before the
            // comment-owning footer of the isolated slice.
            expected_footer.is_some_and(|footer| selected.footer < footer || cd.as_ref().is_none_or(|dir| dir.end > footer))
                || (cd.is_none()
                    && selected
                        .directory
                        .as_ref()
                        .is_some_and(|directory| usize::try_from(directory.start).ok().and_then(|start| u32_at(bytes, start)) == Some(0x0201_4B50)))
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
    Some(CentralDirectory { start: cd_off, end: i, consistent, names, decoded_names, total: count, truncated })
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
    footer: usize,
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
            selected =
                Some(EocdSelection { footer: i, directory: candidate.directory, exact_end: candidate.comment_end == bytes.len(), disputed: false });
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
/// Rewriting once, here, lets every later comparison of a target against an entry name (dangling,
/// reachability, ownership, content type) agree. A decoded target that matches an entry as stored
/// always wins and is left alone; otherwise the as-spelled target is matched against the stored
/// names and, on a hit, replaces the decoded one. Matching is ASCII case-insensitive. The match is on
/// the spelling, never on a decoded entry name, so a target whose escapes did not decode to valid
/// UTF-8 (`caf%E9.png`) or that encoded a separator (`a%2Fb.png`) is aligned only with an entry
/// spelled the same, and is never folded onto the replacement text or folder its decoding invents.
/// When entry discovery is incomplete nothing is rewritten: the exact spelling may sit beyond the
/// examined prefix.
fn align_targets_with_entries(entries: &[Entry], rels: &mut [RelsPart], entries_complete: bool) {
    observation_contract! {
        rules: "-";
        collections: "field.rels*1,type.HashMap*1";
        scope: "internal part-name spelling alignment of resolved relationship targets; no absence is concluded";
        loss: "raw entries may be an examined prefix";
        fallback: "an unmatched target, or any target while entry discovery is incomplete, keeps its resolved spelling";
        package_loss: "independent";
    }

    if !entries_complete {
        return;
    }
    let stored: HashMap<String, &str> = entries.iter().filter(|e| !e.is_dir).map(|e| (e.name.to_ascii_lowercase(), e.name.as_str())).collect();
    for rel in rels.iter_mut().flat_map(|rp| rp.rels.iter_mut()) {
        let (Some(target), Some(spelled)) = (rel.target_abs.as_mut(), rel.target_spelled.as_ref()) else { continue };
        if stored.contains_key(&target.to_ascii_lowercase()) {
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
    let Some(rp) = pkg.rels.iter().find(|rp| rp.name.eq_ignore_ascii_case("_rels/.rels")) else {
        return Resolution::discovered(None, complete);
    };
    let mut transitional = false;
    let mut strict = false;
    for r in rp.rels.iter().filter(|r| !r.external && is_office_document_relationship(&r.kind)) {
        if r.kind == "http://purl.oclc.org/ooxml/officeDocument/relationships/officeDocument" {
            strict = true;
        } else {
            transitional = true;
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
    let (complete, valid) = parse_opc_children(text, b"Types", b"http://schemas.openxmlformats.org/package/2006/content-types", guard, |e| {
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
    ct.inventory_invalid = !valid;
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

/// Extract and record an `Override` or `Default` content type declaration from an XML element.
fn record_content_type(e: &BytesStart, ct: &mut ContentTypes) {
    observation_contract! {
        rules: "-";
        collections: "field.defaults*1,field.dup_defaults*1,field.dup_overrides*1,field.malformed_default_keys*1,field.malformed_override_keys*1,field.overrides*1";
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
    // A declaration keyed by the other element's attribute stores the wrong key: a `Default` carrying `PartName` is read by
    // `PartName` above, so it is flagged for the certification path only.
    let malformed = if l == b"Override" {
        attr_plain(e, b"PartName").is_none()
    } else {
        attr_plain(e, b"Extension").is_none() || attr_plain(e, b"PartName").is_some()
    };
    ct.malformed_declaration |= malformed;
    let Some(key) = key else { return };
    let Some(value) = attr_plain(e, b"ContentType") else {
        ct.malformed_declaration = true;
        return;
    };
    let key = key.trim_start_matches('/').to_ascii_lowercase();
    let (map, dups, malformed_keys) = if l == b"Override" {
        (&mut ct.overrides, &mut ct.dup_overrides, &mut ct.malformed_override_keys)
    } else {
        (&mut ct.defaults, &mut ct.dup_defaults, &mut ct.malformed_default_keys)
    };
    if malformed {
        malformed_keys.insert(key.clone());
    } else {
        malformed_keys.remove(&key);
    }
    if map.insert(key.clone(), value).is_some() {
        dups.insert(key);
    }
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
    let external = attr_plain(e, b"TargetMode").is_some_and(|m| m.eq_ignore_ascii_case("External"));
    let (target_abs, target_spelled) = match (!external).then(|| resolve(dir, &target)) {
        Some((abs, spelled)) => (Some(abs), Some(spelled)),
        None => (None, None),
    };
    Some((Rel { id: id.into(), role: RelationKind::parse(&kind), kind, target_abs, target_spelled, external }, complete))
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
}
