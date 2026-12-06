//! Sealed package authority boundary.
//!
//! `RawZip` is consumed by value in [`SealedPackage::seal`]; nothing outside this module may open
//! a raw ZIP archive, parse central-directory records, inspect raw entries, or forge sealed
//! capability tokens ([`PartRef`], [`Withheld`], [`OpcScope`], [`EntryScope`],
//! [`TransitionalScope`]).
//!
//! In PR 1A this module runs in **legacy lookup mode**: internal slot lookup delegates to the
//! base retained-entry behaviour (same copy selection, same order dependence, same cap behaviour)
//! so the capability boundary lands with zero behavioural change.

use std::collections::{HashMap, HashSet};
use std::io::{Cursor, Read};
use std::marker::PhantomData;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::ownership::{OwnerContext, PartGraph, owner_scopes};
use crate::package::{
    ContentTypes, EntryPointProfile, GLOSSARY_CONTENT_TYPE, RelsPart, is_office_document_relationship, is_text_part, is_xml_content_type,
    is_xml_relationship_kind, parse_content_types, parse_rels, relationship_kind, rels_dir, rels_part_name,
};
use crate::resolution::Resolution;
use crate::scan::ParseGuard;
use crate::{Acc, Evidence, Limits, NS_W, Severity};

/// Raw ZIP archive wrapper consumed by value at seal time.
pub(crate) struct RawZip<'a> {
    bytes: &'a [u8],
    archive: zip::ZipArchive<Cursor<&'a [u8]>>,
}

impl<'a> RawZip<'a> {
    /// Open raw archive bytes into a [`RawZip`] for immediate consumption by [`SealedPackage::seal`].
    pub(crate) fn open(bytes: &'a [u8]) -> Option<Self> {
        let archive = zip::ZipArchive::new(Cursor::new(bytes)).ok()?;
        Some(Self { bytes, archive })
    }
}

/// Unique per-seal package instance identity binding [`PartRef`] and scope witnesses to one [`SealedPackage`].
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
struct PackageId(u64);

impl PackageId {
    fn next() -> Self {
        static NEXT_PACKAGE_ID: AtomicU64 = AtomicU64::new(1);
        Self(NEXT_PACKAGE_ID.fetch_add(1, Ordering::Relaxed))
    }
}

/// Unique per-context identity binding scope witnesses and withholding tokens to one [`CheckCtx`].
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
struct ContextId(u64);

impl ContextId {
    fn next() -> Self {
        static NEXT_CONTEXT_ID: AtomicU64 = AtomicU64::new(1);
        Self(NEXT_CONTEXT_ID.fetch_add(1, Ordering::Relaxed))
    }
}

/// Opaque handle proving a part was resolved through `package::authority` for one specific [`SealedPackage`].
/// Cannot be forged outside `package::authority` and cannot open a slot in a different package.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct PartRef<'pkg> {
    pkg_id: PackageId,
    id: usize,
    _lt: PhantomData<&'pkg SealedPackage>,
}

impl<'pkg> PartRef<'pkg> {
    /// Construct a handle for an internal entry index inside `package::authority`.
    fn new(pkg_id: PackageId, id: usize) -> Self {
        Self { pkg_id, id, _lt: PhantomData }
    }

    /// Retrieve the owning package identity inside `package::authority`.
    fn package_id(self) -> PackageId {
        self.pkg_id
    }

    /// Retrieve the internal entry index inside `package::authority`.
    fn index(self) -> usize {
        self.id
    }
}

/// Authority-sealed handle proving a part was already selected by [`XmlPartIter`] as an
/// XML-classified part for one specific [`SealedPackage`], avoiding redundant reclassification.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct XmlPartRef<'pkg>(PartRef<'pkg>);

impl<'pkg> XmlPartRef<'pkg> {
    pub(crate) fn as_part_ref(self) -> PartRef<'pkg> {
        self.0
    }
}

/// Zero-allocation iterator over opaque [`PartRef`] handles in a [`SealedPackage`].
pub(crate) struct PartIter<'pkg> {
    pkg: &'pkg SealedPackage,
    next: usize,
    xml_only: bool,
}

impl<'pkg> Iterator for PartIter<'pkg> {
    type Item = PartRef<'pkg>;

    fn next(&mut self) -> Option<Self::Item> {
        observation_contract! {
            rules: "-";
            collections: "field.entries*1";
            scope: "sealed iteration over examined non-directory package parts";
            loss: "archive entry cap";
            fallback: "yields only retained prefix handles";
            package_loss: "independent";
        }

        while let Some(entry) = self.pkg.entries.get(self.next) {
            let idx = self.next;
            self.next += 1;
            if entry.is_dir {
                continue;
            }
            if self.xml_only && !self.pkg.is_xml_part_name(&entry.name) {
                continue;
            }
            return Some(PartRef::new(self.pkg.id, idx));
        }
        None
    }
}

/// Zero-allocation iterator over authority-verified [`XmlPartRef`] handles in legacy archive order.
pub(crate) struct XmlPartIter<'pkg> {
    inner: PartIter<'pkg>,
}

impl<'pkg> Iterator for XmlPartIter<'pkg> {
    type Item = XmlPartRef<'pkg>;

    fn next(&mut self) -> Option<Self::Item> {
        self.inner.next().map(XmlPartRef)
    }
}

/// Private-field withholding token bound to the [`CheckCtx`] that issued it.
/// Checks cannot construct `Withheld` without going through `CheckCtx::issue_withheld`, which
/// atomically records its coverage note and marks that context's run incomplete.
#[must_use]
pub(crate) struct Withheld(ContextId);

/// Result of a check that may withhold on unresolved or out-of-scope package inputs.
pub(crate) type CheckResult = Result<(), Withheld>;

/// Scope witness: package passed OPC container admission for one package and context.
/// In PR 1A legacy mode this carries no new withholding behaviour yet.
#[derive(Clone, Copy)]
pub(crate) struct OpcScope {
    pkg_id: PackageId,
    ctx_id: ContextId,
}

impl OpcScope {
    fn matches(self, ctx: &CheckCtx<'_, '_>) -> bool {
        self.pkg_id == ctx.pkg.id && self.ctx_id == ctx.id
    }
}

/// Scope witness: `_rels/.rels` entry-point profile is admitted for one package and context.
/// In PR 1A legacy mode this delegates to existing entry-point profile handling.
#[derive(Clone, Copy)]
pub(crate) struct EntryScope {
    pkg_id: PackageId,
    ctx_id: ContextId,
}

/// Scope witness: Transitional WordprocessingML document profile is admitted for one package and context.
/// In PR 1A legacy mode this delegates to existing owner-root profile handling.
#[derive(Clone, Copy)]
pub(crate) struct TransitionalScope {
    pkg_id: PackageId,
    ctx_id: ContextId,
}

impl TransitionalScope {
    fn matches(self, ctx: &CheckCtx<'_, '_>) -> bool {
        self.pkg_id == ctx.pkg.id && self.ctx_id == ctx.id
    }
}

/// Borrowed read-only view of raw central-directory records for authority-internal prefix checks
/// executed during [`SealedPackage::seal`]. Borrows directly from the parsed [`CentralDirectory`]
/// without copying raw names, cloning metadata, or sorting.
#[derive(Clone, Copy)]
struct RawDirectoryView<'a> {
    raw_names: &'a [&'a [u8]],
    decoded_names: &'a [String],
    total: u64,
    truncated: bool,
    unique_count: usize,
}

impl<'a> RawDirectoryView<'a> {
    fn decoded_names(&self) -> &'a [String] {
        observation_contract! {
            rules: "-";
            collections: "field.decoded_names*1";
            scope: "borrowed decoded central-directory prefix names";
            loss: "central-directory record cap";
            fallback: "retains observed prefix decoded names";
            package_loss: "independent";
        }

        self.decoded_names
    }

    fn raw_and_decoded(&self) -> impl Iterator<Item = (&'a [u8], &'a str)> {
        observation_contract! {
            rules: "-";
            collections: "field.decoded_names*1";
            scope: "borrowed raw and decoded central-directory prefix record pairs";
            loss: "central-directory record cap";
            fallback: "retains observed prefix record pairs";
            package_loss: "independent";
        }

        self.raw_names.iter().copied().zip(self.decoded_names.iter().map(String::as_str))
    }

    fn total(&self) -> u64 {
        self.total
    }

    fn truncated(&self) -> bool {
        self.truncated
    }

    fn unique_count(&self) -> usize {
        self.unique_count
    }
}

/// Explicit compile-time audit list of authority-internal raw-record checks permitted to inspect
/// the examined prefix even when the central directory is truncated.
#[derive(Clone, Copy)]
enum UnconditionalArchiveFatalProof {
    /// `PKG-DUP-ENTRY`: duplicate decoded entry names within the examined central-directory prefix.
    DuplicateEntryNames,
    /// `PKG-CASE-COLLISION`: ASCII case collisions within the examined central-directory prefix.
    AsciiCaseCollisions,
}

/// One zip entry, held privately inside `package::authority` for every check.
struct SealedEntry {
    name: String,
    /// `None` when the part is a directory, too large, or could not be decompressed.
    bytes: Option<Vec<u8>>,
    is_dir: bool,
    /// The strictly-decoded text of an XML or `.rels` part; every consumer reads this, never the
    /// raw bytes.
    decoded: Option<String>,
    /// Why decoding failed, when it did.
    decode_error: Option<crate::scan::DecodeError>,
    /// The part is present in the package but its content could not be read (a blank entry, or one
    /// that failed strict decoding). Cross-part checks that would conclude *absence* from this
    /// part's content must skip instead: absence is not established from unavailable content.
    content_unavailable: bool,
}

/// Sealed package state constructed by consuming a [`RawZip`] by value.
/// All fields are private to `package::authority`; callers interact exclusively through
/// [`CheckCtx`], opaque [`PartRef`] handles, and sealed scope/view accessors.
pub(crate) struct SealedPackage {
    id: PackageId,
    entries: Vec<SealedEntry>,
    /// Declared total record count from the verified central directory, if parsed.
    directory_total: Option<u64>,
    /// Decoded, leading-slash-trimmed names with unexamined competing records.
    collapsed_names: HashSet<String>,
    content_types: ContentTypes,
    content_types_present: bool,
    rels: Vec<RelsPart>,
    main: Resolution<String>,
    /// The uniquely selected glossary, from the main document's relationships or content type.
    glossary: Resolution<String>,
    /// Competing document roots leave owner-dependent checks without an established scope.
    roots_ambiguous: bool,
    /// Lowercased names of parts reachable from the package root.
    reachable: HashSet<String>,
    /// Lowercased names of parts classified as XML by the single classification shared by loading,
    /// decoding and the XML pass (J4).
    xml_parts: HashSet<String>,
    /// The archive declared more entries than the entry budget: the examined entry list is a
    /// prefix, so a part absent from `entries` is not proven absent from the archive.
    entries_truncated: bool,
    /// Canonical seal-time coverage note recorded when `entries_truncated` was set during `seal()`.
    entries_truncated_note: Option<String>,
    /// An unreadable archive entry had no recoverable identity and could be any source.
    identity_incomplete: bool,
    /// Canonical seal-time coverage note recorded when `identity_incomplete` was set during `seal()`.
    identity_incomplete_note: Option<String>,
    /// The raw central directory held more records than the entry budget (or was unavailable),
    /// so duplicate entry checking stopped early and later archive records were not checked.
    directory_truncated: bool,
}

impl SealedPackage {
    /// Open raw bytes as a ZIP archive and seal them into a [`SealedPackage`].
    /// Returns `None` when the input is not a readable ZIP (`PKG-NOT-ZIP`) or when the central
    /// directory disagrees with the ZIP reader.
    pub(crate) fn open_and_seal(bytes: &[u8], acc: &mut Acc) -> Option<Self> {
        observation_contract! {
            rules: "PKG-NOT-ZIP";
            collections: "-";
            scope: "ZIP container opening before sealing";
            loss: "unreadable ZIP container";
            fallback: "reports PKG-NOT-ZIP and returns None";
            package_loss: "independent";
        }

        acc.ran("PKG-NOT-ZIP");
        let Some(raw) = RawZip::open(bytes) else {
            acc.add("PKG-NOT-ZIP", None, "the input is not a readable zip archive".to_string());
            return None;
        };
        Self::seal(raw, acc)
    }

    /// Consume a [`RawZip`] by value and build a [`SealedPackage`] in legacy lookup mode.
    pub(crate) fn seal(mut raw: RawZip<'_>, acc: &mut Acc) -> Option<Self> {
        observation_contract! {
            rules: "-";
            collections: "field.bytes*2,field.coverage*2,field.entries*3";
            scope: "source-local bounded extraction; no implicit document owner";
            loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
            fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
            package_loss: "independent";
        }

        let limits = acc.limits;
        let unique_count = raw.archive.len();
        let seal_note_start = acc.coverage.len();
        let (mut entries, entries_truncated, mut unknown_unreadable) = read_zip_entries(&mut raw.archive, limits, acc);
        let entries_truncated_note = (unique_count > limits.entries)
            .then(|| format!("the archive declares {unique_count} entries; only the first {} were examined", limits.entries));
        let (cd, directory_disagreement) = reader_checked_directory(raw.bytes, &raw.archive, limits.entries, acc);

        unknown_unreadable |= directory_disagreement;
        if directory_disagreement {
            // The reader may have retained an arbitrary decoded-name twin. Even a
            // source-local finding would attribute that record's contents to an
            // unproven part identity, so do not inspect the selected bodies.
            drop(cd);
            drop(raw);
            acc.note("the selected entry bodies were not checked because their directory identities could not be established".to_string());
            acc.set_unknown_unreadable();
            acc.set_incomplete();
            return None;
        }
        let directory_total = cd.as_ref().map(|dir| dir.total);
        let directory_truncated = cd.as_ref().is_none_or(|dir| dir.truncated);
        let raw_view = cd.as_ref().map(|dir| dir.view(unique_count));
        let (collapsed_names, unexplained) =
            run_unconditional_duplicate_check(UnconditionalArchiveFatalProof::DuplicateEntryNames, raw_view, &mut FindingSink::new(acc));
        unknown_unreadable |= unexplained;
        let identity_incomplete_note = acc
            .coverage
            .get(seal_note_start..)
            .and_then(|notes| {
                notes.iter().find(|n| {
                    (n.starts_with("entry ") && n.ends_with(" could not be read from the archive and was not checked") && n.find('(').is_none())
                        || n.as_str() == "the zip directory record count disagrees with the reader after decoded duplicates; unaccounted records were not examined"
                })
            })
            .cloned();
        if unknown_unreadable {
            acc.set_unknown_unreadable();
        }
        run_unconditional_case_collision_check(UnconditionalArchiveFatalProof::AsciiCaseCollisions, raw_view, &entries, &mut FindingSink::new(acc));
        // Consume raw archive immediately after prefix directory checks: no ZIP reader or borrowed
        // raw directory bytes survive past seal.
        drop(cd);
        drop(raw);

        let (content_types, content_types_present) = load_manifest_from_entries(&entries, entries_truncated, limits, acc);
        let rels = load_rels(&entries, acc);

        // Classify XML parts once (J4) and decode every classified part, whichever its file name, so a
        // supporting or story part with an unconventional name still has its checks run (H5).
        let xml_parts = classified_xml_parts(&entries, &content_types, &rels);
        for e in entries.iter_mut().filter(|e| !e.is_dir) {
            if e.decoded.is_some() || e.decode_error.is_some() || e.bytes.is_none() {
                continue;
            }
            if xml_parts.contains(&e.name.to_ascii_lowercase()) {
                decode_entry(e);
            }
        }

        let roots = resolve_roots(&entries, &content_types, &rels, &collapsed_names, entries_truncated, unknown_unreadable, acc);
        let main_name = match &roots.main {
            Resolution::One(name) => Some(name.as_str()),
            Resolution::Absent | Resolution::Ambiguous(_) | Resolution::Unknown(_) => None,
        };
        let reachable = reachability(&rels, main_name);

        Some(Self {
            id: PackageId::next(),
            entries,
            directory_total,
            collapsed_names,
            content_types,
            content_types_present,
            rels,
            main: roots.main,
            glossary: roots.glossary,
            roots_ambiguous: roots.roots_ambiguous,
            reachable,
            xml_parts,
            entries_truncated,
            entries_truncated_note,
            identity_incomplete: unknown_unreadable,
            identity_incomplete_note,
            directory_truncated,
        })
    }

