//! Package model: bounded zip loading, content-type resolution, relationship parsing and the
//! reachability graph shared by the checks.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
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
    /// Number of leading `/` bytes stripped from the ZIP reader's decoded key. Together,
    /// `(name, leading_slashes)` is in bijection with the untrimmed reader key so distinct
    /// slash aliases (`word/Footnotes.xml` vs `/word/Footnotes.xml`) stay distinguishable.
    pub leading_slashes: usize,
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
    overrides: HashMap<String, Option<String>>,
    /// Later declarations were not examined; absence and Default fallbacks are unestablished.
    pub incomplete: bool,
    defaults: HashMap<String, String>,
    /// Unanimous `Default` content types agreed across every complete case-colliding manifest.
    /// Consulted only when `incomplete` is set from a manifest collision and no `overrides` entry
    /// (including a `None` blocker for a disagreeing override) supersedes the part.
    unanimous_defaults: HashMap<String, String>,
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
            collections: "field.defaults*1,field.incomplete*1,field.overrides*1,field.unanimous_defaults*1";
            scope: "source-local bounded extraction; no implicit document owner";
            loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
            fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
            package_loss: "independent";
        }

        let part = part.trim_start_matches('/').to_ascii_lowercase();
        if let Some(t) = self.overrides.get(&part) {
            return t.as_deref();
        }
        let ext = part.rsplit_once('.').map(|(_, e)| e)?;
        // An unexamined Override can supersede any recorded Default; only unanimous Defaults from
        // completely parsed competing manifests remain valid while `incomplete` is set.
        if !self.incomplete {
            return self.defaults.get(ext).map(String::as_str);
        }
        self.unanimous_defaults.get(ext).map(String::as_str)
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

/// Everything loaded from a package once.
pub(crate) struct Package {
    /// Zip entries retained in archive order for lookup and non-colliding tie-breaking.
    pub entries: Vec<Entry>,
    /// Canonical diagnostic iteration order over `entries` when `case_collided_names` is
    /// non-empty (preserving relative archive order among non-colliding slash aliases); empty on
    /// non-colliding archives so diagnostic passes walk `entries` directly without extra work.
    diagnostic_entry_order: Vec<usize>,
    /// Decoded, leading-slash-trimmed names with unexamined competing records.
    pub collapsed_names: HashSet<String>,
    /// Lowercased, leading-slash-trimmed names of non-directory entries with ASCII case-colliding
    /// twins across both the examined raw central-directory prefix and the bounded reader entry
    /// list (`0..zip.len().min(limits.entries)`), while `PKG-CASE-COLLISION` findings remain
    /// bounded to the raw central-directory prefix. `entries` and `rels` remain in archive order
    /// so non-colliding lookups and slash-alias tie-breaks preserve base semantics; when this set
    /// is non-empty, `load` reads admitted entries in a deterministic schedule and diagnostic
    /// passes iterate through [`diagnostic_entries`] / [`diagnostic_rels`]. Separately,
    /// `Package::main` uses the `officeDocument` relationship target spelling when the main
    /// target is case-collided. Selection and dependent absence checks treat names in this set as
    /// unestablished so findings never depend on ZIP entry order (mirroring `collapsed_names`).
    pub case_collided_names: HashSet<String>,
    /// Types used by ordinary package diagnostics, including the bounded-prefix fallback.
    pub content_types: ContentTypes,
    /// The full-group manifest view when ordinary diagnostics use prefix-only types.
    collided_content_types: Option<ContentTypes>,
    pub content_types_present: bool,
    /// Duplicate evidence from collided manifests is reported independently of ordinary typing.
    pub manifest_twins: bool,
    /// Parsed `.rels` parts retained in archive order matching `entries`.
    pub rels: Vec<RelsPart>,
    /// Canonical diagnostic iteration order over `rels` when `case_collided_names` is non-empty;
    /// empty on non-colliding archives.
    diagnostic_rels_order: Vec<usize>,
    pub main: Resolution<String>,
    /// The uniquely selected glossary, from the main document's relationships or content type.
    pub glossary: Resolution<String>,
    /// Competing document roots leave owner-dependent checks without an established scope.
    pub roots_ambiguous: bool,
    /// Unanimous entry-point profile across complete case-colliding `_rels/.rels` twins, if any.
    collided_root_profile: Option<EntryPointProfile>,
    /// Lowercased names of parts reachable from the package root.
    pub reachable: HashSet<String>,
    /// Lowercased names of parts classified as XML by the single classification shared by loading,
    /// decoding and the XML pass (J4).
    pub xml_parts: HashSet<String>,
    /// The reader retained more entries than the body budget. The selected
    /// entries cannot establish the absence of a part from the archive.
    pub entries_truncated: bool,
    /// An unreadable archive entry had no recoverable identity and could be any source.
    pub identity_incomplete: bool,
    /// The raw central directory held more records than the entry budget (or was unavailable),
    /// so duplicate entry checking stopped early and later archive records were not checked.
    pub directory_truncated: bool,
}

