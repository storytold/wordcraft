//! Private, staged establishment for `NUM-MARK-FINAL-PICTURE-BULLETS` (#8261).
//!
//! Computes one opaque [`Establishment`] record per document covering the three roles the rule
//! depends on: main document, custom properties, and main numbering. Consumers read only
//! three-valued answers ([`Answer`]) and never reselect sources, interpret Markup Compatibility
//! arms, or convert `Withheld`/`Blocked` into `NotEstablished`.
//!
//! ## Closed-set approved conservative loss ledger (#8261 vs `e17428483`)
//!
//! Only the enumerated credit/firing losses below are approved (closed set; no open class):
//! - **E1 (D1):** N1 shadowed duplicate/alias/superset Choices and complementary sibling/nested
//!   bullet pairs; (1) identical whole-property agreement across arms (including N3 whitespace);
//!   (2) complementary property siblings supplying one flag; (3) F5 one bullet per arm; (4) root
//!   `mc:ProcessContent`, `mc:MustUnderstand`, protected or over-budget `mc:Ignorable`; (5) MCE
//!   attributes on an item or Boolean value; (6) extra nested flag candidates under unrelated
//!   subtrees.
//! - **E3 (D3 / D5):** MCE content beside a direct item (pending MF-5; N2a/N2b under U-1);
//!   MCE content inside a direct bullet (pending MF-6) or direct flag (separate custom-part
//!   evidence required); case-variant `_MarkAsFinal` with Boolean `true` (pending MF-7).
//! - **E4 (D4):** Deeper non-root bullets even without MCE (1 direct + 1 wrapped, or 2 wrapped).
//! - **E6 (Major 3):** Pinned conservative owner alias veto (`%2Fword/document.xml` vs
//!   `word/document.xml`).
//! - **S-1 (E8) / S-2 (E7) / S-3 (E13):** Settled root protected namespaces (`{w, v, o, r}` /
//!   `{custom-properties, vt}`); MCE attributes on unrelated elements below root; `Event::Empty`
//!   at logical depth 513.
//! - **Addendum §1 (2026-12-24):** (i) asymmetric whole-flag negatives across `AlternateContent`
//!   arms; (ii) root `mc:PreserveElements` / `mc:PreserveAttributes`; (iii) MCE attribute on a
//!   selected non-Boolean value.
//! - **Addendum §5 (ruled accepted 2026-12-24):** (a) unnamed root MCE attribute (0 corpus hits);
//!   (b) MCE block nested inside a non-Boolean value such as `vt:vector` (0 corpus hits).
//! - **Build review Blocker 1 (ruled accepted 2026-12-24):** (i) property pairs differing in
//!   value or type across both `AlternateContent` arms; (ii) the only flag in a shadowed arm;
//!   (iii) duplicate `Ignorable` spelled under two prefixes resolving to one name; (iv)
//!   single-bullet sibling blocks (0 corpus hits across all four).

use std::borrow::Cow;

use quick_xml::events::attributes::Attribute;
use quick_xml::events::{BytesStart, Event};
use quick_xml::name::{Namespace, NamespaceResolver, QName, ResolveResult};

use crate::package::{self, Package, entry_by_name, rels_part_name};
use crate::resolution::Resolution;
use crate::scan::{self, ParseGuard};
use crate::xml::{AttrValue, XmlReader};
use crate::{Limits, NS_CUSTOM_PROPS, NS_MC, NS_O, NS_R, NS_V, NS_VARIANT_TYPES, NS_W, XmlScan};

/// Maximum raw byte length of a root `mc:Ignorable` attribute value accepted before decoding or
/// splitting (D§6 / E12).
const MAX_ROOT_IGNORABLE_BYTES: usize = 1024;

/// Maximum whitespace-delimited prefix count in a root `mc:Ignorable` attribute value checked
/// before each prefix lookup (D§6 / E12).
const MAX_ROOT_IGNORABLE_PREFIXES: usize = 64;

/// Maximum Unicode character length retained for a diagnostic element QName (D§3.5 / E11).
const MAX_SITE_NAME_CHARS: usize = 80;

/// Packed byte width for [`MAX_SITE_NAME_CHARS`] 21-bit Unicode scalar values (`80 * 21 / 8`).
const PACKED_SITE_NAME_BYTES: usize = (MAX_SITE_NAME_CHARS * 21).div_ceil(8);

const MARK_FINAL_UNESTABLISHED: &str = "the _MarkAsFinal property could not be established";
const BULLETS_UNESTABLISHED: &str = "the numbering picture-bullet count could not be established";

const CUSTOM_PROTECTED_NS: &[&str] = &[NS_CUSTOM_PROPS, NS_VARIANT_TYPES];
const NUMBERING_PROTECTED_NS: &[&str] = &[NS_W, NS_V, NS_O, NS_R];