    /// Legacy lookup returning an opaque [`PartRef`] matching `name` (case-insensitive, leading `/` ignored).
    pub(crate) fn part_ref_by_name_legacy(&self, name: &str) -> Resolution<PartRef<'_>> {
        observation_contract! {
            rules: "-";
            collections: "field.entries*1";
            scope: "package entry identity and opaque PartRef handle; named unreadable entries remain present";
            loss: "archive entry cap or unreadable entry with unrecoverable identity; named byte/decode loss preserves presence";
            fallback: "One for observed identity; Absent only after complete entry discovery; otherwise Unknown";
            package_loss: "independent";
        }

        let n = name.trim_start_matches('/');
        let found = self.entries.iter().position(|e| !e.is_dir && e.name.eq_ignore_ascii_case(n)).map(|idx| PartRef::new(self.id, idx));
        Resolution::discovered(found, !self.entries_truncated && !self.identity_incomplete)
    }

    /// Resolve a [`PartRef`] back to its stored entry inside `package::authority`, verifying
    /// package instance identity so a handle from another package can never open a slot here.
    fn slot(&self, part: PartRef<'_>) -> Option<&SealedEntry> {
        observation_contract! {
            rules: "-";
            collections: "field.entries*1";
            scope: "internal slot lookup by opaque PartRef inside package::authority";
            loss: "archive entry cap";
            fallback: "returns None if package identity disagrees or index is out of range";
            package_loss: "independent";
        }

        if part.package_id() != self.id {
            return None;
        }
        self.entries.get(part.index())
    }

    /// Stored case-preserving part name for an opaque [`PartRef`].
    pub(crate) fn part_name(&self, part: PartRef<'_>) -> &str {
        self.slot(part).map_or("", |e| e.name.as_str())
    }

    /// Raw decompressed bytes for an opaque [`PartRef`], internal to `package::authority`.
    fn part_bytes(&self, part: PartRef<'_>) -> Option<&[u8]> {
        observation_contract! {
            rules: "-";
            collections: "field.bytes*1";
            scope: "sealed byte access for an already-resolved PartRef";
            loss: "per-part or total decompression budget";
            fallback: "returns None when bytes were not retained";
            package_loss: "independent";
        }

        self.slot(part).and_then(|e| e.bytes.as_deref())
    }

    /// Strictly decoded XML/text content for an opaque [`PartRef`], internal to `package::authority`.
    fn part_decoded(&self, part: PartRef<'_>) -> Option<&str> {
        self.slot(part).and_then(|e| e.decoded.as_deref())
    }

    /// Strict decode error recorded for an opaque [`PartRef`], internal to `package::authority`.
    fn part_decode_error(&self, part: PartRef<'_>) -> Option<&crate::scan::DecodeError> {
        self.slot(part).and_then(|e| e.decode_error.as_ref())
    }

    /// Whether the part's bytes/text could not be read.
    pub(crate) fn part_content_unavailable(&self, part: PartRef<'_>) -> bool {
        self.slot(part).is_none_or(|e| e.content_unavailable)
    }

    /// Iterate non-directory file parts in legacy archive order, yielding only opaque [`PartRef`] handles.
    pub(crate) fn file_parts(&self) -> PartIter<'_> {
        PartIter { pkg: self, next: 0, xml_only: false }
    }

    /// Iterate non-directory XML-classified parts in legacy archive order, yielding authority-verified [`XmlPartRef`] handles.
    pub(crate) fn xml_file_parts(&self) -> XmlPartIter<'_> {
        XmlPartIter { inner: PartIter { pkg: self, next: 0, xml_only: true } }
    }

    /// Whether `name` is classified as XML by the package's single XML classification (J4).
    pub(crate) fn is_xml_part_name(&self, name: &str) -> bool {
        observation_contract! {
            rules: "-";
            collections: "field.xml_parts*1";
            scope: "source-local bounded extraction; no implicit document owner";
            loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
            fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
            package_loss: "independent";
        }

        self.xml_parts.contains(&name.to_ascii_lowercase())
    }

    /// Content type of an opaque [`PartRef`] (witness-gated lookup).
    pub(crate) fn content_type_of_part(&self, part: PartRef<'_>) -> Option<&str> {
        observation_contract! {
            rules: "-";
            collections: "field.content_types*1";
            scope: "effective content type lookup for a resolved PartRef";
            loss: "manifest unavailable or truncated";
            fallback: "callers check content_types completeness before absence";
            package_loss: "independent";
        }

        let entry = self.slot(part)?;
        self.content_types.of(&entry.name)
    }

    /// Legacy content-type lookup by target path for relationship targets whose part may be absent.
    pub(crate) fn content_type_of_target_legacy(&self, target: &str) -> Option<&str> {
        observation_contract! {
            rules: "-";
            collections: "field.content_types*1";
            scope: "legacy content type lookup by relationship target path";
            loss: "manifest unavailable or truncated";
            fallback: "callers check content_types completeness before absence";
            package_loss: "independent";
        }

        self.content_types.of(target)
    }

    /// Whether `[Content_Types].xml` is present in the examined entries.
    pub(crate) fn content_types_present(&self) -> bool {
        self.content_types_present
    }

    /// All loaded `.rels` parts in legacy archive order.
    pub(crate) fn all_rels_legacy(&self) -> &[RelsPart] {
        observation_contract! {
            rules: "-";
            collections: "field.rels*1";
            scope: "legacy iteration over loaded relationship parts";
            loss: "archive entry cap or relationship parse cap";
            fallback: "callers check per-part and package discovery completeness";
            package_loss: "independent";
        }

        &self.rels
    }

    /// Loaded `.rels` part for `owner`, if present.
    pub(crate) fn rels_for_owner_legacy(&self, owner: &str) -> Option<&RelsPart> {
        observation_contract! {
            rules: "-";
            collections: "field.rels*1";
            scope: "legacy lookup of an owner's loaded relationships part";
            loss: "archive entry cap or relationship parse cap";
            fallback: "callers check relationships_incomplete before absence";
            package_loss: "independent";
        }

        let want = rels_part_name(owner);
        self.rels.iter().find(|r| r.name.eq_ignore_ascii_case(&want))
    }

    /// Resolved main document part name.
    pub(crate) fn main_name(&self) -> Resolution<&str> {
        self.main.as_deref()
    }

    /// Resolved glossary document part name.
    pub(crate) fn glossary_name(&self) -> Resolution<&str> {
        self.glossary.as_deref()
    }

    /// Whether competing main/glossary roots were detected at seal time.
    pub(crate) fn roots_ambiguous(&self) -> bool {
        self.roots_ambiguous
    }

    /// Whether `part_name` is reachable from the package root.
    pub(crate) fn is_reachable(&self, part_name: &str) -> bool {
        observation_contract! {
            rules: "-";
            collections: "field.reachable*1";
            scope: "structural reachability metadata from package root";
            loss: "incomplete relationship discovery";
            fallback: "callers treat unknown reachability conservatively";
            package_loss: "independent";
        }

        self.reachable.contains(&part_name.to_ascii_lowercase())
    }

    /// Whether `part_name` had duplicate central-directory records (exact stored spelling).
    pub(crate) fn is_collapsed(&self, part_name: &str) -> bool {
        observation_contract! {
            rules: "-";
            collections: "field.collapsed_names*1";
            scope: "duplicate central-directory record metadata";
            loss: "central-directory record cap";
            fallback: "observed duplicates suppress dependent absence checks";
            package_loss: "independent";
        }

        self.collapsed_names.contains(part_name)
    }

    /// Whether `part_name` had duplicate central-directory records (case-insensitive).
    pub(crate) fn is_collapsed_ci(&self, part_name: &str) -> bool {
        observation_contract! {
            rules: "-";
            collections: "field.collapsed_names*1";
            scope: "case-insensitive duplicate central-directory record metadata";
            loss: "central-directory record cap";
            fallback: "observed duplicates suppress dependent absence checks";
            package_loss: "independent";
        }

        self.collapsed_names.iter().any(|name| name.eq_ignore_ascii_case(part_name))
    }

    /// Whether any duplicate central-directory records were collapsed by the ZIP reader.
    pub(crate) fn has_collapsed_names(&self) -> bool {
        observation_contract! {
            rules: "-";
            collections: "field.collapsed_names*1";
            scope: "package-level duplicate record presence check";
            loss: "central-directory record cap";
            fallback: "any duplicate suppresses dependent negative conclusions";
            package_loss: "independent";
        }

        !self.collapsed_names.is_empty()
    }

    /// Whether `owner` resolves uniquely to an existing non-directory package entry under complete
    /// archive entry-identity and duplicate discovery.
    pub(crate) fn has_unique_rels_owner(&self, owner: &str) -> bool {
        observation_contract! {
            rules: "-";
            collections: "field.collapsed_names*1,field.entries*1,lookup.canonical_entry*1";
            scope: "relationships owner part identity; requires complete archive entry-identity and duplicate discovery and an observed entry with no duplicate or case-colliding archive record";
            loss: "archive entry cap, raw central-directory record cap, or unreadable entry with unrecoverable identity";
            fallback: "incomplete discovery or absent, unknown, duplicated, or case-colliding owners return false and never supply observed owner evidence";
            package_loss: "independent";
        }

        if self.entries_truncated || self.identity_incomplete || self.directory_truncated {
            return false;
        }
        let owner = owner.trim_start_matches('/');
        let Resolution::One(_) = canonical_entry(self, owner) else {
            return false;
        };
        if self.collapsed_names.iter().any(|name| name.eq_ignore_ascii_case(owner)) {
            return false;
        }
        let mut matched = 0usize;
        for entry in &self.entries {
            if !entry.is_dir && entry.name.eq_ignore_ascii_case(owner) {
                matched += 1;
                if matched > 1 {
                    return false;
                }
            }
        }
        matched == 1
    }

    /// Whether the source that would discover an owner's supporting part could not be read.
    pub(crate) fn discovery_unavailable(&self, owner: Option<&str>) -> bool {
        observation_contract! {
            rules: "-";
            collections: "field.content_types*1,field.incomplete*1,lookup.content_unavailable*1";
            scope: "source-local bounded extraction; no implicit document owner";
            loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
            fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
            package_loss: "independent";
        }

        if self.entries_truncated || self.identity_incomplete {
            return true;
        }
        match owner {
            Some(owner) => relationships_incomplete(self, owner),
            None => {
                (match content_unavailable(self, "[Content_Types].xml") {
                    Resolution::One(unavailable) => unavailable,
                    Resolution::Absent => false,
                    Resolution::Unknown(_) => true,
                    Resolution::Ambiguous(_) => true,
                }) || self.content_types.incomplete
            }
        }
    }

    /// Canonical seal-time coverage explanation matching `discovery_unavailable(owner)`.
    /// Returns `None` when discovery for `owner` is complete; otherwise returns the exact note
    /// text `seal()` emits for that loss condition (or a canonical fallback if mutated in a test).
    fn seal_loss_note(&self, owner: Option<&str>) -> Option<String> {
        observation_contract! {
            rules: "-";
            collections: "field.content_types*1,field.incomplete*2,field.rels*1,lookup.content_unavailable*1,lookup.entry_by_name*1";
            scope: "canonical seal-time coverage explanation matching discovery_unavailable(owner)";
            loss: "archive entry cap, unreadable identity, or incomplete manifest/relationships";
            fallback: "returns None when discovery is complete; otherwise returns the exact seal-time coverage text";
            package_loss: "independent";
        }

        if !self.discovery_unavailable(owner) {
            return None;
        }
        if let Some(note) = &self.entries_truncated_note {
            return Some(note.clone());
        }
        if let Some(note) = &self.identity_incomplete_note {
            return Some(note.clone());
        }
        match owner {
            Some(owner) => {
                let want = rels_part_name(owner);
                if let Resolution::One(entry) = entry_by_name(self, &want)
                    && entry.decoded.is_none()
                {
                    return Some(format!("{} declarations could not be read; dependent absence checks were skipped", entry.name));
                }
                if let Some(rp) = self.rels.iter().find(|rp| rp.name.eq_ignore_ascii_case(&want) && rp.incomplete) {
                    return Some(format!("{} declarations were not fully examined; dependent absence checks were skipped", rp.name));
                }
                Some("archive entry discovery was incomplete; dependent absence checks were skipped".to_string())
            }
            None => {
                let manifest_unavailable = match content_unavailable(self, "[Content_Types].xml") {
                    Resolution::One(unavailable) => unavailable,
                    Resolution::Absent => false,
                    Resolution::Unknown(_) | Resolution::Ambiguous(_) => true,
                };
                if manifest_unavailable || self.content_types.incomplete {
                    Some("[Content_Types].xml declarations were not fully examined; dependent absence checks were skipped".to_string())
                } else {
                    Some("archive entry discovery was incomplete; dependent absence checks were skipped".to_string())
                }
            }
        }
    }

    /// Whether all sources that can discover owner subtrees have been examined.
    pub(crate) fn ownership_discovery_complete(&self) -> bool {
        observation_contract! {
            rules: "-";
            collections: "field.content_types*1,field.incomplete*2,field.rels*1,lookup.content_unavailable*1";
            scope: "source-local bounded extraction; no implicit document owner";
            loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
            fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
            package_loss: "independent";
        }

        !self.entries_truncated
            && !self.identity_incomplete
            && !self.content_types.incomplete
            && !(match content_unavailable(self, "[Content_Types].xml") {
                Resolution::One(unavailable) => unavailable,
                Resolution::Absent => false,
                Resolution::Unknown(_) => true,
                Resolution::Ambiguous(_) => true,
            })
            && !self.rels.iter().any(|rp| rp.incomplete)
    }

    /// Legacy content-type singleton lookup returning an opaque [`PartRef`].
    pub(crate) fn find_by_type_legacy(&self, ct: &str) -> Resolution<PartRef<'_>> {
        observation_contract! {
            rules: "-";
            collections: "field.content_types*1,field.entries*1";
            scope: "source-local bounded extraction; no implicit document owner";
            loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
            fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
            package_loss: "independent";
        }

        let mut candidates = self
            .entries
            .iter()
            .enumerate()
            .filter(|(_, e)| !e.is_dir && self.content_types.of(&e.name) == Some(ct))
            .map(|(i, _)| PartRef::new(self.id, i));
        let first = candidates.next();
        if candidates.next().is_some() {
            return Resolution::Ambiguous("multiple content-type candidates compete");
        }
        Resolution::discovered(first, !self.discovery_unavailable(None))
    }

    /// Select an owner's official role target, deduplicating canonical part identities.
    pub(crate) fn owner_rel_part_legacy(&self, owner: &str, kind: &str) -> Resolution<PartRef<'_>> {
        observation_contract! {
            rules: "-";
            collections: "field.rels*1";
            scope: "source-local bounded extraction; no implicit document owner";
            loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
            fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
            package_loss: "independent";
        }

        let Some(rp) = self.rels_for_owner_legacy(owner) else {
            return Resolution::discovered(None, !self.discovery_unavailable(Some(owner)));
        };
        let mut target: Option<&str> = None;
        for r in &rp.rels {
            if r.external || r.role.kind() != Some(kind) {
                continue;
            }
            if let Some(t) = r.target_abs.as_deref() {
                if target.is_some_and(|first| !first.eq_ignore_ascii_case(t)) {
                    return Resolution::Ambiguous("distinct official targets compete");
                }
                target = Some(t);
            }
        }
        match target {
            Some(name) => match self.part_ref_by_name_legacy(name) {
                Resolution::One(part) => Resolution::One(part),
                Resolution::Absent => Resolution::discovered(None, !self.discovery_unavailable(Some(owner))),
                Resolution::Unknown(reason) => Resolution::Unknown(reason),
                Resolution::Ambiguous(reason) => Resolution::Ambiguous(reason),
            },
            None => Resolution::discovered(None, !self.discovery_unavailable(Some(owner))),
        }
    }

    /// Resolve a role without recording coverage, including the explicit no-owner fallback.
    fn owner_rel_selection_legacy(&self, owner: Option<&str>, kind: &str, ct: &str) -> Resolution<PartRef<'_>> {
        match owner {
            Some(owner) => self.owner_rel_part_legacy(owner, kind),
            None => self.find_by_type_legacy(ct),
        }
    }

    /// Create a [`CheckCtx`] bound to this sealed package and accumulator.
    pub(crate) fn context<'pkg, 'acc>(&'pkg self, acc: &'acc mut Acc) -> CheckCtx<'pkg, 'acc> {
        CheckCtx { id: ContextId::next(), pkg: self, acc }
    }
}