impl Package {
    /// Effective types and duplicate declarations established by the manifest group.
    pub(crate) fn manifest_content_types(&self) -> &ContentTypes {
        observation_contract! {
            rules: "-";
            collections: "field.content_types*1";
            scope: "effective types and duplicate evidence for the full manifest group";
            loss: "incomplete group counts, body discovery, or declarations";
            fallback: "use the group result when prefix typing is retained for ordinary diagnostics";
            package_loss: "independent";
        }

        self.collided_content_types.as_ref().unwrap_or(&self.content_types)
    }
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
        collections: "field.by_index*2,field.bytes*1,field.entries*5,field.incomplete*6,field.rels*1,parser.parse_content_types*1,type.Vec*6";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "PKG-NO-CONTENT-TYPES,PKG-NO-MAIN";
    }

    acc.ran("PKG-NOT-ZIP");
    let Ok(mut zip) = zip::ZipArchive::new(Cursor::new(bytes)) else {
        report_not_zip(bytes, acc);
        return None;
    };
    let limits = acc.limits;
    let entries_truncated = zip.len() > limits.entries;
    // Pre-inspect the central directory read-only so we know before opening entries whether any
    // ASCII case collision exists and which untrimmed reader keys were collapsed by the reader.
    // Non-colliding archives emit read-loop notes in place, preserving exact base order and cap
    // priority; colliding archives blank arbitrary exact-duplicate survivors before opening them
    // and buffer remaining read-loop notes for deterministic ordering before spending the cap.
    let (cd, directory_disagreement, disagreement_note) = inspect_reader_directory(bytes, &zip, acc.limits.entries);
    let limit = zip.len().min(limits.entries);
    let (case_collisions, mut case_collided_names) = precheck_case_collisions(directory_disagreement, cd.as_ref());
    let reader_only_collisions = extend_reader_case_collisions(directory_disagreement, cd.as_ref(), &zip, limit, &mut case_collided_names);
    let prefix_ct_collision = has_case_collision(&case_collided_names, "[content_types].xml");
    let manifests = cd.as_ref().filter(|dir| dir.truncated || prefix_ct_collision).and_then(|dir| collided_manifest_counts(bytes, dir, &zip));
    // Withheld suffix spellings add no body to the selected view. Preserve the ordinary
    // prefix diagnostics while keeping their type map out of the collided manifest view.
    let use_prefix_types = if entries_truncated && !prefix_ct_collision {
        manifests.as_ref().is_some_and(|counts| counts.complete && counts.by_index.iter().all(|(&i, &count)| i < limit || count > 1))
    } else {
        false
    };
    let manifest_twins = prefix_ct_collision || manifests.is_some();
    let diagnose_ct_collision = manifests.is_some() && !use_prefix_types;
    if diagnose_ct_collision {
        case_collided_names.insert("[content_types].xml".to_string());
    }
    let has_case_collisions = !case_collided_names.is_empty();
    let prefix_counts = reader_prefix_counts(cd.as_ref().filter(|_| has_case_collisions));
    let mut read_schedule = build_read_schedule(&zip, limit, &case_collided_names);
    if let Some(manifests) = &manifests {
        schedule_collided_manifests(&zip, manifests, &mut read_schedule, acc);
    } else if entries_truncated {
        note_entry_limit(zip.len(), limit, 0, 0, acc);
    }
    let mut loaded = Vec::with_capacity(limit);
    let mut pending_read_notes: Vec<PendingReadNote> = Vec::new();
    let mut blanked_exact_case: Vec<String> = Vec::new();
    let mut total: u64 = 0;
    // Set when an entry that failed to open could not be named at all. Its identity is unknown, so
    // nothing can be concluded about what is absent from the package while it is set.
    let mut unknown_unreadable = false;
    for i in read_schedule {
        // The identity is read before opening: `by_index` holds a mutable borrow of the archive for
        // the whole match, so the name must be cloned first. Both come from the same table, keyed by
        // the same index, so the recovered name can never disagree with the entry that failed.
        let reader_name = zip.name_for_index(i);
        let prefix_count = reader_name.and_then(|name| prefix_counts.get(name)).copied().unwrap_or(0);
        let name_parts = reader_name.map(split_leading_slashes);
        let manifest_unique = manifests.as_ref().and_then(|counts| counts.body_is_unique(i));
        if let Some((ref n, slashes)) = name_parts
            && match manifest_unique {
                Some(unique) => !unique,
                None => prefix_count > 1 && !n.ends_with('/') && has_case_collision_name(&case_collided_names, n),
            }
        {
            // Blank exact-duplicate case-colliding survivors before calling `by_index` so neither
            // body bytes nor survivor-specific open/decompress/size errors can leak archive order.
            if manifest_unique.is_none() {
                blanked_exact_case.push(reader_key(n, slashes));
            }
            acc.set_incomplete();
            loaded.push((i, blank_entry(n.clone(), slashes, false)));
            continue;
        }
        let f = match zip.by_index(i) {
            Ok(f) => f,
            Err(_) => {
                let msg = format_unreadable_note(i, name_parts.as_ref().map(|(n, _)| n.as_str()), has_case_collisions);
                record_read_note(
                    &mut pending_read_notes,
                    has_case_collisions,
                    has_case_collisions.then(|| name_parts.clone()).flatten(),
                    i,
                    msg,
                    acc,
                );
                acc.set_incomplete();
                match name_parts {
                    // A directory entry: never register it as a part (the readable path skips
                    // directories too, and the unreadable path must not invent one).
                    Some((n, slashes)) if n.ends_with('/') => loaded.push((i, blank_entry(n, slashes, true))),
                    // Register the part as present-but-unchecked. Its content is marked unavailable,
                    // which is what makes every cross-part check that would conclude absence from it
                    // skip; the marker, not the mere registration, is the mechanism.
                    Some((n, slashes)) => loaded.push((i, blank_entry(n, slashes, false))),
                    // `name_for_index` and `by_index` index the same table and the loop is bounded
                    // by `zip.len()`, so this should be unreachable. If it happens, an entry of
                    // unknown identity exists: it could be any part, so no absence conclusion is
                    // established (see `Acc::set_unknown_unreadable` and `ABSENCE_RULES`).
                    None => unknown_unreadable = true,
                }
                continue;
            }
        };
        loaded.push((i, read_opened_entry(f, i, &mut total, has_case_collisions, &mut pending_read_notes, acc)));
    }
    loaded.sort_unstable_by_key(|(index, _)| *index);
    let mut entries: Vec<Entry> = loaded.into_iter().map(|(_, entry)| entry).collect();

    unknown_unreadable |= directory_disagreement;
    if directory_disagreement {
        report_directory_disagreement(disagreement_note, acc);
        return None;
    }
    let directory_truncated = cd.as_ref().is_none_or(|dir| dir.truncated);
    let (collapsed_names, unexplained) = check_duplicate_entries(cd.as_ref(), zip.len(), acc);
    unknown_unreadable |= unexplained;
    if unknown_unreadable {
        acc.set_unknown_unreadable();
    }
    emit_case_collisions(&case_collisions, &reader_only_collisions, acc);
    emit_pending_read_notes(pending_read_notes, acc);
    emit_blanked_exact_case_notes(blanked_exact_case, acc);
    let diagnostic_entry_order = build_entry_order(&entries, &case_collided_names);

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
    content_types.incomplete |= diagnose_ct_collision;
    let mut ct_guard = ParseGuard::new(limits.events, limits.depth);
    if !diagnose_ct_collision
        && let Some(e) = ct_at.and_then(|i| entries.get(i))
        && let Some(text) = &e.decoded
        && parse_content_types(text, &mut content_types, limits.entries, &mut ct_guard, false).0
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

    let (rels, diagnostic_rels_order) = load_rels(&entries, &diagnostic_entry_order, acc);

    // Classify XML parts once (J4) and decode every classified part, whichever its file name, so a
    // supporting or story part with an unconventional name still has its checks run (H5). The
    // classification is content type (+xml / text/xml / the rels type) OR a recognised relationship
    // role.
    let package_rels = rels.iter().find(|r| r.name.eq_ignore_ascii_case("_rels/.rels"));
    let package_rels_unavailable = entries.iter().any(|e| !e.is_dir && e.name.eq_ignore_ascii_case("_rels/.rels") && e.content_unavailable);
    let discovery_complete = !entries_truncated && !unknown_unreadable && !package_rels_unavailable && !package_rels.is_some_and(|rp| rp.incomplete);
    let package_rels_collided = has_case_collision(&case_collided_names, "_rels/.rels");
    let discovery_complete = discovery_complete && !package_rels_collided;
    let entries_complete = !entries_truncated && !unknown_unreadable;
    let mut collided_content_types = use_prefix_types.then(|| ContentTypes { incomplete: true, ..ContentTypes::default() });
    if manifests.is_some() {
        let types = collided_content_types.as_mut().unwrap_or(&mut content_types);
        load_collided_content_types(&entries, types, entries_complete, acc);
    }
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
    let main_ambiguous = package_rels_collapsed || package_rels_collided || competing_targets(package_rels, is_office_document_relationship);
    if let Some(note) = main_selection_loss(package_rels_collapsed, package_rels_collided, main_ambiguous) {
        acc.note(note.to_string());
        acc.set_incomplete();
    }
    let main = package_rels
        .and_then(|rp| rp.rels.iter().find(|r| !r.external && is_office_document_relationship(&r.kind)))
        .and_then(|r| r.target_abs.as_deref())
        .and_then(|t| {
            canonical(&entries, t).map(|name| {
                let trimmed = t.trim_start_matches('/');
                if has_case_collision_name(&case_collided_names, trimmed) { trimmed.to_string() } else { name }
            })
        });
    let main = main_selection(main, package_rels_collapsed || package_rels_collided, main_ambiguous, discovery_complete);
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
        glossary_part(&entries, &content_types, &rels, &case_collided_names, main_name, entries_complete)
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
    let collided_root_profile = if package_rels_collided && !package_rels_collapsed {
        collided_entry_point_profile(&entries, &rels, entries_complete && !directory_truncated)
    } else {
        None
    };
    let reachable = reachability(&rels, &case_collided_names, main_name);
    Some(Package {
        entries,
        diagnostic_entry_order,
        collapsed_names,
        case_collided_names,
        content_types,
        collided_content_types,
        content_types_present,
        manifest_twins,
        rels,
        diagnostic_rels_order,
        main,
        glossary,
        roots_ambiguous,
        collided_root_profile,
        reachable,
        xml_parts,
        entries_truncated,
        identity_incomplete: unknown_unreadable,
        directory_truncated,
    })
}

/// Report a reader/directory identity disagreement, then let the caller stop the load: no
/// selected body can be attributed to a proven part identity.
fn report_directory_disagreement(disagreement_note: Option<&'static str>, acc: &mut Acc) {
    if let Some(note) = disagreement_note {
        acc.note(note.to_string());
    }
    // The reader may have retained an arbitrary decoded-name twin. Even a
    // source-local finding would attribute that record's contents to an
    // unproven part identity, so do not inspect the selected bodies.
    acc.note("the selected entry bodies were not checked because their directory identities could not be established".to_string());
    acc.set_unknown_unreadable();
    acc.set_incomplete();
}