/// Three-valued answer for both custom-properties (`flag`) and numbering (`at_least_two_bullets`)
/// predicates. No conversion exists out of [`Answer::Withheld`].
pub(crate) enum Answer {
    True,
    False,
    Withheld(Cow<'static, str>),
}

/// Existing generic document-level early exits that terminate before `finish` runs (E10).
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum GenericExit {
    MixedProfile,
    StrictProfile,
    UnsupportedOwnerRoot,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Role {
    Main,
    Custom,
    Numbering,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum OwnerKind {
    Package,
    MainPart,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Stage {
    Locate,
    Type,
    Read,
    View,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum AbsenceCause {
    NoOwner,
    NoRelationship,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BlockCause {
    Pending,
    MainOwnerConflict(MainConflict),
    GenericExit(GenericExit),
    MainWithheld,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum MainConflict {
    PackageRelsDuplicated,
    CompetingTargets,
    DuplicateRelId,
}

impl MainConflict {
    fn message(self) -> &'static str {
        match self {
            Self::PackageRelsDuplicated => "the main document owner is ambiguous because the package relationships part is duplicated",
            Self::CompetingTargets => "the main document owner is ambiguous because distinct officeDocument targets compete",
            Self::DuplicateRelId => "the main document owner is ambiguous because an officeDocument relationship ID is duplicated",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum LocateReason {
    MainConflict(MainConflict),
    PackageRelsIdentityUnestablished,
    PackageRelsInventoryIncomplete,
    MainUnknownTargetMode,
    StrictProfileUnsupported,
    MainNoResolvedTarget,
    MainCompetingRecords,
    MainPartMissing,
    RelsIdentityUnestablished,
    RelsInventoryIncomplete,
    RelatedUnknownTargetMode,
    RelatedNoResolvedTarget,
    RelatedCompetingDeclarations,
    RelatedPartMissing,
    EntryResolution(&'static str),
}

impl LocateReason {
    fn message(self) -> &'static str {
        match self {
            Self::MainConflict(conflict) => conflict.message(),
            Self::PackageRelsIdentityUnestablished => "the package relationships part identity could not be established",
            Self::PackageRelsInventoryIncomplete => "the package relationships inventory was not fully examined",
            Self::MainUnknownTargetMode => "an officeDocument relationship declares an unknown TargetMode",
            Self::StrictProfileUnsupported => "the Strict OOXML profile is unsupported",
            Self::MainNoResolvedTarget => "the main document has no resolved target",
            Self::MainCompetingRecords => "the main document owner is ambiguous because the selected part has competing records",
            Self::MainPartMissing => "the main document part is missing",
            Self::RelsIdentityUnestablished => "the relationships part identity could not be established",
            Self::RelsInventoryIncomplete => "the relationships inventory was not fully examined",
            Self::RelatedUnknownTargetMode => "a related relationship declares an unknown TargetMode",
            Self::RelatedNoResolvedTarget => "the related part has no resolved target",
            Self::RelatedCompetingDeclarations => "competing declarations leave the related part identity ambiguous",
            Self::RelatedPartMissing => "the related part is missing",
            Self::EntryResolution(reason) => reason,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TypeReason {
    ManifestEntryResolution(&'static str),
    ContentTypeUnestablished,
}

impl TypeReason {
    fn message(self) -> &'static str {
        match self {
            Self::ManifestEntryResolution(reason) => reason,
            Self::ContentTypeUnestablished => "the related part's content type could not be established",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ReadReason {
    MainXmlIncomplete,
    MainUnsupportedRoot,
    CustomXmlIncomplete,
    NumberingXmlIncomplete,
}

impl ReadReason {
    fn message(self) -> &'static str {
        match self {
            Self::MainXmlIncomplete => "the main document XML was not fully examined or contains reported XML corruption",
            Self::MainUnsupportedRoot => "the main document root element is not a supported Transitional w:document",
            Self::CustomXmlIncomplete => "custom-properties XML was not fully examined or contains reported XML corruption",
            Self::NumberingXmlIncomplete => "numbering XML was not fully examined or contains reported XML corruption",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ViewFailure {
    EntityExpansionUnsupported,
    WrongOrUnresolvedRoot,
    UnresolvedItemNamespace,
    MalformedXml,
    EventBudget,
    DepthBudget,
    IncompleteOrUnbalanced,
}

impl ViewFailure {
    fn message(self, role: Role) -> &'static str {
        match role {
            Role::Custom => MARK_FINAL_UNESTABLISHED,
            Role::Numbering => BULLETS_UNESTABLISHED,
            Role::Main => "the main document root element is not a supported Transitional w:document",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum WithheldReason {
    Locate(LocateReason),
    Type(TypeReason),
    Read(ReadReason),
    View(Role, ViewFailure),
}

impl WithheldReason {
    fn message(self) -> Cow<'static, str> {
        match self {
            Self::Locate(reason) => Cow::Borrowed(reason.message()),
            Self::Type(reason) => Cow::Borrowed(reason.message()),
            Self::Read(reason) => Cow::Borrowed(reason.message()),
            Self::View(role, failure) => Cow::Borrowed(failure.message(role)),
        }
    }
}

/// Fixed-size element QName truncated to at most [`MAX_SITE_NAME_CHARS`] Unicode scalar values,
/// stored inline as packed 21-bit codepoints so [`PartView`] stays constant-size with zero heap
/// allocation (D§3.5 / E11 / E12).
#[derive(Clone, Copy, PartialEq, Eq)]
struct BoundedName {
    buf: [u8; PACKED_SITE_NAME_BYTES],
    len: u8,
}

impl BoundedName {
    const fn empty() -> Self {
        Self { buf: [0u8; PACKED_SITE_NAME_BYTES], len: 0 }
    }

    fn from_qname(raw: &[u8]) -> Self {
        let mut buf = [0u8; PACKED_SITE_NAME_BYTES];
        let mut count = 0usize;
        let text = String::from_utf8_lossy(raw);
        for ch in text.chars().take(MAX_SITE_NAME_CHARS) {
            let bit_pos = count * 21;
            let byte_idx = bit_pos / 8;
            let bit_off = bit_pos % 8;
            let shifted = (ch as u32) << bit_off;
            let bytes = shifted.to_le_bytes();
            let span = if bit_off <= 3 { 3 } else { 4 };
            for (offset, &byte) in bytes.iter().take(span).enumerate() {
                if let Some(slot) = buf.get_mut(byte_idx + offset) {
                    *slot |= byte;
                }
            }
            count += 1;
        }
        Self { buf, len: u8::try_from(count).unwrap_or(0) }
    }
}

impl std::fmt::Display for BoundedName {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        use std::fmt::Write;
        let count = usize::from(self.len).min(MAX_SITE_NAME_CHARS);
        for i in 0..count {
            let bit_pos = i * 21;
            let byte_idx = bit_pos / 8;
            let bit_off = bit_pos % 8;
            let b0 = u32::from(self.buf.get(byte_idx).copied().unwrap_or(0));
            let b1 = u32::from(self.buf.get(byte_idx + 1).copied().unwrap_or(0));
            let b2 = u32::from(self.buf.get(byte_idx + 2).copied().unwrap_or(0));
            let b3 = u32::from(self.buf.get(byte_idx + 3).copied().unwrap_or(0));
            let word = b0 | (b1 << 8) | (b2 << 16) | (b3 << 24);
            let code = (word >> bit_off) & 0x1F_FFFF;
            if let Some(ch) = char::from_u32(code) {
                f.write_char(ch)?;
            }
        }
        Ok(())
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Count {
    Zero,
    One,
    TwoOrMore,
}

impl Count {
    fn inc(self) -> Self {
        match self {
            Self::Zero => Self::One,
            Self::One | Self::TwoOrMore => Self::TwoOrMore,
        }
    }

    fn add(self, other: Self) -> Self {
        match (self, other) {
            (Self::Zero, x) | (x, Self::Zero) => x,
            _ => Self::TwoOrMore,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FlagUnreadable {
    UnrecognizedType,
    CaseVariantTrue,
    InvalidValue,
}

impl FlagUnreadable {
    fn message(self, site: BoundedName) -> Cow<'static, str> {
        match self {
            Self::UnrecognizedType => Cow::Owned(format!("{MARK_FINAL_UNESTABLISHED} (unrecognized value type <{site}>)")),
            Self::CaseVariantTrue => Cow::Borrowed("the _MarkAsFinal property could not be established (case-variant boolean true is unmeasured)"),
            Self::InvalidValue => Cow::Borrowed(MARK_FINAL_UNESTABLISHED),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FlagReading {
    None,
    True,
    False,
    Unreadable(FlagUnreadable),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum UndecidedCause {
    UnsettledRoot,
    UnsupportedMceOnOrInItem,
    UnsupportedMceContext,
    MissingOrUnreadablePropertyName,
    NestedItem,
}

impl UndecidedCause {
    fn message(self, role: Role, site: BoundedName) -> Cow<'static, str> {
        let base = match role {
            Role::Custom => MARK_FINAL_UNESTABLISHED,
            Role::Numbering => BULLETS_UNESTABLISHED,
            Role::Main => "the main document root element is not a supported Transitional w:document",
        };
        let item = match role {
            Role::Custom => "property",
            Role::Numbering => "w:numPicBullet",
            Role::Main => "w:document",
        };
        match self {
            Self::UnsettledRoot => Cow::Owned(format!("{base} (root element has an unsettled Markup Compatibility context)")),
            Self::UnsupportedMceOnOrInItem => Cow::Owned(format!("{base} (unsupported Markup Compatibility context on or inside <{site}>)")),
            Self::UnsupportedMceContext => Cow::Owned(format!("{base} (unsupported Markup Compatibility context at <{site}>)")),
            Self::MissingOrUnreadablePropertyName => Cow::Owned(format!("{base} (a <property> under <{site}> has a missing or unreadable name)")),
            Self::NestedItem => Cow::Owned(format!("{base} (a possible <{item}> under <{site}> was not decided)")),
        }
    }
}

/// Constant-size completed view of one part (D§3.1 / E12). Empty for main.
/// `value` (for `UnrecognizedType`) and `undecided_cause` are mutually exclusive in answers, so
/// one shared [`BoundedName`] carries the diagnostic QName for whichever applies.
#[derive(Clone, Copy)]
struct PartView {
    direct: Count,
    undecided: Count,
    value: FlagReading,
    undecided_cause: Option<UndecidedCause>,
    site: BoundedName,
}

impl PartView {
    const fn empty() -> Self {
        Self { direct: Count::Zero, undecided: Count::Zero, value: FlagReading::None, undecided_cause: None, site: BoundedName::empty() }
    }
}

enum RoleOutcome {
    Established(PartView),
    NotEstablished(AbsenceCause),
    Withheld(Stage, WithheldReason),
    Blocked(BlockCause),
}

struct RoleRecord {
    part: Option<String>,
    outcome: RoleOutcome,
}

impl RoleRecord {
    fn established(part: Option<String>, view: PartView) -> Self {
        Self { part, outcome: RoleOutcome::Established(view) }
    }

    fn not_established(cause: AbsenceCause) -> Self {
        Self { part: None, outcome: RoleOutcome::NotEstablished(cause) }
    }

    fn withheld(part: Option<String>, stage: Stage, reason: WithheldReason) -> Self {
        Self { part, outcome: RoleOutcome::Withheld(stage, reason) }
    }

    fn blocked(cause: BlockCause) -> Self {
        Self { part: None, outcome: RoleOutcome::Blocked(cause) }
    }
}

/// Opaque source identity shared across Locate, Type, Read, and View (E5).
struct SourceIdentity<'a> {
    role: Role,
    owner: OwnerKind,
    normalized_target: &'a str,
    entry: Option<&'a package::Entry>,
    discovery_complete: bool,
    loss: Option<WithheldReason>,
}

impl<'a> SourceIdentity<'a> {
    fn stored_name(&self) -> Option<String> {
        self.entry.map(|entry| entry.name.clone())
    }
}

/// Staged, private establishment result for #8261.
pub(crate) struct Establishment {
    main: RoleRecord,
    custom: RoleRecord,
    numbering: RoleRecord,
    disclosed_early: bool,
}

struct RoleQuery<'a> {
    role: Role,
    owner: OwnerKind,
    rels_name: &'a str,
    relationship_type: &'static str,
    content_type: &'static str,
    rels_competes_already_checked: bool,
}

impl Establishment {
    /// Pre-profile stage: check known main-document owner conflicts from package facts only (E6).
    /// This preserves fix2's pinned conservative veto, including non-normalized target comparison.
    pub(crate) fn begin(pkg: &Package) -> Self {
        let conflict = if crate::part_identity_competes(pkg, "_rels/.rels") {
            Some(MainConflict::PackageRelsDuplicated)
        } else if is_main_ambiguous(pkg) {
            Some(MainConflict::CompetingTargets)
        } else if package::main_relationship_ids_compete(pkg) {
            Some(MainConflict::DuplicateRelId)
        } else {
            None
        };
        if let Some(conflict) = conflict {
            Self {
                main: RoleRecord::withheld(None, Stage::Locate, WithheldReason::Locate(LocateReason::MainConflict(conflict))),
                custom: RoleRecord::blocked(BlockCause::MainOwnerConflict(conflict)),
                numbering: RoleRecord::blocked(BlockCause::MainOwnerConflict(conflict)),
                disclosed_early: true,
            }
        } else {
            Self {
                main: RoleRecord::blocked(BlockCause::Pending),
                custom: RoleRecord::blocked(BlockCause::Pending),
                numbering: RoleRecord::blocked(BlockCause::Pending),
                disclosed_early: false,
            }
        }
    }

    /// Return the early-disclosed main owner conflict reason if [`Self::begin`] withheld main.
    pub(crate) fn early_owner_conflict(&self) -> Option<Cow<'static, str>> {
        if !self.disclosed_early {
            return None;
        }
        match self.main.outcome {
            RoleOutcome::Withheld(stage, reason) => Some(withheld_message(stage, reason)),
            RoleOutcome::Established(_) | RoleOutcome::NotEstablished(_) | RoleOutcome::Blocked(_) => None,
        }
    }

    /// Record an existing generic document early exit (Mixed/Strict profile or unsupported root)
    /// when no owner conflict was disclosed early (E10).
    pub(crate) fn record_generic_exit(&mut self, exit: GenericExit) {
        if self.disclosed_early {
            return;
        }
        self.main = RoleRecord::blocked(BlockCause::GenericExit(exit));
        self.custom = RoleRecord::blocked(BlockCause::GenericExit(exit));
        self.numbering = RoleRecord::blocked(BlockCause::GenericExit(exit));
    }

    /// Post-`check_xml` stage: complete Locate, Type, Read, and View for all three roles.
    pub(crate) fn finish(&mut self, pkg: &Package, xml: &XmlScan, limits: Limits) {
        if self.disclosed_early {
            return;
        }
        match establish_main(pkg, xml, limits) {
            MainDecision::Established(source) => {
                let Some(main_name) = source.stored_name() else {
                    self.main = RoleRecord::withheld(None, Stage::Locate, WithheldReason::Locate(LocateReason::MainPartMissing));
                    self.custom = RoleRecord::blocked(BlockCause::MainWithheld);
                    self.numbering = RoleRecord::blocked(BlockCause::MainWithheld);
                    return;
                };
                let numbering_rels = rels_part_name(&main_name);
                let custom_query = RoleQuery {
                    role: Role::Custom,
                    owner: OwnerKind::Package,
                    rels_name: "_rels/.rels",
                    relationship_type: package::CUSTOM_PROPERTIES_REL,
                    content_type: package::CUSTOM_PROPERTIES_CONTENT_TYPE,
                    rels_competes_already_checked: true,
                };
                let numbering_query = RoleQuery {
                    role: Role::Numbering,
                    owner: OwnerKind::MainPart,
                    rels_name: &numbering_rels,
                    relationship_type: package::NUMBERING_REL,
                    content_type: package::NUMBERING_CONTENT_TYPE,
                    rels_competes_already_checked: false,
                };
                self.main = RoleRecord::established(Some(main_name), PartView::empty());
                self.custom = establish_role_part(pkg, xml, limits, &custom_query);
                self.numbering = establish_role_part(pkg, xml, limits, &numbering_query);
            }
            MainDecision::NotEstablished(cause) => {
                let custom_query = RoleQuery {
                    role: Role::Custom,
                    owner: OwnerKind::Package,
                    rels_name: "_rels/.rels",
                    relationship_type: package::CUSTOM_PROPERTIES_REL,
                    content_type: package::CUSTOM_PROPERTIES_CONTENT_TYPE,
                    rels_competes_already_checked: true,
                };
                self.main = RoleRecord::not_established(cause);
                self.custom = establish_role_part(pkg, xml, limits, &custom_query);
                self.numbering = RoleRecord::not_established(AbsenceCause::NoOwner);
            }
            MainDecision::Withheld(part, stage, reason) => {
                self.main = RoleRecord::withheld(part, stage, reason);
                self.custom = RoleRecord::blocked(BlockCause::MainWithheld);
                self.numbering = RoleRecord::blocked(BlockCause::MainWithheld);
            }
        }
    }

    /// Return main's withholding reason if main did not settle (`Withheld` or `Blocked`).
    pub(crate) fn main_withheld(&self) -> Option<Cow<'static, str>> {
        match self.main.outcome {
            RoleOutcome::Established(_) => None,
            RoleOutcome::NotEstablished(AbsenceCause::NoOwner | AbsenceCause::NoRelationship) => None,
            RoleOutcome::Withheld(stage, reason) => Some(withheld_message(stage, reason)),
            RoleOutcome::Blocked(cause) => Some(block_message(cause)),
        }
    }

    /// Answer whether `_MarkAsFinal` is established as boolean `true` (D§3.5 / E3 / E7).
    pub(crate) fn flag(&self) -> Answer {
        match self.custom.outcome {
            RoleOutcome::NotEstablished(AbsenceCause::NoOwner | AbsenceCause::NoRelationship) => Answer::False,
            RoleOutcome::Withheld(stage, reason) => Answer::Withheld(withheld_message(stage, reason)),
            RoleOutcome::Blocked(cause) => Answer::Withheld(block_message(cause)),
            RoleOutcome::Established(view) => match (view.direct, view.undecided) {
                (Count::Zero, Count::Zero) => Answer::False,
                (Count::One, Count::Zero) => match view.value {
                    FlagReading::True => Answer::True,
                    FlagReading::False => Answer::False,
                    FlagReading::Unreadable(reason) => Answer::Withheld(reason.message(view.site)),
                    FlagReading::None => Answer::Withheld(Cow::Borrowed(MARK_FINAL_UNESTABLISHED)),
                },
                (Count::TwoOrMore, Count::Zero) => Answer::Withheld(Cow::Borrowed(
                    "the _MarkAsFinal property could not be established (multiple direct _MarkAsFinal properties compete)",
                )),
                (_, Count::One | Count::TwoOrMore) => match view.undecided_cause {
                    Some(cause) => Answer::Withheld(cause.message(Role::Custom, view.site)),
                    None => Answer::Withheld(Cow::Borrowed(MARK_FINAL_UNESTABLISHED)),
                },
            },
        }
    }

    /// Answer whether the main numbering part establishes at least two picture bullets (D§3.5 / E4 / E7).
    pub(crate) fn at_least_two_bullets(&self) -> Answer {
        match self.numbering.outcome {
            RoleOutcome::NotEstablished(AbsenceCause::NoOwner | AbsenceCause::NoRelationship) => Answer::False,
            RoleOutcome::Withheld(stage, reason) => Answer::Withheld(withheld_message(stage, reason)),
            RoleOutcome::Blocked(cause) => Answer::Withheld(block_message(cause)),
            RoleOutcome::Established(view) => {
                if view.direct == Count::TwoOrMore {
                    Answer::True
                } else if view.direct.add(view.undecided) != Count::TwoOrMore {
                    Answer::False
                } else {
                    match view.undecided_cause {
                        Some(cause) => Answer::Withheld(cause.message(Role::Numbering, view.site)),
                        None => Answer::Withheld(Cow::Borrowed(BULLETS_UNESTABLISHED)),
                    }
                }
            }
        }
    }

    /// Stored package entry name of the selected numbering part, used for finding attribution.
    pub(crate) fn numbering_part(&self) -> Option<&str> {
        self.numbering.part.as_deref()
    }
}

fn withheld_message(stage: Stage, reason: WithheldReason) -> Cow<'static, str> {
    match (stage, reason) {
        (Stage::Locate, WithheldReason::Locate(r)) => Cow::Borrowed(r.message()),
        (Stage::Type, WithheldReason::Type(r)) => Cow::Borrowed(r.message()),
        (Stage::Read, WithheldReason::Read(r)) => Cow::Borrowed(r.message()),
        (Stage::View, WithheldReason::View(role, failure)) => Cow::Borrowed(failure.message(role)),
        (_, other) => other.message(),
    }
}

fn block_message(cause: BlockCause) -> Cow<'static, str> {
    match cause {
        BlockCause::MainOwnerConflict(conflict) => Cow::Borrowed(conflict.message()),
        BlockCause::GenericExit(GenericExit::MixedProfile) => {
            Cow::Borrowed("mixed Transitional/Strict officeDocument entry points leave the package profile uncertain")
        }
        BlockCause::GenericExit(GenericExit::StrictProfile) => Cow::Borrowed("the Strict OOXML profile is unsupported"),
        BlockCause::GenericExit(GenericExit::UnsupportedOwnerRoot) => Cow::Borrowed("an owner root element is unsupported"),
        BlockCause::MainWithheld | BlockCause::Pending => Cow::Borrowed("the main document owner could not be established"),
    }
}

fn is_main_ambiguous(pkg: &Package) -> bool {
    match &pkg.main {
        Resolution::Ambiguous(_) => true,
        Resolution::One(_) => false,
        Resolution::Absent => false,
        Resolution::Unknown(_) => false,
    }
}

fn entry_discovery_complete(pkg: &Package) -> bool {
    !pkg.entries_truncated && !pkg.identity_incomplete && !pkg.directory_truncated
}

enum MainDecision<'a> {
    Established(SourceIdentity<'a>),
    NotEstablished(AbsenceCause),
    Withheld(Option<String>, Stage, WithheldReason),
}

/// Locate and Read the main document owner after [`Establishment::begin`] cleared package-level
/// owner conflicts. Reuses `begin`'s `_rels/.rels` identity and `officeDocument` ID checks (E6).
fn establish_main<'a>(pkg: &'a Package, xml: &XmlScan, limits: Limits) -> MainDecision<'a> {
    observation_contract! {
        rules: "-";
        collections: "field.incomplete*1,field.rels*4,lookup.entry_by_name*1";
        scope: "unique, readable, syntax-complete Transitional main document owner independent of glossary ambiguity, reusing begin owner-conflict checks";
        loss: "unexamined entries, raw central-directory record cap, incomplete package relationships, unknown TargetMode, Strict profile, competing records, or unreadable/unsupported main XML";
        fallback: "report NotEstablished only when complete discovery shows no internal officeDocument edge; withhold otherwise";
        package_loss: "independent";
    }

    let entries_complete = entry_discovery_complete(pkg);
    if !entries_complete {
        return MainDecision::Withheld(None, Stage::Locate, WithheldReason::Locate(LocateReason::PackageRelsIdentityUnestablished));
    }
    let Some(rp) = pkg.rels.iter().find(|rp| rp.name.eq_ignore_ascii_case("_rels/.rels")) else {
        return MainDecision::NotEstablished(AbsenceCause::NoRelationship);
    };
    if rp.incomplete || !rp.inventory_complete {
        return MainDecision::Withheld(None, Stage::Locate, WithheldReason::Locate(LocateReason::PackageRelsInventoryIncomplete));
    }
    if rp.rels.iter().any(|rel| package::is_office_document_relationship(&rel.kind) && rel.target_mode == package::TargetMode::Invalid) {
        return MainDecision::Withheld(None, Stage::Locate, WithheldReason::Locate(LocateReason::MainUnknownTargetMode));
    }
    if rp.rels.iter().any(|rel| rel.target_mode == package::TargetMode::Internal && rel.kind == package::STRICT_OFFICE_DOCUMENT_REL) {
        return MainDecision::Withheld(None, Stage::Locate, WithheldReason::Locate(LocateReason::StrictProfileUnsupported));
    }
    let mut candidates =
        rp.rels.iter().filter(|rel| rel.target_mode == package::TargetMode::Internal && package::is_office_document_relationship(&rel.kind));
    let Some(rel) = candidates.next() else {
        return MainDecision::NotEstablished(AbsenceCause::NoRelationship);
    };
    let Some(target) = rel.target_abs.as_deref().map(|name| name.trim_start_matches('/')).filter(|name| !name.is_empty()) else {
        return MainDecision::Withheld(None, Stage::Locate, WithheldReason::Locate(LocateReason::MainNoResolvedTarget));
    };
    for other in candidates {
        if !other.target_abs.as_deref().is_some_and(|name| name.trim_start_matches('/').eq_ignore_ascii_case(target)) {
            return MainDecision::Withheld(None, Stage::Locate, WithheldReason::Locate(LocateReason::MainConflict(MainConflict::CompetingTargets)));
        }
    }
    if crate::part_identity_competes(pkg, target) {
        return MainDecision::Withheld(None, Stage::Locate, WithheldReason::Locate(LocateReason::MainCompetingRecords));
    }
    let entry = match entry_by_name(pkg, target) {
        Resolution::One(entry) => entry,
        Resolution::Absent => return MainDecision::Withheld(None, Stage::Locate, WithheldReason::Locate(LocateReason::MainPartMissing)),
        Resolution::Unknown(reason) => {
            return MainDecision::Withheld(None, Stage::Locate, WithheldReason::Locate(LocateReason::EntryResolution(reason)));
        }
        Resolution::Ambiguous(reason) => {
            return MainDecision::Withheld(None, Stage::Locate, WithheldReason::Locate(LocateReason::EntryResolution(reason)));
        }
    };
    let source = SourceIdentity {
        role: Role::Main,
        owner: OwnerKind::Package,
        normalized_target: target,
        entry: Some(entry),
        discovery_complete: entries_complete,
        loss: None,
    };
    let Some(text) = crate::established_role_xml(xml, entry) else {
        return MainDecision::Withheld(source.stored_name(), Stage::Read, WithheldReason::Read(ReadReason::MainXmlIncomplete));
    };
    let mut guard = ParseGuard::new(limits.events, limits.depth);
    if !has_supported_root(text, NS_W, "document", &mut guard) {
        return MainDecision::Withheld(source.stored_name(), Stage::Read, WithheldReason::Read(ReadReason::MainUnsupportedRoot));
    }
    MainDecision::Established(source)
}

fn check_role_content_type(pkg: &Package, xml: &XmlScan, source: &SourceIdentity<'_>, content_type: &str) -> Result<(), TypeReason> {
    observation_contract! {
        rules: "-";
        collections: "field.content_types*2,field.incomplete*1,lookup.entry_by_name*1";
        scope: "strict manifest content-type establishment for one located source identity";
        loss: "incomplete source discovery, prior source loss, missing/competing/incomplete/malformed [Content_Types].xml, or unestablished strict content type";
        fallback: "return TypeReason so the caller withholds";
        package_loss: "independent";
    }

    if !source.discovery_complete || source.loss.is_some() {
        return Err(TypeReason::ContentTypeUnestablished);
    }
    let declaration = "[Content_Types].xml";
    let manifest_complete = match entry_by_name(pkg, declaration) {
        Resolution::One(entry) => crate::established_role_xml(xml, entry).is_some(),
        Resolution::Absent => false,
        Resolution::Unknown(reason) => return Err(TypeReason::ManifestEntryResolution(reason)),
        Resolution::Ambiguous(reason) => return Err(TypeReason::ManifestEntryResolution(reason)),
    };
    if crate::part_identity_competes(pkg, declaration)
        || !manifest_complete
        || pkg.content_types.incomplete
        || !pkg.content_types.established_strict(source.normalized_target, content_type)
    {
        return Err(TypeReason::ContentTypeUnestablished);
    }
    Ok(())
}

/// Staged Locate -> Type -> Read -> View procedure for Custom Properties and Numbering.
fn establish_role_part(pkg: &Package, xml: &XmlScan, limits: Limits, query: &RoleQuery<'_>) -> RoleRecord {
    observation_contract! {
        rules: "-";
        collections: "field.incomplete*1,field.rels*3,lookup.entry_by_name*1";
        scope: "staged Locate, Type, Read, and View establishment for one related singleton role";
        loss: "incomplete archive discovery, incomplete or competing relationships, unknown TargetMode, untyped or missing target, corrupted XML, or bounded view failure";
        fallback: "return NotEstablished only after complete discovery finds no internal edge; bind Type, Read, and View to the single located source identity and withhold on any loss";
        package_loss: "independent";
    }

    let entries_complete = entry_discovery_complete(pkg);
    if !entries_complete || (!query.rels_competes_already_checked && crate::part_identity_competes(pkg, query.rels_name)) {
        return RoleRecord::withheld(None, Stage::Locate, WithheldReason::Locate(LocateReason::RelsIdentityUnestablished));
    }
    let Some(rp) = pkg.rels.iter().find(|rp| rp.name.eq_ignore_ascii_case(query.rels_name)) else {
        return RoleRecord::not_established(AbsenceCause::NoRelationship);
    };
    if rp.incomplete || !rp.inventory_complete {
        return RoleRecord::withheld(None, Stage::Locate, WithheldReason::Locate(LocateReason::RelsInventoryIncomplete));
    }
    let matches_kind = |kind: &str| kind == query.relationship_type;
    if rp.rels.iter().any(|rel| matches_kind(&rel.kind) && rel.target_mode == package::TargetMode::Invalid) {
        return RoleRecord::withheld(None, Stage::Locate, WithheldReason::Locate(LocateReason::RelatedUnknownTargetMode));
    }
    let mut candidates = rp.rels.iter().filter(|rel| rel.target_mode == package::TargetMode::Internal && matches_kind(&rel.kind));
    let Some(rel) = candidates.next() else {
        return RoleRecord::not_established(AbsenceCause::NoRelationship);
    };
    let Some(target) = rel.target_abs.as_deref().map(|name| name.trim_start_matches('/')).filter(|name| !name.is_empty()) else {
        return RoleRecord::withheld(None, Stage::Locate, WithheldReason::Locate(LocateReason::RelatedNoResolvedTarget));
    };
    for other in candidates {
        if !other.target_abs.as_deref().is_some_and(|name| name.trim_start_matches('/').eq_ignore_ascii_case(target)) {
            return RoleRecord::withheld(None, Stage::Locate, WithheldReason::Locate(LocateReason::RelatedCompetingDeclarations));
        }
    }
    if package::selected_relationship_ids_compete(rp, matches_kind) || crate::part_identity_competes(pkg, target) {
        return RoleRecord::withheld(None, Stage::Locate, WithheldReason::Locate(LocateReason::RelatedCompetingDeclarations));
    }

    // Bind the selected entry once in Locate; preserve fix2's Type-before-missing note priority
    // when a dangling target also lacks a canonical content type.
    let located_entry = match entry_by_name(pkg, target) {
        Resolution::One(entry) => Some(entry),
        Resolution::Absent => None,
        Resolution::Unknown(reason) => {
            return RoleRecord::withheld(None, Stage::Locate, WithheldReason::Locate(LocateReason::EntryResolution(reason)));
        }
        Resolution::Ambiguous(reason) => {
            return RoleRecord::withheld(None, Stage::Locate, WithheldReason::Locate(LocateReason::EntryResolution(reason)));
        }
    };

    let source = SourceIdentity {
        role: query.role,
        owner: query.owner,
        normalized_target: target,
        entry: located_entry,
        discovery_complete: entries_complete,
        loss: None,
    };

    if let Err(reason) = check_role_content_type(pkg, xml, &source, query.content_type) {
        return RoleRecord::withheld(source.stored_name(), Stage::Type, WithheldReason::Type(reason));
    }

    read_and_view_role(&source, xml, limits)
}

fn read_and_view_role(source: &SourceIdentity<'_>, xml: &XmlScan, limits: Limits) -> RoleRecord {
    let expected_owner = match source.role {
        Role::Main | Role::Custom => OwnerKind::Package,
        Role::Numbering => OwnerKind::MainPart,
    };
    if source.owner != expected_owner || !source.discovery_complete {
        return RoleRecord::withheld(source.stored_name(), Stage::Locate, WithheldReason::Locate(LocateReason::RelsIdentityUnestablished));
    }
    if let Some(loss) = source.loss {
        return RoleRecord::withheld(source.stored_name(), Stage::Locate, loss);
    }
    let Some(entry) = source.entry else {
        return RoleRecord::withheld(None, Stage::Locate, WithheldReason::Locate(LocateReason::RelatedPartMissing));
    };
    let stored_name = entry.name.clone();
    let read_err = match source.role {
        Role::Custom => ReadReason::CustomXmlIncomplete,
        Role::Numbering => ReadReason::NumberingXmlIncomplete,
        Role::Main => ReadReason::MainXmlIncomplete,
    };
    let Some(text) = crate::established_role_xml(xml, entry) else {
        return RoleRecord::withheld(Some(stored_name), Stage::Read, WithheldReason::Read(read_err));
    };
    let spec = match source.role {
        Role::Custom => RoleSpec {
            role: Role::Custom,
            root_ns: NS_CUSTOM_PROPS,
            root_local: b"Properties",
            item_ns: NS_CUSTOM_PROPS,
            item_local: b"property",
            protected_ns: CUSTOM_PROTECTED_NS,
        },
        Role::Numbering => RoleSpec {
            role: Role::Numbering,
            root_ns: NS_W,
            root_local: b"numbering",
            item_ns: NS_W,
            item_local: b"numPicBullet",
            protected_ns: NUMBERING_PROTECTED_NS,
        },
        Role::Main => return RoleRecord::established(Some(stored_name), PartView::empty()),
    };
    let mut guard = ParseGuard::new(limits.events, limits.depth);
    match walk_part_view(text, spec, &mut guard) {
        Ok(view) => RoleRecord::established(Some(stored_name), view),
        Err(failure) => RoleRecord::withheld(Some(stored_name), Stage::View, WithheldReason::View(source.role, failure)),
    }
}

/// Check that the document root element of `text` resolves to `{namespace}root` within the event
/// budget, rejecting unsupported, wrong, missing, or unresolved roots independently of glossary
/// selection.
fn has_supported_root(text: &str, namespace: &str, root: &str, guard: &mut ParseGuard) -> bool {
    observation_contract! {
        rules: "NUM-MARK-FINAL-PICTURE-BULLETS";
        collections: "type.Vec*1";
        scope: "document root element namespace and local name for a syntax-checked owner part";
        loss: "unresolved root namespace, missing root, or XML event budget";
        fallback: "return false so the caller withholds when the expected Transitional root cannot be established";
        package_loss: "independent";
    }

    let mut reader = XmlReader::new(text);
    let mut buf = Vec::new();
    while guard.tick() {
        let Ok(event) = reader.read_event_into(&mut buf) else { return false };
        match event {
            Event::Start(e) | Event::Empty(e) => {
                let (ns, local) = crate::xml::resolve_element(reader.resolver(), e.name());
                return matches!(ns, ResolveResult::Bound(Namespace(uri)) if uri == namespace.as_bytes()) && local.as_ref() == root.as_bytes();
            }
            Event::Eof => return false,
            _ => {}
        }
        buf.clear();
    }
    false
}

/// Bounded streaming matcher for XML Schema boolean literals (`1`, `0`, `true`, `false`)
/// with optional surrounding XML whitespace. Rejects overlong or internally split tokens
/// immediately without heap allocation.
#[derive(Clone, Copy, Default)]
struct BoolToken {
    buf: [u8; 5],
    len: usize,
    trailing_ws: bool,
}

impl BoolToken {
    fn push_char(&mut self, ch: char) -> Option<()> {
        if matches!(ch, ' ' | '\t' | '\r' | '\n') {
            if self.len > 0 {
                self.trailing_ws = true;
            }
            return Some(());
        }
        if self.trailing_ws || !ch.is_ascii() || self.len >= self.buf.len() {
            return None;
        }
        if let Some(slot) = self.buf.get_mut(self.len) {
            *slot = ch as u8;
            self.len += 1;
            Some(())
        } else {
            None
        }
    }

    fn push_str(&mut self, s: &str) -> Option<()> {
        for ch in s.chars() {
            self.push_char(ch)?;
        }
        Some(())
    }

    fn finish(&self) -> Option<bool> {
        match self.buf.get(..self.len) {
            Some(b"1" | b"true") => Some(true),
            Some(b"0" | b"false") => Some(false),
            _ => None,
        }
    }
}

/// ISO/IEC 29500-1:2008 §22.3.2.2 and A.6.3 non-boolean `CT_Property` variant-type local names.
fn is_recognized_non_bool_variant_type(local: &[u8]) -> bool {
    matches!(
        local,
        b"array"
            | b"blob"
            | b"bstr"
            | b"cf"
            | b"clsid"
            | b"cy"
            | b"date"
            | b"decimal"
            | b"empty"
            | b"error"
            | b"filetime"
            | b"i1"
            | b"i2"
            | b"i4"
            | b"i8"
            | b"int"
            | b"lpstr"
            | b"lpwstr"
            | b"null"
            | b"oblob"
            | b"ostorage"
            | b"ostream"
            | b"r4"
            | b"r8"
            | b"storage"
            | b"stream"
            | b"ui1"
            | b"ui2"
            | b"ui4"
            | b"ui8"
            | b"uint"
            | b"vector"
            | b"vstream"
    )
}

/// Normalized event stream delivered by the single character adapter (D§3.4 / Invariant 3).
/// No downstream code can distinguish plain text, CDATA, numeric character references, or
/// predefined XML entities, nor observe comments or processing instructions.
enum ViewEvent<'a> {
    Start(&'a BytesStart<'a>),
    Empty(&'a BytesStart<'a>),
    End,
    Chars(&'a str),
    UnreadableChars,
    Eof,
}

fn adapt_event<'a>(event: &'a Event<'a>, char_buf: &'a mut [u8; 4]) -> Option<ViewEvent<'a>> {
    match event {
        Event::Start(e) => Some(ViewEvent::Start(e)),
        Event::Empty(e) => Some(ViewEvent::Empty(e)),
        Event::End(_) => Some(ViewEvent::End),
        Event::Eof => Some(ViewEvent::Eof),
        Event::Text(t) => match std::str::from_utf8(t.as_ref()) {
            Ok(s) => Some(ViewEvent::Chars(s)),
            Err(_) => Some(ViewEvent::UnreadableChars),
        },
        Event::CData(c) => match std::str::from_utf8(c.as_ref()) {
            Ok(s) => Some(ViewEvent::Chars(s)),
            Err(_) => Some(ViewEvent::UnreadableChars),
        },
        Event::GeneralRef(r) => {
            let predefined = match r.as_ref() {
                b"lt" => Some("<"),
                b"gt" => Some(">"),
                b"amp" => Some("&"),
                b"apos" => Some("'"),
                b"quot" => Some("\""),
                _ => None,
            };
            if let Some(s) = predefined {
                return Some(ViewEvent::Chars(s));
            }
            if let Ok(Some(ch)) = r.resolve_char_ref()
                && craft_xml::is_xml_char(ch)
            {
                return Some(ViewEvent::Chars(ch.encode_utf8(char_buf)));
            }
            Some(ViewEvent::UnreadableChars)
        }
        Event::Comment(_) | Event::PI(_) | Event::Decl(_) | Event::DocType(_) => None,
    }
}

/// Resolve a prefix to its bound namespace URI without heap allocation or URI copying.
fn resolve_prefix_uri<'a>(namespaces: &'a NamespaceResolver, prefix: &str) -> Option<&'a [u8]> {
    let raw = prefix.as_bytes();
    let len = raw.len();
    if len > MAX_ROOT_IGNORABLE_BYTES {
        return None;
    }
    let mut qname = [0u8; MAX_ROOT_IGNORABLE_BYTES + 2];
    let head = qname.get_mut(..len)?;
    head.copy_from_slice(raw);
    *qname.get_mut(len)? = b':';
    *qname.get_mut(len + 1)? = b'_';
    let slice = qname.get(..len + 2)?;
    match namespaces.resolve_attribute(QName(slice)).0 {
        ResolveResult::Bound(Namespace(ns)) if !ns.is_empty() => Some(ns),
        _ => None,
    }
}

/// Check a root `mc:Ignorable` attribute against byte/prefix limits, NCName syntax, prefix
/// binding, and protected namespaces without copying any namespace URI (D§6 / E8 / E12).
fn root_ignorable_settled(attr: &Attribute<'_>, namespaces: &NamespaceResolver, protected: &[&str]) -> bool {
    if attr.value.len() > MAX_ROOT_IGNORABLE_BYTES {
        return false;
    }
    let Some(val) = crate::xml::attr_value(attr) else {
        return false;
    };
    let Some(operative) = val.operative() else {
        return false;
    };
    let mut count = 0usize;
    for prefix in operative.split([' ', '\t', '\r', '\n']).filter(|p| !p.is_empty()) {
        count += 1;
        if count > MAX_ROOT_IGNORABLE_PREFIXES {
            return false;
        }
        if prefix == "xmlns" || !scan::is_xml_ncname(prefix) {
            return false;
        }
        let Some(uri) = resolve_prefix_uri(namespaces, prefix) else {
            return false;
        };
        if protected.iter().any(|&p| uri == p.as_bytes()) {
            return false;
        }
    }
    true
}

/// Whether any non-declaration attribute on an element below the root belongs to `NS_MC` or has an
/// unresolved namespace prefix (E7 / S-2).
fn element_has_mce_attr(attrs: &[Attribute<'_>], namespaces: &NamespaceResolver) -> bool {
    attrs.iter().any(|attr| {
        if attr.key.as_namespace_binding().is_some() {
            return false;
        }
        match namespaces.resolve_attribute(attr.key).0 {
            ResolveResult::Bound(Namespace(ns)) => ns == NS_MC.as_bytes(),
            ResolveResult::Unknown(_) => true,
            ResolveResult::Unbound => false,
        }
    })
}

#[derive(Clone, Copy)]
struct RoleSpec {
    role: Role,
    root_ns: &'static str,
    root_local: &'static [u8],
    item_ns: &'static str,
    item_local: &'static [u8],
    protected_ns: &'static [&'static str],
}

#[derive(Clone, Copy)]
enum ItemKind {
    NotItem,
    Bullet,
    Flag(bool),
    UnreadablePropName,
}

#[derive(Clone, Copy)]
enum PropValState {
    Waiting,
    InBool(BoolToken, bool),
    BoolDone(Option<bool>),
    NonBool,
    UnrecognizedType(BoundedName),
    Invalid,
}

#[derive(Clone, Copy)]
struct OpenDirectItem {
    exact_name: bool,
    val_state: PropValState,
    mce_inside: Option<BoundedName>,
}

struct OpenElem<'a> {
    level: usize,
    ns_res: ResolveResult<'a>,
    local_bytes: &'a [u8],
    qname: BoundedName,
    opens: bool,
    has_mce: bool,
    item_kind: ItemKind,
}

fn next_flag_value_state(current: PropValState, elem: &OpenElem<'_>) -> PropValState {
    match current {
        PropValState::Waiting => {
            if elem.has_mce || matches!(elem.ns_res, ResolveResult::Unknown(_)) {
                PropValState::Invalid
            } else if matches!(elem.ns_res, ResolveResult::Bound(Namespace(ns)) if ns == NS_VARIANT_TYPES.as_bytes()) && elem.local_bytes == b"bool" {
                if elem.opens { PropValState::InBool(BoolToken::default(), true) } else { PropValState::Invalid }
            } else if matches!(elem.ns_res, ResolveResult::Bound(Namespace(ns)) if ns == NS_VARIANT_TYPES.as_bytes())
                && is_recognized_non_bool_variant_type(elem.local_bytes)
            {
                PropValState::NonBool
            } else {
                PropValState::UnrecognizedType(elem.qname)
            }
        }
        _ => PropValState::Invalid,
    }
}

fn finish_flag_reading(exact_name: bool, state: PropValState) -> (FlagReading, BoundedName) {
    match state {
        PropValState::BoolDone(Some(true)) => {
            if exact_name {
                (FlagReading::True, BoundedName::empty())
            } else {
                (FlagReading::Unreadable(FlagUnreadable::CaseVariantTrue), BoundedName::empty())
            }
        }
        PropValState::BoolDone(Some(false)) => (FlagReading::False, BoundedName::empty()),
        PropValState::NonBool => (FlagReading::False, BoundedName::empty()),
        PropValState::UnrecognizedType(name) => (FlagReading::Unreadable(FlagUnreadable::UnrecognizedType), name),
        PropValState::Waiting | PropValState::InBool(..) | PropValState::BoolDone(None) | PropValState::Invalid => {
            (FlagReading::Unreadable(FlagUnreadable::InvalidValue), BoundedName::empty())
        }
    }
}

/// Shared single-pass View walker for Custom Properties and Numbering (D§3.4 / E7 / E8 / E12 / E13).
struct ViewWalker {
    spec: RoleSpec,
    depth: usize,
    root_seen: bool,
    root_unsettled: bool,
    ancestors: Vec<BoundedName>,
    direct: Count,
    undecided: Count,
    value: FlagReading,
    value_site: BoundedName,
    first_undecided: Option<(UndecidedCause, BoundedName)>,
    external_mce: Option<BoundedName>,
    open_direct: Option<OpenDirectItem>,
}

impl ViewWalker {
    fn new(spec: RoleSpec) -> Self {
        observation_contract! {
            rules: "-";
            collections: "type.Vec*1";
            scope: "bounded live ancestor stack (<= 512 entries) and constant-size view accumulators for one role part";
            loss: "depth/event budget exhaustion, wrong or unresolved root, unresolved item namespace, or malformed XML";
            fallback: "fail closed via ViewFailure without structural exclusions";
            package_loss: "independent";
        }

        Self {
            spec,
            depth: 0,
            root_seen: false,
            root_unsettled: false,
            ancestors: Vec::new(),
            direct: Count::Zero,
            undecided: Count::Zero,
            value: FlagReading::None,
            value_site: BoundedName::empty(),
            first_undecided: None,
            external_mce: None,
            open_direct: None,
        }
    }

    fn record_undecided(&mut self, cause: UndecidedCause, site: BoundedName) {
        self.undecided = self.undecided.inc();
        if self.first_undecided.is_none() {
            self.first_undecided = Some((cause, site));
        }
    }

    fn record_external_mce(&mut self, site: BoundedName) {
        if self.external_mce.is_none() {
            self.external_mce = Some(site);
        }
    }

    fn visit(&mut self, event: ViewEvent<'_>, namespaces: &NamespaceResolver) -> Result<(), ViewFailure> {
        match event {
            ViewEvent::Start(e) => self.on_open(e, namespaces, true),
            ViewEvent::Empty(e) => self.on_open(e, namespaces, false),
            ViewEvent::Chars(s) => {
                self.on_chars(s);
                Ok(())
            }
            ViewEvent::UnreadableChars => {
                self.on_unreadable_chars();
                Ok(())
            }
            ViewEvent::End => self.on_end(),
            ViewEvent::Eof => Ok(()),
        }
    }

    fn on_open(&mut self, e: &BytesStart<'_>, namespaces: &NamespaceResolver, opens: bool) -> Result<(), ViewFailure> {
        observation_contract! {
            rules: "-";
            collections: "field.ancestors*1";
            scope: "element dispatch and bounded ancestor tracking for one role part view";
            loss: "wrong or unresolved root, unresolved item namespace, malformed attributes, or unsettled Markup Compatibility context";
            fallback: "classify non-direct or MCE-affected items as undecided and never skip subtrees";
            package_loss: "independent";
        }

        let level = self.depth + 1;
        let qname = BoundedName::from_qname(e.name().as_ref());
        let (ns_res, local) = crate::xml::resolve_element(namespaces, e.name());
        let local_bytes = local.as_ref();
        let attrs = scan::attrs_of(e).ok_or(ViewFailure::MalformedXml)?;

        if level == 1 {
            self.on_open_root(&attrs, namespaces, &ns_res, local_bytes)?;
        } else {
            // D§3.4 rule 5: an element with an item's local name whose namespace cannot be resolved
            // withholds the part.
            if local_bytes == self.spec.item_local && matches!(ns_res, ResolveResult::Unknown(_)) {
                return Err(ViewFailure::UnresolvedItemNamespace);
            }
            let is_mce_elem = matches!(ns_res, ResolveResult::Bound(Namespace(ns)) if ns == NS_MC.as_bytes())
                || (local_bytes == b"AlternateContent" && matches!(ns_res, ResolveResult::Unknown(_)));
            let has_mce = is_mce_elem || element_has_mce_attr(&attrs, namespaces);
            let item_kind = self.classify_item(&ns_res, local_bytes, &attrs);
            let elem = OpenElem { level, ns_res, local_bytes, qname, opens, has_mce, item_kind };
            if self.open_direct.is_some() {
                self.on_open_inside_direct(&elem);
            } else if level == 2 {
                self.on_open_direct_level(qname, opens, has_mce, item_kind);
            } else {
                self.on_open_nested(qname, has_mce, item_kind);
            }
        }

        if opens {
            self.ancestors.push(qname);
            self.depth += 1;
        }
        Ok(())
    }

    fn on_open_root(
        &mut self,
        attrs: &[Attribute<'_>],
        namespaces: &NamespaceResolver,
        ns_res: &ResolveResult<'_>,
        local_bytes: &[u8],
    ) -> Result<(), ViewFailure> {
        if self.root_seen {
            return Err(ViewFailure::WrongOrUnresolvedRoot);
        }
        let root_ok =
            matches!(ns_res, ResolveResult::Bound(Namespace(ns)) if *ns == self.spec.root_ns.as_bytes()) && local_bytes == self.spec.root_local;
        if !root_ok {
            return Err(ViewFailure::WrongOrUnresolvedRoot);
        }
        self.root_seen = true;
        let mut saw_ignorable = false;
        for attr in attrs {
            if attr.key.as_namespace_binding().is_some() {
                continue;
            }
            match namespaces.resolve_attribute(attr.key).0 {
                ResolveResult::Bound(Namespace(ns)) if ns == NS_MC.as_bytes() => {
                    if attr.key.local_name().as_ref() == b"Ignorable" && !saw_ignorable {
                        saw_ignorable = true;
                        if !root_ignorable_settled(attr, namespaces, self.spec.protected_ns) {
                            self.root_unsettled = true;
                        }
                    } else {
                        self.root_unsettled = true;
                    }
                }
                ResolveResult::Unknown(_) => {
                    self.root_unsettled = true;
                }
                ResolveResult::Bound(_) | ResolveResult::Unbound => {}
            }
        }
        Ok(())
    }

    fn classify_item(&self, ns_res: &ResolveResult<'_>, local_bytes: &[u8], attrs: &[Attribute<'_>]) -> ItemKind {
        let is_item =
            matches!(ns_res, ResolveResult::Bound(Namespace(ns)) if *ns == self.spec.item_ns.as_bytes()) && local_bytes == self.spec.item_local;
        if !is_item {
            return ItemKind::NotItem;
        }
        match self.spec.role {
            Role::Numbering => ItemKind::Bullet,
            Role::Custom => match scan::attr_plain_value(attrs, b"name").and_then(AttrValue::into_operative) {
                None => ItemKind::UnreadablePropName,
                Some(name) if name.eq_ignore_ascii_case("_MarkAsFinal") => ItemKind::Flag(name == "_MarkAsFinal"),
                Some(_) => ItemKind::NotItem,
            },
            Role::Main => ItemKind::NotItem,
        }
    }

    fn current_parent(&self) -> BoundedName {
        observation_contract! {
            rules: "-";
            collections: "field.ancestors*1";
            scope: "read top of bounded ancestor stack for site diagnostics";
            loss: "none";
            fallback: "return empty bounded name if stack is empty";
            package_loss: "independent";
        }

        self.ancestors.last().copied().unwrap_or_else(BoundedName::empty)
    }

    fn record_nested_item(&mut self, item_kind: ItemKind) {
        match item_kind {
            ItemKind::Bullet | ItemKind::Flag(_) => {
                if self.root_unsettled {
                    self.record_undecided(UndecidedCause::UnsettledRoot, BoundedName::empty());
                } else {
                    self.record_undecided(UndecidedCause::NestedItem, self.current_parent());
                }
            }
            ItemKind::UnreadablePropName => {
                if self.root_unsettled {
                    self.record_undecided(UndecidedCause::UnsettledRoot, BoundedName::empty());
                } else {
                    self.record_undecided(UndecidedCause::MissingOrUnreadablePropertyName, self.current_parent());
                }
            }
            ItemKind::NotItem => {}
        }
    }

    fn on_open_inside_direct(&mut self, elem: &OpenElem<'_>) {
        let Some(mut open) = self.open_direct else { return };
        if elem.has_mce && open.mce_inside.is_none() {
            open.mce_inside = Some(elem.qname);
        }
        if self.spec.role == Role::Custom {
            if elem.level == 3 {
                open.val_state = next_flag_value_state(open.val_state, elem);
            } else if elem.level == 4
                && let PropValState::InBool(token, _) = open.val_state
            {
                open.val_state = PropValState::InBool(token, false);
            }
        }
        self.open_direct = Some(open);
        self.record_nested_item(elem.item_kind);
    }

    fn on_open_direct_level(&mut self, qname: BoundedName, opens: bool, has_mce: bool, item_kind: ItemKind) {
        match item_kind {
            ItemKind::Bullet => {
                if self.root_unsettled {
                    self.record_undecided(UndecidedCause::UnsettledRoot, BoundedName::empty());
                } else if opens {
                    let mce_inside = if has_mce { Some(qname) } else { None };
                    self.open_direct = Some(OpenDirectItem { exact_name: false, val_state: PropValState::Waiting, mce_inside });
                } else if has_mce {
                    self.record_undecided(UndecidedCause::UnsupportedMceOnOrInItem, qname);
                } else {
                    self.direct = self.direct.inc();
                }
            }
            ItemKind::Flag(exact_name) => {
                if self.root_unsettled {
                    self.record_undecided(UndecidedCause::UnsettledRoot, BoundedName::empty());
                } else if opens {
                    let mce_inside = if has_mce { Some(qname) } else { None };
                    self.open_direct = Some(OpenDirectItem { exact_name, val_state: PropValState::Waiting, mce_inside });
                } else if has_mce {
                    self.record_undecided(UndecidedCause::UnsupportedMceOnOrInItem, qname);
                } else {
                    self.direct = self.direct.inc();
                    if self.direct == Count::One {
                        self.value = FlagReading::Unreadable(FlagUnreadable::InvalidValue);
                    }
                }
            }
            ItemKind::UnreadablePropName => {
                if has_mce {
                    self.record_external_mce(qname);
                }
                self.record_nested_item(item_kind);
            }
            ItemKind::NotItem => {
                if has_mce {
                    self.record_external_mce(qname);
                }
            }
        }
    }

    fn on_open_nested(&mut self, qname: BoundedName, has_mce: bool, item_kind: ItemKind) {
        if has_mce {
            self.record_external_mce(qname);
        }
        self.record_nested_item(item_kind);
    }

    fn on_chars(&mut self, s: &str) {
        if self.spec.role != Role::Custom {
            return;
        }
        let Some(mut open) = self.open_direct else { return };
        if self.depth == 2 {
            if !s.chars().all(|ch| matches!(ch, ' ' | '\t' | '\r' | '\n')) {
                open.val_state = PropValState::Invalid;
            }
        } else if self.depth == 3
            && let PropValState::InBool(mut token, valid) = open.val_state
        {
            let next_valid = valid && token.push_str(s).is_some();
            open.val_state = PropValState::InBool(token, next_valid);
        }
        self.open_direct = Some(open);
    }

    fn on_unreadable_chars(&mut self) {
        if self.spec.role != Role::Custom {
            return;
        }
        let Some(mut open) = self.open_direct else { return };
        if self.depth == 2 {
            open.val_state = PropValState::Invalid;
        } else if self.depth == 3
            && let PropValState::InBool(token, _) = open.val_state
        {
            open.val_state = PropValState::InBool(token, false);
        }
        self.open_direct = Some(open);
    }

    fn on_end(&mut self) -> Result<(), ViewFailure> {
        observation_contract! {
            rules: "-";
            collections: "field.ancestors*1";
            scope: "closing-tag fold for one role part view";
            loss: "unbalanced element stack";
            fallback: "fail closed on underflow";
            package_loss: "independent";
        }

        self.depth = self.depth.checked_sub(1).ok_or(ViewFailure::IncompleteOrUnbalanced)?;
        self.ancestors.pop();
        if self.depth == 2
            && self.spec.role == Role::Custom
            && let Some(mut open) = self.open_direct
        {
            if let PropValState::InBool(token, valid) = open.val_state {
                open.val_state = PropValState::BoolDone(if valid { token.finish() } else { None });
            }
            self.open_direct = Some(open);
        } else if self.depth == 1
            && let Some(open) = self.open_direct.take()
        {
            if let Some(site) = open.mce_inside {
                self.record_undecided(UndecidedCause::UnsupportedMceOnOrInItem, site);
            } else {
                self.direct = self.direct.inc();
                if self.spec.role == Role::Custom && self.direct == Count::One {
                    let (value, value_site) = finish_flag_reading(open.exact_name, open.val_state);
                    self.value = value;
                    self.value_site = value_site;
                }
            }
        }
        Ok(())
    }

    fn finish(self) -> Result<PartView, ViewFailure> {
        if !self.root_seen || self.depth != 0 || self.open_direct.is_some() {
            return Err(ViewFailure::IncompleteOrUnbalanced);
        }
        let mut direct = self.direct;
        let mut undecided = self.undecided;
        let mut undecided_info = self.first_undecided;
        // Apply E7 once the entire walk finishes, because unsupported MCE context can follow
        // the direct items it demotes.
        if let Some(site) = self.external_mce
            && direct != Count::Zero
        {
            let had_threshold_direct = direct == Count::TwoOrMore;
            undecided = undecided.add(direct);
            direct = Count::Zero;
            if undecided_info.is_none() || had_threshold_direct {
                undecided_info = Some((UndecidedCause::UnsupportedMceContext, site));
            }
        }
        let (undecided_cause, site) = match undecided_info {
            Some((cause, site)) => (Some(cause), site),
            None => (None, self.value_site),
        };
        Ok(PartView { direct, undecided, value: self.value, undecided_cause, site })
    }
}

/// Complete, bounded View walk for a Custom Properties or Numbering part.
/// Charges event and depth budgets before consumption, including prolog events, `Event::DocType`,
/// and `Event::Empty` depth (E12 / E13).
fn walk_part_view(text: &str, spec: RoleSpec, guard: &mut ParseGuard) -> Result<PartView, ViewFailure> {
    let mut events_read = 0usize;
    walk_part_view_inner(text, spec, guard, &mut events_read)
}

fn walk_part_view_inner(text: &str, spec: RoleSpec, guard: &mut ParseGuard, events_read: &mut usize) -> Result<PartView, ViewFailure> {
    observation_contract! {
        rules: "NUM-MARK-FINAL-PICTURE-BULLETS";
        collections: "type.Vec*1";
        scope: "complete namespace-aware View traversal of the selected Custom Properties or Numbering part with prolog DOCTYPE detection folded into the charged walk";
        loss: "wrong or unresolved root, unsupported entity expansion, unresolved item namespace, XML event/depth exhaustion (including Empty), or unreadable event";
        fallback: "fail closed via ViewFailure; a prefix never yields a PartView or structural exclusion";
        package_loss: "independent";
    }

    let mut reader = XmlReader::new(text);
    let mut buf = Vec::new();
    let mut walker = ViewWalker::new(spec);
    let mut in_prolog = true;
    while guard.tick() {
        let at = usize::try_from(reader.buffer_position()).map_err(|_| ViewFailure::MalformedXml)?;
        *events_read += 1;
        let event = reader.read_event_into(&mut buf).map_err(|_| ViewFailure::MalformedXml)?;
        if in_prolog {
            match &event {
                Event::Decl(_) | Event::Comment(_) | Event::PI(_) | Event::Text(_) => {}
                Event::DocType(decl) => {
                    in_prolog = false;
                    if matches!(text.as_bytes().get(at..).and_then(|s| s.strip_prefix(b"<!DOCTYPE")), Some([b' ' | b'\t' | b'\r' | b'\n', ..])) {
                        let end = usize::try_from(reader.buffer_position()).map_err(|_| ViewFailure::MalformedXml)?;
                        let expanded = scan::expand_content_entities_after_doctype(text, decl.as_ref(), at, end)
                            .ok_or(ViewFailure::EntityExpansionUnsupported)?;
                        return walk_part_view_tail(&expanded, walker, guard, events_read);
                    }
                }
                _ => in_prolog = false,
            }
        }
        if step_view_event(&event, reader.resolver(), &mut walker, guard)? {
            return walker.finish();
        }
        buf.clear();
    }
    Err(ViewFailure::EventBudget)
}

fn walk_part_view_tail(text: &str, mut walker: ViewWalker, guard: &mut ParseGuard, events_read: &mut usize) -> Result<PartView, ViewFailure> {
    observation_contract! {
        rules: "NUM-MARK-FINAL-PICTURE-BULLETS";
        collections: "type.Vec*1";
        scope: "post-DOCTYPE expanded tail traversal continuing the same charged View walk and ParseGuard";
        loss: "wrong or unresolved root, unresolved item namespace, XML event/depth exhaustion (including Empty), or unreadable event";
        fallback: "fail closed via ViewFailure; a prefix never yields a PartView or structural exclusion";
        package_loss: "independent";
    }

    let mut reader = XmlReader::new(text);
    let mut buf = Vec::new();
    while guard.tick() {
        *events_read += 1;
        let event = reader.read_event_into(&mut buf).map_err(|_| ViewFailure::MalformedXml)?;
        if step_view_event(&event, reader.resolver(), &mut walker, guard)? {
            return walker.finish();
        }
        buf.clear();
    }
    Err(ViewFailure::EventBudget)
}

fn step_view_event(event: &Event<'_>, namespaces: &NamespaceResolver, walker: &mut ViewWalker, guard: &mut ParseGuard) -> Result<bool, ViewFailure> {
    let is_start = matches!(event, Event::Start(_));
    let is_empty = matches!(event, Event::Empty(_));
    let is_end = matches!(event, Event::End(_));
    if (is_start || is_empty) && !guard.enter() {
        return Err(ViewFailure::DepthBudget);
    }
    let mut char_buf = [0u8; 4];
    if let Some(adapted) = adapt_event(event, &mut char_buf) {
        let is_eof = matches!(adapted, ViewEvent::Eof);
        walker.visit(adapted, namespaces)?;
        if is_eof {
            return Ok(true);
        }
    }
    if is_empty || is_end {
        guard.leave();
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Limits, Verdict, validate_bytes_limited};

    #[test]
    fn part_view_is_constant_size() {
        // PartView carries no heap allocations (only Copy scalars and bounded inline site names).
        assert!(std::mem::size_of::<PartView>() <= 256);
    }

    #[test]
    fn view_event_budget_exhaustion_withholds_without_structural_exclusion() {
        let xml = format!(r#"<w:numbering xmlns:w="{NS_W}"><w:numPicBullet w:numPicBulletId="0"/></w:numbering>"#);
        let spec = RoleSpec {
            role: Role::Numbering,
            root_ns: NS_W,
            root_local: b"numbering",
            item_ns: NS_W,
            item_local: b"numPicBullet",
            protected_ns: NUMBERING_PROTECTED_NS,
        };
        // Complete walk sees 1 bullet -> direct=One, undecided=Zero.
        let mut full_guard = ParseGuard::new(100, 512);
        let ok = walk_part_view(&xml, spec, &mut full_guard);
        assert!(matches!(ok, Ok(view) if view.direct == Count::One && view.undecided == Count::Zero));

        // Exhausting event budget mid-walk returns ViewFailure::EventBudget (no structural exclusion).
        let mut tight_guard = ParseGuard::new(2, 512);
        assert!(matches!(walk_part_view(&xml, spec, &mut tight_guard), Err(ViewFailure::EventBudget)));
    }

    #[test]
    fn entity_cap_4096_distinct_retained_names_unchanged() {
        use std::fmt::Write;
        let spec = RoleSpec {
            role: Role::Numbering,
            root_ns: NS_W,
            root_local: b"numbering",
            item_ns: NS_W,
            item_local: b"numPicBullet",
            protected_ns: NUMBERING_PROTECTED_NS,
        };

        // 4,096 distinct retained entity names (with repeated declarations before reaching 4,096) succeeds.
        let mut dtd_ok = String::from("<!DOCTYPE w:numbering [");
        for i in 0..4_095usize {
            let _ = write!(dtd_ok, r#"<!ENTITY e{i} "v">"#);
        }
        // Repeating already-declared names while count < 4,096 does not increment the distinct count.
        for _ in 0..10 {
            dtd_ok.push_str(r#"<!ENTITY e0 "v">"#);
        }
        dtd_ok.push_str(r#"<!ENTITY e4095 "v">]>"#);
        let xml_ok = format!(r#"{dtd_ok}<w:numbering xmlns:w="{NS_W}"><w:numPicBullet/><w:numPicBullet/></w:numbering>"#);
        let mut guard_ok = ParseGuard::new(100_000, 512);
        let view_ok = walk_part_view(&xml_ok, spec, &mut guard_ok);
        assert!(matches!(view_ok, Ok(view) if view.direct == Count::TwoOrMore));

        // Once 4,096 distinct names are held, any further declaration (even a repeat) withholds.
        let dtd_over = dtd_ok.replacen("]>", r#"<!ENTITY e0 "v">]>"#, 1);
        let xml_over = format!(r#"{dtd_over}<w:numbering xmlns:w="{NS_W}"><w:numPicBullet/><w:numPicBullet/></w:numbering>"#);
        let mut guard_over = ParseGuard::new(100_000, 512);
        assert!(matches!(walk_part_view(&xml_over, spec, &mut guard_over), Err(ViewFailure::EntityExpansionUnsupported)));
    }

    #[test]
    fn note_budget_truncation_preserves_marker_and_incomplete() -> Result<(), Box<dyn std::error::Error>> {
        let s1 = include_bytes!("../corpus/calibration/30-markfinal-2bullets.docx");
        // Inject a malformed AlternateContent into S1 so both the general scan note and our
        // rule-specific note attempt to record, while notes budget is 1.
        let mut cursor = std::io::Cursor::new(s1.as_slice());
        let mut zip_in = zip::ZipArchive::new(&mut cursor)?;
        let mut out_buf = std::io::Cursor::new(Vec::new());
        let mut replaced = false;
        {
            let mut zip_out = zip::ZipWriter::new(&mut out_buf);
            for i in 0..zip_in.len() {
                let mut entry = zip_in.by_index(i)?;
                let mut data = Vec::new();
                std::io::Read::read_to_end(&mut entry, &mut data)?;
                if entry.name() == "word/numbering.xml" {
                    let text = String::from_utf8(data)?;
                    assert!(text.contains("</w:numbering>"), "S1 word/numbering.xml must contain closing </w:numbering>");
                    let updated = text.replacen("</w:numbering>", "<mc:AlternateContent>A<mc:Fallback/></mc:AlternateContent></w:numbering>", 1);
                    assert_ne!(updated, text, "expected malformed AlternateContent replacement in word/numbering.xml");
                    data = updated.into_bytes();
                    replaced = true;
                }
                let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
                zip_out.start_file(entry.name(), opts)?;
                std::io::Write::write_all(&mut zip_out, &data)?;
            }
            zip_out.finish()?;
        }
        assert!(replaced, "S1 fixture must contain word/numbering.xml");
        let report = validate_bytes_limited(&out_buf.into_inner(), Limits { notes: 1, ..Limits::default() });
        assert_eq!(report.verdict, Verdict::Incomplete);
        assert!(!report.checks_run.contains(&"NUM-MARK-FINAL-PICTURE-BULLETS"));
        assert_eq!(report.coverage_notes, vec!["coverage-note budget exhausted; additional explanations omitted"]);
        Ok(())
    }

    #[test]
    fn root_ignorable_rejects_unbound_xmlns_and_invalid_ncname_at_view_layer() {
        let spec = RoleSpec {
            role: Role::Numbering,
            root_ns: NS_W,
            root_local: b"numbering",
            item_ns: NS_W,
            item_local: b"numPicBullet",
            protected_ns: NUMBERING_PROTECTED_NS,
        };
        for ignorable in ["unbound", "xmlns", "1bad"] {
            let xml = format!(
                r#"<w:numbering xmlns:w="{NS_W}" xmlns:mc="{NS_MC}" mc:Ignorable="{ignorable}"><w:numPicBullet/><w:numPicBullet/></w:numbering>"#
            );
            let mut guard = ParseGuard::new(100, 512);
            let view = walk_part_view(&xml, spec, &mut guard);
            assert!(
                matches!(
                    view,
                    Ok(v) if v.direct == Count::Zero && v.undecided == Count::TwoOrMore && matches!(v.undecided_cause, Some(UndecidedCause::UnsettledRoot))
                ),
                "ignorable={ignorable}"
            );
        }
    }

    fn assert_prolog_budget_charged_for_role(spec: RoleSpec, body: &str, ext_dtd: &str, ok_dtd: &str) {
        let long_comments = "<!--x-->".repeat(5_000);

        // 1. Long comment prefix without DOCTYPE, with external DOCTYPE, and with internal-entity
        // DOCTYPE against a small guard (10): each stops on EventBudget at read 10 and never scans
        // ahead to EntityExpansionUnsupported.
        for mid in ["", ext_dtd, ok_dtd] {
            let xml = format!(r#"<?xml version="1.0"?>{long_comments}{mid}{body}"#);
            let mut guard = ParseGuard::new(10, 512);
            let mut reads = 0usize;
            assert!(matches!(walk_part_view_inner(&xml, spec, &mut guard, &mut reads), Err(ViewFailure::EventBudget)));
            assert_eq!(reads, 10);
            assert_eq!(guard.events_charged(), 10);
        }

        // 2. Exact boundary at DOCTYPE: 9 comments + external DOCTYPE with guard 10 reaches
        // DOCTYPE on event 10 -> EntityExpansionUnsupported; 10 comments exhausts before DOCTYPE.
        let boundary_hit = format!("{}{ext_dtd}{body}", "<!--x-->".repeat(9));
        let mut guard = ParseGuard::new(10, 512);
        let mut reads = 0usize;
        assert!(matches!(walk_part_view_inner(&boundary_hit, spec, &mut guard, &mut reads), Err(ViewFailure::EntityExpansionUnsupported)));
        assert_eq!(reads, 10);
        assert_eq!(guard.events_charged(), 10);

        let boundary_miss = format!("{}{ext_dtd}{body}", "<!--x-->".repeat(10));
        let mut guard = ParseGuard::new(10, 512);
        let mut reads = 0usize;
        assert!(matches!(walk_part_view_inner(&boundary_miss, spec, &mut guard, &mut reads), Err(ViewFailure::EventBudget)));
        assert_eq!(reads, 10);
        assert_eq!(guard.events_charged(), 10);

        // 3. Moderate comment prefix (50) with and without DOCTYPE under sufficient guard:
        // prolog comments are read once, never double-scanned, and reads == events_charged.
        let fifty_comments = "<!--x-->".repeat(50);
        for (mid, max_expected_reads) in [("", 70usize), (ok_dtd, 71usize)] {
            let xml = format!("{fifty_comments}{mid}{body}");
            let mut guard = ParseGuard::new(200, 512);
            let mut reads = 0usize;
            assert!(walk_part_view_inner(&xml, spec, &mut guard, &mut reads).is_ok());
            assert_eq!(reads, guard.events_charged());
            assert!(reads <= max_expected_reads);
        }
    }

    #[test]
    fn prolog_reads_are_charged_before_consumption_with_and_without_doctype() {
        let num_spec = RoleSpec {
            role: Role::Numbering,
            root_ns: NS_W,
            root_local: b"numbering",
            item_ns: NS_W,
            item_local: b"numPicBullet",
            protected_ns: NUMBERING_PROTECTED_NS,
        };
        let custom_spec = RoleSpec {
            role: Role::Custom,
            root_ns: NS_CUSTOM_PROPS,
            root_local: b"Properties",
            item_ns: NS_CUSTOM_PROPS,
            item_local: b"property",
            protected_ns: CUSTOM_PROTECTED_NS,
        };

        let num_body = format!(r#"<w:numbering xmlns:w="{NS_W}"><w:numPicBullet/><w:numPicBullet/></w:numbering>"#);
        let custom_body = format!(
            r#"<Properties xmlns="{NS_CUSTOM_PROPS}" xmlns:vt="{NS_VARIANT_TYPES}"><property fmtid="{{D5CDD505-2E9C-101B-9397-08002B2CF9AE}}" pid="2" name="_MarkAsFinal"><vt:bool>true</vt:bool></property></Properties>"#
        );

        assert_prolog_budget_charged_for_role(
            num_spec,
            &num_body,
            r#"<!DOCTYPE w:numbering SYSTEM "urn:external">"#,
            r#"<!DOCTYPE w:numbering [<!ENTITY b "<w:numPicBullet/>">]>"#,
        );
        assert_prolog_budget_charged_for_role(
            custom_spec,
            &custom_body,
            r#"<!DOCTYPE Properties SYSTEM "urn:external">"#,
            r#"<!DOCTYPE Properties [<!ENTITY t "true">]>"#,
        );

        // Main root probe (`has_supported_root`) also charges prolog comments before consumption.
        let main_xml = format!(r#"<?xml version="1.0"?>{}<w:document xmlns:w="{NS_W}"/>"#, "<!--x-->".repeat(5_000));
        let mut main_guard = ParseGuard::new(10, 512);
        assert!(!has_supported_root(&main_xml, NS_W, "document", &mut main_guard));
        assert_eq!(main_guard.events_charged(), 10);

        // Entity expansion after prolog comments still expands body entities cleanly on both roles.
        let expanded_num =
            format!(r#"<!--p--><!DOCTYPE w:numbering [<!ENTITY b "<w:numPicBullet/>">]><w:numbering xmlns:w="{NS_W}">&b;&b;</w:numbering>"#);
        let mut guard = ParseGuard::new(50, 512);
        let mut reads = 0usize;
        let view = walk_part_view_inner(&expanded_num, num_spec, &mut guard, &mut reads);
        assert!(matches!(view, Ok(v) if v.direct == Count::TwoOrMore && v.undecided == Count::Zero));
        assert_eq!(reads, guard.events_charged());

        let expanded_custom = format!(
            r#"<!--p--><!DOCTYPE Properties [<!ENTITY t "true">]><Properties xmlns="{NS_CUSTOM_PROPS}" xmlns:vt="{NS_VARIANT_TYPES}"><property fmtid="{{D5CDD505-2E9C-101B-9397-08002B2CF9AE}}" pid="2" name="_MarkAsFinal"><vt:bool>&t;</vt:bool></property></Properties>"#
        );
        let mut guard = ParseGuard::new(50, 512);
        let mut reads = 0usize;
        let view = walk_part_view_inner(&expanded_custom, custom_spec, &mut guard, &mut reads);
        assert!(matches!(view, Ok(v) if v.direct == Count::One && v.value == FlagReading::True));
        assert_eq!(reads, guard.events_charged());
    }

    #[test]
    fn bounded_name_truncates_at_80_unicode_characters() {
        // Review's discriminating case: 34 characters, 94 UTF-8 bytes (diverges after byte 80).
        let base_30 = format!("vt:{}", "界".repeat(30));
        let name_a = format!("{base_30}A");
        let name_b = format!("{base_30}B");
        assert!(name_a.len() > 80 && name_a.chars().count() == 34);
        let ba = BoundedName::from_qname(name_a.as_bytes());
        let bb = BoundedName::from_qname(name_b.as_bytes());
        assert_eq!(ba.to_string(), name_a);
        assert_eq!(bb.to_string(), name_b);
        assert!(ba != bb);

        // Exact 80-character boundary with 3-byte characters (238 bytes): char 80 distinguishes names.
        let prefix_79_3b = "界".repeat(79);
        let c80_a = format!("{prefix_79_3b}A");
        let c80_b = format!("{prefix_79_3b}B");
        assert_eq!(BoundedName::from_qname(c80_a.as_bytes()).to_string(), c80_a);
        assert_eq!(BoundedName::from_qname(c80_b.as_bytes()).to_string(), c80_b);
        assert!(BoundedName::from_qname(c80_a.as_bytes()) != BoundedName::from_qname(c80_b.as_bytes()));

        // Character 81 is truncated cleanly to 80 characters (240 UTF-8 bytes).
        let prefix_80_3b = "界".repeat(80);
        let c81_a = format!("{prefix_80_3b}A");
        let c81_b = format!("{prefix_80_3b}B");
        assert_eq!(BoundedName::from_qname(c81_a.as_bytes()).to_string(), prefix_80_3b);
        assert_eq!(BoundedName::from_qname(c81_b.as_bytes()).to_string(), prefix_80_3b);
        assert_eq!(BoundedName::from_qname(c81_a.as_bytes()).to_string().chars().count(), 80);

        // Exact 80-character boundary with 4-byte Unicode scalar values (317 bytes).
        let prefix_79_4b = "𠀀".repeat(79);
        let u80_a = format!("{prefix_79_4b}A");
        let u80_b = format!("{prefix_79_4b}B");
        assert_eq!(BoundedName::from_qname(u80_a.as_bytes()).to_string(), u80_a);
        assert_eq!(BoundedName::from_qname(u80_b.as_bytes()).to_string(), u80_b);
        assert!(BoundedName::from_qname(u80_a.as_bytes()) != BoundedName::from_qname(u80_b.as_bytes()));
    }
}