/// Append-only finding and coverage sink given to pure checks with zero package visibility.
pub(crate) struct FindingSink<'acc> {
    acc: &'acc mut Acc,
}

impl<'acc> FindingSink<'acc> {
    pub(crate) fn new(acc: &'acc mut Acc) -> Self {
        Self { acc }
    }

    pub(crate) fn limits(&self) -> Limits {
        self.acc.limits
    }

    pub(crate) fn ran(&mut self, rule: &'static str) {
        observation_contract! {
            rules: "-";
            collections: "-";
            scope: "forwarding rule registration";
            loss: "none";
            fallback: "delegates directly to Acc::ran";
            package_loss: "independent";
        }

        self.acc.ran(rule);
    }

    pub(crate) fn add(&mut self, rule: &'static str, part: Option<String>, message: String) {
        observation_contract! {
            rules: "-";
            collections: "-";
            scope: "forwarding finding emission";
            loss: "per-rule findings cap";
            fallback: "delegates directly to Acc::add";
            package_loss: "independent";
        }

        self.acc.add(rule, part, message);
    }

    pub(crate) fn add_graded(&mut self, rule: &'static str, severity: Severity, evidence: Evidence, part: Option<String>, message: String) {
        observation_contract! {
            rules: "-";
            collections: "-";
            scope: "forwarding graded finding emission";
            loss: "per-rule findings cap";
            fallback: "delegates directly to Acc::add_graded";
            package_loss: "independent";
        }

        self.acc.add_graded(rule, severity, evidence, part, message);
    }

    pub(crate) fn note(&mut self, message: String) {
        self.acc.note(message);
    }

    /// Atomically record an explanatory coverage note and mark the run incomplete.
    pub(crate) fn note_incomplete(&mut self, message: String) {
        self.acc.note(message);
        self.acc.set_incomplete();
    }

    /// Private seal-stage marker for authority-internal directory handling where the seal note
    /// was already recorded in `reader_checked_directory`.
    fn mark_seal_incomplete(&mut self) {
        self.acc.set_incomplete();
    }

    pub(crate) fn dml_coordinate_errors(&self) -> usize {
        self.acc.dml_coordinate_errors()
    }

    pub(crate) fn scan_part(&mut self, part_name: &str, text: &str, role: crate::scan::PartRole) -> crate::scan::PartScan {
        crate::scan::scan_part(part_name, text, role, self.acc)
    }
}

/// Read-only view of `[Content_Types].xml` bound to a [`SealedPackage`], obtained only through
/// a verified scope witness on [`CheckCtx`].
#[derive(Clone, Copy)]
pub(crate) struct ContentTypesView<'pkg> {
    pkg: &'pkg SealedPackage,
}

impl<'pkg> ContentTypesView<'pkg> {
    /// Look up the effective content type of an unambiguously resolved [`PartRef`].
    pub(crate) fn lookup_part(&self, part: PartRef<'pkg>) -> Option<&'pkg str> {
        self.pkg.content_type_of_part(part)
    }

    /// Legacy content-type lookup by relationship target path (for targets that may be absent
    /// from the archive).
    pub(crate) fn lookup_target_legacy(&self, target: &str) -> Option<&'pkg str> {
        self.pkg.content_type_of_target_legacy(target)
    }

    pub(crate) fn is_incomplete(&self) -> bool {
        observation_contract! {
            rules: "-";
            collections: "field.content_types*1,field.incomplete*1";
            scope: "manifest completeness query";
            loss: "manifest unavailable or truncated";
            fallback: "true withholds manifest-dependent absence";
            package_loss: "independent";
        }

        self.pkg.content_types.incomplete
    }

    pub(crate) fn dup_defaults(&self) -> impl Iterator<Item = &'pkg str> {
        observation_contract! {
            rules: "-";
            collections: "field.content_types*1,field.dup_defaults*1";
            scope: "observed duplicate Default extensions in manifest";
            loss: "manifest parse cap";
            fallback: "retains proven prefix duplicates";
            package_loss: "independent";
        }

        self.pkg.content_types.dup_defaults.iter().map(String::as_str)
    }

    pub(crate) fn dup_overrides(&self) -> impl Iterator<Item = &'pkg str> {
        observation_contract! {
            rules: "-";
            collections: "field.content_types*1,field.dup_overrides*1";
            scope: "observed duplicate Override part names in manifest";
            loss: "manifest parse cap";
            fallback: "retains proven prefix duplicates";
            package_loss: "independent";
        }

        self.pkg.content_types.dup_overrides.iter().map(String::as_str)
    }
}

/// Authority-sealed document owner scope bound to one [`SealedPackage`].
/// Constructed only by [`CheckCtx::owner_scopes`]; callers cannot forge an arbitrary owner path
/// or request fallback content-type selection when established owners exist.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct OwnerScope {
    pkg_id: PackageId,
    context: OwnerContext,
}

impl OwnerScope {
    pub(crate) fn root(&self) -> Option<&str> {
        self.context.root()
    }

    pub(crate) fn is_fallback(&self) -> bool {
        matches!(self.context, OwnerContext::Fallback)
    }

    fn matches_pkg(&self, pkg: &SealedPackage) -> bool {
        self.pkg_id == pkg.id
    }
}

/// Supporting-part roles whose decoded XML text is consumed by validator checks.
/// Authority maps each variant internally to its fixed relationship kind and fallback content
/// type; callers cannot request arbitrary relationship kinds or content types.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum SupportingTextRole {
    Styles,
    FontTable,
    Numbering,
    Settings,
    CommentsExtended,
    CommentsIds,
}

impl SupportingTextRole {
    fn as_part_role(self) -> SupportingRole {
        match self {
            Self::Styles => SupportingRole::Styles,
            Self::FontTable => SupportingRole::FontTable,
            Self::Numbering => SupportingRole::Numbering,
            Self::Settings => SupportingRole::Settings,
            Self::CommentsExtended => SupportingRole::CommentsExtended,
            Self::CommentsIds => SupportingRole::CommentsIds,
        }
    }
}

/// Supporting-part roles resolved as opaque [`PartRef`] handles (never returning decoded text).
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum SupportingRole {
    Styles,
    FontTable,
    Numbering,
    Settings,
    Comments,
    CommentsExtended,
    CommentsIds,
    Footnotes,
    Endnotes,
}

impl SupportingRole {
    fn kind(self) -> &'static str {
        match self {
            Self::Styles => "styles",
            Self::FontTable => "fontTable",
            Self::Numbering => "numbering",
            Self::Settings => "settings",
            Self::Comments => "comments",
            Self::CommentsExtended => "commentsExtended",
            Self::CommentsIds => "commentsIds",
            Self::Footnotes => "footnotes",
            Self::Endnotes => "endnotes",
        }
    }

    fn content_type(self) -> &'static str {
        match self {
            Self::Styles => crate::package::STYLES_CONTENT_TYPE,
            Self::FontTable => crate::package::FONT_TABLE_CONTENT_TYPE,
            Self::Numbering => crate::package::NUMBERING_CONTENT_TYPE,
            Self::Settings => crate::package::SETTINGS_CONTENT_TYPE,
            Self::Comments => crate::package::COMMENTS_CONTENT_TYPE,
            Self::CommentsExtended => crate::package::COMMENTS_EXTENDED_CONTENT_TYPE,
            Self::CommentsIds => crate::package::COMMENTS_IDS_CONTENT_TYPE,
            Self::Footnotes => crate::package::FOOTNOTES_CONTENT_TYPE,
            Self::Endnotes => crate::package::ENDNOTES_CONTENT_TYPE,
        }
    }
}

/// Authority-sealed handle for a supporting part selected for a closed [`SupportingTextRole`].
/// Exposes the selected name immediately (for cache checks) while deferring legacy secondary
/// name re-lookup and decoded text extraction until actually consumed.
#[derive(Clone, Copy)]
pub(crate) struct SelectedSupportingPart<'pkg> {
    part: PartRef<'pkg>,
    name: &'pkg str,
}

impl<'pkg> SelectedSupportingPart<'pkg> {
    pub(crate) fn name(self) -> &'pkg str {
        self.name
    }
}

/// Pure single-part text IR handed to categorized supporting-part and custom-XML extractors.
#[derive(Clone, Copy)]
pub(crate) struct ResolvedTextPart<'pkg> {
    pub(crate) part: PartRef<'pkg>,
    pub(crate) name: &'pkg str,
    pub(crate) decoded: Option<&'pkg str>,
}

/// Lazy streaming iterator over custom-XML item-properties parts without materializing a `Vec`.
pub(crate) struct CustomXmlPropsIter<'pkg> {
    pkg: &'pkg SealedPackage,
    next: usize,
}

impl<'pkg> Iterator for CustomXmlPropsIter<'pkg> {
    type Item = ResolvedTextPart<'pkg>;

    fn next(&mut self) -> Option<Self::Item> {
        observation_contract! {
            rules: "-";
            collections: "field.content_types*1,field.entries*1";
            scope: "streaming typed text extraction restricted to customXml item-properties parts";
            loss: "archive entry cap or manifest availability";
            fallback: "yields only retained customXml item-properties parts";
            package_loss: "independent";
        }

        while let Some(e) = self.pkg.entries.get(self.next) {
            let idx = self.next;
            self.next += 1;
            if !e.is_dir && self.pkg.content_types.of(&e.name) == Some(crate::package::CUSTOM_XML_PROPS_CONTENT_TYPE) {
                return Some(ResolvedTextPart { part: PartRef::new(self.pkg.id, idx), name: &e.name, decoded: e.decoded.as_deref() });
            }
        }
        None
    }
}

/// Alternate-raster assessment evidence for a verified magic-mismatched media part.
/// Unrecognized payloads (including XML or arbitrary binary parts) and unsupported codecs never
/// expose raw payload bytes outside `package::authority`.
pub(crate) enum MediaAlternate<'pkg> {
    /// Bytes do not match any recognized image codec; raw bytes are withheld.
    Unrecognized,
    /// Bytes match a recognized image format whose decoder is unavailable; raw bytes are withheld.
    UnsupportedFormat(craft_image_codecs::Format),
    /// Bytes match a recognized readable raster codec and are scoped strictly for bounded alternate decoding.
    ReadableRaster(craft_image_codecs::Format, &'pkg [u8]),
}

/// Authority-filtered magic-mismatched media candidate handed exclusively to `check_media`.
/// Constructed only inside `package::authority` for `word/media/*` entries and `image`
/// relationship targets whose expected format is a checked media kind and whose leading bytes
/// fail that kind's magic signature. Carries `name_lower` so consumers do not re-lowercase.
pub(crate) struct MediaMismatch<'pkg> {
    pub(crate) name: &'pkg str,
    pub(crate) name_lower: String,
    pub(crate) kind: &'static str,
    bytes: &'pkg [u8],
}

/// Lazy streaming iterator over authority-filtered magic-mismatched media candidates without
/// materializing a `Vec`.
pub(crate) struct MediaMismatchIter<'pkg> {
    pkg: &'pkg SealedPackage,
    image_targets: HashSet<String>,
    next: usize,
}

impl<'pkg> Iterator for MediaMismatchIter<'pkg> {
    type Item = MediaMismatch<'pkg>;

    fn next(&mut self) -> Option<Self::Item> {
        observation_contract! {
            rules: "-";
            collections: "field.bytes*1,field.content_types*1,field.entries*1,field.image_targets*1";
            scope: "streaming authority-filtered media mismatch extraction restricted to word/media/* and image relationship targets";
            loss: "archive entry cap, relationship discovery, or decompression budget";
            fallback: "yields only retained checked-kind media parts whose leading bytes fail expected magic";
            package_loss: "independent";
        }

        while let Some(e) = self.pkg.entries.get(self.next) {
            self.next += 1;
            if e.is_dir {
                continue;
            }
            let name_lower = e.name.to_ascii_lowercase();
            if !name_lower.starts_with("word/media/") && !self.image_targets.contains(&name_lower) {
                continue;
            }
            let Some(bytes) = e.bytes.as_deref() else { continue };
            let Some(kind) = media_kind(&e.name, self.pkg.content_types.of(&e.name)) else { continue };
            if magic_matches(kind, bytes) {
                continue;
            }
            return Some(MediaMismatch { name: &e.name, name_lower, kind, bytes });
        }
        None
    }
}

impl<'pkg> MediaMismatch<'pkg> {
    /// Classify the candidate's alternate raster encoding inside `package::authority`, exposing
    /// bytes only when `craft_image_codecs::detect` recognizes a readable raster format.
    pub(crate) fn alternate_raster(&self) -> MediaAlternate<'pkg> {
        observation_contract! {
            rules: "-";
            collections: "field.bytes*2";
            scope: "authority-internal alternate raster codec detection for verified magic-mismatched media";
            loss: "none; raw bytes are exposed only for recognized readable raster formats";
            fallback: "unrecognized payloads and unreadable formats never expose raw bytes";
            package_loss: "independent";
        }

        match craft_image_codecs::detect(self.bytes) {
            None => MediaAlternate::Unrecognized,
            Some(format) if !format.caps().read => MediaAlternate::UnsupportedFormat(format),
            Some(format) => MediaAlternate::ReadableRaster(format, self.bytes),
        }
    }
}