fn main_selection_loss(package_rels_collapsed: bool, package_rels_collided: bool, main_ambiguous: bool) -> Option<&'static str> {
    match (package_rels_collapsed, package_rels_collided, main_ambiguous) {
        (_, true, _) => Some(
            "the package main is unproven because _rels/.rels has case-colliding records; competing records cannot establish a unique package root",
        ),
        (true, false, _) => Some("the package main is unproven because _rels/.rels is duplicated; the other record was not examined"),
        (false, false, true) => Some(
            "ambiguous officeDocument selection for the package: distinct official targets compete; owner-dependent document checks were skipped",
        ),
        (false, false, false) => None,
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
/// part. Multiple fallback candidates are ambiguous selection and case-colliding targets are an
/// unknown selection (`Resolution::Unknown`), never a ZIP-order tie-break.
fn glossary_part(
    entries: &[Entry],
    ct: &ContentTypes,
    rels: &[RelsPart],
    case_collided_names: &HashSet<String>,
    main: Option<&str>,
    entries_complete: bool,
) -> Resolution<String> {
    observation_contract! {
        rules: "-";
        collections: "field.incomplete*3,field.rels*1,type.HashSet*1";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    if let Some(main) = main {
        let want = rels_part_name(main);
        if has_case_collision_name(case_collided_names, &want) {
            return Resolution::Unknown("owner relationships part has case-colliding entries");
        }
        let rp = rels.iter().find(|r| r.name.eq_ignore_ascii_case(&want));
        if competing_targets(rp, |kind| relationship_kind(kind) == Some("glossaryDocument")) {
            return Resolution::Ambiguous("distinct official targets compete");
        }
        if rp.is_some_and(|r| r.incomplete) {
            return Resolution::Unknown("glossaryDocument relationships were not fully examined");
        }
        if let Some(rp) = rp
            && let Some(r) = rp.rels.iter().find(|r| !r.external && r.role.kind() == Some("glossaryDocument"))
            && let Some(t) = &r.target_abs
        {
            if has_case_collision_name(case_collided_names, t) {
                return Resolution::Unknown("case-colliding entries compete for this part");
            }
            if let Some(name) = canonical(entries, t) {
                return Resolution::One(name);
            }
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

/// Build the order in which admitted reader indices (`0..limit`) are opened and read against the
/// package decompression budget. Non-colliding archives read in exact archive order; colliding
/// archives sort admitted indices stably by `(trimmed_name, collided_leading_slashes)` so budget
/// consumption does not depend on archive order while non-colliding slash aliases keep their
/// relative archive order.
fn build_read_schedule(zip: &zip::ZipArchive<Cursor<&[u8]>>, limit: usize, case_collided_names: &HashSet<String>) -> Vec<usize> {
    observation_contract! {
        rules: "-";
        collections: "type.HashSet*1,type.Vec*2";
        scope: "admitted reader-prefix indices ordered for bounded decompression";
        loss: "reader entry cap limits the admitted prefix";
        fallback: "retain deterministic schedule over admitted indices without changing the prefix boundary";
        package_loss: "independent";
    }

    if case_collided_names.is_empty() {
        return (0..limit).collect();
    }
    let mut keyed: Vec<(usize, Option<(String, usize)>)> = (0..limit)
        .map(|i| {
            let key = zip.name_for_index(i).map(|raw| {
                let (name, slashes) = split_leading_slashes(raw);
                let tie = if has_case_collision_name(case_collided_names, &name) { slashes } else { 0 };
                (name, tie)
            });
            (i, key)
        })
        .collect();
    keyed.sort_by(|a, b| match (&a.1, &b.1) {
        (Some(ka), Some(kb)) => ka.cmp(kb),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => std::cmp::Ordering::Equal,
    });
    keyed.into_iter().map(|(i, _)| i).collect()
}

/// Build the canonical diagnostic iteration order over `entries` when case collisions exist,
/// preserving relative archive order among non-colliding slash aliases. Returns an empty vector
/// when no case collisions exist so non-colliding archives iterate `entries` directly.
fn build_entry_order(entries: &[Entry], case_collided_names: &HashSet<String>) -> Vec<usize> {
    observation_contract! {
        rules: "-";
        collections: "field.entries*1,type.HashSet*1,type.Vec*4";
        scope: "canonical diagnostic index view over loaded entries";
        loss: "none beyond loaded entries";
        fallback: "empty index map selects direct archive-order iteration";
        package_loss: "independent";
    }

    if case_collided_names.is_empty() {
        return Vec::new();
    }
    let slashes: Vec<usize> =
        entries.iter().map(|e| if has_case_collision_name(case_collided_names, &e.name) { e.leading_slashes } else { 0 }).collect();
    let mut order: Vec<usize> = (0..entries.len()).collect();
    order.sort_by(|&a, &b| entries[a].name.cmp(&entries[b].name).then_with(|| slashes[a].cmp(&slashes[b])));
    order
}

/// Iterate package entries in archive order when no case collisions exist, or in deterministic
/// canonical diagnostic order when case collisions exist (keeping non-colliding slash aliases in
/// their relative archive order).
pub(crate) fn diagnostic_entries(pkg: &Package) -> impl Iterator<Item = &Entry> {
    observation_contract! {
        rules: "-";
        collections: "field.diagnostic_entry_order*3,field.entries*2";
        scope: "deterministic diagnostic view over loaded package entries";
        loss: "none beyond loaded entries";
        fallback: "direct archive-order iteration on non-colliding archives";
        package_loss: "independent";
    }

    let len = if pkg.diagnostic_entry_order.is_empty() { pkg.entries.len() } else { pkg.diagnostic_entry_order.len() };
    (0..len).map(move |pos| {
        let idx = pkg.diagnostic_entry_order.get(pos).copied().unwrap_or(pos);
        &pkg.entries[idx]
    })
}

/// Iterate parsed `.rels` parts in archive order when no case collisions exist, or in
/// deterministic canonical diagnostic order when case collisions exist.
pub(crate) fn diagnostic_rels(pkg: &Package) -> impl Iterator<Item = &RelsPart> {
    observation_contract! {
        rules: "-";
        collections: "field.diagnostic_rels_order*3,field.rels*2";
        scope: "deterministic diagnostic view over parsed package relationships";
        loss: "none beyond loaded relationships";
        fallback: "direct archive-order iteration on non-colliding archives";
        package_loss: "independent";
    }

    let len = if pkg.diagnostic_rels_order.is_empty() { pkg.rels.len() } else { pkg.diagnostic_rels_order.len() };
    (0..len).map(move |pos| {
        let idx = pkg.diagnostic_rels_order.get(pos).copied().unwrap_or(pos);
        &pkg.rels[idx]
    })
}

/// Read one opened ZIP entry within per-part and total decompression limits, recording any
/// read-loop coverage note via `record_read_note`.
fn read_opened_entry(
    mut f: zip::read::ZipFile<'_, Cursor<&[u8]>>,
    index: usize,
    total: &mut u64,
    defer_notes: bool,
    pending_read_notes: &mut Vec<PendingReadNote>,
    acc: &mut Acc,
) -> Entry {
    observation_contract! {
        rules: "-";
        collections: "type.Vec*2";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    let limits = acc.limits;
    let (name, leading_slashes) = split_leading_slashes(f.name());
    if f.is_dir() {
        return blank_entry(name, leading_slashes, true);
    }
    let size = f.size();
    if size > limits.part_bytes {
        let msg = format!("part {name} is larger than the {}-byte per-part limit and was not checked", limits.part_bytes);
        record_read_note(pending_read_notes, defer_notes, defer_notes.then(|| (name.clone(), leading_slashes)), index, msg, acc);
        acc.set_incomplete();
        return blank_entry(name, leading_slashes, false);
    }
    if total.saturating_add(size) > limits.total_bytes {
        let msg = format!("part {name} would take the package past the {}-byte total limit and was not checked", limits.total_bytes);
        record_read_note(pending_read_notes, defer_notes, defer_notes.then(|| (name.clone(), leading_slashes)), index, msg, acc);
        acc.set_incomplete();
        return blank_entry(name, leading_slashes, false);
    }
    let remaining_total = limits.total_bytes.saturating_sub(*total);
    let read_cap = limits.part_bytes.min(remaining_total);
    let mut buf = Vec::with_capacity(size.min(read_cap).min(1 << 20) as usize);
    match (&mut f).take(read_cap.saturating_add(1)).read_to_end(&mut buf) {
        Ok(_) if buf.len() as u64 > limits.part_bytes => {
            *total = total.saturating_add(buf.len() as u64);
            let msg = format!("part {name} decompresses past the {}-byte per-part limit and was not checked", limits.part_bytes);
            record_read_note(pending_read_notes, defer_notes, defer_notes.then(|| (name.clone(), leading_slashes)), index, msg, acc);
            acc.set_incomplete();
            blank_entry(name, leading_slashes, false)
        }
        Ok(_) if total.saturating_add(buf.len() as u64) > limits.total_bytes => {
            *total = total.saturating_add(buf.len() as u64);
            let msg = format!("part {name} would take the package past the {}-byte total limit and was not checked", limits.total_bytes);
            record_read_note(pending_read_notes, defer_notes, defer_notes.then(|| (name.clone(), leading_slashes)), index, msg, acc);
            acc.set_incomplete();
            blank_entry(name, leading_slashes, false)
        }
        Ok(_) => {
            *total = total.saturating_add(buf.len() as u64);
            text_entry(name, leading_slashes, buf)
        }
        Err(_) => {
            // Count partially decompressed bytes from corrupt streams against the package
            // decompression budget so repeated failing entries cannot exceed total_bytes.
            *total = total.saturating_add(buf.len() as u64);
            // Any part whose content could not be read leaves the run INCOMPLETE: a check that
            // depended on it could not run. (This subsumes the old main-part special case.)
            let msg = format!("part {name} could not be decompressed and was not checked");
            record_read_note(pending_read_notes, defer_notes, defer_notes.then(|| (name.clone(), leading_slashes)), index, msg, acc);
            acc.set_incomplete();
            blank_entry(name, leading_slashes, false)
        }
    }
}

/// Split a reader-decoded ZIP entry name into `(leading-slash-trimmed name, leading slash count)`.
fn split_leading_slashes(raw: &str) -> (String, usize) {
    let trimmed = raw.trim_start_matches('/');
    (trimmed.to_string(), raw.len() - trimmed.len())
}

/// Reconstruct the reader's untrimmed decoded key from `(name, leading_slashes)`.
fn reader_key(name: &str, leading_slashes: usize) -> String {
    if leading_slashes == 0 {
        return name.to_string();
    }
    let mut out = String::with_capacity(leading_slashes + name.len());
    for _ in 0..leading_slashes {
        out.push('/');
    }
    out.push_str(name);
    out
}

/// A directory entry, or one whose bytes were skipped. A skipped file entry's content is
/// unavailable (a directory has no content to be unavailable).
fn blank_entry(name: String, leading_slashes: usize, is_dir: bool) -> Entry {
    Entry { name, leading_slashes, bytes: None, is_dir, decoded: None, decode_error: None, content_unavailable: !is_dir }
}

/// A file entry whose bytes are held: text parts are decoded once, strictly. A decode failure means
/// the content is present but unreadable, so its text is unavailable to any consumer.
fn text_entry(name: String, leading_slashes: usize, bytes: Vec<u8>) -> Entry {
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
    Entry { name, leading_slashes, bytes: Some(bytes), is_dir: false, decoded, decode_error, content_unavailable }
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

/// Whether a pre-folded (lowercased, leading-slash-trimmed) part name is in the case-collision
/// set. Short-circuits when the set is empty so non-colliding packages avoid lookup work.
fn has_case_collision(case_collided_names: &HashSet<String>, folded_name: &str) -> bool {
    observation_contract! {
        rules: "-";
        collections: "type.HashSet*1";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    !case_collided_names.is_empty() && case_collided_names.contains(folded_name)
}

/// Whether `name` (case-insensitive, leading `/` ignored) is in `case_collided_names`.
/// Short-circuits before allocating a lowercased string when the set is empty.
fn has_case_collision_name(case_collided_names: &HashSet<String>, name: &str) -> bool {
    observation_contract! {
        rules: "-";
        collections: "type.HashSet*1";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    !case_collided_names.is_empty() && case_collided_names.contains(&name.trim_start_matches('/').to_ascii_lowercase())
}

/// Whether `name` (case-insensitive, leading `/` ignored) has ASCII case-colliding twins across
/// either the examined raw central-directory prefix or the bounded reader entry list
/// (`0..zip.len().min(limits.entries)`), while `PKG-CASE-COLLISION` findings remain bounded to the
/// raw central-directory prefix. `pkg.entries` stays in archive order so non-colliding lookups
/// keep base semantics, while `Package::main` retains the `officeDocument` relationship target
/// spelling when collided and diagnostic passes iterate via [`diagnostic_entries`] /
/// [`diagnostic_rels`]. Selection and dependent absence checks consult this predicate so results
/// never depend on one competing twin.
pub(crate) fn is_case_collided(pkg: &Package, name: &str) -> bool {
    observation_contract! {
        rules: "-";
        collections: "field.case_collided_names*2";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    if pkg.case_collided_names.is_empty() {
        return false;
    }
    has_case_collision(&pkg.case_collided_names, &name.trim_start_matches('/').to_ascii_lowercase())
}

/// Like [`is_case_collided`] for a caller that already holds a lowercased, leading-slash-trimmed
/// part name, avoiding an extra lowercase allocation.
pub(crate) fn is_case_collided_folded(pkg: &Package, folded_name: &str) -> bool {
    observation_contract! {
        rules: "-";
        collections: "field.case_collided_names*1";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    has_case_collision(&pkg.case_collided_names, folded_name)
}

/// Whether the relationships part for a pre-folded owner name is case-collided. Short-circuits
/// before constructing the `.rels` path when the archive has no case collisions.
pub(crate) fn is_rels_case_collided_folded(pkg: &Package, folded_owner: &str) -> bool {
    observation_contract! {
        rules: "-";
        collections: "field.case_collided_names*2";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    if pkg.case_collided_names.is_empty() {
        return false;
    }
    has_case_collision(&pkg.case_collided_names, &rels_part_name(folded_owner))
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
    !crc32_update(!0, bytes)
}

// Each successive table advances the CRC by one more zero byte so an eight-byte
// block can use independent lookups instead of a serial update for every byte.
const CRC32_TABLES: [[u32; 256]; 8] = {
    let mut tables = [[0; 256]; 8];
    let mut index = 0;
    while index < 256 {
        let mut crc = index as u32;
        let mut bits = 0;
        while bits < 8 {
            crc = (crc >> 1) ^ (0xEDB8_8320u32 & 0u32.wrapping_sub(crc & 1));
            bits += 1;
        }
        tables[0][index] = crc;
        index += 1;
    }
    let mut table = 1;
    while table < tables.len() {
        let mut index = 0;
        while index < 256 {
            let prior = tables[table - 1][index];
            tables[table][index] = (prior >> 8) ^ tables[0][(prior & 0xff) as usize];
            index += 1;
        }
        table += 1;
    }
    tables
};

fn crc32_update(mut crc: u32, bytes: &[u8]) -> u32 {
    let (blocks, tail) = bytes.as_chunks::<8>();
    for &[a, b, c, d, e, f, g, h] in blocks {
        let [a, b, c, d] = (crc ^ u32::from_le_bytes([a, b, c, d])).to_le_bytes();
        crc = CRC32_TABLES[7][usize::from(a)]
            ^ CRC32_TABLES[6][usize::from(b)]
            ^ CRC32_TABLES[5][usize::from(c)]
            ^ CRC32_TABLES[4][usize::from(d)]
            ^ CRC32_TABLES[3][usize::from(e)]
            ^ CRC32_TABLES[2][usize::from(f)]
            ^ CRC32_TABLES[1][usize::from(g)]
            ^ CRC32_TABLES[0][usize::from(h)];
    }
    for &byte in tail {
        crc = (crc >> 8) ^ CRC32_TABLES[0][usize::from(crc as u8 ^ byte)];
    }
    crc
}

/// Decode a name after applying any Unicode Path extra fields and before trimming leading slashes.
fn decode_zip_name(raw: &[u8], utf8: bool) -> String {
    if utf8 { String::from_utf8_lossy(raw).into_owned() } else { raw.iter().copied().map(cp437_char).collect() }
}

/// Unicode Comment checks the currently decoded comment, including lossy UTF-8 and CP437.
fn decoded_comment_crc32(raw: &[u8], utf8: bool) -> u32 {
    observation_contract! {
        rules: "-";
        collections: "-";
        scope: "CRC over the decoded bytes of one central record comment";
        loss: "none; invalid UTF-8 maps to replacement characters as in the reader";
        fallback: "stream lossy UTF-8 chunks or bounded CP437 transcodes without allocating";
        package_loss: "independent";
    }

    let mut crc = !0u32;
    if utf8 {
        for chunk in raw.utf8_chunks() {
            crc = crc32_update(crc, chunk.valid().as_bytes());
            if !chunk.invalid().is_empty() {
                crc = crc32_update(crc, "�".as_bytes());
            }
        }
    } else if raw.is_ascii() {
        crc = crc32_update(crc, raw);
    } else {
        // Every CP437 character encodes to at most three UTF-8 bytes.
        const CHUNK: usize = 256;
        let mut decoded = [0; 3 * CHUNK];
        for chunk in raw.chunks(CHUNK) {
            let mut len = 0;
            for &byte in chunk {
                len += cp437_char(byte).encode_utf8(&mut decoded[len..]).len();
            }
            crc = crc32_update(crc, &decoded[..len]);
        }
    }
    !crc
}

fn cp437_char(b: u8) -> char {
    if b < 128 { char::from(b) } else { CP437_HIGH[usize::from(b - 128)] }
}

struct CentralRecord<'a> {
    header: &'a [u8],
    name: &'a [u8],
    extra: &'a [u8],
    comment: &'a [u8],
    next: usize,
}

fn central_record(bytes: &[u8], i: usize) -> Option<CentralRecord<'_>> {
    let start = i.checked_add(46)?;
    let header = bytes.get(i..start)?;
    if u32_at(header, 0)? != 0x0201_4B50 {
        return None;
    }
    let extra_start = start.checked_add(usize::from(u16_at(header, 28)?))?;
    let comment_start = extra_start.checked_add(usize::from(u16_at(header, 30)?))?;
    let next = comment_start.checked_add(usize::from(u16_at(header, 32)?))?;
    Some(CentralRecord {
        header,
        name: bytes.get(start..extra_start)?,
        extra: bytes.get(extra_start..comment_start)?,
        comment: bytes.get(comment_start..next)?,
        next,
    })
}

/// Reject records the reader cannot include in its central table, returning the resolved
/// local offset, compressed size and effective name bytes. `by_index_raw` would parse local
/// headers, initialize data-start caches and seek the archive; do not make directory identity
/// depend on opening a part a second time. The walk already bounds these fields to their 16-bit
/// lengths. Reader-rejected metadata leaves identity unknown rather than allowing a retry to
/// invent duplicates.
fn reader_accepts_central_record<'a>(record: &CentralRecord<'a>, directory_start: u64) -> Option<(u64, u64, &'a [u8], bool)> {
    let header = record.header;
    let mut name = record.name;
    let extra = record.extra;
    let comment = record.comment;
    let mut local = u64::from(u32_at(header, 42)?);
    let mut compressed = u64::from(u32_at(header, 20)?);
    let mut uncompressed = u64::from(u32_at(header, 24)?);
    let mut method = u16_at(header, 10)?;
    let mut aes = false;
    let comment_utf8 = u16_at(header, 8)? & 0x800 != 0;
    let mut name_utf8 = comment_utf8;
    let mut comment_crc = None;
    let mut offset = 0usize;
    'extras: while offset < extra.len() {
        // Extra-parser I/O errors end the extra walk. The enclosing record was
        // already read in full, and any earlier metadata replacements remain valid.
        let (Some(tag), Some(len)) = (u16_at(extra, offset), u16_at(extra, offset + 2)) else { break };
        offset += 4;
        let end = offset + usize::from(len);
        match tag {
            0x0001 => {
                // ZIP64 consumes each sentinel field, or all three for len >= 24.
                let mut at = offset;
                for value in [&mut uncompressed, &mut compressed, &mut local] {
                    if len >= 24 || *value == u64::from(u32::MAX) {
                        let Some(next) = u64_at(extra, at) else { break 'extras };
                        *value = next;
                        at += 8;
                    }
                }
                if at > end {
                    return None;
                }
                if end > extra.len() {
                    break;
                }
            }
            0x000a => match zip::extra_fields::Ntfs::try_from_reader(&mut Cursor::new(extra.get(offset..)?), len) {
                Ok(_) => {}
                Err(zip::result::ZipError::Io(_)) => break,
                Err(_) => return None,
            },
            0x9901 => {
                if len != 7 {
                    return None;
                }
                let Some(field) = extra.get(offset..end) else { break };
                if u16_at(field, 2)? != 0x4541 || !matches!(u16_at(field, 0)?, 1 | 2) || !matches!(*field.get(4)?, 1..=3) {
                    return None;
                }
                aes = true;
                method = u16_at(field, 5)?;
            }
            0x5455 => {
                let mut reader = Cursor::new(extra.get(offset..)?);
                match zip::extra_fields::ExtendedTimestamp::try_from_reader(&mut reader, len) {
                    Ok(_) => offset += usize::try_from(reader.position()).ok()?,
                    Err(zip::result::ZipError::Io(_)) => break,
                    Err(_) => return None,
                }
                continue;
            }
            0x6375 | 0x7075 => {
                // The reader consumes the version and CRC before checking length, then
                // reads the whole replacement before checking the CRC or the UTF-8.
                let Some(crc) = u32_at(extra, offset + 1) else { break };
                if len < 5 {
                    return None;
                }
                let Some(replacement) = extra.get(offset + 5..end) else { break };
                if tag == 0x6375 {
                    // Unicode Comment checks the decoded comment, including prior replacements.
                    if crc != *comment_crc.get_or_insert_with(|| decoded_comment_crc32(comment, comment_utf8)) {
                        return None;
                    }
                    std::str::from_utf8(replacement).ok()?;
                    comment_crc = Some(name_crc32(replacement));
                } else {
                    // Unicode Path checks the current raw name bytes.
                    if crc != name_crc32(name) {
                        return None;
                    }
                    std::str::from_utf8(replacement).ok()?;
                    name = replacement;
                    name_utf8 = true;
                }
            }
            _ if end > extra.len() => break,
            _ => {}
        }
        offset = end;
    }
    // The reader checks the final method after applying AES extra fields and the
    // final ZIP64 local offset before accepting this record into its table.
    if (method == 99 && !aes) || local >= directory_start { None } else { Some((local, compressed, name, name_utf8)) }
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
    /// Exclusive end offset of the examined records.
    examined_end: usize,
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
/// Pure read-only check so `load` can inspect collision groups before opening entries while
/// still emitting any disagreement note at its original point after the read loop.
fn inspect_reader_directory<'a>(
    bytes: &'a [u8],
    zip: &zip::ZipArchive<Cursor<&[u8]>>,
    limit: usize,
) -> (Option<CentralDirectory<'a>>, bool, Option<&'static str>) {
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
        (
            None,
            true,
            Some(
                "the zip central directory's selection or decoded names disagree with the reader; entry identities are unknown and dependent absence checks were skipped",
            ),
        )
    } else if cd.is_none() {
        // Retain the unsupported-layout path, including trailing data and prepended stubs.
        // Unknown multiplicity can conceal a competing source, so suppress absence too.
        (None, true, Some("the zip central directory could not be parsed; duplicate entry names were not checked"))
    } else {
        (cd, false, None)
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
        let record = central_record(bytes, i)?;
        let (_, _, name, utf8) = reader_accepts_central_record(&record, cd_off)?;
        decoded_names.push(decode_zip_name(name, utf8));
        names.push(record.name);
        i = record.next;
    }
    // Only the declared count selects records: directory size and bytes before the
    // footer do not bound the reader's walk. A capped prefix keeps its duplicate policy.
    let consistent = directory.footer_consistent && (truncated || u64::try_from(names.len()).ok()? == count);
    Some(CentralDirectory { start: cd_off, consistent, examined_end: i, names, decoded_names, total: count, truncated })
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
        let record = central_record(bytes, i)?;
        let (local, compressed, _, _) = reader_accepts_central_record(&record, dir.start)?;
        let (data_start, data_end) = entry_payload_span(bytes, local, compressed, record.header, record.name, dir.start)?;
        if idx + 1 == dir.total {
            let local_start = usize::try_from(local).ok()?;
            return (max_other_end <= local_start).then_some((data_start, data_end));
        }
        max_other_end = max_other_end.max(data_end);
        i = record.next;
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

/// Group raw central-directory names by ASCII-case-folded decoded name (leading `/` stripped,
/// directories ignored) and return the sorted collision groups plus the set of folded collided
/// part names. Pure read-only inspection so `load` can consult the collision set before opening
/// entries; returns empty when the directory is unavailable or disputed.
fn precheck_case_collisions(directory_disagreement: bool, dir: Option<&CentralDirectory>) -> (Vec<(String, Vec<String>)>, HashSet<String>) {
    observation_contract! {
        rules: "-";
        collections: "field.decoded_names*1,field.names*1,type.HashMap*2,type.HashSet*3,type.Vec*6";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    let (false, Some(dir)) = (directory_disagreement, dir) else {
        return (Vec::new(), HashSet::new());
    };
    let mut groups: HashMap<String, Vec<(&str, &[u8])>> = HashMap::new();
    for (&raw, decoded) in dir.names.iter().zip(&dir.decoded_names) {
        let decoded_trimmed = decoded.trim_start_matches('/');
        if decoded_trimmed.ends_with('/') {
            continue;
        }
        groups.entry(decoded_trimmed.to_ascii_lowercase()).or_default().push((decoded_trimmed, trim_leading_slash(raw)));
    }
    let mut collisions: Vec<(String, Vec<String>)> = groups
        .into_iter()
        .filter_map(|(lower, mut v)| {
            v.sort_unstable_by(|a, b| a.0.cmp(b.0).then_with(|| a.1.cmp(b.1)));
            v.dedup_by(|a, b| a.0 == b.0);
            (v.len() > 1).then(|| (lower, v.into_iter().map(|(_, raw)| String::from_utf8_lossy(raw).into_owned()).collect()))
        })
        .collect();
    collisions.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.cmp(&b.0)));
    let case_collided_names: HashSet<String> = collisions.iter().map(|(lower, _)| lower.clone()).collect();
    (collisions, case_collided_names)
}

/// Extend `case_collided_names` with competing non-directory ASCII-case spellings visible in the
/// bounded reader entry list (`0..limit`) when the raw central directory was truncated without
/// directory disagreement, returning sorted reader-only collision groups not already in the raw
/// central-directory prefix.
fn extend_reader_case_collisions(
    directory_disagreement: bool,
    dir: Option<&CentralDirectory>,
    zip: &zip::ZipArchive<Cursor<&[u8]>>,
    limit: usize,
    case_collided_names: &mut HashSet<String>,
) -> Vec<(String, Vec<String>)> {
    observation_contract! {
        rules: "-";
        collections: "type.HashMap*2,type.HashSet*1,type.Vec*7";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    if directory_disagreement || !dir.is_some_and(|d| d.truncated) {
        return Vec::new();
    }
    let mut groups: HashMap<String, Vec<&str>> = HashMap::new();
    for i in 0..limit {
        let Some(decoded) = zip.name_for_index(i) else {
            continue;
        };
        let trimmed = decoded.trim_start_matches('/');
        if trimmed.ends_with('/') {
            continue;
        }
        groups.entry(trimmed.to_ascii_lowercase()).or_default().push(trimmed);
    }
    let mut reader_only: Vec<(String, Vec<String>)> = Vec::new();
    for (lower, mut v) in groups {
        v.sort_unstable();
        v.dedup();
        if v.len() > 1 && case_collided_names.insert(lower.clone()) {
            reader_only.push((lower, v.into_iter().map(str::to_string).collect()));
        }
    }
    reader_only.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.cmp(&b.0)));
    reader_only
}

/// Emit `PKG-CASE-COLLISION` findings and coverage notes for raw central-directory collision
/// groups, plus collision coverage notes for reader-only groups loaded past the raw directory cap.
fn emit_case_collisions(collisions: &[(String, Vec<String>)], reader_only_collisions: &[(String, Vec<String>)], acc: &mut Acc) {
    observation_contract! {
        rules: "PKG-CASE-COLLISION";
        collections: "type.Vec*2";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    acc.ran("PKG-CASE-COLLISION");
    for (_, v) in collisions {
        let joined = v.join(", ");
        acc.add(&crate::PKG_CASE_COLLISION, None, format!("part names differ only by ASCII case: {joined}"));
        acc.note(format!(
            "case-colliding records for {joined}: the colliding twin's content was not the selected record; dependent absence checks were skipped"
        ));
    }
    for (_, v) in reader_only_collisions {
        let joined = v.join(", ");
        acc.note(format!(
            "case-colliding records for {joined}: the colliding twin's content was not the selected record; dependent absence checks were skipped"
        ));
        acc.set_incomplete();
    }
}

/// A deferred read-loop coverage note buffered for deterministic ordering on case-colliding
/// archives before spending the note allowance.
struct PendingReadNote {
    name: Option<(String, usize)>,
    index: usize,
    message: String,
}

/// Format an entry open-failure note: in colliding archives, named entries omit their archive
/// index so reordering central-directory records does not change note text; non-colliding
/// archives keep the original `entry N (name)` format.
fn format_unreadable_note(index: usize, name: Option<&str>, has_case_collisions: bool) -> String {
    if has_case_collisions && let Some(n) = name {
        return format!("part {n} could not be read from the archive and was not checked");
    }
    let described = match name {
        Some(n) => format!("entry {index} ({n})"),
        None => format!("entry {index}"),
    };
    format!("{described} could not be read from the archive and was not checked")
}

/// Either emit a read-loop note immediately in place (preserving exact base order and cap
/// priority when no case collision exists) or buffer it for deterministic sorting on colliding
/// archives.
fn record_read_note(pending: &mut Vec<PendingReadNote>, defer: bool, name: Option<(String, usize)>, index: usize, message: String, acc: &mut Acc) {
    observation_contract! {
        rules: "-";
        collections: "type.Vec*1";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    if defer {
        pending.push(PendingReadNote { name, index, message });
    } else {
        acc.note(message);
    }
}

/// Sort buffered read-loop notes deterministically by `(trimmed_name, leading_slashes, index)`
/// before emitting them into `acc`, so colliding archives spend the 10,000-note budget
/// identically regardless of central-directory order.
fn emit_pending_read_notes(mut pending: Vec<PendingReadNote>, acc: &mut Acc) {
    observation_contract! {
        rules: "-";
        collections: "type.Vec*1";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    if pending.is_empty() {
        return;
    }
    pending.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.index.cmp(&b.index)));
    for item in pending {
        acc.note(item.message);
    }
}

/// Count occurrences of each exact, untrimmed reader key in the examined prefix. The ZIP reader
/// collapses repeats of a key and retains slash aliases like `a.xml` and `/a.xml` separately.
fn reader_prefix_counts<'a>(dir: Option<&'a CentralDirectory<'_>>) -> HashMap<&'a str, usize> {
    observation_contract! {
        rules: "-";
        collections: "field.decoded_names*1,type.HashMap*2";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    let mut counts = HashMap::new();
    for raw in dir.into_iter().flat_map(|dir| &dir.decoded_names) {
        *counts.entry(raw.as_str()).or_default() += 1;
    }
    counts
}

fn reader_name_key(name: &str) -> (&str, usize) {
    let trimmed = name.trim_start_matches('/');
    (trimmed, name.len() - trimmed.len())
}

struct ManifestCounts {
    by_index: HashMap<usize, usize>,
    complete: bool,
}

impl ManifestCounts {
    fn body_is_unique(&self, index: usize) -> Option<bool> {
        observation_contract! {
            rules: "-";
            collections: "field.by_index*1";
            scope: "full-directory proof of one body for an exact manifest key";
            loss: "interrupted or otherwise incomplete count";
            fallback: "withhold every manifest body when the count is incomplete";
            package_loss: "independent";
        }

        self.by_index.get(&index).map(|&count| self.complete && count == 1)
    }
}

fn note_entry_limit(reader_entries: usize, limit: usize, suffix_manifests: usize, displaced: usize, acc: &mut Acc) {
    if suffix_manifests == 0 {
        acc.note(format!("the archive declares {reader_entries} entries; only the first {limit} were examined"));
    } else {
        acc.note(format!(
            "the reader retained {reader_entries} distinct entries. The {limit}-entry body budget selected manifest bodies beyond the reader prefix ({suffix_manifests} total) and displaced other prefix entries ({displaced} total)"
        ));
    }
    acc.set_incomplete();
}

/// Give proven singletons priority for entry slots and decompression. Keep withheld prefix
/// identities as blank entries, with no body slot, and report withheld suffix keys by name.
fn schedule_collided_manifests(zip: &zip::ZipArchive<Cursor<&[u8]>>, manifests: &ManifestCounts, read_schedule: &mut Vec<usize>, acc: &mut Acc) {
    observation_contract! {
        rules: "-";
        collections: "field.by_index*3,type.Vec*2";
        scope: "prioritize proven singleton manifests in the bounded body schedule";
        loss: "body entry cap or repeated or uncountable manifest identities";
        fallback: "report withheld and omitted bodies and account for changes to prefix coverage";
        package_loss: "independent";
    }

    let limit = read_schedule.len();
    let raw_name = |i| zip.name_for_index(i).unwrap_or_default();
    let mut unique: Vec<_> =
        manifests.by_index.iter().filter(|&(_, &count)| manifests.complete && count == 1).map(|(&i, _)| (reader_name_key(raw_name(i)), i)).collect();
    let omitted = unique.len().saturating_sub(limit);
    let mut omitted_prefix_manifests = 0;
    if omitted > 0 {
        // Give the two conventional unprefixed spellings priority when all the unique
        // bodies cannot fit. The cached (trimmed name, slash count) identifies an exact key.
        unique.sort_unstable_by_key(|&((name, slashes), _)| {
            (slashes != 0 || !matches!(name, "[Content_Types].xml" | "[content_types].xml"), (name, slashes))
        });
        omitted_prefix_manifests = unique[limit..].iter().filter(|&&(_, i)| i < limit).count();
        unique.truncate(limit);
    }
    unique.sort_unstable_by_key(|&(key, _)| key);

    let mut prefix_slots = limit - unique.len();
    let prefix_bodies = read_schedule.iter().filter(|index| !manifests.by_index.contains_key(index)).count();
    let displaced_prefix_bodies = prefix_bodies.saturating_sub(prefix_slots);
    if displaced_prefix_bodies > 0 {
        // Apply the cutoff in diagnostic name order, breaking even non-colliding slash
        // alias ties by slash count so the cutoff cannot depend on the archive order.
        read_schedule.sort_unstable_by_key(|&i| reader_name_key(raw_name(i)));
    }
    if zip.len() > limit {
        let suffix = unique.iter().filter(|&&(_, i)| i >= limit).count();
        let displaced = displaced_prefix_bodies + omitted_prefix_manifests;
        note_entry_limit(zip.len(), limit, suffix, displaced, acc);
    }
    if omitted > 0 {
        acc.note(format!("the {limit}-entry body budget omitted unique case-colliding [Content_Types].xml bodies ({omitted} total)"));
        acc.set_incomplete();
    }
    emit_blanked_exact_case_notes(manifests.by_index.iter().filter(|&(_, &count)| count > 1).map(|(&i, _)| raw_name(i).to_string()).collect(), acc);
    if !manifests.complete {
        acc.note("case-colliding [Content_Types].xml records could not be counted; their bodies were not examined".to_string());
        acc.set_incomplete();
    }
    read_schedule.retain(|index| match manifests.body_is_unique(*index) {
        Some(unique) => !unique,
        None => {
            let keep = prefix_slots > 0;
            prefix_slots = prefix_slots.saturating_sub(1);
            keep
        }
    });
    read_schedule.splice(..0, unique.into_iter().map(|(_, index)| index));
}

/// Discover every manifest spelling in the reader's table and count its exact decoded key
/// before considering the body budget. A stopped count can prove repeats but cannot prove
/// that any key occurs exactly once.
fn collided_manifest_counts(bytes: &[u8], dir: &CentralDirectory<'_>, zip: &zip::ZipArchive<Cursor<&[u8]>>) -> Option<ManifestCounts> {
    observation_contract! {
        rules: "-";
        collections: "field.decoded_names*1,type.BTreeMap*1";
        scope: "exact raw-record multiplicity of every case-colliding manifest key";
        loss: "an uncountable central record or a reader key unaccounted for";
        fallback: "an incomplete count withholds all bodies and retains proven repeat notes";
        package_loss: "independent";
    }

    let mut selected = BTreeMap::new();
    let mut first = None;
    let mut collided = false;
    for (index, name) in zip.file_names().enumerate() {
        let key = reader_name_key(name);
        if !key.0.eq_ignore_ascii_case("[Content_Types].xml") {
            continue;
        }
        collided |= *first.get_or_insert(key.0) != key.0;
        selected.insert(name, (index, 0));
    }
    if !collided {
        return None;
    }
    for name in &dir.decoded_names {
        if let Some((_, count)) = selected.get_mut(name.as_str()) {
            *count += 1;
        }
    }
    let complete = count_suffix_manifests(bytes, dir, &mut selected).is_some() && selected.values().all(|&(_, count)| count > 0);
    Some(ManifestCounts { by_index: selected.into_values().collect(), complete })
}

/// Walk the selected footer's remaining records without allocating or inserting a key. After
/// Unicode Path replacement, only ASCII can decode to a manifest key under either encoding.
fn count_suffix_manifests(bytes: &[u8], dir: &CentralDirectory<'_>, counts: &mut BTreeMap<&str, (usize, usize)>) -> Option<()> {
    observation_contract! {
        rules: "-";
        collections: "field.decoded_names*1,type.BTreeMap*1";
        scope: "walk the selected directory suffix without storing any records or adding keys";
        loss: "a record boundary or reader key could not be established";
        fallback: "return an incomplete count rather than establish uniqueness from a partial walk";
        package_loss: "independent";
    }

    let mut offset = dir.examined_end;
    for _ in dir.decoded_names.len() as u64..dir.total {
        let record = central_record(bytes, offset)?;
        let (_, _, name, _) = reader_accepts_central_record(&record, dir.start)?;
        if let Ok(name) = std::str::from_utf8(name)
            && let Some((_, count)) = counts.get_mut(name)
        {
            *count += 1;
        }
        offset = record.next;
    }
    Some(())
}

/// Emit sorted coverage notes for exact-duplicate case-colliding entries whose arbitrary
/// reader-retained body was blanked before opening.
fn emit_blanked_exact_case_notes(mut blanked: Vec<String>, acc: &mut Acc) {
    observation_contract! {
        rules: "-";
        collections: "type.Vec*1";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    if blanked.is_empty() {
        return;
    }
    blanked.sort();
    blanked.dedup();
    for name in blanked {
        acc.note(format!("exact-duplicate case-colliding record for {name}: its reader-retained body was not examined"));
        acc.set_incomplete();
    }
}

/// Parse one `.rels` entry into a [`RelsPart`] up to configured resource limits.
fn load_one_rels(e: &Entry, dir: &str, acc: &mut Acc) -> RelsPart {
    observation_contract! {
        rules: "-";
        collections: "field.entries*1,parser.parse_rels*1,type.Vec*1";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    let cap = acc.limits.entries;
    let limits = acc.limits;
    let Some(text) = &e.decoded else {
        // An unreadable declaration source disables relationship-dependent joins too.
        acc.note(format!("{} declarations could not be read; dependent absence checks were skipped", e.name));
        acc.set_incomplete();
        return RelsPart { name: e.name.clone(), rels: Vec::new(), incomplete: true, inventory_complete: false };
    };
    let mut guard = ParseGuard::new(limits.events, limits.depth);
    // A relationships part is read as expat delivers it: an internal entity whose replacement text is a
    // declaration is that declaration. The expansion is a read-only view for this walk; the part's decoded
    // source (what the XML diagnostics and the duplicate-DOCTYPE check read) stays the original.
    let expanded = crate::scan::expand_content_entities(text);
    let (parsed, c, complete, inventory_complete) = parse_rels(dir, expanded.as_deref().unwrap_or(text), cap, &mut guard);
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
    RelsPart { name: e.name.clone(), rels: parsed, incomplete: !complete, inventory_complete }
}

/// Parse all `.rels` relationship parts within the package entries up to configured resource limits.
/// Returns `(rels_in_archive_order, diagnostic_rels_order)`. When `diagnostic_entry_order` is
/// non-empty, parsing runs in canonical diagnostic order so coverage notes and caps are
/// order-independent while the returned `rels` vector stays in archive order for lookup semantics.
fn load_rels(entries: &[Entry], diagnostic_entry_order: &[usize], acc: &mut Acc) -> (Vec<RelsPart>, Vec<usize>) {
    observation_contract! {
        rules: "-";
        collections: "type.Vec*8";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    if diagnostic_entry_order.is_empty() {
        let mut rels = Vec::new();
        for e in entries.iter().filter(|e| !e.is_dir) {
            if !e.name.to_ascii_lowercase().ends_with(".rels") {
                continue;
            }
            let Some(dir) = rels_dir(&e.name) else { continue };
            rels.push(load_one_rels(e, &dir, acc));
        }
        return (rels, Vec::new());
    }
    let mut slot_for_entry: Vec<Option<(usize, String)>> = Vec::with_capacity(entries.len());
    let mut rels_count = 0usize;
    for e in entries {
        if !e.is_dir
            && e.name.to_ascii_lowercase().ends_with(".rels")
            && let Some(dir) = rels_dir(&e.name)
        {
            slot_for_entry.push(Some((rels_count, dir)));
            rels_count += 1;
        } else {
            slot_for_entry.push(None);
        }
    }
    let mut rels_slots: Vec<Option<RelsPart>> = (0..rels_count).map(|_| None).collect();
    let mut diagnostic_rels_order = Vec::with_capacity(rels_count);
    for &ei in diagnostic_entry_order {
        if let Some((ri, ref dir)) = slot_for_entry[ei] {
            rels_slots[ri] = Some(load_one_rels(&entries[ei], dir, acc));
            diagnostic_rels_order.push(ri);
        }
    }
    (rels_slots.into_iter().flatten().collect(), diagnostic_rels_order)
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

/// Find the stored case-preserving entry name matching `name` (case-insensitive, leading slash
/// stripped). Selection rule: first matching entry in archive order (`entries`). (`load`
/// separately preserves the relationship target spelling for `Package::main` when the
/// `officeDocument` target is case-collided.) Consumers whose truth depends on the full content
/// of a part must consult [`is_case_collided`] (or `Package::case_collided_names`) rather than
/// drawing absence conclusions from one twin.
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
/// Selection rule: first matching entry in archive order (`pkg.entries`; separately,
/// `Package::main` retains the relationship target spelling for a collided main target). A missing
/// candidate is Absent only after complete entry-identity discovery, otherwise Unknown. For
/// content-dependent or absence checks on case-colliding parts, callers must consult
/// [`is_case_collided`].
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
/// Selection rule: first matching entry in archive order (`pkg.entries`). Named unreadable entries
/// remain One; an unexamined suffix or unnamed entry prevents Absent. Consumers whose conclusions
/// depend on the full content of a part must not rely on first-match alone when
/// [`is_case_collided`] is true.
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

    if is_case_collided(pkg, name) {
        return Resolution::Ambiguous("case-colliding entries compete for this part");
    }
    match entry_by_name(pkg, name) {
        Resolution::One(entry) => Resolution::One(entry.content_unavailable),
        Resolution::Absent => Resolution::discovered(None, !pkg.entries_truncated && !pkg.identity_incomplete),
        Resolution::Unknown(reason) => Resolution::Unknown(reason),
        Resolution::Ambiguous(reason) => Resolution::Ambiguous(reason),
    }
}

/// Compute the set of lowercased package part paths reachable from the package relationships root and main document.
fn reachability(rels: &[RelsPart], case_collided_names: &HashSet<String>, main: Option<&str>) -> HashSet<String> {
    observation_contract! {
        rules: "-";
        collections: "field.rels*2,type.HashMap*2,type.HashSet*5,type.Vec*3";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    let mut by_name: HashMap<String, Vec<usize>> = HashMap::new();
    for (i, r) in rels.iter().enumerate() {
        let key = r.name.to_ascii_lowercase();
        if has_case_collision(case_collided_names, &key) {
            by_name.entry(key).or_default().push(i);
        } else {
            by_name.insert(key, vec![i]);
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
        if let Some(indices) = by_name.get(&rels_part_name(&part).to_ascii_lowercase()) {
            for &i in indices {
                for r in &rels[i].rels {
                    if let Some(t) = &r.target_abs {
                        seen.insert(t.to_ascii_lowercase());
                        queue.push(t.clone());
                    }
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
pub(crate) fn is_office_document_relationship(kind: &str) -> bool {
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
    // Case-colliding or unreadable relationship sources cannot establish absence.
    // An unexamined archive suffix may hold the missing relationships part.
    is_case_collided(pkg, &name)
        || (match content_unavailable(pkg, &name) {
            Resolution::One(unavailable) => unavailable,
            Resolution::Absent => false,
            Resolution::Unknown(_) => true,
            Resolution::Ambiguous(_) => true,
        })
        || pkg.rels.iter().any(|rp| rp.name.eq_ignore_ascii_case(&name) && rp.incomplete)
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
#[derive(Clone, Copy)]
pub(crate) enum EntryPointProfile {
    /// Every recognized entry point declares Transitional.
    Transitional,
    /// Every recognized entry point declares Strict, whose markup is unsupported.
    Strict,
}

/// Summarize Transitional/Strict internal `officeDocument` flags in one `_rels/.rels` part.
fn rels_entry_point_flags(rp: &RelsPart) -> (bool, bool) {
    observation_contract! {
        rules: "-";
        collections: "field.rels*1";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    let mut transitional = false;
    let mut strict = false;
    for r in rp.rels.iter().filter(|r| !r.external && is_office_document_relationship(&r.kind)) {
        if r.kind == "http://purl.oclc.org/ooxml/officeDocument/relationships/officeDocument" {
            strict = true;
        } else {
            transitional = true;
        }
    }
    (transitional, strict)
}

/// Determine whether all case-colliding `_rels/.rels` twins are complete and unanimously declare
/// the same profile (`Strict` or `Transitional`). Requires complete entry and central-directory
/// discovery (`directory_complete`), so unexamined duplicate records cannot flip profile unanimity.
/// Any unavailable, incomplete, empty, mixed, or disagreeing twin returns `None`.
fn collided_entry_point_profile(entries: &[Entry], rels: &[RelsPart], directory_complete: bool) -> Option<EntryPointProfile> {
    observation_contract! {
        rules: "-";
        collections: "field.incomplete*1";
        scope: "unanimous entry-point profile across complete case-colliding package relationships";
        loss: "truncated entry or central-directory discovery, unavailable or incomplete _rels/.rels twin, or profile disagreement";
        fallback: "never infer a profile unless every competing _rels/.rels twin is complete and agrees";
        package_loss: "independent";
    }

    if !directory_complete || entries.iter().any(|e| !e.is_dir && e.name.eq_ignore_ascii_case("_rels/.rels") && e.content_unavailable) {
        return None;
    }
    let mut count = 0usize;
    let mut unanimous: Option<EntryPointProfile> = None;
    for rp in rels.iter().filter(|rp| rp.name.eq_ignore_ascii_case("_rels/.rels")) {
        if rp.incomplete || !rp.inventory_complete || competing_targets(Some(rp), is_office_document_relationship) {
            return None;
        }
        let profile = match rels_entry_point_flags(rp) {
            (true, false) => EntryPointProfile::Transitional,
            (false, true) => EntryPointProfile::Strict,
            (true, true) | (false, false) => return None,
        };
        if let Some(prev) = unanimous
            && !matches!(
                (prev, profile),
                (EntryPointProfile::Strict, EntryPointProfile::Strict) | (EntryPointProfile::Transitional, EntryPointProfile::Transitional)
            )
        {
            return None;
        }
        unanimous = Some(profile);
        count += 1;
    }
    (count >= 2).then_some(unanimous).flatten()
}

/// Resolve the profile across all recognized internal entry points, without choosing a target.
/// Repeated targets cannot excuse profile disagreement: first-match scanning could manufacture
/// a Transitional verdict for an uncertain package. The relationship loader bounds this walk.
/// Recognition remains separate from supported kind classification and Strict markup support.
pub(crate) fn entry_point_profile(pkg: &Package) -> Resolution<EntryPointProfile> {
    observation_contract! {
        rules: "-";
        collections: "field.incomplete*1,field.rels*2,lookup.content_unavailable*1";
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
    if is_case_collided(pkg, "_rels/.rels") {
        return match pkg.collided_root_profile {
            Some(profile) => Resolution::One(profile),
            None => Resolution::Unknown("case-colliding package relationships do not unanimously establish a profile"),
        };
    }
    let Some(rp) = pkg.rels.iter().find(|rp| rp.name.eq_ignore_ascii_case("_rels/.rels")) else {
        return Resolution::discovered(None, complete);
    };
    match rels_entry_point_flags(rp) {
        (true, true) => Resolution::Ambiguous("mixed Transitional/Strict entry points"),
        (true, false) => Resolution::One(EntryPointProfile::Transitional),
        (false, true) => Resolution::One(EntryPointProfile::Strict),
        (false, false) => Resolution::discovered(None, complete),
    }
}

/// The retained manifest identities in declaration-scan order, including blank identities.
fn collided_manifest_entries(entries: &[Entry]) -> Vec<&Entry> {
    observation_contract! {
        rules: "-";
        collections: "type.Vec*2";
        scope: "stable ordering of retained manifest identities for the declaration scan";
        loss: "an unadmitted manifest body or a blank retained identity";
        fallback: "preserve blank identities so the caller can withhold agreement";
        package_loss: "independent";
    }

    let mut manifests: Vec<_> = entries.iter().filter(|e| !e.is_dir && e.name.eq_ignore_ascii_case("[Content_Types].xml")).collect();
    manifests.sort_unstable_by_key(|e| (e.name.as_str(), e.leading_slashes));
    manifests
}

/// Parse all competing `[Content_Types].xml` records in name and leading-slash order under the
/// shared parse guard and declaration budget, retaining unanimous `Default` and `Override`
/// declarations without copying `Default` values per package entry. When any twin is unavailable
/// or incomplete, or entry discovery is incomplete, no agreement is established.
/// Duplicates found in each complete, stable twin are retained as soon as that twin finishes parsing.
fn load_collided_content_types(entries: &[Entry], content_types: &mut ContentTypes, entries_complete: bool, acc: &mut Acc) {
    observation_contract! {
        rules: "-";
        collections: "field.dup_defaults*2,field.dup_overrides*2,field.entries*1,field.incomplete*1,parser.parse_content_types*1,type.Vec*2";
        scope: "source-local duplicate evidence and unanimous types across bounded competing manifests";
        loss: "unavailable, malformed, or budgeted manifest twin; truncated or incomplete entry discovery";
        fallback: "retain duplicates from complete twins and merge effective types only on complete discovery and unanimous declarations";
        package_loss: "independent";
    }

    let mut can_merge = entries_complete;
    let mut twin_incomplete = false;
    let mut parsed: Vec<ContentTypes> = Vec::new();
    let mut remaining_cap = acc.limits.entries;
    let declaration_cap = remaining_cap;
    let mut guard = ParseGuard::new(acc.limits.events, acc.limits.depth);
    for e in collided_manifest_entries(entries) {
        let Some(text) = e.decoded.as_deref().filter(|_| !e.content_unavailable) else {
            can_merge = false;
            continue;
        };
        let mut twin = ContentTypes::default();
        guard.start_document();
        let (capped, consumed) = parse_content_types(text, &mut twin, remaining_cap, &mut guard, true);
        if guard.exhausted() {
            // Keep the existing coverage note when the unanimity scan itself hits the limit.
            if can_merge {
                acc.note(format!(
                    "scanning the competing [Content_Types].xml manifests exceeded the XML {} budget; later declarations were not recorded",
                    guard.budget()
                ));
                acc.set_incomplete();
            }
            return;
        }
        if capped {
            acc.note(format!(
                "the competing [Content_Types].xml manifests declare more than {declaration_cap} entries between them; later ones were not recorded"
            ));
            acc.set_incomplete();
            return;
        }
        remaining_cap = remaining_cap.saturating_sub(consumed);
        if twin.incomplete {
            can_merge = false;
            twin_incomplete = true;
            continue;
        }
        content_types.dup_defaults.extend(std::mem::take(&mut twin.dup_defaults));
        content_types.dup_overrides.extend(std::mem::take(&mut twin.dup_overrides));
        if can_merge {
            parsed.push(twin);
        }
    }
    if twin_incomplete {
        acc.note("a competing [Content_Types].xml is malformed or incomplete; its declarations were not recorded".to_string());
        acc.set_incomplete();
    }
    if can_merge && parsed.len() >= 2 {
        merge_collided_content_types(&parsed, content_types);
    }
}

enum CollidedOverride<'a> {
    Same(&'a str, Vec<usize>),
    Disagreed,
}

/// Merge unanimous effective content types across completely parsed competing manifests in time
/// linear in the bounded total number of declarations, storing each unanimous `Default` once and
/// blocking disagreeing `Override` parts from falling back to `unanimous_defaults`.
fn merge_collided_content_types(parsed: &[ContentTypes], content_types: &mut ContentTypes) {
    observation_contract! {
        rules: "-";
        collections: "field.defaults*1,field.overrides*4,field.unanimous_defaults*2,type.HashMap*4";
        scope: "unanimous content-type aggregation across completely parsed competing manifests";
        loss: "disagreeing overrides or defaults across competing manifests";
        fallback: "store unanimous defaults once, store unanimous overrides not already covered by defaults, and block disagreeing overrides from default fallback";
        package_loss: "independent";
    }

    let manifest_count = parsed.len();
    let mut default_counts: HashMap<(&str, &str), usize> = HashMap::new();
    let mut override_groups: HashMap<&str, CollidedOverride<'_>> = HashMap::new();
    for (mi, manifest) in parsed.iter().enumerate() {
        for (ext, ct) in &manifest.defaults {
            *default_counts.entry((ext.as_str(), ct.as_str())).or_default() += 1;
        }
        for (part, ct) in &manifest.overrides {
            let Some(ct) = ct.as_deref() else { continue };
            match override_groups.entry(part.as_str()) {
                std::collections::hash_map::Entry::Vacant(v) => {
                    v.insert(CollidedOverride::Same(ct, vec![mi]));
                }
                std::collections::hash_map::Entry::Occupied(mut o) => match o.get_mut() {
                    CollidedOverride::Same(prev, manifests) if *prev == ct => manifests.push(mi),
                    state => *state = CollidedOverride::Disagreed,
                },
            }
        }
    }
    for (&(ext, ct), &count) in &default_counts {
        if count == manifest_count {
            content_types.unanimous_defaults.insert(ext.to_string(), ct.to_string());
        }
    }
    for (part, group) in override_groups {
        let ext = part.rsplit_once('.').map(|(_, e)| e);
        let default_ct = ext.and_then(|e| content_types.unanimous_defaults.get(e).map(String::as_str));
        match group {
            CollidedOverride::Disagreed => {
                if default_ct.is_some() {
                    content_types.overrides.insert(part.to_string(), None);
                }
            }
            CollidedOverride::Same(ct, manifests) => {
                let unanimous = is_unanimous_override(parsed, &default_counts, ext, ct, &manifests);
                if unanimous {
                    if default_ct != Some(ct) {
                        content_types.overrides.insert(part.to_string(), Some(ct.to_string()));
                    }
                } else if default_ct.is_some() {
                    content_types.overrides.insert(part.to_string(), None);
                }
            }
        }
    }
}

/// Check via inclusion-exclusion whether every manifest resolves `part` (with extension `ext`) to
/// `ct` when `manifests` is the exact set of manifests declaring an `Override` for `part` with `ct`.
fn is_unanimous_override(
    parsed: &[ContentTypes],
    default_counts: &HashMap<(&str, &str), usize>,
    ext: Option<&str>,
    ct: &str,
    manifests: &[usize],
) -> bool {
    observation_contract! {
        rules: "-";
        collections: "field.defaults*1,type.HashMap*1";
        scope: "inclusion-exclusion unanimity check across parsed competing manifests";
        loss: "none beyond caller's complete manifest set";
        fallback: "return false unless every manifest resolves the part to the exact same type";
        package_loss: "independent";
    }

    let manifest_count = parsed.len();
    if manifests.len() == manifest_count {
        return true;
    }
    let def_total = ext.and_then(|e| default_counts.get(&(e, ct)).copied()).unwrap_or(0);
    if manifests.len().saturating_add(def_total) < manifest_count {
        return false;
    }
    let mut both = 0usize;
    if let Some(e) = ext {
        for &mi in manifests {
            if let Some(v) = parsed[mi].defaults.get(e)
                && v == ct
            {
                both += 1;
            }
        }
    }
    manifests.len() + def_total - both == manifest_count
}

/// Parse `[Content_Types].xml`. Returns `(capped, consumed)` where `capped` is `true` when the
/// declaration budget stopped parsing early and `consumed` is the number of `Default`/`Override`
/// declarations consumed against `cap`.
fn parse_content_types(text: &str, ct: &mut ContentTypes, cap: usize, guard: &mut ParseGuard, required_duplicate_keys: bool) -> (bool, usize) {
    observation_contract! {
        rules: "-";
        collections: "field.incomplete*1,parser.parse_content_types*1,parser.parse_opc_children*1,type.HashSet*1";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    let mut count = 0usize;
    let mut capped = false;
    let mut seen = required_duplicate_keys.then(HashSet::new);
    let (complete, inventory_complete) =
        parse_opc_children(text, b"Types", b"http://schemas.openxmlformats.org/package/2006/content-types", guard, |e| {
            if !matches!(e.local_name().as_ref(), b"Default" | b"Override") {
                return true;
            }
            if count >= cap {
                capped = true;
            } else {
                record_content_type(e, ct, seen.as_mut());
                count += 1;
            }
            !capped
        });
    // A competing manifest supplies duplicate evidence and merged types only when its inventory is
    // certified (one `Types` root, no lost declaration). A lone manifest keeps what was delivered.
    ct.incomplete |= capped || !complete || (required_duplicate_keys && !inventory_complete);
    (capped, count)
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
fn record_content_type(e: &BytesStart, ct: &mut ContentTypes, seen: Option<&mut HashSet<(bool, String)>>) {
    observation_contract! {
        rules: "-";
        collections: "field.defaults*1,field.dup_defaults*1,field.dup_overrides*1,field.overrides*1,type.HashSet*1";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    let is_override = e.local_name().as_ref() == b"Override";
    let part = attr_plain(e, b"PartName");
    let extension = if part.is_none() || (seen.is_some() && !is_override) { attr_plain(e, b"Extension") } else { None };
    let key = part.as_deref().or(extension.as_deref());
    let Some(key) = key else { return };
    let Some(value) = attr_plain(e, b"ContentType") else { return };
    // Effective types retain their legacy attribute fallback. Proof from a collided twin
    // uses the attribute and normalization required by its own declaration kind.
    let key = key.trim_start_matches('/').to_ascii_lowercase();
    let (replaced, duplicates) = if is_override {
        (ct.overrides.insert(key.clone(), Some(value)).is_some(), &mut ct.dup_overrides)
    } else {
        (ct.defaults.insert(key.clone(), value).is_some(), &mut ct.dup_defaults)
    };
    let duplicate = if let Some(seen) = seen {
        let required = if is_override { part.as_deref().map(|name| name.trim_start_matches('/')) } else { extension.as_deref() };
        required.map(str::to_ascii_lowercase).filter(|required| !seen.insert((is_override, required.clone())))
    } else {
        replaced.then_some(key)
    };
    if let Some(duplicate) = duplicate {
        duplicates.insert(duplicate);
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

#[cfg(test)]
mod tests {
    include!("zip_name_tests.rs");
    include!("manifest_order_tests.rs");
}