/// Per-XML-part view handed to dynamic XML scan callbacks via `for_each_resolved_story`.
#[derive(Clone, Copy)]
pub(crate) struct StoryPartView<'pkg> {
    pub(crate) name: &'pkg str,
    pub(crate) decoded: Option<&'pkg str>,
    pub(crate) decode_error: Option<&'pkg crate::scan::DecodeError>,
    pub(crate) is_main: bool,
    pub(crate) is_reachable: bool,
}

/// Structured reasons why a [`CheckCtx`] query withholds execution.
pub(crate) enum CoverageReason {
    MixedEntryPointProfiles,
    StrictProfileUnsupported,
    UnsupportedOwnerRoot(String),
    AmbiguousSupportingPart(&'static str, Option<String>, &'static str),
    UnknownSupportingPart(&'static str, Option<String>, &'static str),
    CustomPropertiesUnavailable(&'static str, &'static str),
    UnresolvedPart(String, &'static str),
    IncompleteDirectory(Option<u64>, usize),
    MismatchedScope,
}

impl CoverageReason {
    fn into_message(self) -> String {
        match self {
            Self::MixedEntryPointProfiles => {
                "mixed Transitional/Strict officeDocument entry points leave the package profile uncertain; document checks were skipped".to_string()
            }
            Self::StrictProfileUnsupported => "the Strict OOXML profile is unsupported; document checks require the Transitional profile".to_string(),
            Self::UnsupportedOwnerRoot(message) => message,
            Self::AmbiguousSupportingPart(kind, owner, reason) => {
                format!("ambiguous {kind} selection for {}: {reason}; dependent checks were skipped", owner.as_deref().unwrap_or("the package"))
            }
            Self::UnknownSupportingPart(kind, owner, reason) => {
                format!("unknown {kind} selection for {}: {reason}; dependent checks were skipped", owner.as_deref().unwrap_or("the package"))
            }
            Self::CustomPropertiesUnavailable(kind, reason) => {
                format!("custom-properties selection is {kind} ({reason}); PROP-DUP-NAME was not checked")
            }
            Self::UnresolvedPart(name, reason) => {
                format!("part {name} could not be resolved ({reason}); dependent checks were skipped")
            }
            Self::IncompleteDirectory(Some(total), limit) => format!(
                "the zip central directory holds {total} records, more than the {limit} examined; duplicate entry checking stopped early and later names were not checked"
            ),
            Self::IncompleteDirectory(None, _) => "the zip central directory could not be parsed; duplicate entry names were not checked".to_string(),
            Self::MismatchedScope => "scope witness belongs to a different package or validation context; dependent checks were skipped".to_string(),
        }
    }

    fn deduplicate(&self) -> bool {
        matches!(
            self,
            Self::AmbiguousSupportingPart(..)
                | Self::UnknownSupportingPart(..)
                | Self::UnresolvedPart(..)
                | Self::IncompleteDirectory(..)
                | Self::MismatchedScope
        )
    }
}

/// Capability-gated validation context: the sole constructor of [`Withheld`] and scope tokens.
pub(crate) struct CheckCtx<'pkg, 'acc> {
    id: ContextId,
    pkg: &'pkg SealedPackage,
    acc: &'acc mut Acc,
}

impl<'pkg, 'acc> CheckCtx<'pkg, 'acc> {
    /// Internal choke point: the ONLY constructor of [`Withheld`] in the entire crate.
    /// Atomically guarantees the coverage note exists in `acc` and the run is marked incomplete
    /// before returning a [`Withheld`] bound to this context's identity.
    fn issue_withheld(&mut self, message: String, deduplicate: bool) -> Withheld {
        if !deduplicate || !self.acc.has_coverage_note(&message) {
            self.acc.note(message);
        }
        self.acc.set_incomplete();
        Withheld(self.id)
    }

    /// Verify a [`Withheld`] token was issued by this context. If a check returns a token from
    /// a different `CheckCtx`, this context's accumulator has not recorded the explanation; record
    /// a coverage note and mark this context incomplete so work is never silently skipped.
    pub(crate) fn verify_withheld(&mut self, token: Withheld) {
        if token.0 != self.id {
            self.note_incomplete(
                "a check returned a withholding token from a different validation context; dependent checks were skipped".to_string(),
            );
        }
    }

    /// Consume a [`CheckResult`] returned by a check invoked against this context, verifying any
    /// [`Withheld`] token against this context's identity. Returns `true` on `Ok(())`.
    pub(crate) fn consume_result(&mut self, result: CheckResult) -> bool {
        match result {
            Ok(()) => true,
            Err(withheld) => {
                self.verify_withheld(withheld);
                false
            }
        }
    }

    /// Record the coverage note for `reason`, mark incomplete, and return [`Withheld`].
    fn withhold(&mut self, reason: CoverageReason) -> Withheld {
        let deduplicate = reason.deduplicate();
        self.issue_withheld(reason.into_message(), deduplicate)
    }

    /// Verify an [`OpcScope`] witness belongs to this package and context, failing closed with an
    /// explanatory coverage note and `incomplete = true` on mismatch.
    pub(crate) fn verify_opc_scope(&mut self, scope: OpcScope) -> CheckResult {
        if !scope.matches(self) {
            return Err(self.withhold(CoverageReason::MismatchedScope));
        }
        Ok(())
    }

    /// Verify a [`TransitionalScope`] witness belongs to this package and context, failing closed
    /// with an explanatory coverage note and `incomplete = true` on mismatch.
    pub(crate) fn verify_transitional_scope(&mut self, scope: TransitionalScope) -> CheckResult {
        if !scope.matches(self) {
            return Err(self.withhold(CoverageReason::MismatchedScope));
        }
        Ok(())
    }

    /// Obtain the OPC-level scope witness bound to this package and context.
    pub(crate) fn opc_scope(&mut self) -> Result<OpcScope, Withheld> {
        Ok(OpcScope { pkg_id: self.pkg.id, ctx_id: self.id })
    }

    /// Obtain the entry-point scope witness bound to this package and context (PR 1A legacy mode:
    /// delegates to existing `entry_point_profile` and `roots_ambiguous` checks).
    pub(crate) fn entry_scope(&mut self) -> Result<EntryScope, Withheld> {
        if !self.pkg.roots_ambiguous {
            match entry_point_profile(self.pkg) {
                Resolution::Ambiguous(_) => return Err(self.withhold(CoverageReason::MixedEntryPointProfiles)),
                Resolution::One(EntryPointProfile::Strict) => return Err(self.withhold(CoverageReason::StrictProfileUnsupported)),
                Resolution::One(EntryPointProfile::Transitional) | Resolution::Absent | Resolution::Unknown(_) => {}
            }
        }
        Ok(EntryScope { pkg_id: self.pkg.id, ctx_id: self.id })
    }

    /// Obtain the Transitional WordprocessingML scope witness bound to this package and context
    /// (PR 1A legacy mode: delegates to `entry_scope()` followed by existing `owner_roots_supported` checks).
    pub(crate) fn transitional_scope(&mut self) -> Result<TransitionalScope, Withheld> {
        let entry = self.entry_scope()?;
        if entry.pkg_id != self.pkg.id || entry.ctx_id != self.id {
            return Err(self.withhold(CoverageReason::MismatchedScope));
        }
        if !self.pkg.roots_ambiguous {
            let mut notes = unsupported_owner_root_notes(self.pkg, self.acc.limits.events);
            if let Some(last) = notes.pop() {
                for note in notes {
                    self.acc.note(note);
                }
                return Err(self.withhold(CoverageReason::UnsupportedOwnerRoot(last)));
            }
        }
        Ok(TransitionalScope { pkg_id: self.pkg.id, ctx_id: self.id })
    }

    /// Pull-based part resolution that atomically withholds on unresolved slots.
    pub(crate) fn part(&mut self, name: &str) -> Result<Option<PartRef<'pkg>>, Withheld> {
        match self.pkg.part_ref_by_name_legacy(name) {
            Resolution::One(part) => Ok(Some(part)),
            Resolution::Absent => Ok(None),
            Resolution::Unknown(reason) | Resolution::Ambiguous(reason) => {
                Err(self.withhold(CoverageReason::UnresolvedPart(name.to_string(), reason)))
            }
        }
    }

    /// Legacy part resolution returning `Resolution<PartRef>` without emitting an extra per-call note.
    pub(crate) fn lookup_part_legacy(&self, name: &str) -> Resolution<PartRef<'pkg>> {
        self.pkg.part_ref_by_name_legacy(name)
    }

    /// Legacy canonical entry name lookup without emitting an extra per-call note.
    pub(crate) fn canonical_entry_legacy(&self, name: &str) -> Resolution<String> {
        observation_contract! {
            rules: "-";
            collections: "lookup.canonical_entry*1";
            scope: "sealed forwarding to package entry identity lookup";
            loss: "archive entry cap or unknown entry identity";
            fallback: "preserves Resolution outcome";
            package_loss: "independent";
        }

        canonical_entry(self.pkg, name)
    }

    /// Legacy content unavailability lookup without emitting an extra per-call note.
    pub(crate) fn content_unavailable_legacy(&self, name: &str) -> Resolution<bool> {
        observation_contract! {
            rules: "-";
            collections: "lookup.content_unavailable*1";
            scope: "sealed forwarding to package content availability lookup";
            loss: "archive entry cap, unknown entry identity, or unreadable bytes";
            fallback: "preserves Resolution outcome";
            package_loss: "independent";
        }

        content_unavailable(self.pkg, name)
    }

    /// Resolve an authority-sealed owner's supporting part for a fixed role, atomically withholding
    /// with a coverage note on witness/owner mismatch or ambiguity/unknown.
    pub(crate) fn supporting_part(
        &mut self,
        scope: TransitionalScope,
        owner: &OwnerScope,
        role: SupportingRole,
    ) -> Result<Option<PartRef<'pkg>>, Withheld> {
        if !scope.matches(self) || !owner.matches_pkg(self.pkg) {
            return Err(self.withhold(CoverageReason::MismatchedScope));
        }
        let kind = role.kind();
        let ct = role.content_type();
        match self.pkg.owner_rel_selection_legacy(owner.root(), kind, ct) {
            Resolution::One(part) => Ok(Some(part)),
            Resolution::Absent => Ok(None),
            Resolution::Ambiguous(reason) => {
                Err(self.withhold(CoverageReason::AmbiguousSupportingPart(kind, owner.root().map(str::to_string), reason)))
            }
            Resolution::Unknown(reason) => Err(self.withhold(CoverageReason::UnknownSupportingPart(kind, owner.root().map(str::to_string), reason))),
        }
    }

    /// Non-withholding probe for supporting part presence (used when checking whether a rule is active);
    /// still fails closed with an explained [`Withheld`] on witness or owner-scope mismatch.
    pub(crate) fn supporting_part_probe(
        &mut self,
        scope: TransitionalScope,
        owner: &OwnerScope,
        role: SupportingRole,
    ) -> Result<Resolution<PartRef<'pkg>>, Withheld> {
        if !scope.matches(self) || !owner.matches_pkg(self.pkg) {
            return Err(self.withhold(CoverageReason::MismatchedScope));
        }
        Ok(self.pkg.owner_rel_selection_legacy(owner.root(), role.kind(), role.content_type()))
    }

    /// Resolve an authority-sealed owner's supporting part for a closed text-consuming role and
    /// return its decoded text view, atomically withholding with a coverage note on mismatch/ambiguity/unknown.
    pub(crate) fn supporting_part_text(
        &mut self,
        scope: TransitionalScope,
        owner: &OwnerScope,
        role: SupportingTextRole,
    ) -> Result<Option<ResolvedTextPart<'pkg>>, Withheld> {
        let Some(part) = self.supporting_part(scope, owner, role.as_part_role())? else {
            return Ok(None);
        };
        Ok(Some(ResolvedTextPart { part, name: self.pkg.part_name(part), decoded: self.pkg.part_decoded(part) }))
    }

    /// Select an authority-sealed owner's supporting part for a closed text-consuming role without
    /// yet performing legacy secondary name re-lookup or exposing decoded text. Callers can check
    /// caches or owner preconditions before calling [`Self::relookup_selected_supporting_part_text_legacy`].
    pub(crate) fn select_supporting_part_for_text(
        &mut self,
        scope: TransitionalScope,
        owner: &OwnerScope,
        role: SupportingTextRole,
    ) -> Result<Option<SelectedSupportingPart<'pkg>>, Withheld> {
        let Some(part) = self.supporting_part(scope, owner, role.as_part_role())? else {
            return Ok(None);
        };
        Ok(Some(SelectedSupportingPart { part, name: self.pkg.part_name(part) }))
    }

    /// Perform base's legacy secondary case-insensitive name re-lookup on a previously selected
    /// [`SelectedSupportingPart`] and return its decoded text view. Fails closed on witness or
    /// package-identity mismatch.
    pub(crate) fn relookup_selected_supporting_part_text_legacy(
        &mut self,
        scope: TransitionalScope,
        selected: SelectedSupportingPart<'pkg>,
    ) -> Result<Option<ResolvedTextPart<'pkg>>, Withheld> {
        self.verify_transitional_scope(scope)?;
        if selected.part.package_id() != self.pkg.id {
            return Err(self.withhold(CoverageReason::MismatchedScope));
        }
        let Resolution::One(relooked) = self.pkg.part_ref_by_name_legacy(selected.name) else {
            return Ok(None);
        };
        Ok(Some(ResolvedTextPart { part: relooked, name: self.pkg.part_name(relooked), decoded: self.pkg.part_decoded(relooked) }))
    }

    /// Resolve `docProps/custom.xml` (by content type) and return its decoded text view, atomically
    /// withholding on ambiguity/unknown.
    pub(crate) fn custom_properties_text(&mut self, scope: TransitionalScope) -> Result<Option<ResolvedTextPart<'pkg>>, Withheld> {
        self.verify_transitional_scope(scope)?;
        match self.pkg.find_by_type_legacy(crate::package::CUSTOM_PROPERTIES_CONTENT_TYPE) {
            Resolution::One(part) => Ok(Some(ResolvedTextPart { part, name: self.pkg.part_name(part), decoded: self.pkg.part_decoded(part) })),
            Resolution::Absent => Ok(None),
            Resolution::Ambiguous(reason) => Err(self.withhold(CoverageReason::CustomPropertiesUnavailable("ambiguous", reason))),
            Resolution::Unknown(reason) => Err(self.withhold(CoverageReason::CustomPropertiesUnavailable("unknown", reason))),
        }
    }

    /// Stream decoded text views exclusively for custom-XML item-properties parts, failing closed
    /// with explanation on scope witness mismatch.
    pub(crate) fn custom_xml_props_parts(&mut self, scope: TransitionalScope) -> Result<CustomXmlPropsIter<'pkg>, Withheld> {
        self.verify_transitional_scope(scope)?;
        Ok(CustomXmlPropsIter { pkg: self.pkg, next: 0 })
    }

    /// Extract the XML prolog DOCTYPE form for an authority-verified [`XmlPartRef`] without
    /// reclassifying or exposing raw bytes/decoded text outside `package::authority`, failing
    /// closed on witness mismatch.
    pub(crate) fn xml_prolog_doctype(&mut self, scope: OpcScope, part: XmlPartRef<'pkg>) -> Result<Option<crate::scan::DoctypeForm>, Withheld> {
        self.verify_opc_scope(scope)?;
        let part = part.0;
        if self.pkg.slot(part).is_none() {
            return Ok(None);
        }
        Ok(match self.pkg.part_decoded(part) {
            Some(text) => crate::scan::doctype_in_prolog(text),
            None if matches!(self.pkg.part_decode_error(part), Some(crate::scan::DecodeError::Malformed(_))) => {
                self.pkg.part_bytes(part).and_then(crate::scan::decoded_prefix).and_then(|text| crate::scan::doctype_in_prolog(&text))
            }
            None => None,
        })
    }

    /// Check whether a part matches the `[trash]/XXXX.dat` tombstone name and 4-byte `0xFF`
    /// signature without exposing raw bytes outside `package::authority`, failing closed on mismatch.
    pub(crate) fn is_tombstone_part(&mut self, scope: TransitionalScope, part: PartRef<'pkg>) -> Result<bool, Withheld> {
        self.verify_transitional_scope(scope)?;
        let Some(entry) = self.pkg.slot(part) else {
            return Ok(false);
        };
        Ok(is_tombstone_name(&entry.name) && self.pkg.part_bytes(part).is_some_and(|bytes| bytes.starts_with(&[0xff; 4])))
    }

    /// Stream authority-filtered magic-mismatched media candidates for `word/media/*` entries and
    /// `image` relationship targets whose expected format is a checked media kind and whose leading
    /// bytes fail magic matching. Fails closed with explanation on witness mismatch.
    pub(crate) fn media_mismatches(&mut self, scope: TransitionalScope) -> Result<MediaMismatchIter<'pkg>, Withheld> {
        observation_contract! {
            rules: "-";
            collections: "field.rels*2,type.HashSet*2";
            scope: "streaming authority-filtered media mismatch extraction restricted to word/media/* and image relationship targets";
            loss: "archive entry cap, relationship discovery, or decompression budget";
            fallback: "yields only retained checked-kind media parts whose leading bytes fail expected magic";
            package_loss: "independent";
        }

        self.verify_transitional_scope(scope)?;
        let mut image_targets: HashSet<String> = HashSet::new();
        for rp in &self.pkg.rels {
            for r in &rp.rels {
                if r.role.kind() == Some("image")
                    && let Some(t) = &r.target_abs
                {
                    image_targets.insert(t.to_ascii_lowercase());
                }
            }
        }
        Ok(MediaMismatchIter { pkg: self.pkg, image_targets, next: 0 })
    }

    /// Content-types manifest view gated by [`TransitionalScope`], failing closed on mismatch.
    pub(crate) fn content_types(&mut self, scope: TransitionalScope) -> Result<ContentTypesView<'pkg>, Withheld> {
        self.verify_transitional_scope(scope)?;
        Ok(ContentTypesView { pkg: self.pkg })
    }

    /// Content-types manifest view gated by [`OpcScope`] (for pre-Transitional OPC checks such as
    /// `check_doctypes`), failing closed on mismatch.
    pub(crate) fn content_types_opc(&mut self, scope: OpcScope) -> Result<ContentTypesView<'pkg>, Withheld> {
        self.verify_opc_scope(scope)?;
        Ok(ContentTypesView { pkg: self.pkg })
    }

    pub(crate) fn content_types_present(&self) -> bool {
        self.pkg.content_types_present()
    }

    /// Lazy sidecar relationships lookup for `owner` (in PR 1A legacy mode: returns loaded `.rels` without withholding).
    pub(crate) fn part_rels(&mut self, owner: &str) -> Result<Option<&'pkg RelsPart>, Withheld> {
        Ok(self.pkg.rels_for_owner_legacy(owner))
    }

    /// Legacy iteration over all loaded `.rels` parts.
    pub(crate) fn all_rels_legacy(&self) -> &'pkg [RelsPart] {
        self.pkg.all_rels_legacy()
    }

    /// Run authority-internal complete central-directory record auditing; withholds if the
    /// directory was truncated or unavailable without exposing raw names outside authority.
    pub(crate) fn audit_complete_archive_records(&mut self, scope: TransitionalScope) -> CheckResult {
        observation_contract! {
            rules: "-";
            collections: "field.entries*1";
            scope: "authority-internal complete central-directory audit gated on non-truncation";
            loss: "central-directory unavailable or exceeds entry cap";
            fallback: "atomically records coverage note and returns Withheld";
            package_loss: "independent";
        }

        if !scope.matches(self) {
            return Err(self.withhold(CoverageReason::MismatchedScope));
        }
        if self.pkg.directory_truncated || self.pkg.directory_total.is_none() {
            let limit = self.acc.limits.entries;
            return Err(self.withhold(CoverageReason::IncompleteDirectory(self.pkg.directory_total, limit)));
        }
        Ok(())
    }

    /// Iterate every resolved XML/story part in legacy archive order for dynamic XML extraction,
    /// handing a read-only [`StoryPartView`] and [`FindingSink`] to the callback. Fails closed
    /// with explanation on witness mismatch before visiting any part.
    pub(crate) fn for_each_resolved_story(
        &mut self,
        scope: TransitionalScope,
        mut visit: impl FnMut(StoryPartView<'pkg>, &mut FindingSink<'_>),
    ) -> CheckResult {
        self.verify_transitional_scope(scope)?;
        let main = match &self.pkg.main {
            Resolution::One(name) => Some(name.as_str()),
            Resolution::Absent | Resolution::Ambiguous(_) | Resolution::Unknown(_) => None,
        };
        let mut sink = FindingSink::new(self.acc);
        for xml_part in self.pkg.xml_file_parts() {
            let part = xml_part.as_part_ref();
            let name = self.pkg.part_name(part);
            let view = StoryPartView {
                name,
                decoded: self.pkg.part_decoded(part),
                decode_error: self.pkg.part_decode_error(part),
                is_main: main.is_some_and(|m| m.eq_ignore_ascii_case(name)),
                is_reachable: self.pkg.is_reachable(name),
            };
            visit(view, &mut sink);
        }
        Ok(())
    }

    pub(crate) fn part_name(&self, part: PartRef<'pkg>) -> &'pkg str {
        self.pkg.part_name(part)
    }

    pub(crate) fn part_content_unavailable(&self, part: PartRef<'pkg>) -> bool {
        self.pkg.part_content_unavailable(part)
    }

    pub(crate) fn is_xml_part_name(&self, name: &str) -> bool {
        self.pkg.is_xml_part_name(name)
    }

    pub(crate) fn file_parts(&self) -> PartIter<'pkg> {
        self.pkg.file_parts()
    }

    pub(crate) fn xml_file_parts(&self) -> XmlPartIter<'pkg> {
        self.pkg.xml_file_parts()
    }

    pub(crate) fn main_name(&self) -> Resolution<&'pkg str> {
        self.pkg.main_name()
    }

    pub(crate) fn roots_ambiguous(&self) -> bool {
        self.pkg.roots_ambiguous()
    }

    pub(crate) fn is_reachable(&self, part_name: &str) -> bool {
        self.pkg.is_reachable(part_name)
    }

    pub(crate) fn is_collapsed(&self, part_name: &str) -> bool {
        self.pkg.is_collapsed(part_name)
    }

    pub(crate) fn is_collapsed_ci(&self, part_name: &str) -> bool {
        self.pkg.is_collapsed_ci(part_name)
    }

    pub(crate) fn has_collapsed_names(&self) -> bool {
        self.pkg.has_collapsed_names()
    }

    pub(crate) fn rels_owner_unique(&self, owner: &str) -> bool {
        self.pkg.has_unique_rels_owner(owner)
    }

    pub(crate) fn owner_discovery_unavailable(&self, owner: Option<&str>) -> bool {
        self.pkg.discovery_unavailable(owner)
    }

    pub(crate) fn all_ownership_discovery_complete(&self) -> bool {
        self.pkg.ownership_discovery_complete()
    }

    pub(crate) fn relationships_incomplete(&self, part: &str) -> bool {
        relationships_incomplete(self.pkg, part)
    }

    pub(crate) fn owner_scopes(&self) -> Vec<OwnerScope> {
        observation_contract! {
            rules: "-";
            collections: "type.Vec*1";
            scope: "established main/glossary owner scopes or explicit no-owner fallback, sealed to this package";
            loss: "archive entry or manifest discovery loss";
            fallback: "delegates to ownership::owner_scopes";
            package_loss: "independent";
        }

        owner_scopes(self.pkg).into_iter().map(|context| OwnerScope { pkg_id: self.pkg.id, context }).collect()
    }

    pub(crate) fn build_part_graph(&self) -> PartGraph {
        PartGraph::new(self.pkg)
    }

    /// Borrow a restricted [`FindingSink`] for pure helper checks.
    pub(crate) fn sink(&mut self) -> FindingSink<'_> {
        FindingSink::new(self.acc)
    }

    pub(crate) fn limits(&self) -> Limits {
        self.acc.limits
    }

    pub(crate) fn ran(&mut self, rule: &'static str) {
        observation_contract! {
            rules: "-";
            collections: "-";
            scope: "forwarding rule registration";
            loss: "none";
            fallback: "delegates directly to Acc::ran";
            package_loss: "independent";
        }

        self.acc.ran(rule);
    }

    pub(crate) fn add(&mut self, rule: &'static str, part: Option<String>, message: String) {
        observation_contract! {
            rules: "-";
            collections: "-";
            scope: "forwarding finding emission";
            loss: "per-rule findings cap";
            fallback: "delegates directly to Acc::add";
            package_loss: "independent";
        }

        self.acc.add(rule, part, message);
    }

    pub(crate) fn add_graded(&mut self, rule: &'static str, severity: Severity, evidence: Evidence, part: Option<String>, message: String) {
        observation_contract! {
            rules: "-";
            collections: "-";
            scope: "forwarding graded finding emission";
            loss: "per-rule findings cap";
            fallback: "delegates directly to Acc::add_graded";
            package_loss: "independent";
        }

        self.acc.add_graded(rule, severity, evidence, part, message);
    }

    pub(crate) fn add_proven(&mut self, rule: &'static str, part: Option<String>, message: String) {
        self.acc.add_proven(rule, part, message);
    }

    pub(crate) fn note(&mut self, message: String) {
        self.acc.note(message);
    }

    /// Atomically record an explanatory coverage note and mark the run incomplete.
    pub(crate) fn note_incomplete(&mut self, message: String) {
        self.acc.note(message);
        self.acc.set_incomplete();
    }

    /// Atomically ensure the canonical seal-loss coverage note for `owner` is present in the
    /// current accumulator and mark the run incomplete whenever seal-time discovery loss occurred.
    /// On the production path the identical seal note is already present in `acc`, so no duplicate
    /// is emitted; on a fresh accumulator passed to `SealedPackage::context`, the canonical
    /// seal-loss note is emitted atomically alongside `incomplete = true`, making a bare marker
    /// with no note in the same report impossible.
    pub(crate) fn mark_incomplete_for_seal_loss(&mut self, owner: Option<&str>) {
        let Some(note) = self.pkg.seal_loss_note(owner) else {
            return;
        };
        if !self.acc.has_coverage_note(&note) {
            self.note_incomplete(note);
        } else {
            self.acc.set_incomplete();
        }
    }

    pub(crate) fn absence_suppressed(&self, rule: &str, severity: Severity) -> bool {
        self.acc.absence_suppressed(rule, severity)
    }
}

/// Whether `name` has the `[trash]/XXXX.dat` tombstone path form.
fn is_tombstone_name(name: &str) -> bool {
    name.strip_prefix("[trash]/")
        .and_then(|name| name.strip_suffix(".dat"))
        .is_some_and(|digits| digits.len() == 4 && digits.as_bytes().iter().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f')))
}

/// Determine the expected media format kind from file extension or content type.
fn media_kind(name: &str, ct: Option<&str>) -> Option<&'static str> {
    let ext = name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase());
    match ext.as_deref() {
        Some("png") => Some("png"),
        Some("jpg" | "jpeg") => Some("jpeg"),
        Some("gif") => Some("gif"),
        Some("bmp") => Some("bmp"),
        Some("tif" | "tiff") => Some("tiff"),
        _ => ct.and_then(|c| match c {
            "image/png" => Some("png"),
            "image/jpeg" => Some("jpeg"),
            "image/gif" => Some("gif"),
            "image/bmp" => Some("bmp"),
            "image/tiff" => Some("tiff"),
            _ => None,
        }),
    }
}

/// Check if the beginning bytes match the expected magic signature for `kind`.
fn magic_matches(kind: &str, bytes: &[u8]) -> bool {
    match kind {
        "png" => bytes.starts_with(b"\x89PNG"),
        "jpeg" => bytes.starts_with(b"\xFF\xD8\xFF"),
        "gif" => bytes.starts_with(b"GIF8"),
        "bmp" => bytes.starts_with(b"BM"),
        "tiff" => bytes.starts_with(b"\x49\x49\x2A\x00") || bytes.starts_with(b"\x4D\x4D\x00\x2A"),
        _ => true,
    }
}

/// Collect coverage notes for every established owner root that the Transitional scanner cannot interpret.
fn unsupported_owner_root_notes(pkg: &SealedPackage, event_limit: usize) -> Vec<String> {
    observation_contract! {
        rules: "-";
        collections: "lookup.entry_by_name*1,type.Vec*3";
        scope: "every independently established main/glossary owner root; Transitional namespace and expected root element";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    use quick_xml::{events::Event, name::ResolveResult};
    let mut notes = Vec::new();
    for owner in owner_scopes(pkg) {
        let (name, expected) = match &owner {
            OwnerContext::Main(name) => (name, "document"),
            OwnerContext::Glossary(name) => (name, "glossaryDocument"),
            OwnerContext::Fallback => continue,
        };
        let Resolution::One(entry) = entry_by_name(pkg, name) else { continue };
        let Some(text) = entry.decoded.as_deref() else { continue };
        let mut reader = crate::xml::XmlReader::new(text);
        let mut buf = Vec::new();
        for _ in 0..event_limit {
            match reader.read_resolved_event_into(&mut buf) {
                Ok((namespace, Event::Start(element) | Event::Empty(element))) => {
                    let unresolved = matches!(namespace, ResolveResult::Unknown(_));
                    let ns = match namespace {
                        ResolveResult::Bound(ns) => String::from_utf8_lossy(ns.as_ref()).into_owned(),
                        ResolveResult::Unbound | ResolveResult::Unknown(_) => String::new(),
                    };
                    let local = element.local_name();
                    if unresolved {
                        notes.push(format!(
                            "{} has a root in a namespace that is not resolved (an undeclared prefix or a declaration that cannot be expanded); its ownership is unknown and document checks were not run",
                            entry.name
                        ));
                    } else if ns != NS_W || local.as_ref() != expected.as_bytes() {
                        let actual = format!("{{{ns}}}{}", String::from_utf8_lossy(local.as_ref()));
                        let profile =
                            if ns == "http://purl.oclc.org/ooxml/wordprocessingml/main" { "the Strict OOXML profile is unsupported; " } else { "" };
                        notes.push(format!("{profile}{} has root {actual}; document checks require {{{NS_W}}}{expected}", entry.name));
                    }
                    break;
                }
                Ok((_, Event::Eof)) | Err(_) => break,
                _ => {}
            }
            buf.clear();
        }
    }
    notes
}

impl<'a> CentralDirectory<'a> {
    fn view(&'a self, unique_count: usize) -> RawDirectoryView<'a> {
        observation_contract! {
            rules: "-";
            collections: "field.decoded_names*1,field.names*1";
            scope: "borrows parsed raw central-directory prefix directly without copying or sorting";
            loss: "central-directory record cap";
            fallback: "retains observed prefix records";
            package_loss: "independent";
        }

        RawDirectoryView { raw_names: &self.names, decoded_names: &self.decoded_names, total: self.total, truncated: self.truncated, unique_count }
    }
}

/// Read bounded entries from the raw ZIP archive up to `limits.entries`, `limits.part_bytes`, and `limits.total_bytes`.
fn read_zip_entries(zip: &mut zip::ZipArchive<Cursor<&[u8]>>, limits: Limits, acc: &mut Acc) -> (Vec<SealedEntry>, bool, bool) {
    observation_contract! {
        rules: "-";
        collections: "field.entries*3,type.Vec*2";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    let entries_truncated = zip.len() > limits.entries;
    if entries_truncated {
        acc.note(format!("the archive declares {} entries; only the first {} were examined", zip.len(), limits.entries));
        acc.set_incomplete();
    }
    let limit = zip.len().min(limits.entries);
    let mut entries = Vec::new();
    let mut total: u64 = 0;
    let mut unknown_unreadable = false;
    for i in 0..limit {
        let (entry, unnamed_error) = read_single_entry(zip, i, limits, &mut total, acc);
        if let Some(entry) = entry {
            entries.push(entry);
        }
        unknown_unreadable |= unnamed_error;
    }
    (entries, entries_truncated, unknown_unreadable)
}

/// Read one entry from the raw ZIP archive while enforcing per-part and total decompression caps.
fn read_single_entry(
    zip: &mut zip::ZipArchive<Cursor<&[u8]>>,
    index: usize,
    limits: Limits,
    total: &mut u64,
    acc: &mut Acc,
) -> (Option<SealedEntry>, bool) {
    observation_contract! {
        rules: "-";
        collections: "type.Vec*1";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    let name = zip.name_for_index(index).map(|n| n.trim_start_matches('/').to_string());
    let mut f = match zip.by_index(index) {
        Ok(f) => f,
        Err(_) => {
            let described = match &name {
                Some(n) => format!("entry {index} ({n})"),
                None => format!("entry {index}"),
            };
            acc.note(format!("{described} could not be read from the archive and was not checked"));
            acc.set_incomplete();
            return match name {
                Some(n) if n.ends_with('/') => (Some(blank_entry(n, true)), false),
                Some(n) => (Some(blank_entry(n, false)), false),
                None => (None, true),
            };
        }
    };
    let name = f.name().trim_start_matches('/').to_string();
    if f.is_dir() {
        return (Some(blank_entry(name, true)), false);
    }
    let size = f.size();
    if size > limits.part_bytes {
        acc.note(format!("part {name} is larger than the {}-byte per-part limit and was not checked", limits.part_bytes));
        acc.set_incomplete();
        return (Some(blank_entry(name, false)), false);
    }
    if total.saturating_add(size) > limits.total_bytes {
        acc.note(format!("part {name} would take the package past the {}-byte total limit and was not checked", limits.total_bytes));
        acc.set_incomplete();
        return (Some(blank_entry(name, false)), false);
    }
    let remaining_total = limits.total_bytes.saturating_sub(*total);
    let read_cap = limits.part_bytes.min(remaining_total);
    let mut buf = Vec::with_capacity(size.min(read_cap).min(1 << 20) as usize);
    let entry = match (&mut f).take(read_cap.saturating_add(1)).read_to_end(&mut buf) {
        Ok(_) if buf.len() as u64 > limits.part_bytes => {
            *total = total.saturating_add(buf.len() as u64);
            acc.note(format!("part {name} decompresses past the {}-byte per-part limit and was not checked", limits.part_bytes));
            acc.set_incomplete();
            blank_entry(name, false)
        }
        Ok(_) if total.saturating_add(buf.len() as u64) > limits.total_bytes => {
            *total = total.saturating_add(buf.len() as u64);
            acc.note(format!("part {name} would take the package past the {}-byte total limit and was not checked", limits.total_bytes));
            acc.set_incomplete();
            blank_entry(name, false)
        }
        Ok(_) => {
            *total = total.saturating_add(buf.len() as u64);
            text_entry(name, buf)
        }
        Err(_) => {
            *total = total.saturating_add(buf.len() as u64);
            acc.note(format!("part {name} could not be decompressed and was not checked"));
            acc.set_incomplete();
            blank_entry(name, false)
        }
    };
    (Some(entry), false)
}

/// Parse `[Content_Types].xml` from the retained entry list under resource limits.
fn load_manifest_from_entries(entries: &[SealedEntry], entries_truncated: bool, limits: Limits, acc: &mut Acc) -> (ContentTypes, bool) {
    observation_contract! {
        rules: "PKG-NO-CONTENT-TYPES";
        collections: "field.entries*2,field.incomplete*4,parser.parse_content_types*1";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "PKG-NO-CONTENT-TYPES";
    }

    let ct_at = entries.iter().position(|e| !e.is_dir && e.name.eq_ignore_ascii_case("[Content_Types].xml"));
    acc.ran("PKG-NO-CONTENT-TYPES");
    let content_types_present = ct_at.is_some();
    // The archive suffix may hold the manifest; a prefix cannot establish its absence.
    if !content_types_present && !entries_truncated {
        acc.add("PKG-NO-CONTENT-TYPES", None, "the package has no [Content_Types].xml part, so part content types cannot be resolved".to_string());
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
    (content_types, content_types_present)
}

/// Package document-root resolution results computed at seal time.
struct ResolvedRoots {
    main: Resolution<String>,
    glossary: Resolution<String>,
    roots_ambiguous: bool,
}

/// Resolve the package's main document and glossary roots and record root-ambiguity coverage notes.
fn resolve_roots(
    entries: &[SealedEntry],
    content_types: &ContentTypes,
    rels: &[RelsPart],
    collapsed_names: &HashSet<String>,
    entries_truncated: bool,
    unknown_unreadable: bool,
    acc: &mut Acc,
) -> ResolvedRoots {
    observation_contract! {
        rules: "PKG-NO-MAIN";
        collections: "field.incomplete*1,field.rels*1,type.HashSet*1";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "PKG-NO-MAIN";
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
        .and_then(|rp| rp.rels.iter().find(|r| !r.external && is_office_document_relationship(&r.kind)))
        .and_then(|r| r.target_abs.as_deref())
        .and_then(|t| canonical(entries, t));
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
        glossary_part(entries, content_types, rels, main_name, !entries_truncated && !unknown_unreadable)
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
    ResolvedRoots { main, glossary, roots_ambiguous }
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
fn glossary_part(entries: &[SealedEntry], ct: &ContentTypes, rels: &[RelsPart], main: Option<&str>, entries_complete: bool) -> Resolution<String> {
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
            && let Some(r) = rp.rels.iter().find(|r| !r.external && r.role.kind() == Some("glossaryDocument"))
            && let Some(t) = &r.target_abs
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

/// A directory entry, or one whose bytes were skipped.
fn blank_entry(name: String, is_dir: bool) -> SealedEntry {
    SealedEntry { name, bytes: None, is_dir, decoded: None, decode_error: None, content_unavailable: !is_dir }
}

/// A file entry whose bytes are held: text parts are decoded once, strictly.
fn text_entry(name: String, bytes: Vec<u8>) -> SealedEntry {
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
    SealedEntry { name, bytes: Some(bytes), is_dir: false, decoded, decode_error, content_unavailable }
}

/// Decode a part identified as XML by its effective content type, whichever its file name (H5).
fn decode_entry(e: &mut SealedEntry) {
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

/// The single classification of XML parts (J4), used by loading, decoding and `check_xml`.
fn classified_xml_parts(entries: &[SealedEntry], ct: &ContentTypes, rels: &[RelsPart]) -> HashSet<String> {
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
                && let Some(t) = &r.target_abs
            {
                role_targets.insert(t.trim_start_matches('/').to_ascii_lowercase());
            }
        }
    }
    let mut set: HashSet<String> = HashSet::from(["[content_types].xml".to_string()]);
    for e in entries.iter().filter(|e| !e.is_dir) {
        let l = e.name.to_ascii_lowercase();
        if ct.of(&e.name).is_some_and(is_xml_content_type) || l.ends_with(".rels") || role_targets.contains(&l) {
            set.insert(l);
        }
    }
    set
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

/// Audited wrapper dispatching the unconditional `PKG-DUP-ENTRY` prefix check.
fn run_unconditional_duplicate_check(
    _proof: UnconditionalArchiveFatalProof,
    dir: Option<RawDirectoryView<'_>>,
    sink: &mut FindingSink<'_>,
) -> (HashSet<String>, bool) {
    observation_contract! {
        rules: "-";
        collections: "type.HashSet*1";
        scope: "audited dispatch for unconditional prefix duplicate check";
        loss: "central-directory record cap";
        fallback: "delegates to check_duplicate_entries";
        package_loss: "independent";
    }

    check_duplicate_entries(dir, sink)
}

/// Inspect the raw zip central directory for duplicate entry names and report `PKG-DUP-ENTRY` findings.
fn check_duplicate_entries(dir: Option<RawDirectoryView<'_>>, sink: &mut FindingSink<'_>) -> (HashSet<String>, bool) {
    observation_contract! {
        rules: "PKG-DUP-ENTRY";
        collections: "field.decoded_names*1,field.entries*1,type.HashMap*2,type.HashSet*3,type.Vec*1";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    let Some(dir) = dir else {
        sink.mark_seal_incomplete();
        return (HashSet::new(), false);
    };
    sink.ran("PKG-DUP-ENTRY");
    let mut counts: HashMap<&str, usize> = HashMap::new();
    for decoded_name in dir.decoded_names() {
        *counts.entry(decoded_name.trim_start_matches('/')).or_default() += 1;
    }
    let excess = counts.values().map(|c| c.saturating_sub(1) as u64).sum();
    let mut dups: Vec<&str> = counts.into_iter().filter(|(_, c)| *c > 1).map(|(n, _)| n).collect();
    dups.sort_unstable();
    let mut collapsed_names = HashSet::new();
    for n in dups {
        sink.add("PKG-DUP-ENTRY", None, format!("the entry {n} appears more than once in the archive"));
        sink.note(format!("duplicate records for {n}: the other record's content was not examined; dependent absence checks were skipped"));
        collapsed_names.insert(n.to_string());
    }
    let unexplained = directory_residual(dir.total(), dir.unique_count(), excess, dir.truncated()).is_some_and(|n| n != 0);
    if unexplained {
        sink.note_incomplete(
            "the zip directory record count disagrees with the reader after decoded duplicates; unaccounted records were not examined".to_string(),
        );
    }
    if dir.truncated() {
        sink.note_incomplete(format!(
            "the zip central directory holds {} records, more than the {} examined; duplicate entry checking stopped early and later names were not checked",
            dir.total(),
            sink.limits().entries
        ));
    }
    (collapsed_names, unexplained)
}

/// A complete directory must account for every reader entry and decoded duplicate.
/// A capped prefix cannot establish a count disagreement about its unexamined suffix.
fn directory_residual(total: u64, unique_count: usize, excess: u64, truncated: bool) -> Option<i128> {
    if truncated { None } else { Some(i128::from(total) - unique_count as i128 - i128::from(excess)) }
}

/// IEEE CRC32 for the Info-ZIP Unicode Path field (APPNOTE 4.6.9).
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
        Some(raw.iter().map(|&b| if b < 128 { char::from(b) } else { CP437_HIGH.get(usize::from(b - 128)).copied().unwrap_or('\u{FFFD}') }).collect())
    }
}

/// Reject records the reader cannot include in its central table, returning the resolved
/// `(local_header_offset, compressed_size)` pair on acceptance.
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
                let mut at = 0usize;
                for value in [&mut uncompressed, &mut compressed, &mut local] {
                    if len >= 24 || *value == u64::from(u32::MAX) {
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

fn u16_at(b: &[u8], i: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(i..i + 2)?.try_into().ok()?))
}

fn u32_at(b: &[u8], i: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(i..i + 4)?.try_into().ok()?))
}

fn u64_at(b: &[u8], i: usize) -> Option<u64> {
    Some(u64::from_le_bytes(b.get(i..i + 8)?.try_into().ok()?))
}

/// The parsed zip central directory: the raw records examined within the entry budget, and
/// whether the budget stopped the parse before the last raw record.
struct CentralDirectory<'a> {
    start: u64,
    consistent: bool,
    names: Vec<&'a [u8]>,
    decoded_names: Vec<String>,
    total: u64,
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
        acc.note("the zip central directory's selection or decoded names disagree with the reader; entry identities are unknown and dependent absence checks were skipped".to_string());
        (None, true)
    } else if cd.is_none() {
        acc.note("the zip central directory could not be parsed; duplicate entry names were not checked".to_string());
        (None, true)
    } else {
        (cd, false)
    }
}

/// Compare the reader's exact decoded-name keys, before the package's slash trim.
fn directory_matches_reader(dir: &CentralDirectory, zip: &zip::ZipArchive<Cursor<&[u8]>>) -> bool {
    observation_contract! {
        rules: "-";
        collections: "field.decoded_names*1,type.HashSet*1";
        scope: "bounded directory identities compared with the reader's decoded-name table";
        loss: "directory selection or decoded-name disagreement";
        fallback: "unknown entry identity; no duplicate finding from the disputed directory; global absence suppression";
        package_loss: "independent";
    }

    if dir.start != zip.central_directory_start() || zip.offset() != 0 {
        return false;
    }
    if dir.truncated {
        return true;
    }
    let mut names: HashSet<&str> = dir.decoded_names.iter().map(String::as_str).collect();
    if names.len() != zip.len() {
        return false;
    }
    (0..zip.len()).all(|i| zip.name_for_index(i).is_some_and(|name| names.remove(name))) && names.is_empty()
}

/// The raw entry name bytes in the zip central directory, in stored order, including duplicates.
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
        decoded_names.push(decode_zip_name(name, u16_at(bytes, i + 8)? & 0x800 != 0, extra)?);
        names.push(name);
        i = i.checked_add(46 + name_len + extra_len + comment_len)?;
        bytes.get(..i)?;
    }
    let consistent = directory.footer_consistent && (truncated || u64::try_from(names.len()).ok()? == count);
    Some(CentralDirectory { start: cd_off, consistent, names, decoded_names, total: count, truncated })
}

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
    span_start: usize,
    comment_end: usize,
    directory: Option<DirectoryView>,
}

struct EocdSelection {
    directory: Option<DirectoryView>,
    exact_end: bool,
    disputed: bool,
}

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
    (size >= 44 && size.checked_add(12)? == expected).then_some(off)
}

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
        let count = u64::from(u16_at(bytes, i + 8)?);
        let dir =
            DirectoryView { start: offset, count, zip64: false, footer_consistent: count == total && u16_at(bytes, i + 4)? == u16_at(bytes, i + 6)? };
        (Some(dir), i)
    };
    Some(EocdCandidate { span_start, comment_end, directory })
}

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
            return u64_at(field, 8);
        }
        offset = end;
    }
    None
}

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

fn find_eocd(bytes: &[u8]) -> Option<EocdSelection> {
    const SIG: [u8; 4] = [0x50, 0x4B, 0x05, 0x06];
    const CDFH: [u8; 4] = [0x50, 0x4B, 0x01, 0x02];
    let start = bytes.len().saturating_sub(22 + 0xFFFF);
    let end = bytes.len().checked_sub(22)?;
    let mut exact_end = false;
    let mut selected: Option<EocdSelection> = None;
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

/// Audited wrapper dispatching the unconditional `PKG-CASE-COLLISION` prefix check.
fn run_unconditional_case_collision_check(
    _proof: UnconditionalArchiveFatalProof,
    dir: Option<RawDirectoryView<'_>>,
    entries: &[SealedEntry],
    sink: &mut FindingSink<'_>,
) {
    check_case_collisions(dir, entries, sink);
}

/// Check for package entries that differ only by ASCII case and report `PKG-CASE-COLLISION` findings.
fn check_case_collisions(dir: Option<RawDirectoryView<'_>>, entries: &[SealedEntry], sink: &mut FindingSink<'_>) {
    observation_contract! {
        rules: "PKG-CASE-COLLISION";
        collections: "type.HashMap*4,type.Vec*4";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    sink.ran("PKG-CASE-COLLISION");
    let mut collisions: Vec<Vec<String>> = match dir {
        Some(dir) => {
            let mut groups: HashMap<String, Vec<(&str, &[u8])>> = HashMap::new();
            for (raw_name, decoded_name) in dir.raw_and_decoded() {
                let decoded_trimmed = decoded_name.trim_start_matches('/');
                if decoded_trimmed.ends_with('/') {
                    continue;
                }
                groups.entry(decoded_trimmed.to_ascii_lowercase()).or_default().push((decoded_trimmed, trim_leading_slash(raw_name)));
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
        sink.add("PKG-CASE-COLLISION", None, format!("part names differ only by ASCII case: {}", v.join(", ")));
    }
}

/// Parse all `.rels` relationship parts within the package entries up to configured resource limits.
fn load_rels(entries: &[SealedEntry], acc: &mut Acc) -> Vec<RelsPart> {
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
            acc.note(format!("{} declarations could not be read; dependent absence checks were skipped", e.name));
            acc.set_incomplete();
            rels.push(RelsPart { name: e.name.clone(), rels: Vec::new(), incomplete: true, inventory_complete: false });
            continue;
        };
        let mut guard = ParseGuard::new(limits.events, limits.depth);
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
            acc.note(format!("{} declarations were not fully examined; dependent absence checks were skipped", e.name));
            acc.set_incomplete();
        }
        rels.push(RelsPart { name: e.name.clone(), rels: parsed, incomplete: !complete, inventory_complete });
    }
    rels
}

/// Find the stored case-preserving entry name matching `name` (case-insensitive, leading slash stripped).
fn canonical(entries: &[SealedEntry], name: &str) -> Option<String> {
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
fn canonical_entry(pkg: &SealedPackage, name: &str) -> Resolution<String> {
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
fn entry_by_name<'a>(pkg: &'a SealedPackage, name: &str) -> Resolution<&'a SealedEntry> {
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

/// Whether the part at `name` is present in the package but its content could not be read.
fn content_unavailable(pkg: &SealedPackage, name: &str) -> Resolution<bool> {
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

/// Whether an owner's relationship declarations are unavailable or only partially examined.
fn relationships_incomplete(pkg: &SealedPackage, part: &str) -> bool {
    observation_contract! {
        rules: "-";
        collections: "field.incomplete*1,field.rels*1,lookup.content_unavailable*1";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    let name = rels_part_name(part);
    (match content_unavailable(pkg, &name) {
        Resolution::One(unavailable) => unavailable,
        Resolution::Absent => false,
        Resolution::Unknown(_) => true,
        Resolution::Ambiguous(_) => true,
    }) || pkg.rels.iter().any(|rp| rp.name.eq_ignore_ascii_case(&name) && rp.incomplete)
}

/// Resolve the profile across all recognized internal entry points, without choosing a target.
fn entry_point_profile(pkg: &SealedPackage) -> Resolution<EntryPointProfile> {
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
    for r in rp.rels.iter().filter(|r| !r.external && is_office_document_relationship(&r.kind)) {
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

#[cfg(test)]
mod test_support {
    use super::*;

    impl SealedPackage {
        pub(crate) fn test_set_entries_truncated(&mut self, value: bool) {
            self.entries_truncated = value;
        }

        pub(crate) fn test_set_identity_incomplete(&mut self, value: bool) {
            self.identity_incomplete = value;
        }

        pub(crate) fn test_set_main(&mut self, value: Resolution<String>) {
            self.main = value;
        }

        pub(crate) fn test_set_glossary(&mut self, value: Resolution<String>) {
            self.glossary = value;
        }

        pub(crate) fn test_remove_entry(&mut self, name_ci: &str) {
            self.entries.retain(|e| !e.name.eq_ignore_ascii_case(name_ci));
        }

        pub(crate) fn test_mark_content_types_unavailable(&mut self) {
            if let Some(e) = self.entries.iter_mut().find(|e| !e.is_dir && e.name.eq_ignore_ascii_case("[Content_Types].xml")) {
                e.content_unavailable = true;
                e.decoded = None;
            }
            self.content_types.incomplete = true;
        }

        pub(crate) fn test_remove_content_types(&mut self, truncated: bool) {
            self.entries.retain(|e| e.is_dir || !e.name.eq_ignore_ascii_case("[Content_Types].xml"));
            self.content_types_present = false;
            self.entries_truncated = truncated;
            self.content_types.incomplete = truncated;
        }

        pub(crate) fn test_mark_rels_incomplete(&mut self, rels_name: &str) {
            if let Some(r) = self.rels.iter_mut().find(|r| r.name.eq_ignore_ascii_case(rels_name)) {
                r.incomplete = true;
            }
        }

        pub(crate) fn test_entry_point_profile(&self) -> Resolution<EntryPointProfile> {
            entry_point_profile(self)
        }

        pub(crate) fn test_canonical_entry(&self, name: &str) -> Resolution<String> {
            canonical_entry(self, name)
        }

        pub(crate) fn test_content_unavailable(&self, name: &str) -> Resolution<bool> {
            content_unavailable(self, name)
        }

        pub(crate) fn test_part_decode_error(&self, part: PartRef<'_>) -> Option<&crate::scan::DecodeError> {
            self.part_decode_error(part)
        }

        /// Repack one synthetic part while preserving archive ordering and all other payloads.
        /// Kept inside `package::authority::test_support` so unit tests outside authority never
        /// open a `zip::ZipArchive`.
        pub(crate) fn test_replace_part(bytes: &[u8], target: &str, text: &str) -> Vec<u8> {
            use std::io::Write;
            let mut input = zip::ZipArchive::new(Cursor::new(bytes)).unwrap();
            let mut output = zip::ZipWriter::new(Cursor::new(Vec::new()));
            for i in 0..input.len() {
                let mut entry = input.by_index(i).unwrap();
                let mut data = Vec::new();
                entry.read_to_end(&mut data).unwrap();
                output.start_file(entry.name(), zip::write::SimpleFileOptions::default()).unwrap();
                output.write_all(if entry.name() == target { text.as_bytes() } else { &data }).unwrap();
            }
            output.finish().unwrap().into_inner()
        }
    }
}

#[cfg(test)]
mod tests {
    include!("../zip_name_tests.rs");

    #[test]
    fn withheld_token_atomically_records_coverage_note_and_incomplete() {
        let mut w = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
        std::io::Write::write_all(&mut w, b"").ok();
        w.start_file("[Content_Types].xml", opts).unwrap();
        std::io::Write::write_all(
            &mut w,
            br#"<?xml version="1.0"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/></Types>"#,
        )
        .unwrap();
        w.start_file("_rels/.rels", opts).unwrap();
        std::io::Write::write_all(
            &mut w,
            br#"<?xml version="1.0"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://purl.oclc.org/ooxml/officeDocument/relationships/officeDocument" Target="word/document.xml"/></Relationships>"#,
        )
        .unwrap();
        w.start_file("word/document.xml", opts).unwrap();
        std::io::Write::write_all(&mut w, br#"<w:document xmlns:w="http://purl.oclc.org/ooxml/wordprocessingml/main"/>"#).unwrap();
        let bytes = w.finish().unwrap().into_inner();

        let mut load_acc = Acc::with_limits(Limits::default());
        let pkg = SealedPackage::open_and_seal(&bytes, &mut load_acc).unwrap();

        let mut acc = Acc::with_limits(Limits::default());
        {
            let mut ctx = pkg.context(&mut acc);
            let result = ctx.transitional_scope();
            assert!(result.is_err(), "Strict entry point must return Err(Withheld)");
            let _ = result;
        }
        let report = acc.finish();
        assert_eq!(report.verdict, crate::Verdict::Incomplete);
        assert!(
            report.coverage_notes.iter().any(|n| n.contains("Strict OOXML profile is unsupported")),
            "Withheld creation must atomically record its coverage note: {:?}",
            report.coverage_notes
        );
    }

    fn build_minimal_transitional_zip(extra: &[(&str, &[u8])]) -> Vec<u8> {
        let mut w = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
        w.start_file("[Content_Types].xml", opts).unwrap();
        std::io::Write::write_all(
            &mut w,
            br#"<?xml version="1.0"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/></Types>"#,
        )
        .unwrap();
        w.start_file("_rels/.rels", opts).unwrap();
        std::io::Write::write_all(
            &mut w,
            br#"<?xml version="1.0"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/></Relationships>"#,
        )
        .unwrap();
        w.start_file("word/document.xml", opts).unwrap();
        std::io::Write::write_all(
            &mut w,
            br#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p/></w:body></w:document>"#,
        )
        .unwrap();
        for (name, body) in extra {
            w.start_file(*name, opts).unwrap();
            std::io::Write::write_all(&mut w, body).unwrap();
        }
        w.finish().unwrap().into_inner()
    }

    #[test]
    fn part_ref_from_other_package_cannot_open_slot() {
        let bytes_a = build_minimal_transitional_zip(&[("[trash]/0001.dat", &[0xff; 8])]);
        let bytes_b = build_minimal_transitional_zip(&[("[trash]/0001.dat", &[0xff; 8]), ("word/media/pic.png", b"not-png")]);
        let pkg_a = SealedPackage::open_and_seal(&bytes_a, &mut Acc::with_limits(Limits::default())).unwrap();
        let pkg_b = SealedPackage::open_and_seal(&bytes_b, &mut Acc::with_limits(Limits::default())).unwrap();

        let Resolution::One(doc_a) = pkg_a.part_ref_by_name_legacy("word/document.xml") else {
            panic!("expected doc in pkg_a");
        };
        let Resolution::One(trash_a) = pkg_a.part_ref_by_name_legacy("[trash]/0001.dat") else {
            panic!("expected tombstone in pkg_a");
        };
        assert_eq!(pkg_a.part_name(doc_a), "word/document.xml");
        assert!(pkg_a.content_type_of_part(doc_a).is_some());

        // Passing pkg_a's PartRef to pkg_b must never resolve pkg_b's slot at the same index.
        assert_eq!(pkg_b.part_name(doc_a), "");
        assert_eq!(pkg_b.content_type_of_part(doc_a), None);
        assert!(pkg_b.part_content_unavailable(doc_a));

        let mut acc_b = Acc::with_limits(Limits::default());
        let mut ctx_b = pkg_b.context(&mut acc_b);
        let scope_b = ctx_b.transitional_scope().ok().unwrap();
        let ct_b = ctx_b.content_types(scope_b).ok().unwrap();
        assert_eq!(ct_b.lookup_part(doc_a), None);
        assert!(!ctx_b.is_tombstone_part(scope_b, trash_a).ok().unwrap());
    }

    fn assert_fails_closed_individually<'pkg>(pkg: &'pkg SealedPackage, label: &str, invoke: impl FnOnce(&mut CheckCtx<'pkg, '_>) -> bool) {
        let mut acc = Acc::with_limits(Limits::default());
        {
            let mut ctx = pkg.context(&mut acc);
            assert!(invoke(&mut ctx), "{label}: expected Err(Withheld) on foreign witness");
        }
        let report = acc.finish();
        assert_eq!(report.verdict, crate::Verdict::Incomplete, "{label}: foreign witness must leave Verdict::Incomplete, got {:?}", report.verdict);
        assert!(
            report.coverage_notes.iter().any(|n| n.contains("different package or validation context")),
            "{label}: foreign witness must record an explanation in coverage_notes: {:?}",
            report.coverage_notes
        );
    }

    #[test]
    fn scope_tokens_are_bound_to_package_and_context() {
        let bytes_a = build_minimal_transitional_zip(&[
            (
                "word/_rels/document.xml.rels",
                br#"<?xml version="1.0"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rS" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/></Relationships>"#,
            ),
            ("word/styles.xml", br#"<w:styles xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"/>"#),
            ("word/media/pic.png", b"not-png"),
            ("[trash]/0001.dat", &[0xff; 8]),
        ]);
        let bytes_b = build_minimal_transitional_zip(&[
            (
                "word/_rels/document.xml.rels",
                br#"<?xml version="1.0"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rS" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/></Relationships>"#,
            ),
            ("word/styles.xml", br#"<w:styles xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"/>"#),
            ("word/media/pic.png", b"not-png"),
            ("[trash]/0001.dat", &[0xff; 8]),
        ]);
        let pkg_a = SealedPackage::open_and_seal(&bytes_a, &mut Acc::with_limits(Limits::default())).unwrap();
        let pkg_b = SealedPackage::open_and_seal(&bytes_b, &mut Acc::with_limits(Limits::default())).unwrap();

        let mut acc_a = Acc::with_limits(Limits::default());
        let (opc_a, trans_a, owner_a, selected_a) = {
            let mut ctx_a = pkg_a.context(&mut acc_a);
            let opc = ctx_a.opc_scope().ok().unwrap();
            let trans = ctx_a.transitional_scope().ok().unwrap();
            let owner = ctx_a.owner_scopes().into_iter().next().unwrap();
            let selected = ctx_a.select_supporting_part_for_text(trans, &owner, SupportingTextRole::Styles).ok().unwrap().unwrap();
            (opc, trans, owner, selected)
        };

        // Exercise EVERY scope-gated accessor INDIVIDUALLY in its own fresh Acc, both
        // cross-package (pkg_b receiving pkg_a's tokens) and cross-context (pkg_a's new CheckCtx
        // receiving pkg_a's earlier tokens). No call can borrow an incomplete flag from another.
        for (mode, target_pkg) in [("cross-package", &pkg_b), ("cross-context", &pkg_a)] {
            let doc_xml_part = target_pkg.xml_file_parts().find(|p| target_pkg.part_name(p.as_part_ref()) == "word/document.xml").unwrap();
            let Resolution::One(trash_part) = target_pkg.part_ref_by_name_legacy("[trash]/0001.dat") else {
                panic!("expected tombstone part");
            };

            assert_fails_closed_individually(target_pkg, &format!("{mode}/verify_opc_scope"), |ctx| ctx.verify_opc_scope(opc_a).is_err());
            assert_fails_closed_individually(target_pkg, &format!("{mode}/verify_transitional_scope"), |ctx| {
                ctx.verify_transitional_scope(trans_a).is_err()
            });
            assert_fails_closed_individually(target_pkg, &format!("{mode}/content_types"), |ctx| ctx.content_types(trans_a).is_err());
            assert_fails_closed_individually(target_pkg, &format!("{mode}/content_types_opc"), |ctx| ctx.content_types_opc(opc_a).is_err());
            assert_fails_closed_individually(target_pkg, &format!("{mode}/supporting_part"), |ctx| {
                let owner = ctx.owner_scopes().into_iter().next().unwrap();
                ctx.supporting_part(trans_a, &owner, SupportingRole::Styles).is_err()
            });
            assert_fails_closed_individually(target_pkg, &format!("{mode}/supporting_part_probe"), |ctx| {
                let owner = ctx.owner_scopes().into_iter().next().unwrap();
                ctx.supporting_part_probe(trans_a, &owner, SupportingRole::Styles).is_err()
            });
            assert_fails_closed_individually(target_pkg, &format!("{mode}/supporting_part_text"), |ctx| {
                let owner = ctx.owner_scopes().into_iter().next().unwrap();
                ctx.supporting_part_text(trans_a, &owner, SupportingTextRole::Styles).is_err()
            });
            assert_fails_closed_individually(target_pkg, &format!("{mode}/select_supporting_part_for_text"), |ctx| {
                let owner = ctx.owner_scopes().into_iter().next().unwrap();
                ctx.select_supporting_part_for_text(trans_a, &owner, SupportingTextRole::Styles).is_err()
            });
            assert_fails_closed_individually(target_pkg, &format!("{mode}/relookup_selected_supporting_part_text_legacy"), |ctx| {
                let scope_ok = ctx.transitional_scope().ok().unwrap();
                let owner = ctx.owner_scopes().into_iter().next().unwrap();
                let selected = ctx.select_supporting_part_for_text(scope_ok, &owner, SupportingTextRole::Styles).ok().unwrap().unwrap();
                ctx.relookup_selected_supporting_part_text_legacy(trans_a, selected).is_err()
            });
            assert_fails_closed_individually(target_pkg, &format!("{mode}/custom_properties_text"), |ctx| {
                ctx.custom_properties_text(trans_a).is_err()
            });
            assert_fails_closed_individually(target_pkg, &format!("{mode}/custom_xml_props_parts"), |ctx| {
                ctx.custom_xml_props_parts(trans_a).is_err()
            });
            assert_fails_closed_individually(target_pkg, &format!("{mode}/xml_prolog_doctype"), |ctx| {
                ctx.xml_prolog_doctype(opc_a, doc_xml_part).is_err()
            });
            assert_fails_closed_individually(target_pkg, &format!("{mode}/is_tombstone_part"), |ctx| {
                ctx.is_tombstone_part(trans_a, trash_part).is_err()
            });
            assert_fails_closed_individually(target_pkg, &format!("{mode}/media_mismatches"), |ctx| ctx.media_mismatches(trans_a).is_err());
            assert_fails_closed_individually(target_pkg, &format!("{mode}/audit_complete_archive_records"), |ctx| {
                ctx.audit_complete_archive_records(trans_a).is_err()
            });
            assert_fails_closed_individually(target_pkg, &format!("{mode}/for_each_resolved_story"), |ctx| {
                let mut visited = 0usize;
                let res = ctx.for_each_resolved_story(trans_a, |_, _| visited += 1);
                assert_eq!(visited, 0);
                res.is_err()
            });
        }

        // Cross-package OwnerScope / SelectedSupportingPart with a valid TransitionalScope on pkg_b must fail closed individually.
        assert_fails_closed_individually(&pkg_b, "cross-package/owner_scope/supporting_part", |ctx| {
            let scope_b = ctx.transitional_scope().ok().unwrap();
            ctx.supporting_part(scope_b, &owner_a, SupportingRole::Styles).is_err()
        });
        assert_fails_closed_individually(&pkg_b, "cross-package/owner_scope/supporting_part_probe", |ctx| {
            let scope_b = ctx.transitional_scope().ok().unwrap();
            ctx.supporting_part_probe(scope_b, &owner_a, SupportingRole::Styles).is_err()
        });
        assert_fails_closed_individually(&pkg_b, "cross-package/selected_supporting_part/relookup", |ctx| {
            let scope_b = ctx.transitional_scope().ok().unwrap();
            ctx.relookup_selected_supporting_part_text_legacy(scope_b, selected_a).is_err()
        });
    }

    #[test]
    fn withheld_from_other_context_marks_current_context_incomplete() {
        // Build a Strict package so ctx_a legitimately issues a Withheld token.
        let mut w = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
        w.start_file("[Content_Types].xml", opts).unwrap();
        std::io::Write::write_all(
            &mut w,
            br#"<?xml version="1.0"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/></Types>"#,
        )
        .unwrap();
        w.start_file("_rels/.rels", opts).unwrap();
        std::io::Write::write_all(
            &mut w,
            br#"<?xml version="1.0"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://purl.oclc.org/ooxml/officeDocument/relationships/officeDocument" Target="word/document.xml"/></Relationships>"#,
        )
        .unwrap();
        w.start_file("word/document.xml", opts).unwrap();
        std::io::Write::write_all(&mut w, br#"<w:document xmlns:w="http://purl.oclc.org/wordprocessingml/main"/>"#).unwrap();
        let strict_bytes = w.finish().unwrap().into_inner();
        let strict_pkg = SealedPackage::open_and_seal(&strict_bytes, &mut Acc::with_limits(Limits::default())).unwrap();

        let mut acc_a = Acc::with_limits(Limits::default());
        let foreign_withheld = {
            let mut ctx_a = strict_pkg.context(&mut acc_a);
            ctx_a.transitional_scope().err().expect("Strict entry point must issue Withheld")
        };

        let trans_bytes = build_minimal_transitional_zip(&[]);
        let trans_pkg = SealedPackage::open_and_seal(&trans_bytes, &mut Acc::with_limits(Limits::default())).unwrap();
        let mut acc_b = Acc::with_limits(Limits::default());
        {
            let mut ctx_b = trans_pkg.context(&mut acc_b);
            assert!(!ctx_b.consume_result(Err(foreign_withheld)));
        }
        let report_b = acc_b.finish();
        assert_eq!(report_b.verdict, crate::Verdict::Incomplete);
        assert!(
            report_b.coverage_notes.iter().any(|n| n.contains("different validation context")),
            "consuming foreign Withheld must record an explanation in the current report: {:?}",
            report_b.coverage_notes
        );
    }

    #[test]
    fn mark_incomplete_for_seal_loss_is_noop_when_discovery_complete() {
        let bytes = build_minimal_transitional_zip(&[]);
        let pkg = SealedPackage::open_and_seal(&bytes, &mut Acc::with_limits(Limits::default())).unwrap();
        let mut acc = Acc::with_limits(Limits::default());
        {
            let mut ctx = pkg.context(&mut acc);
            ctx.mark_incomplete_for_seal_loss(Some("word/document.xml"));
            ctx.mark_incomplete_for_seal_loss(None);
        }
        assert_eq!(acc.finish().verdict, crate::Verdict::Pass);
    }

    #[test]
    fn mark_incomplete_for_seal_loss_emits_canonical_note_into_fresh_accumulator_without_duplicating_seal() {
        let bytes = build_minimal_transitional_zip(&[(
            "word/_rels/document.xml.rels",
            br#"<?xml version="1.0"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"/>"#,
        )]);

        // 1. Entry truncation at seal time: fresh accumulator receives the exact seal-time note,
        //    while the original seal accumulator does not receive a duplicate.
        let mut seal_acc = Acc::with_limits(Limits { entries: 1, ..Limits::default() });
        let truncated_pkg = SealedPackage::open_and_seal(&bytes, &mut seal_acc).unwrap();
        let notes_before = seal_acc.coverage.len();
        {
            let mut same_ctx = truncated_pkg.context(&mut seal_acc);
            same_ctx.mark_incomplete_for_seal_loss(Some("word/document.xml"));
        }
        assert_eq!(seal_acc.coverage.len(), notes_before, "production accumulator must not duplicate its seal note");

        let mut fresh_acc = Acc::with_limits(Limits::default());
        {
            let mut fresh_ctx = truncated_pkg.context(&mut fresh_acc);
            fresh_ctx.mark_incomplete_for_seal_loss(Some("word/document.xml"));
            fresh_ctx.mark_incomplete_for_seal_loss(Some("word/document.xml"));
        }
        let fresh_report = fresh_acc.finish();
        assert_eq!(fresh_report.verdict, crate::Verdict::Incomplete);
        assert_eq!(fresh_report.coverage_notes.len(), 1, "expected exactly 1 deduplicated seal note: {:?}", fresh_report.coverage_notes);
        assert!(fresh_report.coverage_notes[0].contains("only the first 1 were examined"), "{:?}", fresh_report.coverage_notes);

        // 2. Incomplete owner relationships on a fresh accumulator emits canonical rels-loss note.
        let mut rels_pkg = SealedPackage::open_and_seal(&bytes, &mut Acc::with_limits(Limits::default())).unwrap();
        rels_pkg.test_mark_rels_incomplete("word/_rels/document.xml.rels");
        let mut rels_acc = Acc::with_limits(Limits::default());
        {
            let mut ctx = rels_pkg.context(&mut rels_acc);
            ctx.mark_incomplete_for_seal_loss(Some("word/document.xml"));
        }
        let rels_report = rels_acc.finish();
        assert_eq!(rels_report.verdict, crate::Verdict::Incomplete);
        assert_eq!(
            rels_report.coverage_notes,
            vec!["word/_rels/document.xml.rels declarations were not fully examined; dependent absence checks were skipped"]
        );

        // 3. Unavailable manifest on a fresh accumulator emits canonical manifest-loss note.
        let mut ct_pkg = SealedPackage::open_and_seal(&bytes, &mut Acc::with_limits(Limits::default())).unwrap();
        ct_pkg.test_mark_content_types_unavailable();
        let mut ct_acc = Acc::with_limits(Limits::default());
        {
            let mut ctx = ct_pkg.context(&mut ct_acc);
            ctx.mark_incomplete_for_seal_loss(None);
        }
        let ct_report = ct_acc.finish();
        assert_eq!(ct_report.verdict, crate::Verdict::Incomplete);
        assert_eq!(ct_report.coverage_notes, vec!["[Content_Types].xml declarations were not fully examined; dependent absence checks were skipped"]);
    }

    #[test]
    fn test_mutators_match_manifest_and_rels_case_insensitively() {
        let mut w = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
        w.start_file("[content_types].xml", opts).unwrap();
        std::io::Write::write_all(
            &mut w,
            br#"<?xml version="1.0"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/></Types>"#,
        )
        .unwrap();
        w.start_file("_RELS/.RELS", opts).unwrap();
        std::io::Write::write_all(
            &mut w,
            br#"<?xml version="1.0"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/></Relationships>"#,
        )
        .unwrap();
        w.start_file("word/document.xml", opts).unwrap();
        std::io::Write::write_all(
            &mut w,
            br#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p/></w:body></w:document>"#,
        )
        .unwrap();
        w.start_file("word/_rels/DOCUMENT.XML.RELS", opts).unwrap();
        std::io::Write::write_all(
            &mut w,
            br#"<?xml version="1.0"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"/>"#,
        )
        .unwrap();
        let bytes = w.finish().unwrap().into_inner();

        let mut pkg = SealedPackage::open_and_seal(&bytes, &mut Acc::with_limits(Limits::default())).unwrap();
        assert!(matches!(pkg.test_content_unavailable("[Content_Types].xml"), Resolution::One(false)));
        pkg.test_mark_content_types_unavailable();
        assert!(matches!(pkg.test_content_unavailable("[Content_Types].xml"), Resolution::One(true)));

        assert!(!relationships_incomplete(&pkg, "word/document.xml"));
        pkg.test_mark_rels_incomplete("word/_rels/document.xml.rels");
        assert!(relationships_incomplete(&pkg, "word/document.xml"));

        pkg.test_remove_content_types(false);
        assert!(matches!(pkg.test_content_unavailable("[Content_Types].xml"), Resolution::Absent));
    }

    #[test]
    fn foreign_owner_scope_cannot_select_supporting_part() {
        let mut w = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
        w.start_file("[Content_Types].xml", opts).unwrap();
        std::io::Write::write_all(
            &mut w,
            br#"<?xml version="1.0"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/></Types>"#,
        )
        .unwrap();
        let ownerless_bytes = w.finish().unwrap().into_inner();
        let ownerless_pkg = SealedPackage::open_and_seal(&ownerless_bytes, &mut Acc::with_limits(Limits::default())).unwrap();
        let mut ownerless_acc = Acc::with_limits(Limits::default());
        let fallback_owner = {
            let ctx = ownerless_pkg.context(&mut ownerless_acc);
            let owners = ctx.owner_scopes();
            assert_eq!(owners.len(), 1);
            assert!(owners[0].is_fallback());
            owners.into_iter().next().unwrap()
        };

        let target_bytes = build_minimal_transitional_zip(&[(
            "word/styles.xml",
            br#"<w:styles xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"/>"#,
        )]);
        let target_pkg = SealedPackage::open_and_seal(&target_bytes, &mut Acc::with_limits(Limits::default())).unwrap();
        let mut target_acc = Acc::with_limits(Limits::default());
        {
            let mut ctx = target_pkg.context(&mut target_acc);
            let scope = ctx.transitional_scope().ok().unwrap();
            assert!(ctx.supporting_part_text(scope, &fallback_owner, SupportingTextRole::Styles).is_err());
            assert!(ctx.select_supporting_part_for_text(scope, &fallback_owner, SupportingTextRole::Styles).is_err());
            assert!(ctx.supporting_part(scope, &fallback_owner, SupportingRole::Styles).is_err());
            assert!(ctx.supporting_part_probe(scope, &fallback_owner, SupportingRole::Styles).is_err());
        }
        let report = target_acc.finish();
        assert_eq!(report.verdict, crate::Verdict::Incomplete);
        assert!(report.coverage_notes.iter().any(|n| n.contains("different package or validation context")));
    }

    #[test]
    fn media_mismatches_withholds_non_media_matching_and_unrecognized_bytes() {
        let bytes = build_minimal_transitional_zip(&[
            (
                "word/_rels/document.xml.rels",
                br#"<?xml version="1.0"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rImgXml" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="secret.xml"/></Relationships>"#,
            ),
            ("word/secret.xml", br#"<secret>not-an-image</secret>"#),
            ("word/media/ok.png", b"\x89PNG\r\n\x1a\nrest"),
            ("word/media/xml_in_png.png", br#"<w:document/>"#),
            ("word/media/jpeg_in_png.png", b"\xFF\xD8\xFF\xE0\x00\x10JFIF"),
            ("word/media/vector.svg", b"<svg/>"),
        ]);
        let pkg = SealedPackage::open_and_seal(&bytes, &mut Acc::with_limits(Limits::default())).unwrap();
        let mut acc = Acc::with_limits(Limits::default());
        let mut ctx = pkg.context(&mut acc);
        let scope = ctx.transitional_scope().ok().unwrap();
        let mismatches: Vec<_> = ctx.media_mismatches(scope).ok().unwrap().collect();
        let names: Vec<_> = mismatches.iter().map(|m| m.name).collect();
        assert_eq!(names, vec!["word/media/xml_in_png.png", "word/media/jpeg_in_png.png"]);
        assert_eq!(mismatches[0].name_lower, "word/media/xml_in_png.png");
        assert!(matches!(mismatches[0].alternate_raster(), MediaAlternate::Unrecognized));
        assert!(matches!(mismatches[1].alternate_raster(), MediaAlternate::ReadableRaster(craft_image_codecs::Format::Jpeg, _)));
    }
}
