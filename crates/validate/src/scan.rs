//! Streaming XML scan: well-formedness, namespace-prefix resolution, illegal XML characters,
//! markup-compatibility ignorable prefixes and `mc:AlternateContent` suppression, story-part
//! reference/id collection, structural checks and the small auxiliary parsers for numbering,
//! settings and the comment-threading parts.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use crate::xml::{AttrValue, XmlReader};
use quick_xml::events::attributes::Attribute;
use quick_xml::events::{BytesStart, Event};
use quick_xml::name::{Namespace, NamespaceError, NamespaceResolver, PrefixDeclaration, QName, ResolveResult};

use crate::observed::{CompleteSet, Completeness, Observed};
use crate::{Acc, NS_DS, NS_M, NS_MC, NS_R, NS_W, NS_W14, NS_W15, NS_W16CID, NS_WP};

/// Parsed numeric value; invalid spellings remain explicitly separate from valid keys.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum NumericKey {
    Valid(String),
    Invalid(String),
}

macro_rules! numeric_id {
    ($name:ident, $radix:literal) => {
        /// A schema numeric identity, parsed at extraction; raw spelling is diagnostic only.
        #[derive(Clone, Debug)]
        pub(crate) struct $name {
            key: NumericKey,
            raw: String,
        }
        impl $name {
            /// Parse without a machine-integer bound or allocation proportional to numeric value.
            fn parse(raw: String) -> Self {
                observation_contract! {
                    rules: "-";
                    collections: "field.bytes*1";
                    scope: "source-local bounded extraction; no implicit document owner";
                    loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
                    fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
                    package_loss: "independent";
                }

                let lexical = raw.trim_matches([' ', '\t', '\r', '\n']);
                let digits = if $radix == 10 { lexical.strip_prefix(['+', '-']).unwrap_or(lexical) } else { lexical };
                let valid = !digits.is_empty() && digits.bytes().all(|b| if $radix == 10 { b.is_ascii_digit() } else { b.is_ascii_hexdigit() });
                let key = if valid {
                    let digits = digits.trim_start_matches('0').to_ascii_lowercase();
                    NumericKey::Valid(if digits.is_empty() {
                        "0".into()
                    } else if $radix == 10 && lexical.starts_with('-') {
                        format!("-{digits}")
                    } else {
                        digits
                    })
                } else {
                    NumericKey::Invalid(raw.clone())
                };
                Self { key, raw }
            }
        }
        impl PartialEq for $name {
            fn eq(&self, other: &Self) -> bool {
                self.key == other.key
            }
        }
        impl Eq for $name {}
        impl PartialOrd for $name {
            fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
                Some(self.cmp(other))
            }
        }
        impl Ord for $name {
            fn cmp(&self, other: &Self) -> std::cmp::Ordering {
                self.key.cmp(&other.key)
            }
        }
        impl std::hash::Hash for $name {
            fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
                self.key.hash(state);
            }
        }
        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(&self.raw)
            }
        }
        impl From<String> for $name {
            fn from(raw: String) -> Self {
                Self::parse(raw)
            }
        }
        impl From<&str> for $name {
            fn from(raw: &str) -> Self {
                Self::parse(raw.into())
            }
        }
    };
}
numeric_id!(DecimalId, 10);
numeric_id!(HexId, 16);

impl DecimalId {
    /// Numeric zero is the remove-numbering sentinel, regardless of spelling or sign.
    pub(crate) fn is_zero(&self) -> bool {
        matches!(&self.key, NumericKey::Valid(v) if v == "0")
    }
}

impl HexId {
    /// ST_LongHexNumber range validation uses the already parsed identity.
    fn out_of_range(&self) -> bool {
        match &self.key {
            NumericKey::Valid(v) => u32::from_str_radix(v, 16).map_or(true, |n| n == 0 || n >= 0x8000_0000),
            NumericKey::Invalid(_) => true,
        }
    }
}

macro_rules! lexical_id {
    ($name:ident) => {
        /// A lexical identity: numeric-looking spellings deliberately remain distinct.
        #[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub(crate) struct $name(String);
        impl $name {
            /// The exact XML spelling, with no numeric normalization.
            pub(crate) fn as_str(&self) -> &str {
                &self.0
            }
        }
        impl From<String> for $name {
            fn from(raw: String) -> Self {
                Self(raw)
            }
        }
        impl From<&str> for $name {
            fn from(raw: &str) -> Self {
                Self(raw.into())
            }
        }
        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(&self.0)
            }
        }
        impl std::borrow::Borrow<str> for $name {
            fn borrow(&self) -> &str {
                &self.0
            }
        }
        impl std::ops::Deref for $name {
            type Target = str;
            fn deref(&self) -> &str {
                &self.0
            }
        }
    };
}
lexical_id!(RelId);
lexical_id!(StyleId);

/// A role is either established or explicitly conflicting; relationship order never chooses it.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub(crate) enum PartRole {
    #[default]
    Unknown,
    Main,
    Glossary,
    Story,
    Comments,
    Footnotes,
    Endnotes,
    Settings,
    Conflicting(u8),
}
impl PartRole {
    /// Classification evidence retained for monotone checks even when roles conflict.
    fn bits(self) -> u8 {
        match self {
            Self::Unknown => 0,
            Self::Main => 1,
            Self::Glossary => 2,
            Self::Story => 4,
            Self::Comments => 8,
            Self::Footnotes => 16,
            Self::Endnotes => 32,
            Self::Settings => 64,
            Self::Conflicting(bits) => bits,
        }
    }
    /// Merge all declarations, retaining a conflict instead of whichever was visited first.
    pub(crate) fn merge(self, other: Self) -> Self {
        if self == Self::Unknown {
            other
        } else if other == Self::Unknown || self == other {
            self
        } else {
            Self::Conflicting(self.bits() | other.bits())
        }
    }
    /// Conflicting evidence cannot establish complete definition absence.
    pub(crate) fn conflicting(self) -> bool {
        matches!(self, Self::Conflicting(_))
    }
    pub(crate) fn is_main(self) -> bool {
        self.bits() & 1 != 0
    }
    pub(crate) fn is_glossary(self) -> bool {
        self.bits() & 2 != 0
    }
    pub(crate) fn is_story(self) -> bool {
        self.bits() & 63 != 0
    }
    pub(crate) fn is_comments(self) -> bool {
        self.bits() & 8 != 0
    }
    pub(crate) fn is_footnotes(self) -> bool {
        self.bits() & 16 != 0
    }
    pub(crate) fn is_endnotes(self) -> bool {
        self.bits() & 32 != 0
    }
    pub(crate) fn is_settings(self) -> bool {
        self.bits() & 64 != 0
    }
}

/// Ids collected from the story parts, pooled document-wide.
#[derive(Clone, Default)]
pub(crate) struct StoryFacts {
    pub comment_defs: Observed<Vec<(DecimalId, String)>>,
    pub comment_refs: Observed<Vec<(DecimalId, String)>>,
    /// `w:commentRangeStart` occurrences across this part. A plain counter, not
    /// a pooled fact: 32k ranges must not consume the pooled fact budget.
    pub comment_range_starts: usize,
    /// `w:bookmarkStart` occurrences in this part (compat-count counter).
    pub bookmark_starts: usize,
    /// `w:permStart` occurrences in this part (compat-count counter).
    pub perm_starts: usize,
    /// `w:moveFromRangeStart` + `w:moveToRangeStart` occurrences in this part
    /// (compat-count counter).
    pub move_range_starts: usize,
    /// `w14:paraId` values on paragraphs in comments.xml (for `COMMENTEX-LINK`).
    pub comment_para_ids: Observed<Vec<(HexId, String)>>,
    pub docpr: Observed<Vec<(DecimalId, String)>>,
    pub bookmarks: Observed<Vec<(DecimalId, String)>>,
    pub revisions: Observed<Vec<(DecimalId, String)>>,
    pub footnote_refs: Observed<Vec<(DecimalId, String)>>,
    pub endnote_refs: Observed<Vec<(DecimalId, String)>>,
    pub footnote_defs: Observed<Vec<(DecimalId, String)>>,
    pub endnote_defs: Observed<Vec<(DecimalId, String)>>,
    pub header_refs: Observed<Vec<(RelId, String)>>,
    pub footer_refs: Observed<Vec<(RelId, String)>>,
    pub style_refs: Observed<Vec<(StyleId, String)>>,
    /// `w:numId/@w:val` values used by `w:numPr` in story parts (for `NUM-DANGLING`).
    pub num_ids: Observed<Vec<(DecimalId, String)>>,
}

/// One `r:id`/`r:embed`/`r:link` value found in a part, with the element identity needed to
/// verify typed references (an image element must resolve to an image relationship).
#[derive(Clone)]
pub(crate) struct RefFact {
    pub attr: String,
    pub value: RelId,
    /// The reference is the image target of an image element (`a:blip`, `v:imagedata`).
    pub image: bool,
    /// The image element is VML (`v:imagedata`), whose `r:id` may name a linked picture (an
    /// external image relationship) as well as an embedded one.
    pub vml: bool,
}

impl StoryFacts {
    /// A source loss affects only the collections extracted from that source.
    pub(crate) fn invalidate(&mut self, reason: &'static str) {
        observation_contract! {
            rules: "-";
            collections: "access.invalidate*1,field.comment_para_ids*1";
            scope: "source-local bounded extraction; no implicit document owner";
            loss: "source unavailable or malformed; XML event/depth budget; unexamined content entity replacement text; unresolvable DOCTYPE subset in content; conflicting part role; skipped mc:AlternateContent subtree";
            fallback: "invalidate all 14 story fact categories while retaining proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
            package_loss: "independent";
        }

        self.invalidate_except_comment_para_ids(reason);
        self.comment_para_ids.invalidate(reason);
    }
    /// Invalidate all story fact categories except `comment_para_ids`, which tracks unreadable
    /// `w14:paraId` values and unresolved `p` namespaces locally and is invalidated directly on
    /// malformation, budget stop, unexamined content entities, conflicting roles, or skipped content.
    pub(crate) fn invalidate_except_comment_para_ids(&mut self, reason: &'static str) {
        observation_contract! {
            rules: "-";
            collections: "access.invalidate*13,field.bookmarks*1,field.comment_defs*1,field.comment_refs*1,field.docpr*1,field.endnote_defs*1,field.endnote_refs*1,field.footer_refs*1,field.footnote_defs*1,field.footnote_refs*1,field.header_refs*1,field.num_ids*1,field.revisions*1,field.style_refs*1";
            scope: "source-local bounded extraction; no implicit document owner";
            loss: "attribute-carried unchecked entity replacement text (general entity whose replacement text contains markup or nested references), plus whole-part loss forwarded from StoryFacts::invalidate";
            fallback: "invalidate the 13 bystander story fact categories (comment_defs, comment_refs, docpr, bookmarks, revisions, footnote_refs, endnote_refs, footnote_defs, endnote_defs, header_refs, footer_refs, style_refs, num_ids) while retaining proven prefix presence and duplicates; leave comment_para_ids untouched so it stays governed by local w14:paraId and p-namespace checks";
            package_loss: "independent";
        }

        self.comment_defs.invalidate(reason);
        self.comment_refs.invalidate(reason);
        self.docpr.invalidate(reason);
        self.bookmarks.invalidate(reason);
        self.revisions.invalidate(reason);
        self.footnote_refs.invalidate(reason);
        self.endnote_refs.invalidate(reason);
        self.footnote_defs.invalidate(reason);
        self.endnote_defs.invalidate(reason);
        self.header_refs.invalidate(reason);
        self.footer_refs.invalidate(reason);
        self.style_refs.invalidate(reason);
        self.num_ids.invalidate(reason);
    }
    /// An element whose namespace cannot be expanded may be a definition or a reference of the collection whose
    /// element has its local name (only that one): the collections it could belong to are incomplete, the rest are not.
    pub(crate) fn invalidate_local(&mut self, local: &str) {
        observation_contract! {
            rules: "-";
            collections: "access.invalidate*14,field.bookmarks*1,field.comment_defs*1,field.comment_para_ids*1,field.comment_refs*1,field.docpr*1,field.endnote_defs*1,field.endnote_refs*1,field.footer_refs*1,field.footnote_defs*1,field.footnote_refs*1,field.header_refs*1,field.num_ids*1,field.revisions*1,field.style_refs*1";
            scope: "source-local bounded extraction; no implicit document owner";
            loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
            fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
            package_loss: "independent";
        }

        const REASON: &str = "element namespace unresolved";
        match local {
            "comment" => self.comment_defs.invalidate(REASON),
            "commentReference" => self.comment_refs.invalidate(REASON),
            "p" => self.comment_para_ids.invalidate(REASON),
            "docPr" => self.docpr.invalidate(REASON),
            "bookmarkStart" | "bookmarkEnd" => self.bookmarks.invalidate(REASON),
            "ins" | "del" | "moveFrom" | "moveTo" | "rPrChange" | "pPrChange" | "sectPrChange" | "cellIns" | "cellDel" => {
                self.revisions.invalidate(REASON)
            }
            "footnoteReference" => self.footnote_refs.invalidate(REASON),
            "endnoteReference" => self.endnote_refs.invalidate(REASON),
            "footnote" => self.footnote_defs.invalidate(REASON),
            "endnote" => self.endnote_defs.invalidate(REASON),
            "headerReference" => self.header_refs.invalidate(REASON),
            "footerReference" => self.footer_refs.invalidate(REASON),
            "pStyle" | "rStyle" => self.style_refs.invalidate(REASON),
            "numId" => self.num_ids.invalidate(REASON),
            _ => {}
        }
    }
    /// Preserve the existing package allocation bound while retaining facts per part.
    pub(crate) fn retain_budget(&mut self, held: &mut [usize; 14], cap: usize) -> bool {
        observation_contract! {
            rules: "-";
            collections: "access.retain_budget*14,field.bookmarks*1,field.comment_defs*1,field.comment_para_ids*1,field.comment_refs*1,field.docpr*1,field.endnote_defs*1,field.endnote_refs*1,field.footer_refs*1,field.footnote_defs*1,field.footnote_refs*1,field.header_refs*1,field.num_ids*1,field.revisions*1,field.style_refs*1";
            scope: "source-local bounded extraction; no implicit document owner";
            loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
            fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
            package_loss: "independent";
        }

        let mut dropped = false;
        dropped |= self.comment_defs.retain_budget(&mut held[0], cap);
        dropped |= self.comment_refs.retain_budget(&mut held[1], cap);
        dropped |= self.comment_para_ids.retain_budget(&mut held[2], cap);
        dropped |= self.docpr.retain_budget(&mut held[3], cap);
        dropped |= self.bookmarks.retain_budget(&mut held[4], cap);
        dropped |= self.revisions.retain_budget(&mut held[5], cap);
        dropped |= self.footnote_refs.retain_budget(&mut held[6], cap);
        dropped |= self.endnote_refs.retain_budget(&mut held[7], cap);
        dropped |= self.footnote_defs.retain_budget(&mut held[8], cap);
        dropped |= self.endnote_defs.retain_budget(&mut held[9], cap);
        dropped |= self.header_refs.retain_budget(&mut held[10], cap);
        dropped |= self.footer_refs.retain_budget(&mut held[11], cap);
        dropped |= self.style_refs.retain_budget(&mut held[12], cap);
        dropped |= self.num_ids.retain_budget(&mut held[13], cap);
        dropped
    }
    /// Package-global reductions are deliberate; owner-local joins never use this as definitions.
    pub(crate) fn append(&mut self, from: &Self) {
        observation_contract! {
            rules: "-";
            collections: "access.append*14,field.bookmark_starts*3,field.bookmarks*2,field.comment_defs*2,field.comment_para_ids*2,field.comment_refs*2,field.docpr*2,field.endnote_defs*2,field.endnote_refs*2,field.footer_refs*2,field.footnote_defs*2,field.footnote_refs*2,field.header_refs*2,field.num_ids*2,field.revisions*2,field.style_refs*2";
            scope: "source-local bounded extraction; no implicit document owner";
            loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
            fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
            package_loss: "independent";
        }

        self.comment_defs.append(&from.comment_defs);
        self.comment_refs.append(&from.comment_refs);
        self.comment_para_ids.append(&from.comment_para_ids);
        self.docpr.append(&from.docpr);
        self.bookmarks.append(&from.bookmarks);
        self.revisions.append(&from.revisions);
        self.footnote_refs.append(&from.footnote_refs);
        self.endnote_refs.append(&from.endnote_refs);
        self.footnote_defs.append(&from.footnote_defs);
        self.endnote_defs.append(&from.endnote_defs);
        self.header_refs.append(&from.header_refs);
        self.footer_refs.append(&from.footer_refs);
        self.style_refs.append(&from.style_refs);
        self.num_ids.append(&from.num_ids);
        self.comment_range_starts = self.comment_range_starts.saturating_add(from.comment_range_starts);
        self.bookmark_starts = self.bookmark_starts.saturating_add(from.bookmark_starts);
        self.perm_starts = self.perm_starts.saturating_add(from.perm_starts);
        self.move_range_starts = self.move_range_starts.saturating_add(from.move_range_starts);
    }
}

/// Evidence basis for a deferred `DML-COORDINATE` Warning.
#[derive(Clone, Copy)]
pub(crate) enum DmlWarnEvidence {
    /// Strict part, definitively unselected enclosing `mc:AlternateContent` branch, or
    /// unresolved part profile alone (selection established or bare content).
    ObservedContext,
    /// Unresolved `AlternateContent` selection (in a non-Strict part with no definitively
    /// unselected enclosing branch), unmeasured attribute, lexical class, entity encoding, or
    /// out-of-schema-range integer.
    Unmeasured,
}

/// The result of scanning one XML or `.rels` part.
pub(crate) struct PartScan {
    pub malformed: Option<String>,
    pub unknown_prefixes: Vec<String>,
    /// Every `r:id`/`r:embed`/`r:link` value in the part, with element identity.
    pub refs: Vec<RefFact>,
    /// The supported reference attributes cover all observed drawing-reference syntax.
    pub drawing_refs_complete: bool,
    pub facts: StoryFacts,
    /// Relationship ids named by `w:contentPart` elements in this part.
    pub content_parts: Vec<RelId>,
    /// Skipped contentPart ids used only to exempt CT-MISMATCH, never for CONTENTPART-TYPE.
    pub content_part_exemptions: Vec<RelId>,
    /// Native Word 2010 contentPart ids; only resolved InkML targets may exempt CT-MISMATCH.
    pub ink_content_parts: Vec<RelId>,
    /// The fact budget dropped at least one native ink reference.
    pub ink_content_part_capped: bool,
    /// The fact budget dropped at least one exemption-only id.
    pub content_part_exemptions_capped: bool,
    /// The fact budget dropped at least one contentPart id in this part.
    pub content_part_capped: bool,
    /// An `mc:Ignorable` value could not be read (an entity reference): its prefixes were not checked.
    pub ignorable_unread: bool,
    /// An element of unresolved namespace named `contentPart` was met: it may be a consumer of a customXml part.
    pub content_part_unresolved: bool,
    /// This (settings) part carries `w:uiCompat97to2003`.
    pub compat_97_2003: bool,
    /// Special note definitions in this part: (id, is_endnote, w:type).
    pub special_notes: Vec<(DecimalId, bool, String)>,
    /// Ids listed by `w:footnotePr` / `w:endnotePr` elements in this part.
    pub note_listings: (Vec<DecimalId>, Vec<DecimalId>),
    /// A note definition or listing was dropped at the fact budget.
    pub note_capped: bool,
    /// Which note collections an element or attribute of unresolved namespace left unestablished (`NOTE_*`): per
    /// family and per member, never part-wide.
    pub note_loss: u8,
    /// The generic fact budget dropped at least one fact in this part.
    pub fact_capped: bool,
    /// The per-part reference budget dropped at least one `r:id`/`r:embed`/`r:link`.
    pub refs_capped: bool,
    /// Deferred `DML-COORDINATE` warning `(evidence, message)` pairs collected during this part
    /// scan, bounded so Warnings can be flushed after all XML parts without crowding out measured
    /// Errors.
    pub dml_coordinate_warnings: Vec<(DmlWarnEvidence, String)>,
    /// XML events completed without malformation or hitting the event/depth budget (even if
    /// unexamined content entities were encountered).
    pub xml_parsed_complete: bool,
    /// An unexamined general entity reference occurred in element content (so its unexpanded
    /// replacement text may deliver elements).
    pub unexamined_content: bool,
    /// A skipped `mc:AlternateContent` (or unresolved-namespace `AlternateContent`) subtree
    /// contained a possible `w15:commentEx` definition or an unexamined content entity reference.
    pub skipped_alt_comment_ex: bool,
    /// A skipped `mc:AlternateContent` (or unresolved-namespace `AlternateContent`) subtree
    /// contained a possible `w16cid:commentId` definition or an unexamined content entity reference.
    pub skipped_alt_comment_ids: bool,
    /// All XML events and story facts were examined; absence joins may use this part.
    pub facts_complete: bool,
    /// XML events completed independently of individual fact/reference allocation caps, and no content
    /// general entity reference was left unexamined: a content reference whose replacement text may
    /// deliver markup, or any content reference under an unresolvable DOCTYPE subset (the entity could
    /// deliver anything), makes this `false`. That invalidates every story-fact category of the part
    /// and leaves its field state unknown, so absence-based findings that rely on the part (for
    /// example extra `w:fldChar` ends, pairing and join absences) are withheld.
    pub syntax_complete: bool,
}

struct ElemId<'a> {
    ns: Option<&'a [u8]>,
    local: String,
    unknown: Option<String>,
    /// The element's namespace is declared but its value could not be expanded (an entity or character
    /// reference that does not resolve). The element may be anything, so it can never establish that
    /// something is absent: not an ancestor, not a counterpart, not a block child.
    unresolved: bool,
}

impl ElemId<'_> {
    /// Whether this element belongs to the WordprocessingML main namespace (`w:`).
    fn w(&self) -> bool {
        self.local_w(NS_W)
    }
    /// Whether this element belongs to the drawing namespace (`wp:`).
    fn wp(&self) -> bool {
        self.local_w(NS_WP)
    }
    /// Whether this element belongs to the DrawingML main namespace (`a:`).
    fn a(&self) -> bool {
        matches!(self.ns, Some(ns) if ns == NS_A.as_bytes() || ns == b"http://purl.oclc.org/ooxml/drawingml/main")
    }
    /// Whether this element belongs to the Office Math namespace (`m:`).
    fn m(&self) -> bool {
        self.local_w(NS_M)
    }
    /// Whether this element's namespace URI matches `uri`.
    fn local_w(&self, uri: &str) -> bool {
        self.ns == Some(uri.as_bytes())
    }
}

/// Which budget a [`ParseGuard`] exhausted (J1), so a coverage note can name the mechanism.
#[derive(Clone, Copy)]
enum Exhaustion {
    Events,
    Depth,
}

/// A shared event/depth bound for the auxiliary parsers (H1). The main scan bounds itself inline,
/// but every auxiliary parser re-reads its part, so each must be bounded too. Exhaustion (event OR
/// depth) is terminal: [`tick`] stops the loop before another read and [`enter`] refuses the
/// element that crosses the depth limit (the caller must not process it). Once `exhausted` is set
/// the partial result must not be trusted: the caller records a part-specific note, yields
/// INCOMPLETE and skips any check that depended on the incomplete definitions.
pub(crate) struct ParseGuard {
    max_events: usize,
    max_depth: usize,
    events: usize,
    depth: usize,
    exhausted: bool,
    reason: Option<Exhaustion>,
    /// The `(namespace_uri, local_name)` pairs of the definitions this parse collects (empty: none are watched).
    watch: &'static [(&'static str, &'static str)],
    /// An element of unknown namespace with a watched local name, or a watched element with an unreadable
    /// attribute, was met: it may be a definition the parse could not collect, so the collected set cannot
    /// establish an absence.
    unresolved: bool,
    /// An unexamined general entity reference occurred in element content and could deliver watched
    /// definition elements.
    unexamined_entity: bool,
    /// An `mc:AlternateContent` subtree was skipped and could hold watched definition elements.
    skipped_alt: bool,
}

impl ParseGuard {
    /// Create a new parse guard with the given event and depth limits.
    pub(crate) fn new(max_events: usize, max_depth: usize) -> ParseGuard {
        ParseGuard {
            max_events,
            max_depth,
            events: 0,
            depth: 0,
            exhausted: false,
            reason: None,
            watch: &[],
            unresolved: false,
            unexamined_entity: false,
            skipped_alt: false,
        }
    }

    /// Name the `(namespace_uri, local_name)` definition elements this parse collects: one of unresolved
    /// namespace with a watched local name, or one matching a watched namespace and local name with an
    /// unreadable identifier, may be another definition.
    pub(crate) fn watching(mut self, targets: &'static [(&'static str, &'static str)]) -> ParseGuard {
        self.watch = targets;
        self
    }

    /// Whether a watched definition element could not be collected because its namespace/identifier
    /// is unresolved, unexamined content could deliver watched definitions, or an `mc:AlternateContent`
    /// subtree was skipped.
    pub(crate) fn unresolved(&self) -> bool {
        self.unresolved || self.unexamined_entity || self.skipped_alt
    }

    /// Whether a watched element had an unresolved namespace or unreadable key attribute.
    pub(crate) fn has_unresolved_identity(&self) -> bool {
        self.unresolved
    }

    /// Whether an unexamined general entity reference occurred in element content.
    pub(crate) fn has_unexamined_entity(&self) -> bool {
        self.unexamined_entity
    }

    /// Whether a skipped `mc:AlternateContent` subtree contained a possible watched definition or
    /// unexamined content entity reference.
    pub(crate) fn has_skipped_alt(&self) -> bool {
        self.skipped_alt
    }

    /// Count one event; returns `false` once a budget is spent, before another event is read.
    pub(crate) fn tick(&mut self) -> bool {
        if self.exhausted {
            return false;
        }
        if self.events >= self.max_events {
            self.exhausted = true;
            self.reason = Some(Exhaustion::Events);
            return false;
        }
        self.events += 1;
        true
    }

    /// Enter an element. Returns `false` when this element crosses the depth limit; the caller must
    /// stop before reading another event and must not process the crossing element (J1).
    pub(crate) fn enter(&mut self) -> bool {
        self.depth += 1;
        if self.depth > self.max_depth {
            self.exhausted = true;
            if self.reason.is_none() {
                self.reason = Some(Exhaustion::Depth);
            }
            return false;
        }
        true
    }

    /// Leave an element, decrementing current depth.
    pub(crate) fn leave(&mut self) {
        self.depth = self.depth.saturating_sub(1);
    }

    /// Whether any resource budget (event count or recursion depth) has been exhausted.
    pub(crate) fn exhausted(&self) -> bool {
        self.exhausted
    }

    /// Which budget was exhausted, for a coverage note: `"event"`, `"depth"`, or `"event or
    /// depth"` when the reason was not recorded.
    pub(crate) fn budget(&self) -> &'static str {
        match self.reason {
            Some(Exhaustion::Events) => "event",
            Some(Exhaustion::Depth) => "depth",
            None => "event or depth",
        }
    }
}

/// Track `mc:AlternateContent` nesting for an auxiliary parser so it skips skipped-branch content
/// exactly as the main scan does (H3). Without this, a definition or reference inside a branch the
/// main scan reported as skipped would still be collected, producing findings about content that is
/// not read. Suppression is namespace-aware (J5): an open frame per element remembers whether that
/// element was an `mc:AlternateContent`, so a foreign-namespace element merely *named*
/// `AlternateContent` cannot unbalance the suppression depth on close.
struct AltSuppress {
    depth: usize,
    /// One entry per open `Start` element: whether it was an `mc:AlternateContent` frame.
    frames: Vec<bool>,
}

impl AltSuppress {
    /// Create a new alternate content suppression tracker.
    fn new() -> AltSuppress {
        observation_contract! {
            rules: "-";
            collections: "type.Vec*1";
            scope: "source-local bounded extraction; no implicit document owner";
            loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
            fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
            package_loss: "independent";
        }

        AltSuppress { depth: 0, frames: Vec::new() }
    }

    /// Handle an open tag using a caller-supplied `AlternateContent` classification. Returns
    /// `true` while inside a subtree that must be skipped; an `AlternateContent` open tag itself
    /// is skipped.
    fn open(&mut self, is_alt: bool, empty: bool) -> bool {
        observation_contract! {
            rules: "-";
            collections: "field.frames*2";
            scope: "source-local bounded extraction; no implicit document owner";
            loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
            fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
            package_loss: "independent";
        }

        if is_alt {
            if !empty {
                self.depth += 1;
                self.frames.push(true);
            }
            return true;
        }
        if !empty {
            self.frames.push(false);
        }
        self.depth > 0
    }

    /// Handle a close tag. The close event carries no resolved namespace, so the matching is done
    /// through the per-element frame pushed on open (J5): only an `mc:AlternateContent` frame
    /// decrements the suppression depth.
    fn close(&mut self, _local: &[u8]) {
        observation_contract! {
            rules: "-";
            collections: "field.frames*1";
            scope: "source-local bounded extraction; no implicit document owner";
            loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
            fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
            package_loss: "independent";
        }

        if self.frames.pop().unwrap_or(false) {
            self.depth = self.depth.saturating_sub(1);
        }
    }
}

/// Check whether an element identifier corresponds to resolved `mc:AlternateContent`.
fn is_alternate_content(id: &ElemId) -> bool {
    id.ns == Some(NS_MC.as_bytes()) && id.local == "AlternateContent"
}

/// Result of incrementally comparing an attribute value slice against a target namespace URI.
#[derive(Clone, Copy, PartialEq, Eq)]
enum McMatch {
    /// Slice completed without proving `Foreign` or hitting an early `Uncertain` exit (may hold an
    /// active wildcard and/or buffered trailing literal segment for `UriMatchState::finish`).
    Continue,
    /// Normalized prefix or a provably-literal segment around a wildcard diverged from the target.
    Foreign,
    /// Early exit: real byte budget exhausted with unread input, malformed syntax/UTF-8, or segment-buffer overflow.
    Uncertain,
}

/// Decode an XML 1.0 numeric character reference body (`&#...;` with `&#` stripped) for bounded
/// `NS_MC` binding classification.
fn decode_mc_char_ref(num: &str) -> Option<char> {
    let (digits, radix) = match num.strip_prefix('x') {
        Some(hex) => (hex, 16),
        None => (num, 10),
    };
    if digits.starts_with(['+', '-']) {
        return None;
    }
    let code = u32::from_str_radix(digits, radix).ok()?;
    char::from_u32(code).filter(|&ch| craft_xml::is_xml_char(ch))
}

/// Maximum entity-nesting depth for bounded namespace-URI matching.
const URI_MATCH_MAX_DEPTH: usize = 8;
/// Maximum raw input bytes inspected across all recursion levels during one bounded URI match.
const URI_MATCH_MAX_BYTES: usize = 512;

/// Decode a single non-ASCII UTF-8 XML 1.0 `Char` starting at `bytes[i]` within `rem` remaining
/// budget bytes, without scanning past `i + rem`.
fn decode_bounded_utf8(bytes: &[u8], i: usize, rem: usize) -> Option<&[u8]> {
    let first = *bytes.get(i)?;
    let len = match first {
        0xC2..=0xDF => 2,
        0xE0..=0xEF => 3,
        0xF0..=0xF4 => 4,
        _ => return None,
    };
    if len > rem {
        return None;
    }
    let seq = bytes.get(i..i + len)?;
    let s = std::str::from_utf8(seq).ok()?;
    s.chars().next().filter(|&ch| craft_xml::is_xml_char(ch))?;
    Some(seq)
}

/// Incremental matching state for [`match_uri_slice`], supporting exact prefix matching before
/// any unknown entity and bounded wildcard-segment matching after an unavailable or depth-capped
/// general entity reference.
struct UriMatchState {
    /// Prefix bytes of `target` matched so far (before wildcard), or start offset of the remaining
    /// unmatched suffix of `target` (after wildcard).
    matched: usize,
    /// Total raw input bytes consumed across all recursion levels (bounded by `URI_MATCH_MAX_BYTES`).
    work: usize,
    /// Whether an unavailable or depth-capped general entity reference has been encountered.
    wildcard: bool,
    /// Current provably-literal segment accumulated since the most recent wildcard.
    seg_buf: [u8; 64],
    seg_len: usize,
}

impl UriMatchState {
    fn new() -> Self {
        Self { matched: 0, work: 0, wildcard: false, seg_buf: [0; 64], seg_len: 0 }
    }

    /// Feed normalized bytes into either exact prefix mode or wildcard literal-segment mode.
    fn feed(&mut self, bytes: &[u8], target: &[u8]) -> McMatch {
        if bytes.is_empty() {
            return McMatch::Continue;
        }
        if !self.wildcard {
            for &b in bytes {
                if target.get(self.matched) != Some(&b) {
                    return McMatch::Foreign;
                }
                self.matched += 1;
            }
            return McMatch::Continue;
        }
        let rem = target.get(self.matched..).unwrap_or_default();
        let next_len = self.seg_len.saturating_add(bytes.len());
        if next_len > rem.len() {
            return McMatch::Foreign;
        }
        if next_len > self.seg_buf.len() {
            return McMatch::Uncertain;
        }
        self.seg_buf[self.seg_len..next_len].copy_from_slice(bytes);
        self.seg_len = next_len;
        let seg = &self.seg_buf[..self.seg_len];
        if !seg.is_empty() && !rem.windows(seg.len()).any(|w| w == seg) {
            return McMatch::Foreign;
        }
        McMatch::Continue
    }

    /// Record an unavailable or depth-capped general entity reference as a wildcard gap,
    /// committing any prior literal segment as a required in-order substring of the remaining
    /// target URI.
    fn note_wildcard(&mut self, target: &[u8]) -> McMatch {
        if !self.wildcard {
            self.wildcard = true;
            self.seg_len = 0;
            return McMatch::Continue;
        }
        if self.seg_len == 0 {
            return McMatch::Continue;
        }
        let seg = &self.seg_buf[..self.seg_len];
        let rem = target.get(self.matched..).unwrap_or_default();
        let Some(pos) = rem.windows(seg.len()).position(|w| w == seg) else {
            return McMatch::Foreign;
        };
        self.matched += pos + seg.len();
        self.seg_len = 0;
        McMatch::Continue
    }

    /// Finalize after the top-level slice completes with [`McMatch::Continue`]: returns `true`
    /// only if the matched prefix equals `target` (no wildcard) or the final literal segment is a
    /// suffix of the remaining target URI (after wildcard).
    fn finish(&self, target: &[u8]) -> bool {
        if !self.wildcard {
            return self.matched == target.len();
        }
        let seg = &self.seg_buf[..self.seg_len];
        target.get(self.matched..).is_some_and(|rem| rem.ends_with(seg))
    }
}

/// Result of parsing a generated reference token (`Name;`) immediately following a character-reference
/// ampersand (`&#38;` / `&#x26;`) inside an entity replacement.
enum GenRefToken<'a> {
    /// Provably complete generated reference `&<name>;` consuming `consumed` raw bytes after the
    /// character-reference ampersand.
    Complete(&'a str, usize),
    /// Token boundary could not be established safely (missing `;`, non-name byte such as a
    /// character reference constructing part of the token, or invalid XML Name).
    Opaque,
    /// Shared 512-byte budget exhausted with unread input, or invalid UTF-8 in the token.
    Uncertain,
}

fn is_ascii_xml_name_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b':' | b'_' | b'-' | b'.')
}

/// Scan the bytes immediately following a decoded `'&'` character reference inside an entity
/// replacement within the remaining byte budget to recognize a provably complete `&Name;` token.
fn scan_generated_ref_name<'a>(raw: &'a [u8], start: usize, state: &mut UriMatchState) -> GenRefToken<'a> {
    if start >= raw.len() {
        return GenRefToken::Opaque;
    }
    let rem = URI_MATCH_MAX_BYTES.saturating_sub(state.work);
    if rem == 0 {
        return GenRefToken::Uncertain;
    }
    let search_end = raw.len().min(start.saturating_add(rem));
    let Some(after) = raw.get(start..search_end) else {
        return GenRefToken::Uncertain;
    };
    for (pos, &b) in after.iter().enumerate() {
        if b == b';' {
            let consumed = pos + 1;
            state.work = state.work.saturating_add(consumed);
            let Some(name_bytes) = after.get(..pos) else {
                return GenRefToken::Uncertain;
            };
            let Ok(name) = std::str::from_utf8(name_bytes) else {
                return GenRefToken::Uncertain;
            };
            if craft_xml::is_name(name) {
                return GenRefToken::Complete(name, consumed);
            }
            return GenRefToken::Opaque;
        }
        if b < 0x80 && !is_ascii_xml_name_byte(b) {
            state.work = state.work.saturating_add(pos + 1);
            return GenRefToken::Opaque;
        }
    }
    state.work = state.work.saturating_add(after.len());
    if search_end < raw.len() { GenRefToken::Uncertain } else { GenRefToken::Opaque }
}

/// Resolve a validated XML general entity reference name (predefined or declared internal entity)
/// under the shared depth cap and byte budget, entering bounded wildcard mode when the declaration
/// is unavailable or the depth cap is reached.
fn resolve_general_ref(pat: &str, target: &[u8], decls: &BTreeMap<String, String>, depth: usize, state: &mut UriMatchState) -> McMatch {
    observation_contract! {
        rules: "COMMENTEX-LINK";
        collections: "type.BTreeMap*1";
        scope: "one validated general entity reference name against the internal general entity declarations of a single part";
        loss: "undeclared or unmodelled entity reference; entity nesting depth (>8) or real byte budget (>512 bytes across expansion)";
        fallback: "expand predefined XML entities literally, recursively match declared internal entities within depth <= 8 and the shared 512-byte budget, and enter bounded wildcard mode when unavailable or depth-capped";
        package_loss: "independent";
    }

    let predefined = match pat {
        "lt" => Some(b'<'),
        "gt" => Some(b'>'),
        "amp" => Some(b'&'),
        "apos" => Some(b'\''),
        "quot" => Some(b'"'),
        _ => None,
    };
    if let Some(lit) = predefined {
        return state.feed(&[lit], target);
    }
    if depth >= URI_MATCH_MAX_DEPTH {
        state.note_wildcard(target)
    } else if let Some(replacement) = decls.get(pat) {
        match_uri_slice(replacement.as_bytes(), target, decls, depth + 1, state)
    } else {
        state.note_wildcard(target)
    }
}

/// Incrementally match a raw XML 1.0 attribute value fragment against `target`, expanding
/// predefined XML entities, numeric character references, declared internal general entities
/// (from `decls`), and provably complete generated nested references (`&#38;Name;` / `&#x26;Name;`
/// inside an entity replacement) within fixed recursion and real byte-work bounds. When a
/// reference is unavailable or depth-capped, scanning continues in bounded wildcard mode after the
/// token; when a generated nested reference boundary cannot be established safely (incomplete token
/// or character references constructing part of the token), the remainder of that replacement is
/// treated as an opaque wildcard gap. Provably incompatible prefix bytes or buffered literal
/// segments rule out `target` immediately; when the slice finishes with `McMatch::Continue`,
/// `UriMatchState::finish` decides the final exact-length or trailing-suffix check.
fn match_uri_slice(raw: &[u8], target: &[u8], decls: &BTreeMap<String, String>, depth: usize, state: &mut UriMatchState) -> McMatch {
    observation_contract! {
        rules: "COMMENTEX-LINK";
        collections: "type.BTreeMap*1";
        scope: "one namespace-declaration attribute value and the internal general entity declarations of a single part";
        loss: "undeclared or unmodelled entity reference (including unestablished or incomplete generated references from nested character-reference ampersands); entity nesting depth (>8) or real byte budget (>512 bytes across expansion); malformed reference or UTF-8";
        fallback: "resolve provably complete generated nested references under the same depth and byte caps and resume scanning the current replacement; enter bounded wildcard mode on unavailable or depth-capped references (or for the unmodelled remainder of a replacement when a generated reference boundary is not established) and return Foreign immediately when exact prefix bytes or any buffered provably-literal segment cannot occur in the remaining target; return Uncertain immediately only on early exits (512-byte budget exhaustion with unread input, malformed syntax/UTF-8, or segment-buffer overflow); otherwise return Continue with updated state and defer the final exact-length or trailing-suffix decision to UriMatchState::finish in binding_could_be_uri";
        package_loss: "independent";
    }

    if depth > URI_MATCH_MAX_DEPTH {
        return state.note_wildcard(target);
    }
    let mut i = 0usize;
    while i < raw.len() {
        let rem = URI_MATCH_MAX_BYTES.saturating_sub(state.work);
        if rem == 0 {
            return McMatch::Uncertain;
        }
        let Some(&b) = raw.get(i) else {
            break;
        };
        match b {
            b'<' => {
                state.work = state.work.saturating_add(1);
                return McMatch::Uncertain;
            }
            b'\t' | b'\n' => {
                state.work = state.work.saturating_add(1);
                match state.feed(b" ", target) {
                    McMatch::Continue => {}
                    other => return other,
                }
                i += 1;
            }
            b'\r' => {
                // CR normalizes to a single space whether or not LF follows, so feed the space
                // before inspecting any next byte and only consume a following LF within budget.
                state.work = state.work.saturating_add(1);
                match state.feed(b" ", target) {
                    McMatch::Continue => {}
                    other => return other,
                }
                i += 1;
                if state.work < URI_MATCH_MAX_BYTES && raw.get(i) == Some(&b'\n') {
                    state.work = state.work.saturating_add(1);
                    i += 1;
                }
            }
            b'&' => {
                // Bound the `;` search strictly to the remaining byte budget BEFORE decoding or lookup.
                let search_end = raw.len().min(i.saturating_add(rem));
                let Some(after) = raw.get(i + 1..search_end) else {
                    state.work = state.work.saturating_add(1);
                    return McMatch::Uncertain;
                };
                let Some(rel_semi) = after.iter().position(|&c| c == b';') else {
                    state.work = state.work.saturating_add(1 + after.len());
                    return McMatch::Uncertain;
                };
                let token_len = 1 + rel_semi + 1;
                state.work = state.work.saturating_add(token_len);
                let Some(pat_bytes) = after.get(..rel_semi) else {
                    return McMatch::Uncertain;
                };
                let Ok(pat) = std::str::from_utf8(pat_bytes) else {
                    return McMatch::Uncertain;
                };
                if let Some(num) = pat.strip_prefix('#') {
                    let Some(ch) = decode_mc_char_ref(num) else {
                        return McMatch::Uncertain;
                    };
                    if depth > 0 && ch == '&' {
                        // A character-reference ampersand inside an entity replacement generates a
                        // nested reference: recognize a provably complete `&Name;` token within
                        // the shared budget, resolve it under the same depth cap, and resume
                        // scanning the remainder of this replacement. If the boundary is not
                        // provably established, treat the remainder of this replacement as an
                        // opaque wildcard gap without feeding the name or delimiter as literal.
                        match scan_generated_ref_name(raw, i + token_len, state) {
                            GenRefToken::Complete(name, consumed) => match resolve_general_ref(name, target, decls, depth, state) {
                                McMatch::Continue => {
                                    i += token_len + consumed;
                                    continue;
                                }
                                other => return other,
                            },
                            GenRefToken::Opaque => return state.note_wildcard(target),
                            GenRefToken::Uncertain => return McMatch::Uncertain,
                        }
                    }
                    let mut utf8 = [0u8; 4];
                    match state.feed(ch.encode_utf8(&mut utf8).as_bytes(), target) {
                        McMatch::Continue => {}
                        other => return other,
                    }
                } else {
                    if !craft_xml::is_name(pat) {
                        return McMatch::Uncertain;
                    }
                    match resolve_general_ref(pat, target, decls, depth, state) {
                        McMatch::Continue => {}
                        other => return other,
                    }
                }
                i += token_len;
            }
            0x00..=0x1F => {
                state.work = state.work.saturating_add(1);
                return McMatch::Uncertain;
            }
            0x20..=0x7F => {
                state.work = state.work.saturating_add(1);
                match state.feed(&[b], target) {
                    McMatch::Continue => {}
                    other => return other,
                }
                i += 1;
            }
            _ => {
                let Some(seq) = decode_bounded_utf8(raw, i, rem) else {
                    state.work = URI_MATCH_MAX_BYTES.min(state.work.saturating_add(rem));
                    return McMatch::Uncertain;
                };
                state.work = state.work.saturating_add(seq.len());
                match state.feed(seq, target) {
                    McMatch::Continue => {}
                    other => return other,
                }
                i += seq.len();
            }
        }
    }
    McMatch::Continue
}

/// Whether a raw `xmlns` / `xmlns:*` attribute value that could not be bound operatively could
/// still expand to `target`. Returns `false` only when the value is provably foreign (its literal
/// prefix, bounded internal-entity expansion, or provably-literal segments around an unavailable
/// reference diverge from `target`, or it finishes shorter than `target`).
fn binding_could_be_uri(raw: &[u8], target: &[u8], decls: &BTreeMap<String, String>) -> bool {
    observation_contract! {
        rules: "COMMENTEX-LINK";
        collections: "type.BTreeMap*1";
        scope: "one namespace-declaration attribute value and the internal general entity declarations of a single part";
        loss: "undeclared or unmodelled entity reference (including unestablished or incomplete generated references from nested character-reference ampersands); entity nesting depth (>8) or real byte budget (>512 bytes across expansion); malformed reference or UTF-8";
        fallback: "return true (conservatively potentially matching target) on Uncertain early exits or when UriMatchState::finish accepts the final length/suffix; return false only when match_uri_slice returns Foreign or UriMatchState::finish rejects an incomplete exact prefix or incompatible trailing literal segment";
        package_loss: "independent";
    }

    let mut state = UriMatchState::new();
    match match_uri_slice(raw, target, decls, 0, &mut state) {
        McMatch::Foreign => false,
        McMatch::Uncertain => true,
        McMatch::Continue => state.finish(target),
    }
}

/// Whether `pfx` currently has an operative non-empty binding in `res`.
fn prefix_is_bound(res: &NamespaceResolver, pfx: &[u8]) -> bool {
    observation_contract! {
        rules: "COMMENTEX-LINK";
        collections: "type.Vec*1";
        scope: "one declared namespace prefix against the current namespace resolver";
        loss: "XML event/depth budget";
        fallback: "return true only when the prefix currently has a resolved non-empty binding in res";
        package_loss: "independent";
    }

    if pfx.len() <= 62 {
        let mut buf = [0u8; 64];
        buf[..pfx.len()].copy_from_slice(pfx);
        buf[pfx.len()] = b':';
        buf[pfx.len() + 1] = b'x';
        matches!(res.resolve_attribute(QName(&buf[..pfx.len() + 2])).0, ResolveResult::Bound(_))
    } else {
        let mut buf = Vec::with_capacity(pfx.len() + 2);
        buf.extend_from_slice(pfx);
        buf.extend_from_slice(b":x");
        matches!(res.resolve_attribute(QName(&buf)).0, ResolveResult::Bound(_))
    }
}

/// Target OOXML namespace URI tested by [`McNsScope`] and [`binding_could_be_uri`].
#[derive(Clone, Copy, PartialEq, Eq)]
enum TargetUri {
    Mc = 0,
    W15 = 1,
    W16Cid = 2,
    W14 = 3,
}

impl TargetUri {
    fn from_ns(ns: &str) -> Option<Self> {
        [Self::Mc, Self::W15, Self::W16Cid, Self::W14].into_iter().find(|t| t.as_str() == ns)
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Mc => NS_MC,
            Self::W15 => NS_W15,
            Self::W16Cid => NS_W16CID,
            Self::W14 => NS_W14,
        }
    }
}

/// Stored declaration state for one namespace binding recorded in [`McNsScope`].
enum NsBinding {
    /// Operative binding or empty reset (never unresolved).
    ResolvedOrReset,
    /// Duplicate binding: conservatively treated as potentially matching any target URI.
    UnresolvedOpaque,
    /// Non-operative binding storing up to `URI_MATCH_MAX_BYTES + 1` raw bytes and a per-target
    /// lazy cache (`[NS_MC, NS_W15, NS_W16CID, NS_W14]`), evaluated only on query and never on scope push.
    UnresolvedRaw(Vec<u8>, [Option<bool>; 4]),
}

/// Tracks declared namespace bindings that may resolve to `NS_MC`, `NS_W15`, `NS_W16CID`, or `NS_W14` when a
/// namespace is unresolved, distinguishing declared target-possible bindings from both provably
/// foreign bindings (P3, R5-1, R5-2) and undeclared or reset prefixes (P4). Lookups are O(1) by
/// prefix and classification runs lazily with per-binding, per-target caching.
#[derive(Default)]
struct McNsScope {
    depth: usize,
    /// Active bindings per prefix (`""` denotes the default namespace `xmlns`).
    bindings: HashMap<String, Vec<NsBinding>>,
    /// Undo log `(depth, prefix)` recording entries pushed at each element depth.
    undo: Vec<(usize, String)>,
}

impl McNsScope {
    fn push<'a>(&mut self, attrs: impl Iterator<Item = Attribute<'a>>, res: &NamespaceResolver) {
        observation_contract! {
            rules: "COMMENTEX-LINK";
            collections: "field.bindings*3,field.undo*2,type.HashSet*2";
            scope: "namespace declarations on one open element against the current namespace resolver";
            loss: "source unavailable or malformed; XML event/depth budget; raw binding prefix truncated past 512-byte matcher budget";
            fallback: "record duplicate bindings as opaque and non-operative bindings as bounded raw slices for lazy classification; shadow active unresolved prefixes on operative rebinding or reset; leave undeclared prefixes absent";
            package_loss: "independent";
        }

        self.depth += 1;
        let mut seen: Option<HashSet<&'a [u8]>> = None;
        for a in attrs {
            let Some(binding) = a.key.as_namespace_binding() else {
                continue;
            };
            let key_bytes = a.key.into_inner();
            let duplicate = !seen.get_or_insert_with(HashSet::new).insert(key_bytes);
            let operative = match binding {
                PrefixDeclaration::Default => !duplicate && !matches!(crate::xml::resolve_element(res, QName(b"x")).0, ResolveResult::Unknown(_)),
                PrefixDeclaration::Named(p) => !duplicate && (a.value.is_empty() || prefix_is_bound(res, p)),
            };
            if operative {
                if !self.bindings.is_empty() {
                    let prefix = match binding {
                        PrefixDeclaration::Default => String::new(),
                        PrefixDeclaration::Named(p) => lossy(p),
                    };
                    if let Some(stack) = self.bindings.get_mut(&prefix) {
                        stack.push(NsBinding::ResolvedOrReset);
                        self.undo.push((self.depth, prefix));
                    }
                }
                continue;
            }
            let prefix = match binding {
                PrefixDeclaration::Default => String::new(),
                PrefixDeclaration::Named(p) => lossy(p),
            };
            let entry = if duplicate {
                NsBinding::UnresolvedOpaque
            } else {
                let cap = a.value.len().min(URI_MATCH_MAX_BYTES + 1);
                NsBinding::UnresolvedRaw(a.value[..cap].to_vec(), [None; 4])
            };
            self.bindings.entry(prefix.clone()).or_default().push(entry);
            self.undo.push((self.depth, prefix));
        }
    }

    fn pop(&mut self) {
        observation_contract! {
            rules: "COMMENTEX-LINK";
            collections: "field.bindings*2,field.undo*2";
            scope: "namespace declarations exiting one element scope";
            loss: "XML event/depth budget";
            fallback: "pop all entries belonging to the closing element depth";
            package_loss: "independent";
        }

        while self.undo.last().is_some_and(|(d, _)| *d == self.depth) {
            if let Some((_, pfx)) = self.undo.pop()
                && let Some(stack) = self.bindings.get_mut(&pfx)
            {
                stack.pop();
                if stack.is_empty() {
                    self.bindings.remove(&pfx);
                }
            }
        }
        self.depth = self.depth.saturating_sub(1);
    }

    /// Whether a declared unresolved binding for `pfx` could expand to `target` (cached per
    /// target). Returns `None` when `pfx` is not declared as an unresolved binding in scope
    /// (undeclared, operative, or reset to empty).
    fn declared_unresolved_could_be(&mut self, pfx: &str, target: TargetUri, decls: &BTreeMap<String, String>) -> Option<bool> {
        observation_contract! {
            rules: "COMMENTEX-LINK";
            collections: "field.bindings*1,type.BTreeMap*1";
            scope: "one namespace prefix against in-scope namespace declarations and internal general entities";
            loss: "undeclared or unmodelled entity; expansion depth or 512-byte work bound";
            fallback: "return Some(true) for opaque or uncertain unresolved bindings, Some(false) for provably foreign unresolved bindings, and None for undeclared, resolved, or reset prefixes";
            package_loss: "independent";
        }

        let entry = self.bindings.get_mut(pfx).and_then(|stack| stack.last_mut())?;
        match entry {
            NsBinding::ResolvedOrReset => None,
            NsBinding::UnresolvedOpaque => Some(true),
            NsBinding::UnresolvedRaw(raw, cache) => {
                let slot = &mut cache[target as usize];
                Some(*slot.get_or_insert_with(|| binding_could_be_uri(raw, target.as_str().as_bytes(), decls)))
            }
        }
    }

    fn is_alternate_content(&mut self, id: &ElemId, decls: &BTreeMap<String, String>) -> bool {
        observation_contract! {
            rules: "COMMENTEX-LINK";
            collections: "type.BTreeMap*1";
            scope: "one open element identity against in-scope namespace declarations";
            loss: "undeclared or unmodelled entity; expansion depth or 512-byte work bound";
            fallback: "treat resolved NS_MC and declared MC-possible bindings as AlternateContent; treat provably foreign bindings, resets, and undeclared prefixes as ordinary elements";
            package_loss: "independent";
        }

        if id.local != "AlternateContent" {
            return false;
        }
        if id.ns == Some(NS_MC.as_bytes()) {
            return true;
        }
        id.unknown.as_deref().is_some_and(|pfx| self.declared_unresolved_could_be(pfx, TargetUri::Mc, decls) == Some(true))
    }

    fn elem_could_be(&mut self, id: &ElemId, target: TargetUri, decls: &BTreeMap<String, String>) -> bool {
        observation_contract! {
            rules: "COMMENTEX-LINK";
            collections: "type.BTreeMap*1";
            scope: "one skipped element identity against in-scope namespace declarations";
            loss: "undeclared or unmodelled entity; expansion depth or 512-byte work bound";
            fallback: "return true for resolved target namespace or declared unresolved binding that could expand to target; return false for provably foreign bindings, resets, and undeclared prefixes";
            package_loss: "independent";
        }

        if id.local_w(target.as_str()) {
            return true;
        }
        id.unknown.as_deref().is_some_and(|pfx| self.declared_unresolved_could_be(pfx, target, decls) == Some(true))
    }
}

/// The last observed direct block child of a table cell.
#[derive(Clone, Copy, PartialEq, Eq)]
enum TcEnd {
    /// A paragraph satisfies the cell's terminal-block requirement.
    Paragraph,
    /// A nested table: the one non-paragraph ending calibration shows Word rejecting.
    Other,
}

struct Frame {
    /// Which ancestor roles this frame could play if its namespace is unresolved (`U_*`): decided by its LOCAL name,
    /// so an unresolved `q:vendor` is no unknown ancestor of anything (see `unresolved_roles`).
    unresolved: u8,
    is_tc: bool,
    /// A `w:p` frame: math placement is judged against paragraph ancestry.
    is_p: bool,
    /// A `w:footnotePr` frame: its `w:footnote` children are listing entries.
    is_footnote_pr: bool,
    /// A `w:mailMerge` frame: a `w:headerSource` child is HEADERSOURCE-PRESENT.
    is_mail_merge: bool,
    /// A `w:txbxContent` frame: Word ignores comment ranges inside a text
    /// box, so COMMENT-RANGE-UNPAIRED does not collect them there.
    is_txbx_content: bool,
    /// A `w:endnotePr` frame: its `w:endnote` children are listing entries.
    is_endnote_pr: bool,
    /// Any Office Math element: an `m:oMathPara` must not descend from one.
    is_math: bool,
    /// An `m:oMath` frame: math content and nested `m:oMath` are judged against it.
    is_omath: bool,
    /// An `m:oMathPara` frame: a legal container whose non-`oMath` math children are
    /// still math content outside any `m:oMath`.
    is_omath_para: bool,
    /// An `m:oMathParaPr` frame: paragraph properties, a legal child of `m:oMathPara`
    /// whose own children (`m:jc` and friends) are not stray math content.
    is_omath_parapr: bool,
    /// This frame's element is one of the block containers `m:oMath` and
    /// `m:oMathPara` must not be a direct child of (MS-OI29500 §22.1.2.77 (f) and
    /// §22.1.2.78 (c)); the value is the element's local name for messages. Only
    /// the inherently block-level names are here: `customXml` and `sdtContent`
    /// are listed at block, cell, and row level only, so they are judged by
    /// context instead (see `wrapper_is_block_level`).
    block_parent_name: Option<&'static str>,
    /// A `w:sdtContent` frame: a prohibited direct parent only at block, cell, or
    /// row level — a run-level `sdtContent` inside a paragraph is not listed.
    is_sdt_content: bool,
    /// A `w:customXml` frame: likewise a prohibited direct parent only at block,
    /// cell, or row level — a run-level `customXml` inside a paragraph is not.
    is_custom_xml: bool,
    /// This element is within an `a:custGeom` subtree.
    in_custom_geometry: bool,
    /// Distinguishes `a:CT_Path2D` from the gradient-fill `a:path` variant.
    is_path_lst: bool,
    tc_has_block: bool,
    /// A block of known kind (or a skipped `AlternateContent`) was seen directly in this cell.
    tc_known_block: bool,
    /// A direct child of unresolved namespace named like a block element was seen in this cell.
    tc_unresolved_candidate: bool,
    /// A direct-child entity reference whose replacement was not examined was seen in this cell.
    tc_unchecked_entity: bool,
    /// None also represents an unknown last block in skipped AlternateContent.
    tc_last_block: Option<TcEnd>,
    is_del: bool,
    is_wrapper: bool,
    /// This frame is an `mc:AlternateContent` element.
    alt: bool,
    /// This frame is a comment-definition-suppressing `AlternateContent` (resolved `NS_MC` or
    /// declared MC-possible binding, matching `parse_comments_extended` / `parse_comments_ids`).
    comment_alt: bool,
    /// For an `mc:Choice` / `mc:Fallback` frame that assigned the
    /// enclosing block's current branch: the `(branch, in_selected_branch, in_pending_fallback)`
    /// tuple to restore when this frame closes.
    alt_branch_prev: Option<(u32, bool, bool)>,
    /// The element was opened inside a skipped `mc:AlternateContent` subtree, so its closing event
    /// must not touch the frame counters or report structural findings.
    suppressed: bool,
}

#[derive(Default)]
struct State {
    /// Checks whose judgement depended on the identity of an element of unresolved namespace and so were not made
    /// (by rule id): the part reports them as undecided rather than passing them silently.
    withheld: BTreeSet<&'static str>,
    /// Checks whose judgement depended on an unexamined entity reference in element content (unexpanded
    /// replacement text or unresolvable DOCTYPE subset) and so were not made (by rule id).
    withheld_entity: BTreeSet<&'static str>,
    /// This settings part carries `w:uiCompat97to2003` (the Word 97–2003
    /// compatibility flag the count limits key on).
    compat_97: bool,
    /// Special note definitions in this part: (id, is_endnote, w:type).
    special_notes: Vec<(DecimalId, bool, String)>,
    /// Ids listed by `w:footnotePr` elements in this part.
    note_listings_f: Vec<DecimalId>,
    /// Ids listed by `w:endnotePr` elements in this part.
    note_listings_e: Vec<DecimalId>,
    /// A note definition or listing was dropped at the fact budget.
    note_capped: bool,
    /// A `footnote` / `endnote` element of unresolved namespace was met (folded by role into `note_loss`).
    unresolved_note: (bool, bool),
    /// The `NOTE_*` collections an attribute or parent of unresolved namespace left unestablished.
    note_loss: u8,
    declared: Vec<Vec<String>>,
    /// The pairing families (`FAMILY_*`) an element of unresolved namespace could belong to, by its local name: a
    /// counterpart of that family may hide in it, so that family's completion reports cannot run (`ElemId::unresolved`).
    unresolved_families: u8,
    /// An unresolved `fldChar` was seen: a `w:fldChar` end that follows it may close a begin the scan never saw.
    fld_unresolved_seen: bool,
    /// `w:fldChar` begins (or ones of unreadable type) left open when their skipped `mc:AlternateContent` branch
    /// closed, counted across all branches together and not yet matched by a withheld end: each lets one later
    /// depth-0 end be withheld. A begin whose end is in the same branch is not counted.
    fld_alt_begins: u32,
    /// An unresolved `contentPart` was seen (see `PartScan::content_part_unresolved`).
    content_part_unresolved: bool,
    /// A `w:fldChar` end at depth 0 was not counted because an unresolved `fldChar` or a skipped `mc:AlternateContent` precedes it.
    fld_end_withheld: bool,
    frames: Vec<Frame>,
    del_depth: i64,
    wrapper_depth: i64,
    fld_depth: i64,
    fld_extra_end: usize,
    /// A noncanonical spelling makes field balance unreliable for this story (#8850).
    fld_noncanonical: bool,
    fld_state_unknown: bool,
    move_from_start: BTreeSet<DecimalId>,
    move_from_end: BTreeSet<DecimalId>,
    move_to_start: BTreeSet<DecimalId>,
    move_to_end: BTreeSet<DecimalId>,
    move_from_names: BTreeSet<String>,
    move_to_names: BTreeSet<String>,
    move_start_ids: Vec<DecimalId>,
    bookmark_starts: BTreeSet<DecimalId>,
    bookmark_ends: BTreeSet<DecimalId>,
    /// Comment range ids in the parts where Word honours ranges (main and
    /// glossary stories, outside text boxes); paired at scan completion.
    comment_range_start_ids: BTreeSet<DecimalId>,
    comment_range_end_ids: BTreeSet<DecimalId>,
    /// Canonical `w14:paraId` values seen in this part, with their
    /// occurrence contexts (PARAID-DUP; judged at the prefix report —
    /// a repeat across one block's Choice and Fallback is excused,
    /// every other repeat is a duplicate).
    para_ids: BTreeMap<HexId, ParaOcc>,
    /// The stack of enclosing `mc:AlternateContent` blocks: a sequence
    /// number per block and the branch instance the scan is currently
    /// inside it (0 = inside no branch element).
    alt_stack: Vec<AltCtx>,
    /// Sequence number source for `alt_stack` entries.
    alt_seq: u32,
    /// Instance number source for branch elements (`mc:Choice` /
    /// `mc:Fallback`): every branch element gets its own number, so
    /// two Choices of one block are distinct alternatives.
    alt_branch_seq: u32,
    /// Nonzero while inside an `mc:AlternateContent` subtree.
    alt_depth: usize,
    /// In-scope namespace declarations tracked for the bounded `AlternateContent` decision used
    /// by `skipped_alt_comment_ex` and `skipped_alt_comment_ids`.
    mc_scope: McNsScope,
    /// Internal general entity declarations of this part's DOCTYPE subset, for bounded
    /// namespace matching of key attributes (see [`attr_unknown_bounded`]).
    entity_decls: BTreeMap<String, String>,
    /// Nonzero while inside an `AlternateContent` subtree whose namespace is `NS_MC` or declared
    /// MC-possible (matching `parse_comments_extended` / `parse_comments_ids`).
    comment_alt_depth: usize,
    /// One coverage note per part that contains `mc:AlternateContent`.
    alt_noted: bool,
    /// A suppressed `AlternateContent` subtree contained a possible `w15:commentEx` or unexamined content entity.
    skipped_alt_comment_ex: bool,
    /// A suppressed `AlternateContent` subtree contained a possible `w16cid:commentId` or unexamined content entity.
    skipped_alt_comment_ids: bool,
    /// Total deferred measured fractional `DML-COORDINATE` findings currently buffered across open
    /// leading-`mc:Fallback` frames in `alt_stack`, capped at `findings_per_rule + 1`.
    pending_dml_total: usize,
    /// Profile of this part's root element namespace (Transitional, Strict, or Unresolved).
    part_profile: PartProfile,
    /// The per-category fact budget, copied from [`crate::Limits`].
    fact_cap: usize,
    /// A fact budget was exhausted; no further facts are collected.
    fact_capped: bool,
    /// The reference budget was exhausted; no further `r:id`/`r:embed`/`r:link` values are kept.
    refs_capped: bool,
    facts: StoryFacts,
}

/// Why a part could not be decoded to text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum DecodeError {
    /// The bytes are not valid text in the declared encoding (invalid UTF-8, an unpaired surrogate,
    /// or a truncated trailing unit): the part is not well-formed XML.
    Malformed(String),
    /// The part declares an encoding this checker does not support; its checks are skipped.
    Unsupported(String),
    /// The part begins an XML declaration that does not terminate within the scan bound, so the
    /// encoding cannot be decided (H6); the part's checks are skipped and the run is INCOMPLETE.
    IncompleteDeclaration,
}

/// The encoding a part declares (or its shape when it has no declaration).
enum Encoding {
    Utf8,
    Utf16Le,
    Utf16Be,
    Other(String),
}

/// Decode a part to text once, strictly: honour a byte-order mark, then the XML declaration
/// (`UTF-8` / `UTF-16LE` / `UTF-16BE`), defaulting to UTF-8. Invalid UTF-8, an unpaired surrogate or
/// a truncated trailing unit is a decode failure, never a lossy `U+FFFD` substitution. A part
/// declaring an unsupported encoding is reported as such; every consumer reads the one decoded
/// representation.
pub(crate) fn decode_strict(bytes: &[u8]) -> Result<String, DecodeError> {
    let (encoding, rest) = xml_encoding(bytes)?;
    match encoding {
        Encoding::Utf8 => std::str::from_utf8(rest).map(str::to_owned).map_err(|e| DecodeError::Malformed(format!("invalid UTF-8: {e}"))),
        Encoding::Utf16Le => decode_utf16_strict(rest, true),
        Encoding::Utf16Be => decode_utf16_strict(rest, false),
        Encoding::Other(enc) => Err(DecodeError::Unsupported(enc)),
    }
}

fn xml_encoding(bytes: &[u8]) -> Result<(Encoding, &[u8]), DecodeError> {
    let (encoding, rest) = if let Some(rest) = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        (Encoding::Utf8, rest)
    } else if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        (Encoding::Utf16Le, rest)
    } else if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        (Encoding::Utf16Be, rest)
    } else if bytes.starts_with(&[0x00, b'<']) {
        (Encoding::Utf16Be, bytes)
    } else if bytes.starts_with(&[b'<', 0x00]) {
        (Encoding::Utf16Le, bytes)
    } else {
        match declared_encoding(bytes) {
            Declared::Unterminated => return Err(DecodeError::IncompleteDeclaration),
            Declared::None => (Encoding::Utf8, bytes),
            Declared::Encoding(enc) => match enc.trim().to_ascii_lowercase().as_str() {
                "utf-8" | "utf8" => (Encoding::Utf8, bytes),
                "utf-16le" => (Encoding::Utf16Le, bytes),
                "utf-16be" => (Encoding::Utf16Be, bytes),
                "utf-16" if bytes.starts_with(&[b'<', 0x00]) => (Encoding::Utf16Le, bytes),
                "utf-16" => (Encoding::Utf16Be, bytes),
                other => (Encoding::Other(other.to_string()), bytes),
            },
        }
    };
    Ok((encoding, rest))
}

/// Recover the strictly decodable prefix of a part with malformed UTF-8 or UTF-16.
/// The prefix can supply prolog evidence even if the rest of the part is unreadable.
pub(crate) fn decoded_prefix(bytes: &[u8]) -> Option<Cow<'_, str>> {
    let (encoding, rest) = xml_encoding(bytes).ok()?;
    match encoding {
        Encoding::Utf8 => {
            let prefix = match std::str::from_utf8(rest) {
                Ok(text) => text,
                Err(err) => std::str::from_utf8(&rest[..err.valid_up_to()]).ok()?,
            };
            Some(Cow::Borrowed(prefix))
        }
        Encoding::Utf16Le | Encoding::Utf16Be => {
            let le = matches!(encoding, Encoding::Utf16Le);
            let units = rest.as_chunks::<2>().0.iter().map(|unit| if le { u16::from_le_bytes(*unit) } else { u16::from_be_bytes(*unit) });
            Some(Cow::Owned(char::decode_utf16(units).map_while(Result::ok).collect()))
        }
        Encoding::Other(_) => None,
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ExternalIdSyntax {
    System,
    Public,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum DoctypeForm {
    InternalEntity,
    InternalAttlist,
    ExternalOnly(ExternalIdSyntax),
    Other,
}

/// Look for a declaration at its XML prolog position and identify its form for grading.
pub(crate) fn doctype_in_prolog(text: &str) -> Option<DoctypeForm> {
    let mut reader = quick_xml::Reader::from_str(text);
    loop {
        let offset = reader.buffer_position() as usize;
        match reader.read_event() {
            Ok(Event::Decl(_) | Event::Comment(_) | Event::PI(_) | Event::Text(_)) => {}
            Ok(Event::DocType(decl)) => {
                // The reader accepts a case-insensitive keyword. XML requires the exact keyword
                // followed by XML whitespace.
                if !matches!(text.as_bytes()[offset..].strip_prefix(b"<!DOCTYPE"), Some([b' ' | b'\t' | b'\r' | b'\n', ..])) {
                    return None;
                }
                let form = std::str::from_utf8(&decl).map_or(DoctypeForm::Other, doctype_form);
                return Some(form);
            }
            _ => return None,
        }
    }
}

fn xml_space(ch: char) -> bool {
    matches!(ch, ' ' | '\t' | '\r' | '\n')
}

fn doctype_form(decl: &str) -> DoctypeForm {
    let decl = decl.trim_matches(xml_space);
    let Some(root_end) = decl.find(|ch| xml_space(ch) || ch == '[') else { return DoctypeForm::Other };
    if root_end == 0 {
        return DoctypeForm::Other;
    }
    let tail = decl[root_end..].trim_start_matches(xml_space);
    if let Some(subset) = tail.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
        internal_subset_form(subset)
    } else if let Some(syntax) = external_id_only(tail) {
        DoctypeForm::ExternalOnly(syntax)
    } else {
        DoctypeForm::Other
    }
}

fn external_id_only(tail: &str) -> Option<ExternalIdSyntax> {
    let (keyword, literals) = tail.split_once(xml_space)?;
    let literals = literals.trim_start_matches(xml_space);
    let (syntax, system_literal) = match keyword {
        "SYSTEM" => (ExternalIdSyntax::System, literals),
        "PUBLIC" => {
            let (_, rest) = split_quoted_literal(literals)?;
            if !rest.starts_with(xml_space) {
                return None;
            }
            (ExternalIdSyntax::Public, rest.trim_start_matches(xml_space))
        }
        _ => return None,
    };
    split_quoted_literal(system_literal).is_some_and(|(_, rest)| rest.trim_matches(xml_space).is_empty()).then_some(syntax)
}

/// Recognize the measured forms from top-level declarations, skipping comments and PIs.
fn internal_subset_form(mut subset: &str) -> DoctypeForm {
    let mut form = DoctypeForm::Other;
    loop {
        subset = subset.trim_start_matches(xml_space);
        if subset.is_empty() {
            return form;
        }
        if let Some(rest) = subset.strip_prefix("<!--") {
            let Some((_, after)) = rest.split_once("-->") else { return DoctypeForm::Other };
            subset = after;
        } else if let Some(rest) = subset.strip_prefix("<?") {
            let Some((_, after)) = rest.split_once("?>") else { return DoctypeForm::Other };
            subset = after;
        } else if let Some(rest) = subset.strip_prefix("<!") {
            let Some(end) = find_decl_end(rest.as_bytes(), 0) else { return DoctypeForm::Other };
            let Some((keyword, tail)) = rest[..end].split_once(xml_space) else { return DoctypeForm::Other };
            let declaration = match keyword {
                "ENTITY" if internal_general_entity(tail).is_some() => DoctypeForm::InternalEntity,
                "ATTLIST" if !tail.trim_matches(xml_space).is_empty() => DoctypeForm::InternalAttlist,
                _ => return DoctypeForm::Other,
            };
            if form != DoctypeForm::Other && form != declaration {
                return DoctypeForm::Other;
            }
            form = declaration;
            subset = &rest[end + 1..];
        } else {
            return DoctypeForm::Other;
        }
    }
}

/// The result of scanning the XML declaration for an encoding.
enum Declared {
    /// No XML declaration is present.
    None,
    /// The declaration names this encoding.
    Encoding(String),
    /// A declaration began but did not terminate within the scan bound (H6).
    Unterminated,
}

/// How far the XML declaration is scanned before a declaration is treated as unterminated (H6).
/// The part itself is already bounded by the per-part byte limit; this bound keeps a part whose
/// declaration is pathological from being read as UTF-8 by guessing.
const DECLARATION_SCAN_BOUND: usize = 1 << 20;

/// Locate the byte offset of `needle` within `hay`.
fn find_bytes(hay: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || hay.len() < needle.len() {
        return None;
    }
    hay.windows(needle.len()).position(|w| w == needle)
}

/// The `encoding` pseudo-attribute of an XML declaration, if the bytes begin with one. The header
/// is ASCII in every encoding we accept, so a lossy read of the declaration slice is safe for
/// detection. The declaration is scanned in full within [`DECLARATION_SCAN_BOUND`], not just its
/// first 512 bytes (H6).
fn declared_encoding(bytes: &[u8]) -> Declared {
    observation_contract! {
        rules: "-";
        collections: "field.bytes*1";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    let scan = &bytes[..bytes.len().min(DECLARATION_SCAN_BOUND)];
    let Some(end) = find_bytes(scan, b"?>") else {
        // No closing marker within the bound. If the input extends past the bound and looks like it
        // began a declaration, it is unterminated: do not fall back to guessing UTF-8.
        if bytes.len() > DECLARATION_SCAN_BOUND && find_bytes(scan, b"<?xml").is_some() {
            return Declared::Unterminated;
        }
        return Declared::None;
    };
    let decl = String::from_utf8_lossy(&scan[..end]);
    if !decl.trim_start().starts_with("<?xml") {
        return Declared::None;
    }
    let Some(idx) = decl.find("encoding") else { return Declared::None };
    let after = decl[idx + "encoding".len()..].trim_start();
    let Some(after) = after.strip_prefix('=') else { return Declared::None };
    let after = after.trim_start();
    let Some(quote) = after.chars().next() else { return Declared::None };
    if quote != '"' && quote != '\'' {
        return Declared::None;
    }
    let rest = &after[quote.len_utf8()..];
    let Some(end) = rest.find(quote) else { return Declared::None };
    Declared::Encoding(rest[..end].to_string())
}

/// Decode strict UTF-16 (little-endian or big-endian) into a String, rejecting truncated units or unpaired surrogates.
fn decode_utf16_strict(bytes: &[u8], little_endian: bool) -> Result<String, DecodeError> {
    observation_contract! {
        rules: "-";
        collections: "type.Vec*1";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    if !bytes.len().is_multiple_of(2) {
        return Err(DecodeError::Malformed("a UTF-16 part ends with a truncated unit".to_string()));
    }
    let units: Vec<u16> =
        bytes.as_chunks::<2>().0.iter().map(|p| if little_endian { u16::from_le_bytes(*p) } else { u16::from_be_bytes(*p) }).collect();
    String::from_utf16(&units).map_err(|_| DecodeError::Malformed("a UTF-16 part contains an unpaired surrogate".to_string()))
}

/// Scan one part. Well-formedness, illegal characters, namespace findings, structural findings and
/// `XML-INVALID-CHAR` reference findings are added to `acc`; the collected story facts and every
/// `r:id`/`r:embed`/`r:link` value come back on the `PartScan`.
pub(crate) fn scan_part(part: &str, text: &str, role: PartRole, acc: &mut Acc) -> PartScan {
    observation_contract! {
        rules: "STRUCT-TC-NO-P";
        collections: "access.into_complete_set*2,field.content_part_exemptions*2,field.content_parts*2,field.declared*8,field.entity_decls*1,field.frames*10,field.note_listings*1,field.note_listings_e*1,field.note_listings_f*1,field.para_ids*1,field.special_notes*2,field.unknown_prefixes*2,parser.parse_doctype_entities*1,type.BTreeMap*1,type.HashMap*1,type.HashSet*1,type.Observed*1,type.Vec*10";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap; skipped mc:AlternateContent subtree; unexamined entity replacement text; unresolvable DOCTYPE subset";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    let mut reader = XmlReader::new(text);
    let mut buf = Vec::new();
    let mut state = State { fact_cap: acc.limits.facts, ..State::default() };
    let mut out = PartScan {
        malformed: None,
        unknown_prefixes: Vec::new(),
        refs: Vec::new(),
        drawing_refs_complete: true,
        facts: StoryFacts::default(),
        content_parts: Vec::new(),
        content_part_exemptions: Vec::new(),
        ink_content_parts: Vec::new(),
        ink_content_part_capped: false,
        content_part_exemptions_capped: false,
        content_part_capped: false,
        ignorable_unread: false,
        content_part_unresolved: false,
        compat_97_2003: false,
        special_notes: Vec::new(),
        note_listings: (Vec::new(), Vec::new()),
        note_capped: false,
        note_loss: 0,
        fact_capped: false,
        refs_capped: false,
        dml_coordinate_warnings: Vec::new(),
        xml_parsed_complete: false,
        unexamined_content: false,
        skipped_alt_comment_ex: false,
        skipped_alt_comment_ids: false,
        facts_complete: false,
        syntax_complete: false,
    };
    let mut root_count = 0usize;
    let mut events = 0usize;
    let mut budget_stopped = false;
    let mut doctype_seen = false;
    let mut complete_entities = Observed::complete(HashSet::new()).into_complete_set();
    let mut entity_decls = BTreeMap::new();
    let mut entity_status = HashMap::new();
    let mut entity_work = acc.limits.events;
    // A relationships part's entity-wrapped content is examined by the relationship walk, which reads the
    // expansion (`package::load_rels`); the markup it delivers is not unexamined here.
    let rels_content_modelled = part.to_ascii_lowercase().ends_with(".rels") && expand_content_entities(text).is_some();
    let mut entity_refs = EntityRefNotes {
        unresolved_subset: false,
        unresolved_subset_content: false,
        unchecked_replacement: false,
        unchecked_replacement_content: false,
        rels_content_modelled,
    };
    loop {
        if events >= acc.limits.events {
            acc.note(format!("{part} has more than {} XML events; the rest of the part was not checked", acc.limits.events));
            acc.set_incomplete();
            budget_stopped = true;
            break;
        }
        events += 1;
        match reader.read_event_into(&mut buf) {
            // The per-element declaration cap is our reader's limit, not a property of the document.
            Err(quick_xml::Error::Namespace(NamespaceError::TooManyDeclarations(cap))) => {
                acc.note(format!("{part} has an element with more than {cap} namespace declarations; the rest of the part was not checked"));
                acc.set_incomplete();
                budget_stopped = true;
                break;
            }
            Err(e) => {
                out.malformed = Some(e.to_string());
                break;
            }
            Ok(Event::Eof) => break,
            Ok(Event::Start(e)) => {
                let is_root = state.frames.is_empty();
                if is_root {
                    if root_count >= 1 {
                        out.malformed = Some("more than one document element".to_string());
                        break;
                    }
                    root_count += 1;
                }
                if state.frames.len() >= acc.limits.depth {
                    acc.note(format!("{part} nests deeper than {} elements; the rest of the part was not checked", acc.limits.depth));
                    acc.set_incomplete();
                    budget_stopped = true;
                    break;
                }
                let mut id = resolve_elem(reader.resolver(), e.name());
                let scope = PrefixScope {
                    declared: &state.declared,
                    unknown: id.unknown.as_deref(),
                    res: reader.resolver(),
                    entities: complete_entities.as_ref().map(|_| &entity_decls),
                };
                let Some(attrs) = open_checked_attributes(&e, part, &scope, &mut entity_refs, &mut out, acc, |name, acc| {
                    scan_general_ref(part, name, complete_entities.as_ref(), &entity_decls, &mut entity_status, &mut entity_work, acc)
                }) else {
                    break;
                };
                let was_suppressed = state.alt_depth > 0;
                let was_comment_alt = state.comment_alt_depth > 0;
                let decls = declarations(&attrs);
                state.declared.push(decls);
                state.mc_scope.push(attrs.iter().cloned(), reader.resolver());
                note_unresolved_element(&mut state, &mut id, &[]);
                record_root_profile(&mut state, is_root, &id);
                let is_alt = enter_alt(&mut state, &id, part, acc);
                let is_comment_alt = enter_comment_alt(&mut state, &id, &entity_decls);
                let branch_prev = assign_alt_branch(&mut state, &id, &attrs, reader.resolver(), &[]);
                push_unknown_prefix(&mut out, &state.declared, &[], id.unknown.as_deref());
                check_prefixes(&state.declared, &attrs, reader.resolver(), (&[], complete_entities.as_ref().map(|_| &entity_decls)), &mut out);
                collect_ink_content_part(&id, &attrs, reader.resolver(), &mut out, acc.limits.facts);
                check_dml_coordinates(&mut state, &id, &attrs, part, &mut out, acc);
                if !was_suppressed {
                    collect_refs(&id, &attrs, reader.resolver(), &mut out, acc.limits.facts, &mut state.refs_capped);
                    collect_content_part(&id, &attrs, reader.resolver(), &mut out.content_parts, acc.limits.facts, &mut out.content_part_capped);
                    on_open(&mut state, &id, &attrs, reader.resolver(), role, part, acc);
                } else {
                    // Only exemption ids and the branch-aware paraId family are collected in skipped content.
                    // Consumption still exempts the pairing, but skipped content must not gain type findings.
                    collect_content_part(
                        &id,
                        &attrs,
                        reader.resolver(),
                        &mut out.content_part_exemptions,
                        acc.limits.facts,
                        &mut out.content_part_exemptions_capped,
                    );
                    check_para_ids(&mut state, &id, &attrs, reader.resolver(), role, part, acc);
                    note_suppressed_comment_def(&mut state, was_comment_alt, &id, &attrs, reader.resolver(), &entity_decls);
                    note_skipped_fld_char(&mut state, &id, &attrs, reader.resolver());
                }
                let frame = Frame {
                    alt: is_alt,
                    comment_alt: is_comment_alt,
                    suppressed: was_suppressed,
                    alt_branch_prev: branch_prev,
                    in_custom_geometry: in_custom_geometry(&state, &id),
                    ..frame_for(&id)
                };
                state.frames.push(frame);
            }
            Ok(Event::Empty(e)) => {
                let is_root = state.frames.is_empty();
                if is_root {
                    if root_count >= 1 {
                        out.malformed = Some("more than one document element".to_string());
                        break;
                    }
                    root_count += 1;
                }
                let mut id = resolve_elem(reader.resolver(), e.name());
                let scope = PrefixScope {
                    declared: &state.declared,
                    unknown: id.unknown.as_deref(),
                    res: reader.resolver(),
                    entities: complete_entities.as_ref().map(|_| &entity_decls),
                };
                let Some(attrs) = open_checked_attributes(&e, part, &scope, &mut entity_refs, &mut out, acc, |name, acc| {
                    scan_general_ref(part, name, complete_entities.as_ref(), &entity_decls, &mut entity_status, &mut entity_work, acc)
                }) else {
                    break;
                };
                let was_suppressed = state.alt_depth > 0;
                let was_comment_alt = state.comment_alt_depth > 0;
                let decls = declarations(&attrs);
                state.mc_scope.push(attrs.iter().cloned(), reader.resolver());
                note_unresolved_element(&mut state, &mut id, &decls);
                record_root_profile(&mut state, is_root, &id);
                let is_alt = enter_alt(&mut state, &id, part, acc);
                let branch_prev = assign_alt_branch(&mut state, &id, &attrs, reader.resolver(), &decls);
                push_unknown_prefix(&mut out, &state.declared, &decls, id.unknown.as_deref());
                check_prefixes(&state.declared, &attrs, reader.resolver(), (&decls, complete_entities.as_ref().map(|_| &entity_decls)), &mut out);
                collect_ink_content_part(&id, &attrs, reader.resolver(), &mut out, acc.limits.facts);
                check_dml_coordinates(&mut state, &id, &attrs, part, &mut out, acc);
                if !was_suppressed {
                    collect_refs(&id, &attrs, reader.resolver(), &mut out, acc.limits.facts, &mut state.refs_capped);
                    collect_content_part(&id, &attrs, reader.resolver(), &mut out.content_parts, acc.limits.facts, &mut out.content_part_capped);
                    on_empty(&mut state, &id, &attrs, reader.resolver(), role, part, acc);
                } else {
                    // Consumption still exempts the pairing, but skipped content must not gain type findings.
                    collect_content_part(
                        &id,
                        &attrs,
                        reader.resolver(),
                        &mut out.content_part_exemptions,
                        acc.limits.facts,
                        &mut out.content_part_exemptions_capped,
                    );
                    check_para_ids(&mut state, &id, &attrs, reader.resolver(), role, part, acc);
                    note_suppressed_comment_def(&mut state, was_comment_alt, &id, &attrs, reader.resolver(), &entity_decls);
                    note_skipped_fld_char(&mut state, &id, &attrs, reader.resolver());
                }
                if is_alt {
                    exit_alt(&mut state, part, &mut out, acc);
                }
                state.mc_scope.pop();
                // An empty branch element opens and closes at once:
                // restore the block's previous branch value.
                close_fld_branch(&mut state, branch_prev);
                restore_branch(&mut state, branch_prev);
            }
            Ok(Event::End(_)) => {
                state.declared.pop();
                state.mc_scope.pop();
                if let Some(f) = state.frames.pop() {
                    if f.alt {
                        exit_alt(&mut state, part, &mut out, acc);
                    }
                    if f.comment_alt {
                        state.comment_alt_depth = state.comment_alt_depth.saturating_sub(1);
                    }
                    // A closing branch element restores the block's
                    // previous branch value (branch membership is
                    // scoped to the branch element's subtree).
                    close_fld_branch(&mut state, f.alt_branch_prev);
                    restore_branch(&mut state, f.alt_branch_prev);
                    if !f.suppressed {
                        if f.is_del {
                            state.del_depth -= 1;
                        }
                        if f.is_wrapper {
                            state.wrapper_depth -= 1;
                        }
                        close_cell(&mut state, &f, part, role, acc);
                    }
                }
            }
            Ok(Event::Text(e)) => {
                if state.frames.is_empty() && !is_whitespace(&e) {
                    let msg = if root_count == 0 { "text before the document element" } else { "content after the document element" };
                    out.malformed = Some(msg.to_string());
                    break;
                }
            }
            Ok(Event::DocType(e)) => {
                if doctype_seen || !state.frames.is_empty() || root_count > 0 {
                    out.malformed = Some("unexpected DOCTYPE declaration".to_string());
                    break;
                }
                doctype_seen = true;
                let (declared, decl_texts) = parse_doctype_entities(e.as_ref(), acc.limits.facts);
                complete_entities = declared.into_complete_set();
                entity_decls = decl_texts;
                state.entity_decls.clone_from(&entity_decls);
            }
            Ok(Event::GeneralRef(e)) => {
                let outside_err = if state.frames.is_empty() {
                    Some(if root_count == 0 { "a reference before the document element" } else { "content after the document element" })
                } else {
                    None
                };
                if handle_general_ref_event(part, outside_err, &mut entity_refs, &mut state, &mut out, acc, |acc| {
                    scan_general_ref(part, e.as_ref(), complete_entities.as_ref(), &entity_decls, &mut entity_status, &mut entity_work, acc)
                }) {
                    break;
                }
            }
            // CDATA outside the document element, or a declaration that is not the part's first event
            // (like in the OPC walk, `parse_opc_children`), or one that is not well-formed.
            Ok(ev @ (Event::CData(_) | Event::Decl(_))) => {
                if let Some(msg) = misplaced_markup_problem(&ev, events, state.frames.is_empty()) {
                    out.malformed = Some(msg.to_string());
                    break;
                }
            }
            Ok(_) => {}
        }
        buf.clear();
    }
    flush_unclosed_pending_dml(&mut state, &mut out, acc.limits.findings_per_rule);
    if out.malformed.is_none() && !budget_stopped {
        if !state.frames.is_empty() {
            out.malformed = Some("unclosed element at end of part".to_string());
        } else if root_count == 0 {
            out.malformed = Some("the part has no document element".to_string());
        }
    }
    // Pairing reports split into two classes. PREFIX-ESTABLISHED reports are true of the scanned
    // prefix alone (monotone), so they are emitted on every scan. COMPLETION-DEPENDENT reports need
    // the whole part; emitting them from a truncated state would invent findings the rest of the
    // part might contradict. They are emitted only on a complete scan. A budget/cap stop already
    // marked INCOMPLETE at its own site; on the malformed path, a discarded completion-dependent set
    // that would have reported something marks the run INCOMPLETE below (the malformed part itself
    // is Warning-only by calibration).
    let skipped_content = state.alt_noted;
    let unexamined_content = entity_refs.unchecked_replacement_content || entity_refs.unresolved_subset_content;
    let unexamined_replacement = entity_refs.unchecked_replacement || entity_refs.unresolved_subset_content;
    let xml_parsed_complete = out.malformed.is_none() && !budget_stopped;
    let scan_complete = xml_parsed_complete && !state.fact_capped && !state.refs_capped && !skipped_content && !unexamined_replacement;
    out.xml_parsed_complete = xml_parsed_complete;
    out.unexamined_content = unexamined_content;
    out.skipped_alt_comment_ex = state.skipped_alt_comment_ex;
    out.skipped_alt_comment_ids = state.skipped_alt_comment_ids;
    out.facts_complete = scan_complete;
    out.syntax_complete = xml_parsed_complete && !unexamined_replacement;
    invalidate_scan_facts(&mut state.facts, xml_parsed_complete, unexamined_content, out.syntax_complete, skipped_content, role.conflicting());
    if out.ignorable_unread {
        acc.note(format!("{part} has an mc:Ignorable value that could not be read; its prefixes were not checked"));
        acc.set_incomplete();
    }
    if state.para_ids.values().any(|occ| occ.undecided && !occ.conflict) {
        acc.note(format!(
            "{part} repeats a w14:paraId value in content under an mc:AlternateContent, mc:Choice or mc:Fallback of unresolved namespace; whether the repeats can coexist was not decided"
        ));
        acc.set_incomplete();
    }
    note_withheld(&state, part, acc);
    finish_prefix(&state, part, acc);
    note_scan_incomplete(part, &state, &out, scan_complete, skipped_content, acc);
    out.note_loss = note_loss(&state, role);
    out.facts = state.facts;
    out.compat_97_2003 = state.compat_97;
    out.special_notes = std::mem::take(&mut state.special_notes);
    out.note_listings = (std::mem::take(&mut state.note_listings_f), std::mem::take(&mut state.note_listings_e));
    out.note_capped = state.note_capped;
    out.content_part_unresolved = state.content_part_unresolved;
    out.fact_capped = state.fact_capped;
    out.refs_capped = state.refs_capped;
    out.unknown_prefixes.sort_unstable();
    out.unknown_prefixes.dedup();
    out
}

/// Invalidate collected story facts at scan completion according to source, content-entity,
/// attribute-entity, role, and skipped-subtree completeness.
fn invalidate_scan_facts(
    facts: &mut StoryFacts,
    xml_parsed_complete: bool,
    unexamined_content: bool,
    syntax_complete: bool,
    skipped_content: bool,
    conflicting_role: bool,
) {
    observation_contract! {
        rules: "-";
        collections: "access.invalidate*2";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; unexamined content entity replacement text or unresolvable DOCTYPE subset in content; attribute-only unchecked entity replacement text; conflicting part role; skipped mc:AlternateContent subtree";
        fallback: "invalidate all 14 StoryFacts categories on malformation, XML budget stop, unexamined content entity, conflicting part role, or skipped mc:AlternateContent subtree; on an attribute-only unchecked entity replacement (without content, role, or skipped-subtree loss), invalidate only the 13 bystander categories and leave comment_para_ids governed by its local w14:paraId and p-namespace checks; retain proven prefix presence and duplicates";
        package_loss: "independent";
    }

    if !xml_parsed_complete || unexamined_content || conflicting_role {
        facts.invalidate("XML source or role incomplete");
    } else {
        if !syntax_complete {
            // Attribute-carried unchecked replacements restore the base completion barrier for
            // story collections that do not track unreadable attribute values individually,
            // while keeping `comment_para_ids` scoped to its local `w14:paraId` / `p` checks.
            facts.invalidate_except_comment_para_ids("XML source or role incomplete");
        }
        if skipped_content {
            facts.invalidate("mc:AlternateContent subtree skipped");
        }
    }
}

/// Track whether an open element enters a comment-definition-suppressing `AlternateContent`
/// subtree (resolved `NS_MC` or declared MC-possible binding, matching the comment aux parsers).
fn enter_comment_alt(state: &mut State, id: &ElemId, decls: &BTreeMap<String, String>) -> bool {
    observation_contract! {
        rules: "COMMENTEX-LINK";
        collections: "type.BTreeMap*1";
        scope: "one open element identity against in-scope namespace declarations and internal general entities";
        loss: "undeclared or unmodelled entity; expansion depth or 512-byte work bound";
        fallback: "increment comment_alt_depth only for resolved NS_MC or declared MC-possible AlternateContent";
        package_loss: "independent";
    }

    let is_comment_alt = state.mc_scope.is_alternate_content(id, decls);
    if is_comment_alt {
        state.comment_alt_depth += 1;
    }
    is_comment_alt
}

/// Whether an element carries a possible key attribute for `(target, local)`: bound to `target`
/// (readable or entity-obscured), or bearing an unresolved prefix whose in-scope binding could
/// still expand to `target` (or an undeclared/reset prefix, matching literal-control behavior).
/// Provably foreign entity-spelled bindings return `false`.
fn has_possible_key(
    attrs: &[Attribute],
    res: &NamespaceResolver,
    mc_scope: &mut McNsScope,
    decls: &BTreeMap<String, String>,
    target: TargetUri,
    local: &[u8],
) -> bool {
    observation_contract! {
        rules: "COMMENTEX-LINK";
        collections: "type.BTreeMap*1";
        scope: "attributes of one skipped comment definition element against in-scope namespace declarations and internal general entities";
        loss: "undeclared or unmodelled entity; expansion depth or 512-byte work bound";
        fallback: "return true for keys bound to target, uncertain/opaque unresolved bindings, or undeclared prefixes; return false for unprefixed keys, bound foreign namespaces, and provably foreign unresolved bindings";
        package_loss: "independent";
    }

    attrs.iter().any(|a| {
        a.key.as_namespace_binding().is_none()
            && a.key.local_name().as_ref() == local
            && match res.resolve_attribute(a.key).0 {
                ResolveResult::Bound(Namespace(ns)) => ns == target.as_str().as_bytes(),
                ResolveResult::Unknown(pfx) => mc_scope.declared_unresolved_could_be(&lossy(&pfx), target, decls).unwrap_or(true),
                ResolveResult::Unbound => false,
            }
    })
}

/// Record whether an element inside a comment-suppressing `AlternateContent` subtree could supply
/// a watched comment-extension definition (`w15:commentEx/@w15:paraId` or
/// `w16cid:commentId/@w16cid:paraId`), using scoped bounded URI matching for both element and key.
fn note_suppressed_comment_def(
    state: &mut State,
    in_comment_alt: bool,
    id: &ElemId,
    attrs: &[Attribute],
    res: &NamespaceResolver,
    decls: &BTreeMap<String, String>,
) {
    observation_contract! {
        rules: "COMMENTEX-LINK";
        collections: "type.BTreeMap*1";
        scope: "one skipped element inside a comment-suppressing AlternateContent subtree";
        loss: "undeclared or unmodelled entity; expansion depth or 512-byte work bound";
        fallback: "mark skipped commentEx/commentId loss only when both element and paraId key could belong to NS_W15 / NS_W16CID";
        package_loss: "independent";
    }

    if !in_comment_alt {
        return;
    }
    if id.local == "commentEx"
        && state.mc_scope.elem_could_be(id, TargetUri::W15, decls)
        && has_possible_key(attrs, res, &mut state.mc_scope, decls, TargetUri::W15, b"paraId")
    {
        state.skipped_alt_comment_ex = true;
    }
    if id.local == "commentId"
        && state.mc_scope.elem_could_be(id, TargetUri::W16Cid, decls)
        && has_possible_key(attrs, res, &mut state.mc_scope, decls, TargetUri::W16Cid, b"paraId")
    {
        state.skipped_alt_comment_ids = true;
    }
}

/// Entity-reference note flags for one part's scan, plus whether the relationships walk reads the
/// part's entity expansion for coverage.
struct EntityRefNotes {
    unresolved_subset: bool,
    /// An unresolvable-subset general entity reference occurred in element content (so its
    /// unexpanded replacement text may deliver elements such as definitions or paragraphs).
    unresolved_subset_content: bool,
    /// Whether an entity reference whose replacement text contains markup or references was seen
    /// (in element content or in an attribute value) and its coverage note emitted.
    unchecked_replacement: bool,
    /// An entity reference whose replacement text contains markup or references occurred in
    /// element content (never set for attribute references, which cannot deliver elements).
    unchecked_replacement_content: bool,
    rels_content_modelled: bool,
}

/// Apply entity reference validation and update malformed/incomplete status; returns `true` to stop scanning.
fn handle_general_ref_event(
    part: &str,
    outside_err: Option<&'static str>,
    entity_refs: &mut EntityRefNotes,
    state: &mut State,
    out: &mut PartScan,
    acc: &mut Acc,
    resolve: impl FnOnce(&mut Acc) -> GeneralRefOutcome,
) -> bool {
    if let Some(msg) = outside_err {
        out.malformed = Some(msg.to_string());
        return true;
    }
    let mut outcome = resolve(acc);
    if entity_refs.rels_content_modelled && matches!(outcome, GeneralRefOutcome::UncheckedReplacement) {
        // A relationships part reads the entity's expansion for coverage, but its walk does not
        // evaluate mc: branch selection, so the unexamined replacement still leaves the enclosing
        // AlternateContent block's selection unresolved.
        mark_alt_selection_unresolved_for_entity(state);
        outcome = GeneralRefOutcome::Ok;
    }
    match outcome {
        GeneralRefOutcome::Ok => false,
        GeneralRefOutcome::Malformed(msg) => {
            out.malformed = Some(msg);
            true
        }
        GeneralRefOutcome::UnresolvedSubset => {
            if !entity_refs.unresolved_subset {
                acc.note(format!(
                    "{part} uses a named entity reference with an unresolvable DOCTYPE subset; entity declarations could not be verified"
                ));
                acc.set_incomplete();
                entity_refs.unresolved_subset = true;
            }
            entity_refs.unresolved_subset_content = true;
            if state.comment_alt_depth > 0 {
                state.skipped_alt_comment_ex = true;
                state.skipped_alt_comment_ids = true;
            }
            state.fld_state_unknown = true;
            mark_alt_selection_unresolved_for_entity(state);
            mark_tc_unchecked_entity(state);
            false
        }
        GeneralRefOutcome::UncheckedReplacement => {
            if !entity_refs.unchecked_replacement {
                acc.note(format!("{part} uses a named entity reference whose replacement text contains markup or references and was not expanded"));
                acc.set_incomplete();
                entity_refs.unchecked_replacement = true;
            }
            entity_refs.unchecked_replacement_content = true;
            if state.comment_alt_depth > 0 {
                state.skipped_alt_comment_ex = true;
                state.skipped_alt_comment_ids = true;
            }
            state.fld_state_unknown = true;
            mark_alt_selection_unresolved_for_entity(state);
            mark_tc_unchecked_entity(state);
            false
        }
    }
}

/// Mark the immediately enclosing `mc:AlternateContent` block's selection unresolved when an
/// unexamined named entity reference occurs as a direct child (its unexpanded replacement text
/// could hold an `mc:Choice` or `mc:Fallback` branch). Forward-only: never reaches back to an
/// earlier established selected `Choice`, and never affects outer blocks for which the entity is
/// not a direct child.
fn mark_alt_selection_unresolved_for_entity(state: &mut State) {
    observation_contract! {
        rules: "DML-COORDINATE";
        collections: "field.alt_stack*1,field.frames*1";
        scope: "direct-child unexamined entity reference in an open mc:AlternateContent block";
        loss: "XML event/depth budget";
        fallback: "mark the immediately enclosing AlternateContent block's selection unresolved from this point forward when selection is not yet established; leave earlier established Choices, enclosing blocks for which the entity is not a direct child, and entities outside AlternateContent unaffected";
        package_loss: "independent";
    }
    if state.frames.last().is_some_and(|f| f.alt)
        && let Some(ctx) = state.alt_stack.last_mut()
        && !ctx.selected_seen
    {
        ctx.selection_unresolved = true;
    }
}

/// Mark the immediately enclosing `w:tc` frame when an unexamined named entity reference occurs as
/// a direct child (its unexpanded replacement text could deliver a block element such as `<w:p/>`).
fn mark_tc_unchecked_entity(state: &mut State) {
    observation_contract! {
        rules: "STRUCT-TC-NO-P";
        collections: "field.frames*1";
        scope: "direct-child unexamined entity reference in an open w:tc cell";
        loss: "XML event/depth budget; unexamined entity replacement text; unresolvable DOCTYPE subset";
        fallback: "mark the immediately enclosing table cell so STRUCT-TC-NO-P is withheld (Incomplete) instead of manufactured; leave cells with known block content and outer cells for which the entity is not a direct child unaffected";
        package_loss: "independent";
    }
    if let Some(f) = state.frames.last_mut()
        && f.is_tc
    {
        f.tc_unchecked_entity = true;
    }
}

/// Emit completion-dependent pairing or budget incompleteness notes once scanning stops.
fn note_scan_incomplete(part: &str, state: &State, out: &PartScan, scan_complete: bool, skipped_content: bool, acc: &mut Acc) {
    if scan_complete {
        finish_completion(state, part, acc);
    } else if out.malformed.is_some() && completion_dependent_pending(state) {
        // No INCOMPLETE is marked by a malformed part itself, but here a completion-dependent
        // pairing check could not run and would have reported something: the run could not examine
        // everything a finding depends on. Name the part and the check that could not complete.
        acc.note(format!("{part} ends before its field/move/bookmark/comment pairing checks could complete; they were not run"));
        acc.set_incomplete();
    } else if skipped_content && completion_dependent_pending(state) {
        acc.note(format!(
            "{part} contains an element treated as mc:AlternateContent (mc:AlternateContent or AlternateContent of unresolved namespace) whose contents are not scanned for pairing, and has pending field/move/bookmark/comment pairing; completion-dependent pairing checks were not run"
        ));
        acc.set_incomplete();
    }
    if unresolved_pairing_pending(state) {
        acc.note(format!(
            "{part} has field/move/bookmark/comment ranges that depend on elements whose namespace is not resolved; those pairing checks were not run"
        ));
        acc.set_incomplete();
    }
    if state.fact_capped || state.refs_capped {
        acc.note(format!("{part} exceeded the {}-entry fact/reference budget; later facts or references were not recorded", acc.limits.facts));
        acc.set_incomplete();
    }
}

/// The namespace declarations an element carries even when collecting its attributes failed (a duplicate or
/// malformed attribute): they still scope its own name, so its prefix is not reported undeclared on their account.
fn own_declarations(e: &BytesStart<'_>) -> Vec<String> {
    observation_contract! {
        rules: "-";
        collections: "type.Vec*2";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    let attrs: Vec<Attribute> = e.attributes().with_checks(false).flatten().collect();
    declarations(&attrs)
}

/// What is needed to record an opening tag's undeclared prefixes before its own declarations are pushed.
struct PrefixScope<'a> {
    declared: &'a [Vec<String>],
    unknown: Option<&'a str>,
    res: &'a NamespaceResolver,
    entities: Option<&'a BTreeMap<String, String>>,
}

/// Collect an opening tag's attributes and check their values for illegal characters and malformed
/// general references. `None` means the scan of the part stops here (`out.malformed` is set);
/// `scope` is the element's declared scope and unknown prefix: when the attributes are malformed the element and
/// attribute prefixes are still noted (with the tag's own declarations in scope) so the finding is not lost.
fn open_checked_attributes<'a>(
    e: &'a BytesStart<'_>,
    part: &str,
    scope: &PrefixScope<'_>,
    entity_refs: &mut EntityRefNotes,
    out: &mut PartScan,
    acc: &mut Acc,
    resolve: impl FnMut(&[u8], &mut Acc) -> GeneralRefOutcome,
) -> Option<Vec<Attribute<'a>>> {
    observation_contract! {
        rules: "-";
        collections: "field.declared*3,field.entities*1,type.Vec*1";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    let Some(attrs) = open_attributes(e, out) else {
        push_unknown_prefix(out, scope.declared, &own_declarations(e), scope.unknown);
        return None;
    };
    scan_attr_refs(part, &attrs, acc);
    if check_attr_general_refs(part, &attrs, entity_refs, out, acc, resolve) {
        let decls = declarations(&attrs);
        push_unknown_prefix(out, scope.declared, &decls, scope.unknown);
        check_prefixes(scope.declared, &attrs, scope.res, (&decls, scope.entities), out);
        return None;
    }
    Some(attrs)
}

/// Collect an element's attributes, turning an iterator error (a duplicate or malformed attribute)
/// into a malformed-part message rather than silently dropping it.
fn open_attributes<'a>(e: &'a BytesStart<'_>, out: &mut PartScan) -> Option<Vec<Attribute<'a>>> {
    observation_contract! {
        rules: "-";
        collections: "type.Vec*2";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    let mut attrs = Vec::new();
    for a in e.attributes() {
        match a {
            Ok(a) => attrs.push(a),
            Err(err) => {
                out.malformed = Some(format!("malformed attribute: {err}"));
                return None;
            }
        }
    }
    Some(attrs)
}

/// Handle an `mc:AlternateContent` opening tag: bump the suppression depth, note it once per part,
/// and stop the immediately enclosing `w:tc` from being reported empty (its block content is in a
/// branch we deliberately do not read).
fn enter_alt(state: &mut State, id: &ElemId, part: &str, acc: &mut Acc) -> bool {
    observation_contract! {
        rules: "-";
        collections: "field.alt_stack*2,field.frames*1,type.Vec*1";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    // An `AlternateContent` of unresolved namespace may be the markup-compatibility one: it is treated as that,
    // so its branches are skipped exactly as the literal spelling's are (nothing in them is established).
    let is_mc = id.ns == Some(NS_MC.as_bytes());
    let is_alt = id.local == "AlternateContent" && (is_mc || id.unresolved);
    if is_alt {
        state.alt_depth += 1;
        state.alt_seq += 1;
        let fld_in = state.alt_stack.last().filter(|outer| outer.branch != 0).map_or(state.fld_alt_begins, |outer| outer.fld_open);
        state.alt_stack.push(AltCtx {
            seq: state.alt_seq,
            branch: 0,
            is_mc,
            choice_seen: false,
            fallback_seen: false,
            selected_seen: false,
            selection_unresolved: !is_mc,
            in_selected_branch: false,
            in_pending_fallback: false,
            pending_dml_findings: Vec::new(),
            fld_open: 0,
            fld_in,
            fld_max_open: None,
        });
        if !state.alt_noted {
            acc.note(format!(
                "{part} contains an element treated as mc:AlternateContent; the main XML scan skipped its branch contents for checks including relationship references, content-part types, structure and pairing"
            ));
            state.alt_noted = true;
        }
        if let Some(f) = state.frames.last_mut()
            && f.is_tc
        {
            f.tc_has_block = true;
            f.tc_known_block = true;
            // The skipped branch may end in a paragraph; do not infer its terminal kind.
            f.tc_last_block = None;
        }
    }
    is_alt
}

/// Close the innermost `mc:AlternateContent` block and resolve any measured fractional
/// `DML-COORDINATE` findings buffered inside a leading `mc:Fallback`.
///
/// An otherwise-selected block (closed with exactly one resolved `mc:Fallback`, no `Choice`, no
/// unresolved branch, no second resolved `mc:Fallback`, and no direct-child entity reference with
/// unexamined replacement markup) hands its findings to the nearest pending outer block if one
/// exists, or emits them as selected otherwise; any other closing state downgrades them to
/// `Warning` / `MsDocumented`.
fn exit_alt(state: &mut State, part: &str, out: &mut PartScan, acc: &mut Acc) {
    observation_contract! {
        rules: "DML-COORDINATE";
        collections: "field.alt_stack*2,field.dml_coordinate_warnings*4,field.pending_dml_findings*7";
        scope: "leading mc:Fallback geometry grading resolved at mc:AlternateContent close";
        loss: "source unavailable or malformed; XML event/depth budget; per-rule finding cap";
        fallback: "Error requires selection proven at block close: grade a leading mc:Fallback (no selection established and selection not yet determinable at that position) as selected only when the AlternateContent closes containing exactly one resolved Fallback, no Choice, no unresolved branch, no second resolved Fallback, and no direct-child entity reference with unexamined replacement markup (when nested inside another pending leading Fallback, an otherwise-selected inner block hands its findings to the nearest pending outer block, which determines the final grade); otherwise (by deliberate consequence of the deferral rule: a leading Fallback followed by any Choice, a second resolved Fallback, an unresolved branch, or a direct-child entity reference with unexamined replacement markup) grade Warning with MsDocumented evidence in a non-Strict part with no definitively unselected enclosing branch (Strict parts and definitively unselected enclosing branches already graded Warning with Observed evidence at encounter)";
        package_loss: "independent";
    }
    state.alt_depth = state.alt_depth.saturating_sub(1);
    let Some(closed) = state.alt_stack.pop() else {
        return;
    };
    // A block with no `mc:Fallback` may render nothing (no `Choice` supported), so the count it started from is
    // still possible and its branches' ends cannot lower it.
    let open = match closed.fld_max_open {
        Some(max) if closed.fallback_seen => max,
        Some(max) => max.max(closed.fld_in),
        None => closed.fld_in,
    };
    hand_out_fld_begins(state, open);
    if closed.pending_dml_findings.is_empty() {
        return;
    }
    if !closed.choice_seen && !closed.selection_unresolved {
        if let Some(outer) = state.alt_stack.iter_mut().rev().find(|ctx| ctx.in_pending_fallback) {
            outer.pending_dml_findings.extend(closed.pending_dml_findings);
            return;
        }
        state.pending_dml_total = state.pending_dml_total.saturating_sub(closed.pending_dml_findings.len());
        for msg in closed.pending_dml_findings {
            match state.part_profile {
                PartProfile::Transitional => acc.add_dml_coordinate_error(part.to_string(), msg),
                PartProfile::Unresolved | PartProfile::Strict => {
                    if out.dml_coordinate_warnings.len() <= acc.limits.findings_per_rule {
                        out.dml_coordinate_warnings.push((DmlWarnEvidence::ObservedContext, msg));
                    }
                }
            }
        }
    } else {
        state.pending_dml_total = state.pending_dml_total.saturating_sub(closed.pending_dml_findings.len());
        for msg in closed.pending_dml_findings {
            if out.dml_coordinate_warnings.len() <= acc.limits.findings_per_rule {
                out.dml_coordinate_warnings.push((DmlWarnEvidence::Unmeasured, msg));
            }
        }
    }
}

/// Flush any measured fractional `DML-COORDINATE` findings buffered inside unclosed leading
/// `mc:Fallback` blocks (malformed XML or scan budget stop) as `Warning` / `MsDocumented`:
/// because `Error` requires selection proven at block close (a closed block containing exactly
/// one resolved `mc:Fallback`, no `Choice`, no unresolved branch, no second resolved
/// `mc:Fallback`, and no direct-child entity reference with unexamined replacement markup), an
/// unclosed block or scan budget stop leaves selection unproven, so deferred findings emit no
/// `Error` (while the package verdict may be `Incomplete` from the budget stop itself).
fn flush_unclosed_pending_dml(state: &mut State, out: &mut PartScan, cap: usize) {
    observation_contract! {
        rules: "DML-COORDINATE";
        collections: "field.alt_stack*1,field.dml_coordinate_warnings*2,field.pending_dml_findings*2";
        scope: "unclosed leading mc:Fallback geometry findings at scan exit";
        loss: "source unavailable or malformed; XML event/depth budget; per-rule finding cap";
        fallback: "deliberate consequence of requiring selection proven at block close: for an unclosed block or a scan budget stop before the block closes, selection is unproven so deferred leading-Fallback findings emit no Error and flush as Warning with MsDocumented evidence in a non-Strict part with no definitively unselected enclosing branch (Strict parts and definitively unselected enclosing branches already graded Warning with Observed evidence at encounter; the package verdict may be Incomplete from the stop itself)";
        package_loss: "independent";
    }
    for ctx in state.alt_stack.drain(..) {
        state.pending_dml_total = state.pending_dml_total.saturating_sub(ctx.pending_dml_findings.len());
        for msg in ctx.pending_dml_findings {
            if out.dml_coordinate_warnings.len() <= cap {
                out.dml_coordinate_warnings.push((DmlWarnEvidence::Unmeasured, msg));
            }
        }
    }
}

/// Construct a stack frame for the element indicating whether it is a table cell, deletion, or revision wrapper.
fn frame_for(id: &ElemId) -> Frame {
    let w = id.w();
    let local = id.local.as_str();
    Frame {
        unresolved: unresolved_roles(id),
        is_tc: w && local == "tc",
        is_p: w && local == "p",
        is_footnote_pr: w && local == "footnotePr",
        is_mail_merge: w && local == "mailMerge",
        is_txbx_content: w && local == "txbxContent",
        is_endnote_pr: w && local == "endnotePr",
        is_math: id.m(),
        is_omath: id.m() && local == "oMath",
        is_omath_para: id.m() && local == "oMathPara",
        is_omath_parapr: id.m() && local == "oMathParaPr",
        block_parent_name: if w {
            match local {
                "body" => Some("body"),
                "comment" => Some("comment"),
                "docPartBody" => Some("docPartBody"),
                "endnote" => Some("endnote"),
                "footnote" => Some("footnote"),
                "ftr" => Some("ftr"),
                "hdr" => Some("hdr"),
                "tbl" => Some("tbl"),
                "tc" => Some("tc"),
                "tr" => Some("tr"),
                "txbxContent" => Some("txbxContent"),
                _ => None,
            }
        } else {
            None
        },
        is_sdt_content: w && local == "sdtContent",
        is_custom_xml: w && local == "customXml",
        in_custom_geometry: false,
        is_path_lst: id.a() && local == "pathLst",
        tc_has_block: false,
        tc_known_block: false,
        tc_unresolved_candidate: false,
        tc_unchecked_entity: false,
        tc_last_block: None,
        is_del: w && local == "del",
        is_wrapper: w && matches!(local, "ins" | "del" | "moveFrom" | "moveTo"),
        alt: false,
        comment_alt: false,
        alt_branch_prev: None,
        suppressed: false,
    }
}

/// Evaluate a closing table-cell frame in the main part: a cell with no block content is
/// `STRUCT-TC-NO-P`; one whose last block is not a paragraph is `STRUCT-END-P`. A closed
/// cell's last block is known even if later XML is malformed or truncated, so it is
/// evaluated here; an open cell never is, because later content could repair it.
fn close_cell(state: &mut State, f: &Frame, part: &str, role: PartRole, acc: &mut Acc) {
    observation_contract! {
        rules: "STRUCT-END-P,STRUCT-TC-NO-P";
        collections: "field.withheld*1,field.withheld_entity*1";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap; unresolved-namespace block candidate; unexamined entity replacement text; unresolvable DOCTYPE subset";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    if !f.is_tc || !role.is_main() {
        return;
    }
    if f.tc_has_block && f.tc_last_block == Some(TcEnd::Other) {
        acc.add(&crate::STRUCT_END_P, Some(part.to_string()), format!("w:tc in {part} does not end with a paragraph"));
    }
    if !f.tc_has_block && !f.tc_unchecked_entity {
        acc.add(&crate::STRUCT_TC_NO_P, Some(part.to_string()), format!("w:tc in {part} has no block-level content"));
    }
    // A cell whose only block-level candidate is an element of unresolved namespace or an
    // unexamined direct-child entity reference was not judged; record each cause accurately.
    if !f.tc_known_block {
        if f.tc_unresolved_candidate {
            state.withheld.insert("STRUCT-TC-NO-P");
        }
        if f.tc_unchecked_entity {
            state.withheld_entity.insert("STRUCT-TC-NO-P");
        }
    }
}

/// Report the checks an unresolved element or unexamined entity reference left undecided: the part
/// is incomplete, never silently passed.
fn note_withheld(state: &State, part: &str, acc: &mut Acc) {
    observation_contract! {
        rules: "-";
        collections: "field.withheld*2,field.withheld_entity*2,type.Vec*2";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "an element of unresolved namespace, unexamined entity replacement text, or an unresolvable DOCTYPE subset that a check's inputs depend on";
        fallback: "withhold the check; note it with its cause and take the incomplete path";
        package_loss: "independent";
    }

    if !state.withheld.is_empty() {
        let rules: Vec<&str> = state.withheld.iter().copied().collect();
        acc.note(format!(
            "{part}: {} could not be decided because an element of unresolved namespace may be one the check depends on",
            rules.join(", ")
        ));
        acc.set_incomplete();
    }
    if !state.withheld_entity.is_empty() {
        let rules: Vec<&str> = state.withheld_entity.iter().copied().collect();
        acc.note(format!(
            "{part}: {} could not be decided because an unexamined entity reference may deliver content the check depends on",
            rules.join(", ")
        ));
        acc.set_incomplete();
    }
}

/// A block-level child satisfies its enclosing `w:tc` (ECMA-376 Part 1 §17.4.65: a cell with no
/// block content is corrupt). Only the immediately enclosing frame is checked, so a run-level
/// `w:sdt` inside a `w:p` does not satisfy the cell. Also record the terminal block kind.
fn mark_block_content(state: &mut State, id: &ElemId) {
    observation_contract! {
        rules: "-";
        collections: "field.frames*2";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    if id.unresolved {
        // It may be a paragraph or a table (by its local name): the cell has block content, of unknown last kind.
        if matches!(id.local.as_str(), "p" | "tbl" | "sdt" | "customXml" | "altChunk")
            && let Some(f) = state.frames.last_mut().filter(|f| f.is_tc)
        {
            f.tc_has_block = true;
            f.tc_unresolved_candidate = true;
            f.tc_last_block = None;
        }
        return;
    }
    if !id.w() || !matches!(id.local.as_str(), "p" | "tbl" | "sdt" | "customXml" | "altChunk") {
        return;
    }
    if let Some(f) = state.frames.last_mut()
        && f.is_tc
    {
        f.tc_has_block = true;
        f.tc_known_block = true;
        // Only a nested table is a *known* non-paragraph ending (calibration fixture 32).
        // The wrapper kinds (sdt, customXml, altChunk) can hold a terminal paragraph the
        // scanner does not descend into, so they leave the terminal kind unknown — the
        // same treatment a skipped AlternateContent branch gets in enter_alt.
        f.tc_last_block = match id.local.as_str() {
            "p" => Some(TcEnd::Paragraph),
            "tbl" => Some(TcEnd::Other),
            _ => None,
        };
    }
}

/// Whether the wrapper frame at `idx` (a `w:sdtContent` or `w:customXml`) sits
/// at block level: walking outward past it, an inherently block-level container
/// is met before any `w:p` (or no `w:p` is met at all). Wrapper frames
/// themselves are transparent to the walk — a run-level wrapper inside a
/// paragraph does not make a nested wrapper block-level. MS-OI29500
/// §22.1.2.77 (f) / §22.1.2.78 (c) list these parents at block, cell, and row
/// level only.
fn wrapper_is_block_level(frames: &[Frame], idx: usize) -> bool {
    for f in frames[..idx].iter().rev() {
        // An unresolved ancestor that may be the paragraph or a block container: block level is unknown.
        if f.is_p || f.unresolved & (U_P | U_BLOCK) != 0 {
            return false;
        }
        if f.block_parent_name.is_some() {
            return true;
        }
    }
    true
}

/// Whether the direct parent is a `w:sdtContent` / `w:customXml` whose block level an unresolved ancestor decides: the walk
/// of `wrapper_is_block_level` reaches an element of unresolved namespace named like a paragraph or a block container
/// before it reaches a known one.
fn wrapper_block_level_undecided(state: &State) -> bool {
    observation_contract! {
        rules: "-";
        collections: "field.frames*1";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    let Some((parent, outer)) = state.frames.split_last() else { return false };
    if !(parent.is_sdt_content || parent.is_custom_xml) {
        return false;
    }
    for f in outer.iter().rev() {
        if f.is_p || f.block_parent_name.is_some() {
            return false;
        }
        if f.unresolved & (U_P | U_BLOCK) != 0 {
            return true;
        }
    }
    false
}

/// The prohibited direct parent of an `m:oMath` or `m:oMathPara`, when the
/// innermost open frame is one: an inherently block-level container, or a
/// `w:sdtContent` / `w:customXml` sitting at block level. Returns the parent's
/// local name for the finding message.
fn prohibited_parent(state: &State) -> Option<&'static str> {
    observation_contract! {
        rules: "-";
        collections: "field.frames*4";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    let parent = state.frames.last()?;
    if let Some(name) = parent.block_parent_name {
        return Some(name);
    }
    let idx = state.frames.len() - 1;
    if parent.is_sdt_content && wrapper_is_block_level(&state.frames, idx) {
        return Some("sdtContent");
    }
    if parent.is_custom_xml && wrapper_is_block_level(&state.frames, idx) {
        return Some("customXml");
    }
    None
}

/// `MATH-PLACEMENT` (MS-OI29500 Part 1 §22.1.2.77 notes (b), (d), (e), (f) and
/// §22.1.2.78 notes (b), (c), (d)): judge a math element against its ancestors,
/// which are exactly the frames already open — this runs before the element's own
/// frame is pushed. Story parts only: the documented refusals concern document
/// content. A stray math island (math content with no `m:oMath` anywhere above it)
/// is reported once, at its root element, not once per descendant.
fn check_math_placement(state: &mut State, id: &ElemId, role: PartRole, part: &str, acc: &mut Acc) {
    observation_contract! {
        rules: "MATH-PLACEMENT";
        collections: "field.frames*7,field.withheld*1";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    if !role.is_story() || !id.m() {
        return;
    }
    let in_omath = state.frames.iter().any(|f| f.is_omath);
    let in_math = state.frames.iter().any(|f| f.is_math);
    let in_stray = state.frames.iter().any(|f| f.is_math && !f.is_omath && !f.is_omath_para);
    let in_omath_para = state.frames.iter().any(|f| f.is_omath_para);
    let in_parapr = state.frames.iter().any(|f| f.is_omath_parapr);
    let in_p = state.frames.iter().any(|f| f.is_p);
    // An ancestor whose namespace is unresolved withholds an absence only when its local name is the missing ancestor's.
    let unresolved = |roles: u8| state.frames.iter().any(|f| f.unresolved & roles != 0);
    // A finding an unresolved ancestor could be hiding is reported as undecided, never dropped silently.
    let mut undecided = false;
    match id.local.as_str() {
        "oMath" => {
            if in_omath {
                acc.add(&crate::MATH_PLACEMENT, Some(part.to_string()), format!("m:oMath in {part} is nested inside another m:oMath"));
            }
            if !in_p {
                if unresolved(U_P) {
                    undecided = true;
                } else {
                    acc.add(&crate::MATH_PLACEMENT, Some(part.to_string()), format!("m:oMath in {part} occurs outside any w:p"));
                }
            }
            if let Some(parent) = prohibited_parent(state) {
                acc.add_graded(
                    &crate::MATH_PLACEMENT_PROHIBITED_PARENT,
                    Some(part.to_string()),
                    format!("m:oMath in {part} is a direct child of w:{parent}"),
                );
            } else if wrapper_block_level_undecided(state) {
                undecided = true;
            }
        }
        "oMathPara" => {
            if in_math {
                acc.add(&crate::MATH_PLACEMENT, Some(part.to_string()), format!("m:oMathPara in {part} is a descendant of a math element"));
            }
            if !in_p {
                if unresolved(U_P) {
                    undecided = true;
                } else {
                    acc.add(&crate::MATH_PLACEMENT, Some(part.to_string()), format!("m:oMathPara in {part} occurs outside any w:p"));
                }
            }
            if let Some(parent) = prohibited_parent(state) {
                acc.add_graded(
                    &crate::MATH_PLACEMENT_PROHIBITED_PARENT,
                    Some(part.to_string()),
                    format!("m:oMathPara in {part} is a direct child of w:{parent}"),
                );
            } else if wrapper_block_level_undecided(state) {
                undecided = true;
            }
        }
        // Paragraph properties are a legal child of oMathPara, not stray content.
        "oMathParaPr" if in_omath_para => {}
        // Only an unresolved ancestor named like a math element can be the `m:oMath` family this is judged against.
        _ if !in_omath && !in_stray && !in_parapr && unresolved(U_MATH) => undecided = true,
        _ if !in_omath && !in_stray && !in_parapr => {
            // Batch b6 (Word for the web, 2026-11-07): a lone stray math
            // element opened clean and rendered as plain text, unlike the
            // placement cases above, which drew the corruption banner —
            // so this one case reports at Warning, not the rule's Error.
            acc.add_graded(
                &crate::MATH_PLACEMENT_STRAY_WARN,
                Some(part.to_string()),
                format!("m:{} in {part} is math content outside any m:oMath", id.local),
            );
        }
        _ => {}
    }
    if undecided {
        state.withheld.insert("MATH-PLACEMENT");
    }
}

/// `PROTECTION-PASSWORD` (MS-OI29500 Part 1 §17.15.1.93 note (c)): in a settings
/// part, a `w:documentProtection` or `w:writeProtection` element carrying any
/// AG_Password attribute must carry algorithmName, hashValue, and spinCount
/// together, or Word will not open the file. (Batch b6: Word for the web
/// opens a partial set clean, so the finding reports at Warning.)
/// AG_Password is exactly the four
/// attributes algorithmName, hashValue, saltValue, spinCount in both the Strict
/// and the Transitional wml.xsd; the separate AG_TransitionalPassword group
/// (cryptProviderType, cryptAlgorithmClass, …, hash, salt) is the legacy
/// protection format Word itself writes and opens, so it never triggers this
/// rule. A password attribute repeated under a second prefix bound to the
/// same namespace is reported here rather than silently read as present (a
/// same-prefix duplicate is rejected earlier, as a malformed attribute).
fn check_protection(id: &ElemId, attrs: &[Attribute], res: &NamespaceResolver, role: PartRole, part: &str, acc: &mut Acc) {
    observation_contract! {
        rules: "PROTECTION-PASSWORD";
        collections: "type.Vec*1";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    if !role.is_settings() || !id.w() || !matches!(id.local.as_str(), "documentProtection" | "writeProtection") {
        return;
    }
    let count = |name: &str| -> usize {
        let w_form =
            attrs.iter().filter(|a| ns_matches(res.resolve_attribute(a.key).0, NS_W) && a.key.local_name().as_ref() == name.as_bytes()).count();
        let plain_form = attrs
            .iter()
            .filter(|a| {
                let k = a.key.as_ref();
                !k.contains(&b':') && k == name.as_bytes()
            })
            .count();
        w_form + plain_form
    };
    let names = ["algorithmName", "hashValue", "saltValue", "spinCount"];
    if !names.iter().any(|n| count(n) > 0) {
        return;
    }
    if let Some(dup) = names.iter().find(|n| count(n) > 1) {
        acc.add(
            &crate::PROTECTION_PASSWORD,
            Some(part.to_string()),
            format!("w:{} in {part} carries the password attribute {dup} more than once", id.local),
        );
        return;
    }
    // An attribute of unresolved namespace may be the one that is "missing": its presence is not decided.
    let unknown = |name: &str| {
        attrs.iter().any(|a| matches!(res.resolve_attribute(a.key).0, ResolveResult::Unknown(_)) && a.key.local_name().as_ref() == name.as_bytes())
    };
    if ["algorithmName", "hashValue", "spinCount"].into_iter().any(|n| count(n) == 0 && unknown(n)) {
        acc.note(format!(
            "w:{} in {part} has a password attribute of unresolved namespace; whether a required one is missing was not decided",
            id.local
        ));
        acc.set_incomplete();
    }
    let missing: Vec<&str> = ["algorithmName", "hashValue", "spinCount"].into_iter().filter(|n| count(n) == 0 && !unknown(n)).collect();
    if !missing.is_empty() {
        acc.add(
            &crate::PROTECTION_PASSWORD,
            Some(part.to_string()),
            format!(
                "w:{} in {part} carries password attributes without {}; MS-OI29500 documents algorithmName, hashValue, and spinCount as required together",
                id.local,
                missing.join(", ")
            ),
        );
    }
}

/// Record the Word 97–2003 compatibility flag from a settings part. The
/// `w:uiCompat97to2003` element is an on/off setting (`ST_OnOff`): presence
/// with no `w:val`, or an operative `w:val` other than `false`/`0`/`off`, sets it.
///
/// Recorded decision (PR 3 / #10093): when `w:val` is present but obscured by a
/// general entity or unreadable, this function intentionally keeps the legacy
/// pre-PR-3 On branch rather than changing verdicts before a Word measurement on
/// an entity-obscured compatibility flag in a tolerated settings part (follow-up
/// measurement owed).
fn record_compat_flag(state: &mut State, id: &ElemId, attrs: &[Attribute], res: &NamespaceResolver, role: PartRole) {
    if role.is_settings() && id.w() && id.local == "uiCompat97to2003" {
        let off = match attr_ns_value(attrs, res, NS_W, b"val") {
            Some(val) => match val.operative() {
                Some(v) => v.eq_ignore_ascii_case("false") || v == "0" || v.eq_ignore_ascii_case("off"),
                // Recorded decision: obscured `w:val` (GENERAL_ENTITY) stays on the
                // legacy On branch pending Word measurement; see follow-up issue.
                None => false,
            },
            // Omitted `w:val` (or malformed escape): legacy On branch.
            None => false,
        };
        if !off {
            state.compat_97 = true;
        }
    }
}

/// Collect the two sides of the footnotePr/endnotePr join: special note
/// definitions (a `w:footnote`/`w:endnote` in a notes part whose `w:type`
/// is separator, continuationSeparator, or continuationNotice) and listing
/// entries (a `w:footnote`/`w:endnote` whose parent is `w:footnotePr` /
/// `w:endnotePr` in a SETTINGS part — the listing child exists only in
/// the document-wide form, CT_FtnDocProps; the section-wide form,
/// CT_FtnProps, admits only numbering/positioning children).
fn record_note_pr(state: &mut State, id: &ElemId, attrs: &[Attribute], res: &NamespaceResolver, role: PartRole) {
    observation_contract! {
        rules: "-";
        collections: "field.frames*2,field.note_listings_e*1,field.note_listings_f*1,field.special_notes*2";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    if !id.w() || (id.local != "footnote" && id.local != "endnote") {
        return;
    }
    let is_end = id.local == "endnote";
    // An identifier this part could not read is an unknown identifier: the collection it belongs to is unestablished.
    if attr_unknown(attrs, res, NS_W, b"id") {
        state.note_loss |= if role.is_settings() { if is_end { NOTE_LIST_E } else { NOTE_LIST_F } } else { NOTE_DEFS };
    }
    if role.is_settings() && state.frames.last().is_some_and(|f| f.unresolved & if is_end { U_ENDNOTEPR } else { U_FOOTNOTEPR } != 0) {
        state.note_loss |= if is_end { NOTE_LIST_E } else { NOTE_LIST_F };
    }
    if ((is_end && role.is_endnotes()) || (!is_end && role.is_footnotes()))
        && let Some(t) = attr_ns_legacy(attrs, res, NS_W, b"type")
        && matches!(t.as_str(), "separator" | "continuationSeparator" | "continuationNotice")
        && let Some(x) = attr_ns_legacy(attrs, res, NS_W, b"id").map(DecimalId::parse)
    {
        if state.special_notes.len() >= state.fact_cap {
            state.note_capped = true;
        } else {
            state.special_notes.push((x, is_end, t));
        }
    }
    if role.is_settings()
        && let Some(parent) = state.frames.last()
    {
        let listed = if is_end { parent.is_endnote_pr } else { parent.is_footnote_pr };
        if listed && let Some(x) = attr_ns_legacy(attrs, res, NS_W, b"id").map(DecimalId::parse) {
            let list = if is_end { &mut state.note_listings_e } else { &mut state.note_listings_f };
            if list.len() >= state.fact_cap {
                state.note_capped = true;
            } else {
                list.push(x);
            }
        }
    }
}

/// `HEADERSOURCE-PRESENT` (MS-OI29500 §17.14.16 note (a)): a
/// `w:headerSource` under `w:mailMerge` in a settings part — "Word
/// fails to open WordprocessingML documents in which this element is
/// present." The element's only schema location is as a mailMerge
/// child, so presence is judged there.
fn check_header_source(state: &mut State, id: &ElemId, role: PartRole, part: &str, acc: &mut Acc) {
    observation_contract! {
        rules: "HEADERSOURCE-PRESENT";
        collections: "field.frames*2,field.withheld*1";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    if role.is_settings() && id.w() && id.local == "headerSource" && state.frames.last().is_some_and(|f| f.unresolved & U_MAILMERGE != 0) {
        // The parent may be the `w:mailMerge` this is judged against: not decided.
        state.withheld.insert("HEADERSOURCE-PRESENT");
    }
    if role.is_settings() && id.w() && id.local == "headerSource" && state.frames.last().is_some_and(|f| f.is_mail_merge) {
        acc.add(
            &crate::HEADERSOURCE_PRESENT,
            Some(part.to_string()),
            format!("w:headerSource is present under w:mailMerge in {part}; Word fails to open documents in which this element is present"),
        );
    }
}

/// Schema-defined integer bounds for DrawingML custom geometry types (`dml-main.xsd`).
/// `ST_CoordinateUnqualified` (§20.1.10.19): `i32::MIN * 12_700 ..= i32::MAX * 12_700`.
const DML_COORD_MIN: i64 = -27_273_042_329_600;
const DML_COORD_MAX: i64 = 27_273_042_316_900;
/// `ST_Angle` (§20.1.10.3): `xsd:int`.
const DML_ANGLE_MIN: i64 = i32::MIN as i64;
const DML_ANGLE_MAX: i64 = i32::MAX as i64;

/// Schema lexical domains and integer bounds used by the custom geometry types in `dml-main.xsd`.
#[derive(Clone, Copy)]
enum CoordKind {
    /// `ST_PositiveCoordinate` (§20.1.10.41, path dimensions): integer only, `0..=27273042316900`.
    PositiveCoordinate,
    /// `ST_AdjCoordinate` (§20.1.10.2, coordinates/radii): `ST_CoordinateUnqualified`
    /// (`-27273042329600..=27273042316900`), `ST_UniversalMeasure`, or `ST_GeomGuideName`.
    AdjCoordinate,
    /// `ST_AdjAngle` (§20.1.10.1, angles): `ST_Angle` (`xsd:int`, `-2147483648..=2147483647`)
    /// or `ST_GeomGuideName`.
    AdjAngle,
}

impl CoordKind {
    fn allows_guide_name(self) -> bool {
        matches!(self, Self::AdjCoordinate | Self::AdjAngle)
    }

    fn int_in_range(self, value: i64) -> bool {
        match self {
            Self::PositiveCoordinate => (0..=DML_COORD_MAX).contains(&value),
            Self::AdjCoordinate => (DML_COORD_MIN..=DML_COORD_MAX).contains(&value),
            Self::AdjAngle => (DML_ANGLE_MIN..=DML_ANGLE_MAX).contains(&value),
        }
    }
}

/// Classification of a custom geometry attribute value against its lexical domain.
#[derive(Clone, Copy, PartialEq, Eq)]
enum CoordLiteral {
    /// Valid in-range integer, or (for adjustable attributes) a non-numeric guide name or
    /// universal measure.
    Valid,
    /// Measured-refused decimal-fraction spelling (#8231, Word for Mac 16.114.4, 2026-12-02):
    /// raw XML attribute source matching `[ ]*-?[0-9]+\.[0-9]+[ ]*` with an `i64`-representable
    /// whole part.
    MeasuredDecimalFraction,
    /// Any other invalid numeric literal (unmeasured signs such as `+`, non-space whitespace
    /// padding, entity/character-reference-encoded spellings, empty/whitespace-only, lone sign,
    /// lone dot, leading/trailing dot, scientific notation, integer outside its schema type's
    /// bounds or whole part outside `i64` range, or non-integer on an integer-only type).
    OtherInvalid,
}

/// Return `(raw_source, value)` for an unprefixed attribute by exact name, carrying parse-level
/// reference taint.
///
/// `raw_source` is the undecoded UTF-8 attribute slice from the XML source (preserving character
/// references, entity references, and literal `\t`/`\r`/`\n` before XML 1.0 attribute-value
/// normalization), while `value` carries [`AttrValue`] (or `None` on malformed escapes).
pub(crate) fn dml_attr_value<'a>(attrs: &'a [Attribute<'a>], name: &[u8]) -> Option<(&'a str, Option<AttrValue>)> {
    let attr = attrs.iter().find(|a| a.key.as_ref() == name)?;
    let raw_source = std::str::from_utf8(attr.value.as_ref()).ok()?;
    Some((raw_source, crate::xml::attr_value(attr)))
}

/// Legacy DML attribute accessor returning `(raw_source, normalized)` where `normalized` is
/// `Some` for operative values and `None` for general entities or malformed escapes. New checks
/// must use [`dml_attr_value`] instead.
pub(crate) fn dml_attr_values_legacy<'a>(attrs: &'a [Attribute<'a>], name: &[u8]) -> Option<(&'a str, Option<String>)> {
    let (raw_source, value) = dml_attr_value(attrs, name)?;
    Some((raw_source, value.and_then(AttrValue::into_operative)))
}

/// Whether `raw_source` (undecoded, unnormalized XML attribute value) belongs to the
/// measured-refused decimal-fraction lexical set (#8231, Word for Mac 16.114.4, 2026-12-02):
/// optional surrounding ASCII spaces (`' '`), optional leading `-`, one or more ASCII digits,
/// `.`, one or more ASCII digits, with an `i64`-representable signed whole part.
///
/// Unmeasured spellings — `+`-prefixed fractions, non-space whitespace (`\t`, `\r`, `\n`,
/// non-ASCII spaces), character-reference or entity encodings, exponent forms, leading/trailing
/// dot forms, empty/whitespace-only values, and out-of-`i64`-range whole parts — return `false`
/// and never take the `Error` / `Observed` path.
fn is_measured_decimal_fraction(raw_source: &str) -> bool {
    let trimmed = raw_source.trim_matches(' ');
    let Some((signed_whole, frac)) = trimmed.split_once('.') else { return false };
    let whole = signed_whole.strip_prefix('-').unwrap_or(signed_whole);
    !whole.is_empty()
        && !frac.is_empty()
        && whole.chars().all(|c| c.is_ascii_digit())
        && frac.chars().all(|c| c.is_ascii_digit())
        && signed_whole.parse::<i64>().is_ok()
}

/// Classify unqualified numeric literals using both the raw XML attribute source and its
/// XML 1.0 normalized value. Other tokens in adjustable attributes may be guide names
/// (including `3cd4`), or a unit-qualified `ST_UniversalMeasure` for coordinates.
/// Values whose XML 1.0 normalization failed (such as DOCTYPE-declared or unresolvable entity
/// references) classify as [`CoordLiteral::OtherInvalid`] so they reach the Warning path using
/// their raw text and never enter the `Error` / `Observed` path.
fn classify_dml_coord(raw_source: &str, normalized: Option<&str>, kind: CoordKind) -> CoordLiteral {
    let Some(normalized) = normalized else {
        return CoordLiteral::OtherInvalid;
    };
    let value = normalized.trim_matches([' ', '\t', '\r', '\n']);
    if let Ok(int_value) = value.parse::<i64>() {
        return if kind.int_in_range(int_value) { CoordLiteral::Valid } else { CoordLiteral::OtherInvalid };
    }
    if is_measured_decimal_fraction(raw_source) {
        return CoordLiteral::MeasuredDecimalFraction;
    }
    let unsigned = value.strip_prefix(['+', '-']).unwrap_or(value);
    let numeric =
        unsigned.is_empty() || unsigned == "." || (unsigned.starts_with(|c: char| c.is_ascii_digit() || c == '.') && value.parse::<f64>().is_ok());
    if kind.allows_guide_name() && !numeric { CoordLiteral::Valid } else { CoordLiteral::OtherInvalid }
}

/// The parser keeps each custom geometry scope even inside AlternateContent.
fn in_custom_geometry(state: &State, id: &ElemId) -> bool {
    observation_contract! {
        rules: "-";
        collections: "field.frames*1";
        scope: "custom geometry ancestry of the current XML event";
        loss: "XML event/depth budget";
        fallback: "use ancestry of events already scanned";
        package_loss: "independent";
    }
    (id.a() && id.local == "custGeom") || state.frames.last().is_some_and(|frame| frame.in_custom_geometry)
}

/// Observed-Error custom geometry attributes (#8231): only measured decimal-fraction spellings in
/// `wR`/`hR` on `a:arcTo` (Transitional or Strict DrawingML namespace) have desktop consumer
/// refusal measurements (Word for Mac 16.114.4, 2026-12-02).
fn is_observed_decimal_attr(local: &str, attr: &str) -> bool {
    local == "arcTo" && matches!(attr, "wR" | "hR")
}

/// Schema-typed custom geometry attributes of CT_Path2D, CT_Path2DArcTo, CT_AdjPoint2D,
/// CT_GeomRect, CT_XYAdjustHandle, CT_PolarAdjustHandle and CT_ConnectionSite in the model.
/// Entries outside [`is_observed_decimal_attr`] (and unmeasured invalid literals on any entry)
/// are unmeasured and graded Warning / MsDocumented.
fn dml_coord_spec(local: &str, is_path: bool) -> &'static [(&'static str, CoordKind)] {
    use CoordKind::{AdjAngle, AdjCoordinate, PositiveCoordinate};
    match local {
        "arcTo" => &[("wR", AdjCoordinate), ("hR", AdjCoordinate), ("stAng", AdjAngle), ("swAng", AdjAngle)],
        "pt" | "pos" => &[("x", AdjCoordinate), ("y", AdjCoordinate)],
        "rect" => &[("l", AdjCoordinate), ("t", AdjCoordinate), ("r", AdjCoordinate), ("b", AdjCoordinate)],
        "ahXY" => &[("minX", AdjCoordinate), ("maxX", AdjCoordinate), ("minY", AdjCoordinate), ("maxY", AdjCoordinate)],
        "ahPolar" => &[("minR", AdjCoordinate), ("maxR", AdjCoordinate), ("minAng", AdjAngle), ("maxAng", AdjAngle)],
        "cxn" => &[("ang", AdjAngle)],
        "path" if is_path => &[("w", PositiveCoordinate), ("h", PositiveCoordinate)],
        _ => &[],
    }
}

/// Root namespace profile of the part currently being scanned.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum PartProfile {
    /// Root element namespace resolved to a Transitional (non-Strict) URI.
    Transitional,
    /// Root element namespace resolved to a Strict OOXML URI (`http://purl.oclc.org/ooxml/...`).
    Strict,
    /// Root element namespace could not be resolved by the scanner (for example, entity-obscured
    /// `xmlns`, undeclared prefix, or no namespace binding).
    #[default]
    Unresolved,
}

/// Record the namespace profile of this part's root element.
fn record_root_profile(state: &mut State, is_root: bool, id: &ElemId) {
    if is_root {
        state.part_profile = match id.ns {
            Some(ns) if !id.unresolved && is_strict_ooxml_ns(ns) => PartProfile::Strict,
            Some(ns) if !id.unresolved && !ns.is_empty() => PartProfile::Transitional,
            _ => PartProfile::Unresolved,
        };
    }
}

/// Whether a namespace URI belongs to the Strict OOXML family (`http://purl.oclc.org/ooxml/...`).
fn is_strict_ooxml_ns(ns: &[u8]) -> bool {
    ns.starts_with(b"http://purl.oclc.org/ooxml/")
}

/// Whether `ns` is an exact full namespace URI proven by a Word measurement to be rejected as an
/// `mc:Choice/@Requires` capability without confounding MCE rejection.
///
/// Currently always returns `false`: no capability is populated by inference.
fn is_unsupported_word_mce_capability(ns: &[u8]) -> bool {
    let _ = ns;
    false
}

/// Whether `ns` is an exact full namespace URI known to be supported by Word as an
/// `mc:Choice/@Requires` capability.
///
/// The measured anchor is `http://schemas.microsoft.com/office/word/2010/wordprocessingShape`
/// (`wps`, corpus document `d60c276dc845` and Word for Mac 16.114.4 context probes).
/// The remaining entries are Word's own main WordprocessingML namespace (`w`) and the complete
/// URIs of Word's shipped MCE capability namespaces (`wordprocessingGroup`,
/// `wordprocessingCanvas`, `wordprocessingInk`, `wordprocessingDrawing`, 2010/2012
/// WordprocessingML, and 2010/2012 DrawingML extensions) that Word resolves as `Requires`
/// capabilities.
///
/// Match by exact URI equality only — closed list, never prefix or namespace-family matching.
/// Additions require a Word measurement or a Word-produced document showing the `Requires` value.
fn is_word_mce_capability(ns: &[u8]) -> bool {
    matches!(
        ns,
        // WordprocessingML main namespace (w).
        b"http://schemas.openxmlformats.org/wordprocessingml/2006/main"
            // Word 2010 shapes (wps — measured anchor).
            | b"http://schemas.microsoft.com/office/word/2010/wordprocessingShape"
            // Word 2010 shape groups, drawing canvas, ink, and drawing extensions (wpg, wpc, wpi, wp14).
            | b"http://schemas.microsoft.com/office/word/2010/wordprocessingGroup"
            | b"http://schemas.microsoft.com/office/word/2010/wordprocessingCanvas"
            | b"http://schemas.microsoft.com/office/word/2010/wordprocessingInk"
            | b"http://schemas.microsoft.com/office/word/2010/wordprocessingDrawing"
            // Word 2010 and 2012 WordprocessingML extensions (w14, w15).
            | b"http://schemas.microsoft.com/office/word/2010/wordml"
            | b"http://schemas.microsoft.com/office/word/2012/wordml"
            // Office 2010 and 2012 DrawingML extensions (a14, pic14, dgm14, cdr14, a15, c15, cs).
            | b"http://schemas.microsoft.com/office/drawing/2010/main"
            | b"http://schemas.microsoft.com/office/drawing/2010/picture"
            | b"http://schemas.microsoft.com/office/drawing/2010/diagram"
            | b"http://schemas.microsoft.com/office/drawing/2010/chartDrawing"
            | b"http://schemas.microsoft.com/office/drawing/2012/main"
            | b"http://schemas.microsoft.com/office/drawing/2012/chart"
            | b"http://schemas.microsoft.com/office/drawing/2012/chartStyle"
    )
}

/// Three-state evaluation outcome of an `mc:Choice/@Requires` attribute.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ChoiceState {
    /// Every required prefix resolved to an exact URI in [`is_word_mce_capability`] (or `Requires`
    /// was absent — measured in Word for Mac probe `r1`).
    Supported,
    /// At least one required prefix resolved to a URI not on the allowlist, could not be resolved
    /// (undeclared, malformed, or entity-obscured), or `Requires` itself was empty or unreadable.
    /// When encountered before selection is established, uncertainty persists forward through
    /// later branches (even when a later `Choice` names a supported capability) and never reaches
    /// back to an earlier definitively selected Supported `Choice`; after selection is
    /// established, the branch is definitively unselected.
    Unresolved,
    /// Reserved for capabilities a Word measurement proves Word rejects without confounding MCE
    /// rejection. Never populated by inference; [`is_unsupported_word_mce_capability`] always
    /// returns `false` today.
    Unsupported,
}

/// Whether `c` is a legal XML 1.0 (5th ed.) `NCNameStartChar` (`NameStartChar` without `':'`).
fn is_ncname_start_char(c: char) -> bool {
    let u = c as u32;
    matches!(
        u,
        0x0041..=0x005A
            | 0x005F
            | 0x0061..=0x007A
            | 0x00C0..=0x00D6
            | 0x00D8..=0x00F6
            | 0x00F8..=0x02FF
            | 0x0370..=0x037D
            | 0x037F..=0x1FFF
            | 0x200C..=0x200D
            | 0x2070..=0x218F
            | 0x2C00..=0x2FEF
            | 0x3001..=0xD7FF
            | 0xF900..=0xFDCF
            | 0xFDF0..=0xFFFD
            | 0x10000..=0xEFFFF
    )
}

/// Whether `c` is a legal XML 1.0 (5th ed.) `NCNameChar` (`NameChar` without `':'`).
fn is_ncname_char(c: char) -> bool {
    if is_ncname_start_char(c) {
        return true;
    }
    let u = c as u32;
    matches!(u, 0x002D | 0x002E | 0x0030..=0x0039 | 0x00B7 | 0x0300..=0x036F | 0x203F..=0x2040)
}

/// Whether `s` is a valid XML 1.0 Namespaces `NCName` (`NCNameStartChar NCNameChar*`).
fn is_xml_ncname(s: &str) -> bool {
    let mut chars = s.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    is_ncname_start_char(first) && chars.all(is_ncname_char)
}

/// Evaluate a single prefix token from `mc:Choice/@Requires` against [`is_word_mce_capability`].
fn prefix_requires_state(prefix: &str, res: &NamespaceResolver, declared: &[Vec<String>], own_decls: &[String]) -> ChoiceState {
    observation_contract! {
        rules: "-";
        collections: "type.Vec*1";
        scope: "namespace scope for one mc:Choice Requires prefix";
        loss: "XML event/depth budget; entity-obscured xmlns declaration";
        fallback: "treat unlisted, undeclared, malformed, or entity-obscured prefix bindings as unresolved rather than supported or unsupported";
        package_loss: "independent";
    }
    if !is_xml_ncname(prefix) {
        return ChoiceState::Unresolved;
    }
    if nearest_binding(declared, own_decls, prefix) == Binding::Unresolved {
        return ChoiceState::Unresolved;
    }
    let qname = format!("{prefix}:_");
    match res.resolve_attribute(QName(qname.as_bytes())).0 {
        ResolveResult::Bound(Namespace(ns)) if is_word_mce_capability(ns) => ChoiceState::Supported,
        ResolveResult::Bound(Namespace(ns)) if is_unsupported_word_mce_capability(ns) => ChoiceState::Unsupported,
        _ => ChoiceState::Unresolved,
    }
}

/// Evaluate an `mc:Choice` element's `Requires` attribute into [`ChoiceState`]:
/// - Missing `Requires` is [`ChoiceState::Supported`] (measured in Word for Mac probe `r1`:
///   fractional radii inside an `mc:Choice` with no `Requires` attribute are refused).
/// - If every whitespace-delimited prefix resolves to an exact URI in [`is_word_mce_capability`],
///   returns [`ChoiceState::Supported`].
/// - If any prefix resolves to a URI in [`is_unsupported_word_mce_capability`] (currently none),
///   returns [`ChoiceState::Unsupported`].
/// - Otherwise (any unlisted URI, undeclared/malformed prefix, empty `Requires`, or
///   entity-obscured `Requires` / `xmlns`), returns [`ChoiceState::Unresolved`].
fn choice_requires_state(attrs: &[Attribute], res: &NamespaceResolver, declared: &[Vec<String>], own_decls: &[String]) -> ChoiceState {
    observation_contract! {
        rules: "-";
        collections: "type.Vec*1";
        scope: "mc:Choice Requires attribute evaluation in current namespace scope";
        loss: "XML event/depth budget; entity-obscured Requires or xmlns declaration";
        fallback: "withhold Error by returning Unresolved when Requires or any prefix binding is unlisted, empty, undeclared, or unreadable";
        package_loss: "independent";
    }
    let Some(attr) = attrs.iter().find(|a| a.key.as_ref() == b"Requires") else {
        return ChoiceState::Supported;
    };
    let Some(attr_val) = crate::xml::attr_value(attr) else {
        return ChoiceState::Unresolved;
    };
    let Some(value) = attr_val.operative() else {
        return ChoiceState::Unresolved;
    };
    let mut saw_prefix = false;
    let mut unresolved = false;
    for prefix in value.split([' ', '\t', '\r', '\n']).filter(|prefix| !prefix.is_empty()) {
        saw_prefix = true;
        match prefix_requires_state(prefix, res, declared, own_decls) {
            ChoiceState::Supported => {}
            ChoiceState::Unsupported => return ChoiceState::Unsupported,
            ChoiceState::Unresolved => unresolved = true,
        }
    }
    if !saw_prefix || unresolved { ChoiceState::Unresolved } else { ChoiceState::Supported }
}

/// Enclosing `mc:AlternateContent` selection status for custom geometry checks.
#[derive(Clone, Copy, PartialEq, Eq)]
enum DmlBranchSelection {
    /// Outside every `mc:AlternateContent`, or inside a definitively selected branch of every
    /// enclosing `mc:AlternateContent`.
    Selected,
    /// Inside a definitively unselected branch of at least one enclosing `mc:AlternateContent`
    /// (for example, a later `Choice` or `mc:Fallback` after a Supported `Choice` with no pending
    /// uncertainty).
    Unselected,
    /// At least one enclosing `AlternateContent` has unresolved selection (for example, an
    /// Unresolved `Choice` or direct-child entity reference with unexamined replacement markup
    /// before selection, any later branch in that block even when a later `Choice` names a
    /// supported capability, an `mc:Fallback` after Choices when no selection was established, a
    /// trailing `Choice`, second resolved `mc:Fallback`, unresolved branch, or direct-child entity
    /// reference with unexamined replacement markup after a leading `mc:Fallback`, or an
    /// entity-obscured `AlternateContent` / `xmlns` / `Requires`) and none is definitively
    /// unselected.
    Unresolved,
    /// Inside a leading `mc:Fallback` (no selection established and selection not yet determinable
    /// at that position) in one or more enclosing `mc:AlternateContent` blocks, with every other
    /// enclosing `mc:AlternateContent` Selected (none definitively Unselected and none already
    /// Unresolved). Several enclosing blocks may be pending at once; findings buffer on the
    /// innermost pending block. On close, an otherwise-selected inner block (closing with exactly
    /// one resolved `mc:Fallback`, no `Choice`, no unresolved branch, no second resolved
    /// `mc:Fallback`, and no direct-child entity reference with unexamined replacement markup)
    /// hands its findings to the nearest pending outer block, which determines the final grade
    /// (resolving as Selected only when no pending outer block remains). If any pending block sees
    /// a `Choice`, a second resolved `mc:Fallback`, an unresolved branch, or a direct-child entity
    /// reference with unexamined replacement markup — or fails to close before scan exit — its
    /// deferred findings resolve as Unresolved (`Warning`, never `Error`).
    PendingLeadingFallback,
}

/// Determine whether the current XML event sits in a definitively selected branch, a
/// definitively unselected branch, an unresolved `AlternateContent` context, or a leading
/// `mc:Fallback` (no selection established and selection not yet determinable at that position)
/// whose selection awaits block close.
fn dml_branch_selection(state: &State) -> DmlBranchSelection {
    observation_contract! {
        rules: "-";
        collections: "field.alt_stack*1";
        scope: "enclosing mc:AlternateContent branch selection for the current XML event";
        loss: "XML event/depth budget";
        fallback: "evaluate enclosing AlternateContent frames already scanned";
        package_loss: "independent";
    }
    let mut unresolved = false;
    let mut pending = false;
    for ctx in &state.alt_stack {
        if ctx.is_mc && !ctx.selection_unresolved {
            if ctx.in_selected_branch {
                continue;
            }
            if ctx.in_pending_fallback {
                pending = true;
            } else {
                return DmlBranchSelection::Unselected;
            }
        } else {
            unresolved = true;
        }
    }
    if unresolved {
        DmlBranchSelection::Unresolved
    } else if pending {
        DmlBranchSelection::PendingLeadingFallback
    } else {
        DmlBranchSelection::Selected
    }
}

/// Report invalid custom geometry literals from the XML events in every branch.
/// Measured Errors require ALL of: Transitional part profile + definitively selected branch at
/// every enclosing level (bare drawing, first Supported `mc:Choice` before any uncertainty or
/// leading `Fallback`, or a leading `mc:Fallback` in a closed block containing exactly one
/// resolved `mc:Fallback`, no `Choice`, no unresolved branch, no second resolved `mc:Fallback`,
/// and no direct-child entity reference with unexamined replacement markup; `AlternateContent`
/// branches are evaluated locally in document order with forward-only uncertainty even when a
/// later `Choice` names a supported capability, and a leading `mc:Fallback` is deferred until
/// block close so `Error` requires selection proven at block close) + measured fractional geometry
/// (`a:arcTo` `wR`/`hR`). Everything else is Warning, buffered in `out` (bounded to one entry past
/// the per-rule finding cap) and flushed after all XML parts have been scanned so Warnings cannot
/// crowd out measured Errors at the cap.
///
/// Leading-Fallback verdict boundary: by deliberate consequence of the deferral rule (not as
/// incidents — `Error` requires selection proven at block close, with nested pending blocks
/// handing findings outward to the nearest pending outer block):
/// - a leading `mc:Fallback` followed by any `Choice` -> `Warning` (selection unestablished;
///   measured `s2`/`s2b` + `s2-int`);
/// - a block with a second resolved `mc:Fallback`, an unresolved branch, or a direct-child entity
///   reference with unexamined replacement markup -> the first `mc:Fallback` is not established as
///   selected -> `Warning` (and `Incomplete` from the unexamined entity when no `Error` is
///   emitted);
/// - an unclosed block, or a scan budget stop before the block closes -> selection unproven ->
///   no `Error` from the deferred findings (the verdict may be `Incomplete` from the stop itself).
///
/// Warning grade precedence for measured fractional geometry:
/// 1. Strict part profile, definitively unselected enclosing `mc:AlternateContent` branch, OR
///    unresolved part profile alone (selection established or bare content)
///    -> `Warning` / `Observed` (`DmlWarnEvidence::ObservedContext`).
/// 2. Unresolved `AlternateContent` selection (only in a non-Strict part with no definitively
///    unselected enclosing branch; Strict part or definitively unselected enclosing branch stays
///    `Warning` / `Observed`)
///    -> `Warning` / `MsDocumented` (`DmlWarnEvidence::Unmeasured`).
fn check_dml_coordinates(state: &mut State, id: &ElemId, attrs: &[Attribute], part: &str, out: &mut PartScan, acc: &mut Acc) {
    observation_contract! {
        rules: "DML-COORDINATE";
        collections: "field.alt_stack*1,field.dml_coordinate_warnings*2,field.frames*1,field.pending_dml_findings*1";
        scope: "source-local custom geometry attribute values";
        loss: "source unavailable or malformed; XML event/depth budget";
        fallback: "measured decimal-fraction spellings ([ ]*-?[0-9]+\\.[0-9]+[ ]* raw XML source) in a:arcTo wR/hR (Transitional or Strict DrawingML namespace) receive Error with Observed evidence only when the part profile is Transitional and every enclosing AlternateContent is definitively selected in document order (bare drawing, first Supported Choice before any uncertainty or leading Fallback, or a leading Fallback in a closed block containing exactly one resolved Fallback, no Choice, no unresolved branch, no second resolved Fallback, and no direct-child entity reference with unexamined replacement markup; branches are evaluated locally so after an Unresolved Choice or direct-child entity reference with unexamined replacement markup before selection uncertainty persists forward through later branches even when a later Choice names a supported capability and never reaches back to an earlier definitively selected Choice, while a leading Fallback has no selection established and selection not yet determinable at that position so it is deferred to block close, with nested pending blocks handing findings outward to the nearest pending outer block). Leading-Fallback verdict boundary (deliberate consequences of requiring selection proven at block close, not incidents): (1) a leading Fallback followed by any Choice -> Warning (selection unestablished; measured s2/s2b + s2-int); (2) a block with a second resolved Fallback, an unresolved branch, or a direct-child entity reference with unexamined replacement markup -> the first Fallback is not established as selected -> Warning (and Incomplete from the unexamined entity when no Error is emitted); (3) an unclosed block, or a scan budget stop before the block closes -> selection unproven -> no Error from the deferred findings (verdict may be Incomplete from the stop itself). In each non-Error leading-Fallback case, findings grade Warning with MsDocumented evidence in a non-Strict part with no definitively unselected enclosing branch (Strict parts and definitively unselected enclosing branches grade Warning with Observed evidence). Warning grade precedence: Strict parts, definitively unselected enclosing AlternateContent branches (a later Choice or Fallback after a Supported Choice with no pending uncertainty), and unresolved part profiles alone (selection established or bare content) report Warning with Observed evidence, while Warning with MsDocumented evidence is reserved for unresolved AlternateContent selection in a non-Strict part with no definitively unselected enclosing branch (Strict parts and definitively unselected enclosing branches always report Warning with Observed evidence); other invalid schema-typed custom geometry attributes and unmeasured or unresolvable lexical classes receive Warning with MsDocumented evidence; measured Errors are emitted ahead of Warnings; report invalid values in the scanned prefix";
        package_loss: "independent";
    }
    if !id.a() || !in_custom_geometry(state, id) {
        return;
    }
    if id.local == "custGeom" {
        acc.ran_dml_coordinate();
    }
    let is_path = id.local == "path"
        && state.frames.iter().rev().find(|frame| !frame.alt && frame.alt_branch_prev.is_none()).is_some_and(|frame| frame.is_path_lst);
    for &(attr_name, kind) in dml_coord_spec(&id.local, is_path) {
        let Some((raw_source, normalized)) = dml_attr_values_legacy(attrs, attr_name.as_bytes()) else { continue };
        let warning_evidence = match classify_dml_coord(raw_source, normalized.as_deref(), kind) {
            CoordLiteral::Valid => continue,
            CoordLiteral::MeasuredDecimalFraction if is_observed_decimal_attr(&id.local, attr_name) => {
                match (state.part_profile, dml_branch_selection(state)) {
                    (PartProfile::Transitional, DmlBranchSelection::Selected) => {
                        acc.add_dml_coordinate_error(
                            part.to_string(),
                            format!("a:{} attribute {attr_name} has invalid coordinate or angle value {raw_source:?} in {part}", id.local),
                        );
                        continue;
                    }
                    (PartProfile::Strict, _) | (_, DmlBranchSelection::Unselected) | (PartProfile::Unresolved, DmlBranchSelection::Selected) => {
                        DmlWarnEvidence::ObservedContext
                    }
                    (PartProfile::Transitional | PartProfile::Unresolved, DmlBranchSelection::Unresolved) => DmlWarnEvidence::Unmeasured,
                    (PartProfile::Transitional | PartProfile::Unresolved, DmlBranchSelection::PendingLeadingFallback) => {
                        if state.pending_dml_total <= acc.limits.findings_per_rule
                            && let Some(ctx) = state.alt_stack.iter_mut().rev().find(|ctx| ctx.in_pending_fallback)
                        {
                            ctx.pending_dml_findings
                                .push(format!("a:{} attribute {attr_name} has invalid coordinate or angle value {raw_source:?} in {part}", id.local));
                            state.pending_dml_total = state.pending_dml_total.saturating_add(1);
                        }
                        continue;
                    }
                }
            }
            CoordLiteral::MeasuredDecimalFraction | CoordLiteral::OtherInvalid => DmlWarnEvidence::Unmeasured,
        };
        // Save one extra Warning past the cap to exercise the accumulator's truncation path
        // while emitting measured Errors first across all XML parts.
        if out.dml_coordinate_warnings.len() <= acc.limits.findings_per_rule {
            out.dml_coordinate_warnings.push((
                warning_evidence,
                format!("a:{} attribute {attr_name} has invalid coordinate or angle value {raw_source:?} in {part}", id.local),
            ));
        }
    }
}

/// The AlternateContent ancestry of one `w14:paraId` occurrence: one
/// `(block, branch instance)` pair per enclosing `mc:AlternateContent`
/// block, outermost first. Branch instance 0 means the occurrence is
/// inside the block but inside none of its branch elements.
type ParaPath = Vec<(u32, u32)>;

/// A branch instance whose element is an `mc:Choice` / `mc:Fallback` of unresolved namespace carries this bit: it
/// is a branch only if the element is the markup-compatibility one.
const BRANCH_UNKNOWN: u32 = 1 << 31;

/// How two occurrences of one paraId relate.
#[derive(PartialEq)]
enum Coexistence {
    /// Some enclosing block holds them in two different known branch instances: only one is ever selected.
    Excused,
    /// Nothing excuses them: both are in the content a reader selects.
    Coexist,
    /// They are excused only if an element of unresolved namespace is a branch element.
    Undecided,
}

/// Whether two occurrences can coexist in the content a reader
/// selects. They cannot — and the repeat is excused — exactly when
/// some block enclosing both holds them in two different branch
/// instances (two Choices, or a Choice and the Fallback): only one
/// branch of a block is ever selected. A branch instance of 0 (the
/// occurrence sits directly under the block) excuses nothing. Only the
/// established part of each path decides: a branch element of unresolved
/// namespace excuses nothing by itself and leaves the pair undecided
/// unless an established branch pair excuses it.
fn paths_relation(a: &ParaPath, b: &ParaPath) -> Coexistence {
    let (mut i, mut j) = (0usize, 0usize);
    let mut undecided = false;
    while let (Some(&(seq_a, branch_a)), Some(&(seq_b, branch_b))) = (a.get(i), b.get(j)) {
        match seq_a.cmp(&seq_b) {
            std::cmp::Ordering::Less => i += 1,
            std::cmp::Ordering::Greater => j += 1,
            std::cmp::Ordering::Equal => {
                if branch_a != 0 && branch_b != 0 && branch_a != branch_b {
                    if (branch_a | branch_b) & BRANCH_UNKNOWN == 0 {
                        return Coexistence::Excused;
                    }
                    undecided = true;
                }
                i += 1;
                j += 1;
            }
        }
    }
    if undecided { Coexistence::Undecided } else { Coexistence::Coexist }
}

#[cfg(test)]
fn paths_conflict(a: &ParaPath, b: &ParaPath) -> bool {
    paths_relation(a, b) == Coexistence::Coexist
}

/// How many mutually excused occurrences of one value are retained.
/// Beyond this the collection cannot prove uniqueness, and the scan
/// reports the part capped (INCOMPLETE) instead of guessing.
const PARA_OCC_RETAINED: usize = 4;

/// The occurrences of one paraId value in a part, in bounded form: a
/// set of representative occurrence paths that are pairwise mutually
/// excused, plus whether a conflicting pair has been seen.
#[derive(Default)]
struct ParaOcc {
    /// Retained representative paths, pairwise non-conflicting.
    reps: Vec<ParaPath>,
    /// A pair of occurrences that can coexist was seen: a duplicate.
    conflict: bool,
    /// More mutually excused occurrences arrived than are retained;
    /// uniqueness is unprovable for this value.
    overflow: bool,
    /// A pair was excused only if a branch element of unresolved namespace is a branch: whether they can coexist is
    /// undecided.
    undecided: bool,
}

impl ParaOcc {
    /// Record one occurrence at the given ancestry path (the established branches are in the path, unresolved ones
    /// marked `BRANCH_UNKNOWN`).
    fn record(&mut self, path: ParaPath) {
        observation_contract! {
            rules: "-";
            collections: "field.reps*3";
            scope: "source-local bounded extraction; no implicit document owner";
            loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
            fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
            package_loss: "independent";
        }

        if self.conflict {
            return;
        }
        for rep in &self.reps {
            match paths_relation(rep, &path) {
                Coexistence::Coexist => {
                    self.conflict = true;
                    return;
                }
                Coexistence::Undecided => self.undecided = true,
                Coexistence::Excused => {}
            }
        }
        if self.reps.len() < PARA_OCC_RETAINED {
            self.reps.push(path);
        } else {
            self.overflow = true;
        }
    }

    /// Whether a coexisting repeat of this value was seen.
    fn is_duplicate(&self) -> bool {
        self.conflict
    }
}

/// One enclosing `mc:AlternateContent` block on the scan stack.
struct AltCtx {
    /// This block's per-part sequence number.
    seq: u32,
    /// The branch instance the scan is currently inside: 0 = inside
    /// no branch element, otherwise the instance number assigned to
    /// the enclosing `mc:Choice` / `mc:Fallback` element.
    branch: u32,
    /// Whether the opening element resolved to the actual Markup Compatibility namespace (`NS_MC`).
    is_mc: bool,
    /// Whether this block has already seen any direct `Choice` child (`mc:Choice` or unresolved).
    choice_seen: bool,
    /// Whether this block has already seen any direct `Fallback` child (`mc:Fallback` or
    /// unresolved).
    fallback_seen: bool,
    /// Whether this `mc:AlternateContent` block has already seen its established selected branch
    /// (the first `Supported` `mc:Choice` while no uncertainty is pending and no leading
    /// `Fallback` preceded it).
    selected_seen: bool,
    /// Whether branch selection for this block is uncertain from this point forward (the
    /// `AlternateContent` element's namespace could not be resolved, an earlier direct
    /// `Choice`/`Fallback` before selection was unresolved, a `Choice` before selection evaluated
    /// to [`ChoiceState::Unresolved`], a direct-child entity reference with unexamined replacement
    /// markup appeared before selection was established, a `Choice` or second `Fallback` followed
    /// a leading `Fallback`, or `mc:Fallback` appeared after non-selected `Choice`s). Uncertainty
    /// persists forward through later branches (even when a later `Choice` names a supported
    /// capability) and never reaches back to an earlier definitively selected `Choice`.
    selection_unresolved: bool,
    /// Whether the scanner is currently inside this block's established selected branch.
    in_selected_branch: bool,
    /// Whether the scanner is currently inside a leading `mc:Fallback` (encountered before any
    /// `Choice` or earlier `Fallback`, with no selection established and selection not yet
    /// determinable at that position). Resolved at block close: selected only when the block
    /// closes containing exactly one resolved `mc:Fallback`, no `Choice`, no unresolved branch,
    /// no second resolved `mc:Fallback`, and no direct-child entity reference with unexamined
    /// replacement markup (handing findings to the nearest pending outer block when nested).
    in_pending_fallback: bool,
    /// Measured fractional `a:arcTo` `wR`/`hR` finding messages captured while inside a leading
    /// `mc:Fallback`, deferred until this block closes (or handed to the nearest pending outer
    /// block when nested) so `Error` requires selection proven at block close.
    pending_dml_findings: Vec<String>,
    /// `w:fldChar` begins (or ones of unreadable type) open in the current branch: those it inherits from
    /// `fld_in`, plus its own, minus the ends that close one.
    fld_open: u32,
    /// The open count this block starts with: the enclosing branch's `fld_open` when nested inside one, else
    /// `State::fld_alt_begins` (a top-level block stores its result back there). Every branch starts from it, and
    /// a block with no branch leaves it unchanged.
    fld_in: u32,
    /// The largest `fld_open` any closed branch of this block left (`None` before the first closes): only one
    /// branch is ever used, so this is the open count the block leaves, handed outward when the block closes. It
    /// can be lower than `fld_in` when every branch holds an end.
    fld_max_open: Option<u32>,
}

/// The `w14:paraId` / `w14:textId` family (MS-DOCX §2.6.2.3 and
/// §2.6.2.4): PARAID-VALUE findings are emitted on the spot;
/// PARAID-DUP occurrences are collected for the prefix report.
/// Story parts only — paragraphs live in stories. The function runs
/// for content inside `mc:AlternateContent` too (the event loop
/// calls it for suppressed elements): value checks apply everywhere,
/// and duplicate collection tracks each occurrence's full branch
/// ancestry — a repeat is excused exactly when the two occurrences
/// sit in different branch instances of some block enclosing both.
fn check_para_ids(state: &mut State, id: &ElemId, attrs: &[Attribute], res: &NamespaceResolver, role: PartRole, part: &str, acc: &mut Acc) {
    observation_contract! {
        rules: "PARAID-VALUE";
        collections: "field.alt_stack*1,field.para_ids*3";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    if !role.is_story() {
        return;
    }
    let para = attr_ns_legacy(attrs, res, NS_W14, b"paraId").map(HexId::parse);
    let text = attr_ns_legacy(attrs, res, NS_W14, b"textId").map(HexId::parse);
    if let Some(raw) = &para {
        if raw.out_of_range() {
            acc.add(
                &crate::PARAID_VALUE,
                Some(part.to_string()),
                format!(
                    "w14:paraId value {raw} on w:{} in {part} is out of range; MS-DOCX requires values greater than 0 and less than 0x80000000",
                    id.local
                ),
            );
        }
        let key = raw.clone();
        if state.para_ids.len() >= state.fact_cap && !state.para_ids.contains_key(&key) {
            state.fact_capped = true;
        } else {
            let path: ParaPath = state.alt_stack.iter().map(|ctx| (ctx.seq, ctx.branch)).collect();
            let occ = state.para_ids.entry(key).or_default();
            occ.record(path);
            if occ.overflow {
                state.fact_capped = true;
            }
        }
    }
    if let Some(raw) = &text {
        if raw.out_of_range() {
            acc.add(
                &crate::PARAID_VALUE,
                Some(part.to_string()),
                format!(
                    "w14:textId value {raw} on w:{} in {part} is out of range; MS-DOCX requires values greater than 0 and less than 0x80000000",
                    id.local
                ),
            );
        }
        if para.is_none() {
            acc.add(
                &crate::PARAID_VALUE,
                Some(part.to_string()),
                format!(
                    "w:{} in {part} carries w14:textId without w14:paraId; MS-DOCX requires any element with a textId to also have a paraId",
                    id.local
                ),
            );
        }
    }
}

/// Assign a branch instance for an `mc:Choice` / `mc:Fallback` opening.
///
/// Only a DIRECT child of an `mc:AlternateContent` element assigns:
/// the element frame below the new one must be the block itself. A
/// branch element nested deeper (inside a paragraph, say) is ordinary
/// content of whatever branch encloses it and assigns nothing. Each
/// assignment numbers a fresh instance — two Choices of one block
/// are different alternatives — and returns the block's previous
/// branch value, which the caller restores when the branch element
/// closes (its frame carries it; an empty element restores at once).
fn assign_alt_branch(
    state: &mut State,
    id: &ElemId,
    attrs: &[Attribute],
    res: &NamespaceResolver,
    own_decls: &[String],
) -> Option<(u32, bool, bool)> {
    observation_contract! {
        rules: "-";
        collections: "field.alt_stack*1,field.declared*1,field.frames*1";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    // A branch element of unresolved namespace is a branch only if it is the markup-compatibility one: its instance
    // is marked, and decides nothing by itself.
    let unresolved = id.unresolved;
    if !(id.ns == Some(NS_MC.as_bytes()) || id.unresolved) || (id.local != "Choice" && id.local != "Fallback") {
        return None;
    }
    if !state.frames.last().is_some_and(|f| f.alt) {
        return None;
    }
    let ctx = state.alt_stack.last_mut()?;
    let prev = (ctx.branch, ctx.in_selected_branch, ctx.in_pending_fallback);
    ctx.fld_open = ctx.fld_in;
    state.alt_branch_seq += 1;
    ctx.branch = state.alt_branch_seq | if unresolved { BRANCH_UNKNOWN } else { 0 };
    if id.local == "Choice" {
        ctx.choice_seen = true;
    }
    if ctx.selection_unresolved {
        ctx.in_selected_branch = false;
        ctx.in_pending_fallback = false;
    } else if ctx.is_mc && id.ns == Some(NS_MC.as_bytes()) {
        match id.local.as_str() {
            "Choice" if !ctx.selected_seen => {
                if ctx.fallback_seen {
                    // Fallback-first construction: a Choice following a leading Fallback leaves
                    // selection unestablished for both the leading Fallback and this Choice.
                    ctx.selection_unresolved = true;
                    ctx.in_selected_branch = false;
                    ctx.in_pending_fallback = false;
                } else {
                    match choice_requires_state(attrs, res, &state.declared, own_decls) {
                        ChoiceState::Supported => {
                            ctx.selected_seen = true;
                            ctx.in_selected_branch = true;
                            ctx.in_pending_fallback = false;
                        }
                        ChoiceState::Unsupported => {
                            ctx.in_selected_branch = false;
                            ctx.in_pending_fallback = false;
                        }
                        ChoiceState::Unresolved => {
                            ctx.selection_unresolved = true;
                            ctx.in_selected_branch = false;
                            ctx.in_pending_fallback = false;
                        }
                    }
                }
            }
            "Fallback" if !ctx.selected_seen => {
                if !ctx.choice_seen && !ctx.fallback_seen {
                    // Leading Fallback before any Choice: no selection is established and
                    // selection is not yet determinable at this position (selected only when the
                    // block closes with exactly one resolved Fallback, no Choice, no unresolved
                    // branch, no second resolved Fallback, and no direct-child entity reference
                    // with unexamined replacement markup).
                    ctx.fallback_seen = true;
                    ctx.in_selected_branch = false;
                    ctx.in_pending_fallback = true;
                } else {
                    ctx.fallback_seen = true;
                    ctx.selection_unresolved = true;
                    ctx.in_selected_branch = false;
                    ctx.in_pending_fallback = false;
                }
            }
            _ => {
                if id.local == "Fallback" {
                    ctx.fallback_seen = true;
                }
                ctx.in_selected_branch = false;
                ctx.in_pending_fallback = false;
            }
        }
    } else if unresolved {
        if id.local == "Fallback" {
            ctx.fallback_seen = true;
        }
        if !ctx.selected_seen {
            ctx.selection_unresolved = true;
        }
        ctx.in_selected_branch = false;
        ctx.in_pending_fallback = false;
    }
    Some(prev)
}

/// Restore the innermost block's branch value saved by
/// `assign_alt_branch` when its branch element closes.
fn restore_branch(state: &mut State, prev: Option<(u32, bool, bool)>) {
    observation_contract! {
        rules: "-";
        collections: "field.alt_stack*1";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    if let Some((prev_branch, prev_selected, prev_pending_fallback)) = prev
        && let Some(ctx) = state.alt_stack.last_mut()
    {
        ctx.branch = prev_branch;
        ctx.in_selected_branch = prev_selected;
        ctx.in_pending_fallback = prev_pending_fallback;
    }
}

fn on_open(state: &mut State, id: &ElemId, attrs: &[Attribute], res: &NamespaceResolver, role: PartRole, part: &str, acc: &mut Acc) {
    mark_block_content(state, id);
    check_math_placement(state, id, role, part, acc);
    check_protection(id, attrs, res, role, part, acc);
    check_header_source(state, id, role, part, acc);
    check_para_ids(state, id, attrs, res, role, part, acc);
    record_compat_flag(state, id, attrs, res, role);
    record_note_pr(state, id, attrs, res, role);
    if id.w() && id.local == "del" {
        state.del_depth += 1;
    }
    record_ids(state, id, attrs, res, role, part);
    record_structure(state, id, attrs, res, part, acc, false);
}

/// Handle self-closing/empty tags: check structural requirements like non-empty table cells, and record IDs.
fn on_empty(state: &mut State, id: &ElemId, attrs: &[Attribute], res: &NamespaceResolver, role: PartRole, part: &str, acc: &mut Acc) {
    observation_contract! {
        rules: "STRUCT-TC-NO-P";
        collections: "-";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    mark_block_content(state, id);
    check_math_placement(state, id, role, part, acc);
    check_protection(id, attrs, res, role, part, acc);
    check_header_source(state, id, role, part, acc);
    check_para_ids(state, id, attrs, res, role, part, acc);
    record_compat_flag(state, id, attrs, res, role);
    record_note_pr(state, id, attrs, res, role);
    if id.w() && id.local == "tc" && role.is_main() {
        acc.add(&crate::STRUCT_TC_NO_P, Some(part.to_string()), format!("w:tc in {part} has no block-level content"));
    }
    record_ids(state, id, attrs, res, role, part);
    record_structure(state, id, attrs, res, part, acc, true);
}

/// Record defined and referenced IDs across story parts (comments, footnotes, endnotes, bookmarks, revisions).
fn record_ids(state: &mut State, id: &ElemId, attrs: &[Attribute], res: &NamespaceResolver, role: PartRole, part: &str) {
    observation_contract! {
        rules: "-";
        collections: "field.docpr*1";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    if !role.is_story() {
        return;
    }
    record_comment_ids(state, id, attrs, res, role, part);
    record_note_ids(state, id, attrs, res, role, part);
    record_bookmark_ids(state, id, attrs, res, part);
    if id.w() && id.local == "permStart" {
        state.facts.perm_starts += 1;
    }
    record_revision_ids(state, id, attrs, res, part);
    record_reference_ids(state, id, attrs, res, role, part);
    if id.wp() && id.local == "docPr" {
        let cap = state.fact_cap;
        push_capped(&mut state.facts.docpr, cap, &mut state.fact_capped, attr_plain_legacy(attrs, b"id").map(DecimalId::parse), part);
    }
}

/// Record comment definitions, references, and paragraph IDs within comments parts.
/// Whether a comment range at this position is one Word honours: the main
/// or glossary story, outside any text box. MS-OI29500 Part 1 §17.13.4.4
/// note (c) and §17.13.4.3 note (b): Word ignores commentRangeStart and
/// commentRangeEnd under a header, footer, text box, footnote, or endnote.
fn range_scope(state: &mut State, role: PartRole) -> bool {
    observation_contract! {
        rules: "COMMENT-RANGE-UNPAIRED";
        collections: "field.frames*2,field.withheld*1";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    if !(role.is_main() || role.is_glossary()) || state.frames.iter().any(|f| f.is_txbx_content) {
        return false;
    }
    // Inside an unresolved `txbxContent` the range may be one Word ignores: neither collected nor judged.
    if state.frames.iter().any(|f| f.unresolved & U_TXBX != 0) {
        state.withheld.insert("COMMENT-RANGE-UNPAIRED");
        return false;
    }
    true
}

/// Collect one comment range id under the fact budget (the bookmark
/// pairing sets' discipline: at the cap, record the cap and stop).
fn collect_range_id(set: &mut BTreeSet<DecimalId>, cap: usize, capped: &mut bool, id: Option<DecimalId>) {
    observation_contract! {
        rules: "-";
        collections: "type.BTreeSet*1";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    if let Some(x) = id {
        if set.len() >= cap {
            *capped = true;
        } else {
            set.insert(x);
        }
    }
}

/// Collect canonical decimal comment IDs and range endpoints within the scan budget.
fn record_comment_ids(state: &mut State, id: &ElemId, attrs: &[Attribute], res: &NamespaceResolver, role: PartRole, part: &str) {
    observation_contract! {
        rules: "-";
        collections: "access.invalidate*1,field.comment_defs*1,field.comment_para_ids*2,field.comment_range_end_ids*1,field.comment_range_start_ids*1,field.comment_refs*1,field.entity_decls*1";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap; unreadable w14:paraId attribute";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    let cap = state.fact_cap;
    match id.local.as_str() {
        "comment" if id.w() && role.is_comments() => {
            push_capped(
                &mut state.facts.comment_defs,
                cap,
                &mut state.fact_capped,
                attr_ns_legacy(attrs, res, NS_W, b"id").map(DecimalId::parse),
                part,
            );
        }
        "commentReference" if id.w() => {
            push_capped(
                &mut state.facts.comment_refs,
                cap,
                &mut state.fact_capped,
                attr_ns_legacy(attrs, res, NS_W, b"id").map(DecimalId::parse),
                part,
            );
        }
        "commentRangeStart" if id.w() => {
            state.facts.comment_range_starts += 1;
            if range_scope(state, role) {
                collect_range_id(
                    &mut state.comment_range_start_ids,
                    state.fact_cap,
                    &mut state.fact_capped,
                    attr_ns_legacy(attrs, res, NS_W, b"id").map(DecimalId::parse),
                );
            }
        }
        "commentRangeEnd" if id.w() => {
            if range_scope(state, role) {
                collect_range_id(
                    &mut state.comment_range_end_ids,
                    state.fact_cap,
                    &mut state.fact_capped,
                    attr_ns_legacy(attrs, res, NS_W, b"id").map(DecimalId::parse),
                );
            }
        }
        "p" if id.w() && role.is_comments() => {
            if attr_unknown_bounded(attrs, res, &mut state.mc_scope, &state.entity_decls, TargetUri::W14, b"paraId") {
                state.facts.comment_para_ids.invalidate("w14:paraId attribute unreadable");
            }
            push_capped(
                &mut state.facts.comment_para_ids,
                cap,
                &mut state.fact_capped,
                attr_ns_legacy(attrs, res, NS_W14, b"paraId").map(HexId::parse),
                part,
            );
        }
        _ => {}
    }
}

/// Record footnote and endnote definitions and references.
fn record_note_ids(state: &mut State, id: &ElemId, attrs: &[Attribute], res: &NamespaceResolver, role: PartRole, part: &str) {
    observation_contract! {
        rules: "-";
        collections: "field.endnote_defs*1,field.endnote_refs*1,field.footnote_defs*1,field.footnote_refs*1";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    let cap = state.fact_cap;
    match id.local.as_str() {
        "footnoteReference" if id.w() => {
            push_capped(
                &mut state.facts.footnote_refs,
                cap,
                &mut state.fact_capped,
                attr_ns_legacy(attrs, res, NS_W, b"id").map(DecimalId::parse),
                part,
            );
        }
        "endnoteReference" if id.w() => {
            push_capped(
                &mut state.facts.endnote_refs,
                cap,
                &mut state.fact_capped,
                attr_ns_legacy(attrs, res, NS_W, b"id").map(DecimalId::parse),
                part,
            );
        }
        "footnote" if id.w() && role.is_footnotes() => {
            push_capped(
                &mut state.facts.footnote_defs,
                cap,
                &mut state.fact_capped,
                attr_ns_legacy(attrs, res, NS_W, b"id").map(DecimalId::parse),
                part,
            );
        }
        "endnote" if id.w() && role.is_endnotes() => {
            push_capped(
                &mut state.facts.endnote_defs,
                cap,
                &mut state.fact_capped,
                attr_ns_legacy(attrs, res, NS_W, b"id").map(DecimalId::parse),
                part,
            );
        }
        _ => {}
    }
}

/// Record bookmark start and end tags, tracking paired IDs up to the fact budget.
fn record_bookmark_ids(state: &mut State, id: &ElemId, attrs: &[Attribute], res: &NamespaceResolver, part: &str) {
    observation_contract! {
        rules: "-";
        collections: "field.bookmark_ends*2,field.bookmark_starts*3,field.bookmarks*1";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    match id.local.as_str() {
        "bookmarkStart" if id.w() => {
            // Counted before any budget logic: the compat counter must be exact
            // even when the paired-id set caps out.
            state.facts.bookmark_starts += 1;
            if state.bookmark_starts.len() >= state.fact_cap {
                state.fact_capped = true;
                return;
            }
            if let Some(x) = attr_ns_legacy(attrs, res, NS_W, b"id").map(DecimalId::parse) {
                state.bookmark_starts.insert(x.clone());
                push_capped(&mut state.facts.bookmarks, state.fact_cap, &mut state.fact_capped, Some(x), part);
            }
        }
        "bookmarkEnd" if id.w() => {
            if let Some(x) = attr_ns_legacy(attrs, res, NS_W, b"id").map(DecimalId::parse) {
                if state.bookmark_ends.len() >= state.fact_cap {
                    state.fact_capped = true;
                } else {
                    state.bookmark_ends.insert(x);
                }
            }
        }
        _ => {}
    }
}

/// Record revision IDs on change-tracking elements (`ins`, `del`, `moveFrom`, `moveTo`, etc.).
fn record_revision_ids(state: &mut State, id: &ElemId, attrs: &[Attribute], res: &NamespaceResolver, part: &str) {
    observation_contract! {
        rules: "-";
        collections: "field.revisions*1";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    let is_revision =
        matches!(id.local.as_str(), "ins" | "del" | "moveFrom" | "moveTo" | "rPrChange" | "pPrChange" | "sectPrChange" | "cellIns" | "cellDel");
    if id.w() && is_revision {
        push_capped(
            &mut state.facts.revisions,
            state.fact_cap,
            &mut state.fact_capped,
            attr_ns_legacy(attrs, res, NS_W, b"id").map(DecimalId::parse),
            part,
        );
    }
}

/// Record header, footer, style, and numbering references found in elements.
fn record_reference_ids(state: &mut State, id: &ElemId, attrs: &[Attribute], res: &NamespaceResolver, role: PartRole, part: &str) {
    observation_contract! {
        rules: "-";
        collections: "field.footer_refs*1,field.header_refs*1,field.num_ids*1,field.style_refs*1";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    let cap = state.fact_cap;
    match id.local.as_str() {
        "headerReference" if id.w() && role.is_main() => {
            push_capped(&mut state.facts.header_refs, cap, &mut state.fact_capped, attr_ns_legacy(attrs, res, NS_R, b"id").map(RelId::from), part);
        }
        "footerReference" if id.w() && role.is_main() => {
            push_capped(&mut state.facts.footer_refs, cap, &mut state.fact_capped, attr_ns_legacy(attrs, res, NS_R, b"id").map(RelId::from), part);
        }
        "pStyle" | "rStyle" if id.w() => {
            push_capped(&mut state.facts.style_refs, cap, &mut state.fact_capped, attr_ns_legacy(attrs, res, NS_W, b"val").map(StyleId::from), part);
        }
        "numId" if id.w() => {
            push_capped(&mut state.facts.num_ids, cap, &mut state.fact_capped, attr_ns_legacy(attrs, res, NS_W, b"val").map(DecimalId::parse), part);
        }
        _ => {}
    }
}

/// Insert a collected id/name into a set, honouring the fact budget.
fn insert_name<T: Ord>(into: &mut BTreeSet<T>, cap: usize, capped: &mut bool, value: Option<T>) {
    observation_contract! {
        rules: "-";
        collections: "type.BTreeSet*1";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    if let Some(v) = value {
        if into.len() >= cap {
            *capped = true;
        } else {
            into.insert(v);
        }
    }
}

/// Push a `(value, part)` pair into a vector, bounded by the fact capacity limit.
fn push_capped<T>(into: &mut Observed<Vec<(T, String)>>, cap: usize, capped: &mut bool, value: Option<T>, part: &str) {
    observation_contract! {
        rules: "-";
        collections: "access.invalidate*1,access.push_bounded*1,type.Observed*1,type.Vec*1";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    if into.len() >= cap {
        *capped = true;
        if value.is_some() {
            into.invalidate("collection fact budget");
        }
        return;
    }
    if let Some(value) = value {
        *capped |= into.push_bounded((value, part.to_string()), cap);
    }
}

/// Note a `w:fldChar` in skipped `mc:AlternateContent` content. A possible begin (a `begin`, or a type that cannot
/// be read as `end` or `separate`) is counted as open in the innermost block's current branch; an `end` closes one
/// begin opened earlier in that same branch. A begin outside any branch element cannot be paired, so it counts
/// at once toward `State::fld_alt_begins`.
fn note_skipped_fld_char(state: &mut State, id: &ElemId, attrs: &[Attribute], res: &NamespaceResolver) {
    observation_contract! {
        rules: "-";
        collections: "field.alt_stack*1";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    if !id.w() || id.local != "fldChar" {
        return;
    }
    let Some(attr) = select_fld_char_type(attrs, res) else {
        return;
    };
    let kind = crate::xml::attr_value_legacy(attr);
    let Some(ctx) = state.alt_stack.last_mut() else {
        // No block at all: count the begin toward `State::fld_alt_begins` at once.
        if !matches!(kind.as_deref(), Some("separate" | "end")) {
            state.fld_alt_begins = state.fld_alt_begins.saturating_add(1);
        }
        return;
    };
    let in_branch = ctx.branch != 0;
    match (kind.as_deref(), in_branch) {
        (Some("separate"), _) | (Some("end"), false) => {}
        (Some("end"), true) => ctx.fld_open = ctx.fld_open.saturating_sub(1),
        (_, true) => ctx.fld_open = ctx.fld_open.saturating_add(1),
        // A begin in a block but outside its branches is open in every outcome: count it in the block's result,
        // which replaces `fld_alt_begins` when the block closes.
        (_, false) => {
            ctx.fld_in = ctx.fld_in.saturating_add(1);
            ctx.fld_max_open = ctx.fld_max_open.map(|max| max.saturating_add(1));
        }
    }
}

/// When a direct `mc:Choice` / `mc:Fallback` branch closes (`prev` is the value `assign_alt_branch` returned),
/// keep the field begins it left open if no other branch of the block left more: only one branch is ever used,
/// so the block can leave at most the largest branch count open.
fn close_fld_branch(state: &mut State, prev: Option<(u32, bool, bool)>) {
    observation_contract! {
        rules: "-";
        collections: "field.alt_stack*1";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    if prev.is_none() {
        return;
    }
    let Some(ctx) = state.alt_stack.last_mut() else {
        return;
    };
    let open = std::mem::take(&mut ctx.fld_open);
    ctx.fld_max_open = Some(ctx.fld_max_open.map_or(open, |max| max.max(open)));
}

/// Hand the open count a closed `mc:AlternateContent` block leaves outward: to the enclosing block's branch when
/// the block is nested inside another skipped branch, otherwise to `State::fld_alt_begins`, where each may excuse
/// one later depth-0 end. Either way the count replaces the one the block started from (and may have lowered), so
/// an end in a later top-level block closes a begin an earlier block left.
fn hand_out_fld_begins(state: &mut State, open: u32) {
    observation_contract! {
        rules: "-";
        collections: "field.alt_stack*1";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    match state.alt_stack.last_mut().filter(|outer| outer.branch != 0) {
        Some(outer) => outer.fld_open = open,
        None => state.fld_alt_begins = open,
    }
}

/// Examine structural constraints such as fields, moves, deleted text, and custom XML elements.
fn record_structure(state: &mut State, id: &ElemId, attrs: &[Attribute], res: &NamespaceResolver, part: &str, acc: &mut Acc, empty: bool) {
    observation_contract! {
        rules: "CUSTOMXML-SCHEMA,STRUCT-DELTEXT";
        collections: "field.frames*1,field.move_from_end*1,field.move_from_names*1,field.move_from_start*2,field.move_start_ids*4,field.move_to_end*1,field.move_to_names*1,field.move_to_start*2,field.withheld*1";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    if !id.w() {
        return;
    }
    match id.local.as_str() {
        "fldChar" => {
            if let Some(attr) = select_fld_char_type(attrs, res) {
                match crate::xml::attr_value_legacy(attr).as_deref() {
                    Some("begin") => state.fld_depth += 1,
                    Some("end") => {
                        if state.fld_depth == 0 {
                            if state.fld_state_unknown {
                            } else if state.fld_unresolved_seen {
                                state.fld_end_withheld = true;
                            } else if state.fld_alt_begins > 0 {
                                state.fld_alt_begins -= 1;
                                state.fld_end_withheld = true;
                            } else {
                                state.fld_extra_end += 1;
                            }
                        } else {
                            state.fld_depth -= 1;
                        }
                    }
                    Some("separate") => {}
                    // Word accepts noncanonical spellings without requiring a balanced field;
                    // a present w:fldCharType whose value is obscured (general entity) or rejected
                    // likewise cannot be classified as canonical. Do not guess aliases or let the
                    // remaining canonical markers cause a Fail.
                    Some(_) | None => state.fld_noncanonical = true,
                }
            }
        }
        "moveFromRangeStart" => {
            state.facts.move_range_starts += 1;
            if let Some(x) = attr_ns_legacy(attrs, res, NS_W, b"id").map(DecimalId::parse) {
                if state.move_from_start.len() >= state.fact_cap || state.move_start_ids.len() >= state.fact_cap {
                    state.fact_capped = true;
                } else {
                    state.move_from_start.insert(x.clone());
                    state.move_start_ids.push(x);
                }
            }
            insert_name(&mut state.move_from_names, state.fact_cap, &mut state.fact_capped, attr_ns_legacy(attrs, res, NS_W, b"name"));
        }
        "moveFromRangeEnd" => {
            insert_name(
                &mut state.move_from_end,
                state.fact_cap,
                &mut state.fact_capped,
                attr_ns_legacy(attrs, res, NS_W, b"id").map(DecimalId::parse),
            );
        }
        "moveToRangeStart" => {
            state.facts.move_range_starts += 1;
            if let Some(x) = attr_ns_legacy(attrs, res, NS_W, b"id").map(DecimalId::parse) {
                if state.move_to_start.len() >= state.fact_cap || state.move_start_ids.len() >= state.fact_cap {
                    state.fact_capped = true;
                } else {
                    state.move_to_start.insert(x.clone());
                    state.move_start_ids.push(x);
                }
            }
            insert_name(&mut state.move_to_names, state.fact_cap, &mut state.fact_capped, attr_ns_legacy(attrs, res, NS_W, b"name"));
        }
        "moveToRangeEnd" => {
            insert_name(
                &mut state.move_to_end,
                state.fact_cap,
                &mut state.fact_capped,
                attr_ns_legacy(attrs, res, NS_W, b"id").map(DecimalId::parse),
            );
        }
        "ins" | "del" | "moveFrom" | "moveTo" => {
            if !empty {
                state.wrapper_depth += 1;
            }
        }
        "customXml" => {
            if state.wrapper_depth > 0 {
                acc.add(
                    &crate::CUSTOMXML_SCHEMA,
                    Some(part.to_string()),
                    format!("a w:customXml appears inside a revision or move wrapper in {part}; MS-OI29500 says Word will not open such a document"),
                );
            }
        }
        "t" if state.del_depth > 0 => {
            acc.add(&crate::STRUCT_DELTEXT, Some(part.to_string()), format!("a w:t element appears inside a w:del in {part}"));
        }
        "delText" if state.del_depth == 0 => {
            if state.frames.iter().any(|f| f.unresolved & U_DEL != 0) {
                // The enclosing element may be the `w:del` this is judged against: not decided.
                state.withheld.insert("STRUCT-DELTEXT");
            } else {
                acc.add(&crate::STRUCT_DELTEXT, Some(part.to_string()), format!("a w:delText element appears outside a w:del in {part}"));
            }
        }
        _ => {}
    }
}

/// The DrawingML main namespace (`a:blip`).
const NS_A: &str = "http://schemas.openxmlformats.org/drawingml/2006/main";
/// The VML namespace (`v:imagedata`).
const NS_V: &str = "urn:schemas-microsoft-com:vml";

/// Collect the relationship id named by a `w:contentPart` element, if any.
fn collect_content_part(id: &ElemId, attrs: &[Attribute], res: &NamespaceResolver, out: &mut Vec<RelId>, cap: usize, capped: &mut bool) {
    observation_contract! {
        rules: "-";
        collections: "type.Vec*1";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    if id.w()
        && id.local == "contentPart"
        && let Some(v) = attr_ns_legacy(attrs, res, NS_R, b"id")
    {
        if out.len() >= cap {
            *capped = true;
            return;
        }
        out.push(v.into());
    }
}

/// Collect native Word 2010 references in either branch for pairing exemptions, never the w:contentPart type check.
fn collect_ink_content_part(id: &ElemId, attrs: &[Attribute], res: &NamespaceResolver, out: &mut PartScan, cap: usize) {
    observation_contract! {
        rules: "-";
        collections: "field.ink_content_parts*2";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    if id.ns == Some(NS_W14.as_bytes())
        && id.local == "contentPart"
        && let Some(value) = attr_ns_legacy(attrs, res, NS_R, b"id")
    {
        if out.ink_content_parts.len() >= cap {
            out.ink_content_part_capped = true;
        } else {
            out.ink_content_parts.push(value.into());
        }
    }
}

/// Collect relationship references (`r:id`, `r:embed`, `r:link`) from element attributes up to the fact limit.
fn collect_refs(id: &ElemId, attrs: &[Attribute], res: &NamespaceResolver, out: &mut PartScan, cap: usize, capped: &mut bool) {
    observation_contract! {
        rules: "-";
        collections: "field.refs*2";
        scope: "bounded source-local relationship IDs for existing typed checks and conservative media use";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "preserve the existing reference facts; unsupported drawing-reference attributes only disable media absence";
        package_loss: "independent";
    }

    // headerReference/footerReference are checked by REF-HEADER, not REL-REF-MISSING.
    if id.w() && matches!(id.local.as_str(), "headerReference" | "footerReference") {
        return;
    }
    let vml_image = id.ns == Some(NS_V.as_bytes()) && id.local == "imagedata";
    let image_elem = (id.ns == Some(NS_A.as_bytes()) && id.local == "blip") || vml_image;
    for a in attrs {
        let key = a.key;
        let local = key.local_name();
        let l = local.as_ref();
        let namespace = match res.resolve_attribute(key).0 {
            ResolveResult::Bound(namespace) => namespace,
            // An unknown prefix cannot show this attribute is not a drawing reference.
            ResolveResult::Unknown(_) => {
                out.drawing_refs_complete = false;
                continue;
            }
            ResolveResult::Unbound => continue,
        };
        if namespace.as_ref() != NS_R.as_bytes() {
            // Legacy VML and Strict relationship attributes do not participate in the
            // Transitional reference checks but can prevent proving a drawing is absent.
            if (namespace.as_ref() == b"urn:schemas-microsoft-com:office:office" && l == b"relid")
                || namespace.as_ref() == b"http://purl.oclc.org/ooxml/officeDocument/relationships"
            {
                out.drawing_refs_complete = false;
            }
            continue;
        }
        if !matches!(l, b"id" | b"embed" | b"link") {
            out.drawing_refs_complete = false;
            continue;
        }
        let Some(v) = crate::xml::attr_value_legacy(a) else {
            out.drawing_refs_complete = false;
            continue;
        };
        if out.refs.len() >= cap {
            *capped = true;
            return;
        }
        out.refs.push(RefFact { attr: String::from_utf8_lossy(l).into_owned(), value: v.into(), image: image_elem, vml: vml_image });
    }
}

/// Report `STRUCT-MOVE-UNPAIRED` findings for items present in `set` but missing from `counterpart`.
fn report_unpaired(acc: &mut Acc, part: &str, tag: &str, set: &BTreeSet<DecimalId>, counterpart: &CompleteSet<&DecimalId>, want: &str) {
    observation_contract! {
        rules: "STRUCT-MOVE-UNPAIRED";
        collections: "access.missing*1,type.BTreeSet*1,type.CompleteSet*1";
        scope: "intentional per-part pairing; counterpart CompleteSet constructed only behind completed uncapped scanner barrier";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "suppress completion-dependent absence on scan loss; independent finish_prefix duplicate and extra-field-end findings survive";
        package_loss: "independent";
    }

    for id in set.iter().filter(|id| counterpart.missing(id)) {
        acc.add(&crate::STRUCT_MOVE_UNPAIRED, Some(part.to_string()), format!("{tag} with w:id {id} in {part} has no matching {want}"));
    }
}

/// Move names are paired only against proof-bearing complete counterpart collections.
fn report_name_pairs(acc: &mut Acc, part: &str, tag: &str, names: &BTreeSet<String>, want: &str, other: &CompleteSet<&String>) {
    observation_contract! {
        rules: "STRUCT-MOVE-UNPAIRED";
        collections: "access.missing*1,type.BTreeSet*1,type.CompleteSet*1";
        scope: "intentional per-part pairing; counterpart CompleteSet constructed only behind completed uncapped scanner barrier";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "suppress completion-dependent absence on scan loss; independent finish_prefix duplicate and extra-field-end findings survive";
        package_loss: "independent";
    }

    for name in names.iter().filter(|name| other.missing(name)) {
        acc.add(&crate::STRUCT_MOVE_UNPAIRED, Some(part.to_string()), format!("{tag} name {name} in {part} has no matching {want} name"));
    }
}

/// Report `STRUCT-MOVE-UNPAIRED` findings when a move start ID is reused within a single part.
fn report_duplicate_move_ids(acc: &mut Acc, part: &str, ids: &[DecimalId]) {
    observation_contract! {
        rules: "STRUCT-MOVE-UNPAIRED";
        collections: "type.BTreeSet*2";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    let mut seen = BTreeSet::new();
    let mut reported = BTreeSet::new();
    for id in ids {
        if !seen.insert(id) && reported.insert(id) {
            acc.add(&crate::STRUCT_MOVE_UNPAIRED, Some(part.to_string()), format!("move range-start id {id} appears more than once in {part}"));
        }
    }
}

/// Report `COMMENT-RANGE-UNPAIRED` findings for comment ranges that have a
/// start without an end or vice versa (collected only where Word honours
/// ranges — see `range_scope`).
fn report_comment_ranges(
    acc: &mut Acc,
    part: &str,
    starts: &BTreeSet<DecimalId>,
    ends: &BTreeSet<DecimalId>,
    complete_starts: &CompleteSet<&DecimalId>,
    complete_ends: &CompleteSet<&DecimalId>,
) {
    observation_contract! {
        rules: "COMMENT-RANGE-UNPAIRED";
        collections: "access.missing*2,type.BTreeSet*2,type.CompleteSet*2";
        scope: "intentional per-part pairing; counterpart CompleteSet constructed only behind completed uncapped scanner barrier";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "suppress completion-dependent absence on scan loss; independent finish_prefix duplicate and extra-field-end findings survive";
        package_loss: "independent";
    }

    for id in starts.iter().filter(|id| complete_ends.missing(id)) {
        acc.add(&crate::COMMENT_RANGE_UNPAIRED, Some(part.to_string()), format!("w:commentRangeStart with w:id {id} in {part} has no matching w:commentRangeEnd; Word anchors the comment at its commentReference instead of the range"));
    }
    for id in ends.iter().filter(|id| complete_starts.missing(id)) {
        acc.add(&crate::COMMENT_RANGE_UNPAIRED, Some(part.to_string()), format!("w:commentRangeEnd with w:id {id} in {part} has no matching w:commentRangeStart; Word anchors the comment at its commentReference instead of the range"));
    }
}

/// Bookmark endpoint absence requires complete counterparts in both directions.
fn report_bookmarks(
    acc: &mut Acc,
    part: &str,
    starts: &BTreeSet<DecimalId>,
    ends: &BTreeSet<DecimalId>,
    complete_starts: &CompleteSet<&DecimalId>,
    complete_ends: &CompleteSet<&DecimalId>,
) {
    observation_contract! {
        rules: "BOOKMARK-UNPAIRED";
        collections: "access.missing*2,type.BTreeSet*2,type.CompleteSet*2";
        scope: "intentional per-part pairing; counterpart CompleteSet constructed only behind completed uncapped scanner barrier";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "suppress completion-dependent absence on scan loss; independent finish_prefix duplicate and extra-field-end findings survive";
        package_loss: "independent";
    }

    for id in starts.iter().filter(|id| complete_ends.missing(id)) {
        acc.add(&crate::BOOKMARK_UNPAIRED, Some(part.to_string()), format!("w:bookmarkStart with w:id {id} in {part} has no matching w:bookmarkEnd"));
    }
    for id in ends.iter().filter(|id| complete_starts.missing(id)) {
        acc.add(&crate::BOOKMARK_UNPAIRED, Some(part.to_string()), format!("w:bookmarkEnd with w:id {id} in {part} has no matching w:bookmarkStart"));
    }
}

/// Materialize scanner-completion evidence for a counterpart set, after finish_completion's barrier.
fn completed_pairs<K: Eq + std::hash::Hash>(values: &BTreeSet<K>) -> Option<CompleteSet<&K>> {
    observation_contract! {
        rules: "-";
        collections: "access.into_complete_set*1,type.BTreeSet*1,type.CompleteSet*1,type.HashSet*1,type.Observed*1";
        scope: "intentional per-part pairing; counterpart CompleteSet constructed only behind completed uncapped scanner barrier";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "suppress completion-dependent absence on scan loss; independent finish_prefix duplicate and extra-field-end findings survive";
        package_loss: "independent";
    }

    Observed::complete(values.iter().collect::<HashSet<_>>()).into_complete_set()
}

/// Prefix-established pairing reports: their truth is decided by the scanned prefix alone, so they
/// are monotone (a longer scan cannot make them false) and are emitted on every scan, complete or
/// not. The rules in this class are:
///
/// - `FLD-UNBALANCED` for a `w:fldChar` `end` seen at field depth 0 — field nesting is ordered, so
///   the prefix proves the end is unbalanced unless a noncanonical field spelling makes the
///   story's field balance unreliable.
/// - `STRUCT-MOVE-UNPAIRED` for a duplicate move range-start id — once an id has appeared twice in
///   the prefix, the duplicate exists regardless of the rest.
/// - `PARAID-DUP` for a repeated `w14:paraId` value in the part — same reasoning.
fn finish_prefix(state: &State, part: &str, acc: &mut Acc) {
    observation_contract! {
        rules: "FLD-UNBALANCED,PARAID-DUP";
        collections: "field.move_start_ids*1,field.para_ids*1";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    report_duplicate_move_ids(acc, part, &state.move_start_ids);
    for (key, occ) in &state.para_ids {
        if occ.is_duplicate() {
            acc.add(
                &crate::PARAID_DUP,
                Some(part.to_string()),
                format!(
                    "w14:paraId value {key} appears on more than one element in {part}; MS-DOCX requires a paraId to be unique within the document part"
                ),
            );
        }
    }
    if state.fld_extra_end > 0 && !state.fld_noncanonical {
        acc.add(&crate::FLD_UNBALANCED, Some(part.to_string()), format!("{part} has {} w:fldChar end(s) with no open begin", state.fld_extra_end));
    }
}

/// Completion-dependent pairing reports: their truth needs the whole part, so they run only on a
/// complete scan. An unclosed `w:fldChar` begin, an unpaired move range start/end, a mismatched move
/// name or an unpaired bookmark could still be paired by content the scan has not read.
fn finish_completion(state: &State, part: &str, acc: &mut Acc) {
    observation_contract! {
        rules: "FLD-UNBALANCED";
        collections: "field.bookmark_ends*2,field.bookmark_starts*2,field.comment_range_end_ids*2,field.comment_range_start_ids*2,field.move_from_end*2,field.move_from_names*2,field.move_from_start*2,field.move_to_end*2,field.move_to_names*2,field.move_to_start*2";
        scope: "intentional per-part pairing; counterpart CompleteSet constructed only behind completed uncapped scanner barrier";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "suppress completion-dependent absence on scan loss; independent finish_prefix duplicate and extra-field-end findings survive";
        package_loss: "independent";
    }

    // Called only after a completed, uncapped source scan. A partial scan uses finish_prefix.
    let Some(from_start) = completed_pairs(&state.move_from_start) else { return };
    let Some(from_end) = completed_pairs(&state.move_from_end) else { return };
    let Some(to_start) = completed_pairs(&state.move_to_start) else { return };
    let Some(to_end) = completed_pairs(&state.move_to_end) else { return };
    let Some(from_names) = completed_pairs(&state.move_from_names) else { return };
    let Some(to_names) = completed_pairs(&state.move_to_names) else { return };
    let Some(bookmark_starts) = completed_pairs(&state.bookmark_starts) else { return };
    let Some(bookmark_ends) = completed_pairs(&state.bookmark_ends) else { return };
    let Some(comment_starts) = completed_pairs(&state.comment_range_start_ids) else { return };
    let Some(comment_ends) = completed_pairs(&state.comment_range_end_ids) else { return };
    let open = |family: u8| state.unresolved_families & family == 0;
    if open(FAMILY_MOVE) {
        report_unpaired(acc, part, "w:moveFromRangeStart", &state.move_from_start, &from_end, "w:moveFromRangeEnd");
        report_unpaired(acc, part, "w:moveFromRangeEnd", &state.move_from_end, &from_start, "w:moveFromRangeStart");
        report_unpaired(acc, part, "w:moveToRangeStart", &state.move_to_start, &to_end, "w:moveToRangeEnd");
        report_unpaired(acc, part, "w:moveToRangeEnd", &state.move_to_end, &to_start, "w:moveToRangeStart");
        report_name_pairs(acc, part, "w:moveFromRangeStart", &state.move_from_names, "w:moveToRangeStart", &to_names);
        report_name_pairs(acc, part, "w:moveToRangeStart", &state.move_to_names, "w:moveFromRangeStart", &from_names);
    }
    if open(FAMILY_BOOKMARK) {
        report_bookmarks(acc, part, &state.bookmark_starts, &state.bookmark_ends, &bookmark_starts, &bookmark_ends);
    }
    if open(FAMILY_COMMENT) {
        report_comment_ranges(acc, part, &state.comment_range_start_ids, &state.comment_range_end_ids, &comment_starts, &comment_ends);
    }
    if state.fld_depth > 0 && !state.fld_noncanonical && open(FAMILY_FIELD) {
        acc.add(&crate::FLD_UNBALANCED, Some(part.to_string()), format!("{part} has {} unclosed w:fldChar begin(s)", state.fld_depth));
    }
}

/// Whether running [`finish_completion`] on the accumulated state would emit at least one report.
/// A matched pair before the break emits nothing; an unmatched begin or end does. (A duplicate move
/// id is prefix-established, so it is not part of this test.)
fn completion_dependent_pending(state: &State) -> bool {
    observation_contract! {
        rules: "-";
        collections: "field.bookmark_ends*1,field.bookmark_starts*1,field.comment_range_end_ids*1,field.comment_range_start_ids*1,field.move_from_end*1,field.move_from_names*1,field.move_from_start*1,field.move_to_end*1,field.move_to_names*1,field.move_to_start*1";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    ((state.fld_depth > 0 || state.fld_end_withheld) && !state.fld_noncanonical)
        || state.move_from_start != state.move_from_end
        || state.move_to_start != state.move_to_end
        || state.move_from_names != state.move_to_names
        || state.bookmark_starts != state.bookmark_ends
        || state.comment_range_start_ids != state.comment_range_end_ids
}

/// A pairing family: the range elements whose counterparts one completion report joins.
const FAMILY_FIELD: u8 = 1;
const FAMILY_BOOKMARK: u8 = 2;
const FAMILY_COMMENT: u8 = 4;
const FAMILY_MOVE: u8 = 8;

/// The pairing family an element with this local name belongs to (0: none).
fn pairing_family(local: &str) -> u8 {
    match local {
        "fldChar" => FAMILY_FIELD,
        "bookmarkStart" | "bookmarkEnd" => FAMILY_BOOKMARK,
        "commentRangeStart" | "commentRangeEnd" => FAMILY_COMMENT,
        "moveFromRangeStart" | "moveFromRangeEnd" | "moveToRangeStart" | "moveToRangeEnd" => FAMILY_MOVE,
        _ => 0,
    }
}

/// Whether a completion report was withheld for a family an unresolved element could belong to AND something
/// in that family is unpaired or undecided: the part could not be examined for it (an unrelated unresolved
/// element, or a family with nothing pending, loses nothing).
fn unresolved_pairing_pending(state: &State) -> bool {
    observation_contract! {
        rules: "-";
        collections: "field.bookmark_ends*1,field.bookmark_starts*1,field.comment_range_end_ids*1,field.comment_range_start_ids*1,field.move_from_end*1,field.move_from_names*1,field.move_from_start*1,field.move_to_end*1,field.move_to_names*1,field.move_to_start*1";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    let families = state.unresolved_families;
    (families & FAMILY_FIELD != 0 && !state.fld_noncanonical && (state.fld_depth > 0 || state.fld_end_withheld))
        || (families & FAMILY_MOVE != 0
            && (state.move_from_start != state.move_from_end
                || state.move_to_start != state.move_to_end
                || state.move_from_names != state.move_to_names))
        || (families & FAMILY_BOOKMARK != 0 && state.bookmark_starts != state.bookmark_ends)
        || (families & FAMILY_COMMENT != 0 && state.comment_range_start_ids != state.comment_range_end_ids)
}

/// Ancestor roles (`U_*`) an element of unresolved namespace could play, from its local name alone.
const U_P: u8 = 1;
const U_DEL: u8 = 2;
/// A block container (or the `sdtContent`/`customXml` wrappers judged by context): the block level of a child is unknown.
const U_BLOCK: u8 = 4;
/// An unresolved element whose local name is an Office Math element: it may be the `m:*` ancestor of math content.
const U_MATH: u8 = 8;
/// An unresolved `mailMerge`: it may be the parent a `w:headerSource` is judged against.
const U_MAILMERGE: u8 = 16;
/// An unresolved `txbxContent`: comment ranges inside it may be ones Word ignores.
const U_TXBX: u8 = 32;
/// An unresolved `footnotePr` / `endnotePr`: it may be the parent whose `w:footnote` / `w:endnote` children are listings.
const U_FOOTNOTEPR: u8 = 64;
const U_ENDNOTEPR: u8 = 128;

/// Note collections left unestablished (`PartScan::note_loss`): the footnote listing, the endnote listing, and the
/// special note definitions of the part.
pub(crate) const NOTE_LIST_F: u8 = 1;
pub(crate) const NOTE_LIST_E: u8 = 2;
pub(crate) const NOTE_DEFS: u8 = 4;
pub(crate) const NOTE_ALL: u8 = 7;

/// What an unresolved `footnote` / `endnote` element could be in a part of this role: a listing entry in settings, a
/// definition in the matching notes part. An unresolved `endnote` is nothing to the footnote listing.
fn note_loss(state: &State, role: PartRole) -> u8 {
    let (footnote, endnote) = state.unresolved_note;
    let any = role.conflicting();
    let mut loss = state.note_loss | if state.note_capped { NOTE_ALL } else { 0 };
    if role.is_settings() || any {
        loss |= if footnote { NOTE_LIST_F } else { 0 } | if endnote { NOTE_LIST_E } else { 0 };
    }
    if (footnote && (role.is_footnotes() || any)) || (endnote && (role.is_endnotes() || any)) {
        loss |= NOTE_DEFS;
    }
    loss
}

/// Whether an attribute with this local name is present but cannot be read as the namespace's: an unresolved prefix, or
/// a value spelled through an entity this scan does not expand. Its value is unknown, never absent.
fn attr_unknown(attrs: &[Attribute], res: &NamespaceResolver, uri: &str, local: &[u8]) -> bool {
    attrs.iter().any(|a| {
        a.key.as_namespace_binding().is_none()
            && a.key.local_name().as_ref() == local
            && match res.resolve_attribute(a.key).0 {
                ResolveResult::Unknown(_) => true,
                r => ns_matches(r, uri) && crate::xml::attr_value_legacy(a).is_none(),
            }
    })
}

/// Like [`attr_unknown`], but an unresolved prefix counts as a possible key only when its
/// declared in-scope binding could still expand to the target URI under bounded namespace
/// matching ([`McNsScope::declared_unresolved_could_be`]): a same-name attribute bound through
/// a plain internal entity to a provably foreign namespace is not a possible key, matching the
/// literal-namespace control. Undeclared or reset prefixes stay possible (conservative).
fn attr_unknown_bounded(
    attrs: &[Attribute],
    res: &NamespaceResolver,
    mc_scope: &mut McNsScope,
    decls: &BTreeMap<String, String>,
    target: TargetUri,
    local: &[u8],
) -> bool {
    observation_contract! {
        rules: "COMMENTEX-LINK";
        collections: "type.BTreeMap*1";
        scope: "attributes of one element against in-scope namespace declarations and internal general entities";
        loss: "undeclared or unmodelled entity; expansion depth or 512-byte work bound";
        fallback: "return true for keys bound to target with unreadable values, uncertain/opaque unresolved bindings, or undeclared prefixes; return false for unprefixed keys, bound foreign namespaces, and provably foreign unresolved bindings";
        package_loss: "independent";
    }

    attrs.iter().any(|a| {
        a.key.as_namespace_binding().is_none()
            && a.key.local_name().as_ref() == local
            && match res.resolve_attribute(a.key).0 {
                ResolveResult::Unknown(pfx) => mc_scope.declared_unresolved_could_be(&lossy(&pfx), target, decls).unwrap_or(true),
                r => ns_matches(r, target.as_str()) && crate::xml::attr_value_legacy(a).is_none(),
            }
    })
}

/// The 124 local names of Office Math (ECMA-376 Part 1 §22.1.2, `shared-math.xsd`) elements,
/// in ASCII-sorted order: an unresolved ancestor is a possible math ancestor of a stray `m:*`
/// element only when it is named like one.
const OMML_NAMES: &[&str] = &[
    "acc",
    "accPr",
    "aln",
    "alnScr",
    "argPr",
    "argSz",
    "bar",
    "barPr",
    "baseJc",
    "begChr",
    "borderBox",
    "borderBoxPr",
    "box",
    "boxPr",
    "brk",
    "brkBin",
    "brkBinSub",
    "cGp",
    "cGpRule",
    "cSp",
    "chr",
    "count",
    "ctrlPr",
    "d",
    "dPr",
    "defJc",
    "deg",
    "degHide",
    "den",
    "diff",
    "dispDef",
    "e",
    "endChr",
    "eqArr",
    "eqArrPr",
    "f",
    "fName",
    "fPr",
    "func",
    "funcPr",
    "groupChr",
    "groupChrPr",
    "grow",
    "hideBot",
    "hideLeft",
    "hideRight",
    "hideTop",
    "intLim",
    "interSp",
    "intraSp",
    "jc",
    "lMargin",
    "lim",
    "limLoc",
    "limLow",
    "limLowPr",
    "limUpp",
    "limUppPr",
    "lit",
    "m",
    "mPr",
    "mathFont",
    "mathPr",
    "maxDist",
    "mc",
    "mcJc",
    "mcPr",
    "mcs",
    "mr",
    "nary",
    "naryLim",
    "naryPr",
    "noBreak",
    "nor",
    "num",
    "oMath",
    "oMathPara",
    "oMathParaPr",
    "objDist",
    "opEmu",
    "phant",
    "phantPr",
    "plcHide",
    "pos",
    "postSp",
    "preSp",
    "r",
    "rMargin",
    "rPr",
    "rSp",
    "rSpRule",
    "rad",
    "radPr",
    "sPre",
    "sPrePr",
    "sSub",
    "sSubPr",
    "sSubSup",
    "sSubSupPr",
    "sSup",
    "sSupPr",
    "scr",
    "sepChr",
    "show",
    "shp",
    "smallFrac",
    "strikeBLTR",
    "strikeH",
    "strikeTLBR",
    "strikeV",
    "sty",
    "sub",
    "subHide",
    "sup",
    "supHide",
    "t",
    "transp",
    "type",
    "vertJc",
    "wrapIndent",
    "wrapRight",
    "zeroAsc",
    "zeroDesc",
    "zeroWid",
];

fn is_omml_name(local: &str) -> bool {
    OMML_NAMES.binary_search(&local).is_ok()
}

fn unresolved_roles(id: &ElemId) -> u8 {
    if !id.unresolved {
        return 0;
    }
    let local = id.local.as_str();
    let math = if is_omml_name(local) { U_MATH } else { 0 };
    math | match local {
        "p" => U_P,
        "del" => U_DEL,
        "mailMerge" => U_MAILMERGE,
        "footnotePr" => U_FOOTNOTEPR,
        "endnotePr" => U_ENDNOTEPR,
        "txbxContent" => U_BLOCK | U_TXBX,
        "body" | "comment" | "docPartBody" | "endnote" | "footnote" | "ftr" | "hdr" | "tbl" | "tc" | "tr" | "sdtContent" | "customXml" => U_BLOCK,
        _ => 0,
    }
}

/// Result of reading `mc:Ignorable` at the `XML-UNDECLARED-PREFIX` grading boundary.
enum IgnorableAttr {
    /// Operative attribute value (clean, predefined XML escapes, or character references only).
    Operative(String),
    /// Deliberate general-entity expansion from a resolved DOCTYPE internal subset when
    /// `xml::attr_value` reported `GENERAL_ENTITY` taint.
    ///
    /// Recorded decision (PR 3 / #10093): existing grading behaviour pinned by
    /// `lib.rs::diagnostics_are_never_made_from_unknowns` grades this expanded value as
    /// `XML-UNDECLARED-PREFIX` rather than withholding. Whether Word expands general entities in
    /// `mc:Ignorable` inside a tolerated DOCTYPE part is unmeasured; follow-up measurement owed.
    DeliberatelyExpandedEntity(String),
    /// Inherited fallback expansion when `xml::attr_value` returned `None` (e.g. a malformed or
    /// XML-1.0-forbidden character reference such as `&#0;`, `&#1;`, or `&#X...;`) while a
    /// resolved DOCTYPE internal subset is present. Because `deliberately_expand_ignorable_entities`
    /// walks the raw bytes directly, any declared plain-text general entities present in the same
    /// attribute value (e.g. `mc:Ignorable="&u; &#0;"`) are also expanded into this same legacy
    /// grading branch. Preserves pre-PR-3 `delivered_attribute_value` behaviour.
    DeliberatelyExpandedMalformedOrMixedFallback(String),
    /// Unreadable value (obscured without a resolvable plain-text subset, or unexpandable reference).
    Unreadable,
}

/// Inherited expansion fallback for `mc:Ignorable` (bounded, non-recursive).
///
/// Reached whenever `xml::attr_value` withholds or rejects an `mc:Ignorable` value while a
/// resolved DOCTYPE internal subset is present — both for declared plain-text general entities
/// (recorded decision, PR 3 / #10093, pinned by `diagnostics_are_never_made_from_unknowns` pending
/// a Word measurement) and for malformed/forbidden XML 1.0 character references (such as `&#0;`,
/// `&#1;`, or `&#X...;`, including mixed values like `&u; &#0;` where declared plain-text general
/// entities in the same attribute are expanded alongside the character reference) that
/// `char::from_u32` still decodes (inherited pre-PR-3 behaviour).
/// Returns `None` on references outside predefined entities, character references, and plain-text
/// internal entities of a resolved DOCTYPE subset, or past the output bound.
fn deliberately_expand_ignorable_entities(raw: &[u8], decls: &BTreeMap<String, String>) -> Option<String> {
    observation_contract! {
        rules: "-";
        collections: "type.BTreeMap*1";
        scope: "one attribute value and the declarations of a resolved internal subset";
        loss: "a reference to anything but a predefined, character or plain internal entity; output bound";
        fallback: "return no value";
        package_loss: "independent";
    }

    let text = std::str::from_utf8(raw).ok()?;
    let mut out = String::new();
    let mut rest = text;
    while let Some(at) = rest.find('&') {
        out.push_str(rest.get(..at)?);
        let after = rest.get(at + 1..)?;
        let semi = after.find(';')?;
        let name = after.get(..semi)?;
        match name {
            "lt" => out.push('<'),
            "gt" => out.push('>'),
            "amp" => out.push('&'),
            "apos" => out.push('\''),
            "quot" => out.push('"'),
            _ => {
                let expansion = if let Some(number) = name.strip_prefix('#') {
                    let code = match number.strip_prefix(['x', 'X']) {
                        Some(hex) => u32::from_str_radix(hex, 16).ok()?,
                        None => number.parse().ok()?,
                    };
                    char::from_u32(code)?.to_string()
                } else {
                    decls.get(name).filter(|text| text.find(['&', '<']).is_none())?.clone()
                };
                out.push_str(&expansion);
            }
        }
        if out.len() > 8192 {
            return None;
        }
        rest = after.get(semi + 1..)?;
    }
    out.push_str(rest);
    Some(out)
}

/// Read `mc:Ignorable` through the parse-level [`AttrValue`] taint boundary, distinguishing
/// operative values, deliberate general-entity expansion from a resolved DOCTYPE subset, and the
/// inherited malformed-char-ref or mixed-fallback expansion (which also expands any declared
/// plain-text general entities in the same attribute value) when a resolved subset is present.
fn read_mc_ignorable(attr: &Attribute, entities: Option<&BTreeMap<String, String>>) -> IgnorableAttr {
    observation_contract! {
        rules: "-";
        collections: "type.BTreeMap*1";
        scope: "one mc:Ignorable attribute value and the declarations of a resolved internal subset";
        loss: "a reference to anything but a predefined, character or plain internal entity; output bound";
        fallback: "return Unreadable so the caller marks ignorable_unread";
        package_loss: "independent";
    }

    let parsed = crate::xml::attr_value(attr);
    let has_general_entity = match parsed {
        Some(value) if value.is_operative() => {
            if let Some(operative) = value.into_operative() {
                return IgnorableAttr::Operative(operative);
            }
            false
        }
        Some(_) => true,
        None => false,
    };
    match entities.and_then(|decls| deliberately_expand_ignorable_entities(&attr.value, decls)) {
        Some(expanded) if has_general_entity => IgnorableAttr::DeliberatelyExpandedEntity(expanded),
        Some(expanded) => IgnorableAttr::DeliberatelyExpandedMalformedOrMixedFallback(expanded),
        None => IgnorableAttr::Unreadable,
    }
}

/// Detect attribute prefixes that are undeclared or referenced in `mc:Ignorable` without a namespace declaration.
fn check_prefixes(
    declared: &[Vec<String>],
    attrs: &[Attribute],
    res: &NamespaceResolver,
    (extra, entities): (&[String], Option<&BTreeMap<String, String>>),
    out: &mut PartScan,
) {
    observation_contract! {
        rules: "-";
        collections: "field.unknown_prefixes*1,type.BTreeMap*1,type.Vec*1";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    for a in attrs {
        match res.resolve_attribute(a.key).0 {
            ResolveResult::Unknown(p) => push_unknown_prefix(out, declared, extra, Some(&lossy(&p))),
            ResolveResult::Bound(Namespace(ns)) if ns == NS_MC.as_bytes() && a.key.local_name().as_ref() == b"Ignorable" => {
                match read_mc_ignorable(a, entities) {
                    // Recorded decision (PR 3 / #10093): grade operative values, deliberate
                    // plain-text entity expansion (pinned by
                    // `diagnostics_are_never_made_from_unknowns`; Word measurement owed), and the
                    // inherited malformed-char-ref / mixed fallback when a resolved subset is present.
                    IgnorableAttr::Operative(v)
                    | IgnorableAttr::DeliberatelyExpandedEntity(v)
                    | IgnorableAttr::DeliberatelyExpandedMalformedOrMixedFallback(v) => {
                        for pfx in v.split_whitespace() {
                            if pfx != "xml" && nearest_binding(declared, extra, pfx) == Binding::Undeclared {
                                out.unknown_prefixes.push(pfx.to_string());
                            }
                        }
                    }
                    IgnorableAttr::Unreadable => {
                        out.ignorable_unread = true;
                    }
                }
            }
            _ => {}
        }
    }
}

/// What the nearest declaration of a prefix says about it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Binding {
    /// No declaration in scope, or the nearest one is an empty reset: the prefix is not declared.
    Undeclared,
    /// The nearest declaration has a value.
    Resolved,
    /// The nearest declaration exists, but its value cannot be expanded: the prefix is unknown.
    Unresolved,
}

/// Decide what `pfx` is from its NEAREST declaration: the element's own (`extra`), then each
/// enclosing scope outward. Declarations further out never speak for it.
fn nearest_binding(declared: &[Vec<String>], extra: &[String], pfx: &str) -> Binding {
    observation_contract! {
        rules: "-";
        collections: "type.Vec*1";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    let marked = |scope: &[String], mark: &str| scope.iter().any(|d| d.strip_prefix(mark) == Some(pfx));
    for scope in std::iter::once(extra).chain(declared.iter().rev().map(|scope| scope.as_slice())) {
        if marked(scope, UNRESOLVED_MARK) {
            return Binding::Unresolved;
        }
        if marked(scope, RESET_MARK) {
            return Binding::Undeclared;
        }
        if scope.iter().any(|d| d == pfx) {
            return Binding::Resolved;
        }
    }
    Binding::Undeclared
}

/// Extract XML namespace prefixes declared with `xmlns:prefix` in the given attributes.
fn declarations(attrs: &[Attribute]) -> Vec<String> {
    observation_contract! {
        rules: "-";
        collections: "type.HashSet*1,type.Vec*2";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    let mut seen = HashSet::new();
    let mut v = Vec::new();
    for a in attrs {
        if let Some(p) = a.key.as_ref().strip_prefix(b"xmlns:")
            && !p.is_empty()
        {
            let prefix = lossy(p);
            if !seen.insert(p) {
                v.push(format!("{UNRESOLVED_MARK}{prefix}"));
                continue;
            }
            v.push(prefix.clone());
            // The declaration exists but its value cannot be expanded: unknown, not undeclared. An empty
            // value un-declares the prefix for the scope it opens.
            match crate::xml::attr_value_legacy(a) {
                None => v.push(format!("{UNRESOLVED_MARK}{prefix}")),
                Some(value) if value.is_empty() => v.push(format!("{RESET_MARK}{prefix}")),
                Some(_) => {}
            }
        }
    }
    v
}

/// Marks a prefix, among a scope's declarations, whose declared value could not be resolved.
const UNRESOLVED_MARK: &str = "?";
/// Marks a prefix, among a scope's declarations, that an empty value un-declares. Neither mark can
/// begin an XML name, so a mark never collides with a prefix.
const RESET_MARK: &str = "!";

/// Record a prefix the resolver reports as unknown, unless its nearest declaration has a value that
/// cannot be resolved: that declaration is present, so the prefix is unknown, not "not declared".
/// The default namespace has no prefix to report: an unresolved default is unknown through element
/// resolution and never surfaces here (its empty prefix is not a diagnostic subject).
fn push_unknown_prefix(out: &mut PartScan, declared: &[Vec<String>], extra: &[String], prefix: Option<&str>) {
    observation_contract! {
        rules: "-";
        collections: "field.unknown_prefixes*1,type.Vec*1";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    if let Some(prefix) = prefix
        && !prefix.is_empty()
        && nearest_binding(declared, extra, prefix) != Binding::Unresolved
    {
        out.unknown_prefixes.push(prefix.to_string());
    }
}

/// Resolve a qualified XML element name against the namespace resolver into an [`ElemId`].
fn resolve_elem<'a>(res: &'a NamespaceResolver, name: QName<'_>) -> ElemId<'a> {
    let (r, local) = crate::xml::resolve_element(res, name);
    let local = lossy(local.as_ref());
    match r {
        ResolveResult::Unknown(p) => ElemId { ns: None, local, unknown: Some(lossy(&p)), unresolved: false },
        ResolveResult::Bound(Namespace(ns)) => ElemId { ns: Some(ns), local, unknown: None, unresolved: false },
        ResolveResult::Unbound => ElemId { ns: None, local, unknown: None, unresolved: false },
    }
}

/// Record that an element's namespace cannot be resolved. Nothing in the part may then be reported
/// absent on its account, and a drawing reference may hide in it.
fn note_unresolved_element(state: &mut State, id: &mut ElemId, own: &[String]) {
    observation_contract! {
        rules: "-";
        collections: "field.declared*1";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    id.unresolved = namespace_unresolved(id, &state.declared, own);
    if id.unresolved {
        // The local name is known whatever the namespace is, and only an element with the counterpart's local
        // name can be that counterpart: an unrelated unresolved element establishes and refutes nothing.
        state.unresolved_families |= pairing_family(&id.local);
        state.fld_unresolved_seen |= id.local == "fldChar";
        state.content_part_unresolved |= id.local == "contentPart";
        // A note definition or listing entry cannot be told from the unresolved element: the note join is incomplete.
        state.unresolved_note.0 |= id.local == "footnote";
        state.unresolved_note.1 |= id.local == "endnote";
        state.facts.invalidate_local(&id.local);
    }
}

/// Whether the element's namespace is unknown because its declaration cannot be expanded, as opposed to
/// undeclared. An unresolved default namespace reaches here as the empty prefix; a named prefix is
/// unresolved when its NEAREST declaration is.
fn namespace_unresolved(id: &ElemId, declared: &[Vec<String>], extra: &[String]) -> bool {
    observation_contract! {
        rules: "-";
        collections: "type.Vec*1";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    id.unknown.as_deref().is_some_and(|prefix| prefix.is_empty() || nearest_binding(declared, extra, prefix) == Binding::Unresolved)
}

/// Find an attribute with the given namespace URI and local name, returning its taint-carrying value.
pub(crate) fn attr_ns_value(attrs: &[Attribute], res: &NamespaceResolver, uri: &str, name: &[u8]) -> Option<AttrValue> {
    attrs.iter().find(|a| ns_matches(res.resolve_attribute(a.key).0, uri) && a.key.local_name().as_ref() == name).and_then(crate::xml::attr_value)
}

/// Legacy namespaced attribute accessor returning only the normalized string for operative values
/// and `None` for general entities or malformed escapes. New checks must use [`attr_ns_value`]
/// instead.
pub(crate) fn attr_ns_legacy(attrs: &[Attribute], res: &NamespaceResolver, uri: &str, name: &[u8]) -> Option<String> {
    attr_ns_value(attrs, res, uri, name).and_then(AttrValue::into_operative)
}

/// Check whether a namespace resolve result matches the expected URI.
fn ns_matches(r: ResolveResult<'_>, uri: &str) -> bool {
    matches!(r, ResolveResult::Bound(Namespace(ns)) if ns == uri.as_bytes())
}

/// Check whether an attribute QName carries a lexically valid XML Namespaces 1.0 `NCName` prefix
/// (`craft_xml::is_name` with no `':'`, since `split_once(':')` yields the slice before the first colon).
fn has_valid_ncname_prefix(key: QName<'_>) -> bool {
    std::str::from_utf8(key.as_ref()).ok().and_then(|raw| raw.split_once(':')).is_some_and(|(prefix, _)| craft_xml::is_name(prefix))
}

/// Select the single `w:fldCharType` attribute eligible to govern a `w:fldChar` element.
///
/// Considers only attributes whose local name is `fldCharType`, whose raw prefix is a lexically
/// valid XML Namespaces 1.0 `NCName`, and whose prefix resolves to `NS_W`. Permissively bound
/// malformed prefixes (e.g. `xmlns:&#119;="..."` with `&#119;:fldCharType="..."`) are invisible
/// to both value decoding and presence handling regardless of attribute order.
fn select_fld_char_type<'a, 'b>(attrs: &'a [Attribute<'b>], res: &NamespaceResolver) -> Option<&'a Attribute<'b>> {
    attrs
        .iter()
        .find(|a| a.key.local_name().as_ref() == b"fldCharType" && has_valid_ncname_prefix(a.key) && ns_matches(res.resolve_attribute(a.key).0, NS_W))
}

/// Find an unprefixed attribute by exact name, returning its taint-carrying value.
pub(crate) fn attr_plain_value(attrs: &[Attribute], name: &[u8]) -> Option<AttrValue> {
    attrs
        .iter()
        .find(|a| {
            let k = a.key.as_ref();
            k.iter().all(|&b| b != b':') && k == name
        })
        .and_then(crate::xml::attr_value)
}

/// Legacy unprefixed attribute accessor returning only the normalized string for operative values
/// and `None` for general entities or malformed escapes. New checks must use [`attr_plain_value`]
/// instead.
pub(crate) fn attr_plain_legacy(attrs: &[Attribute], name: &[u8]) -> Option<String> {
    attr_plain_value(attrs, name).and_then(AttrValue::into_operative)
}

/// Convert a byte slice to a UTF-8 String, replacing invalid sequences lossily.
fn lossy(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// Why a CDATA section or XML declaration, seen as event number `event` (1-based) of a part, makes the part
/// malformed, if it does. `outside_root` is whether the event is outside the document element.
fn misplaced_markup_problem(ev: &Event<'_>, event: usize, outside_root: bool) -> Option<&'static str> {
    match ev {
        Event::CData(_) if outside_root => Some("CDATA outside the document element"),
        Event::Decl(_) if event != 1 => Some("XML declaration not at the start of the part"),
        Event::Decl(decl) if !crate::package::opc_xml_decl_valid(decl) => Some("malformed XML declaration"),
        _ => None,
    }
}

/// Check whether the text event consists entirely of XML whitespace characters.
pub(crate) fn is_whitespace(e: &quick_xml::events::BytesText) -> bool {
    e.as_ref().iter().all(|b| matches!(b, b' ' | b'\t' | b'\n' | b'\r'))
}

enum GeneralRefOutcome {
    Ok,
    Malformed(String),
    UnresolvedSubset,
    UncheckedReplacement,
}

fn has_unquoted_keyword(text: &str, keyword: &str) -> bool {
    let mut quote: Option<char> = None;
    let mut token = String::new();
    for ch in text.chars() {
        if let Some(q) = quote {
            if ch == q {
                quote = None;
            }
        } else if ch == '"' || ch == '\'' {
            if token == keyword {
                return true;
            }
            token.clear();
            quote = Some(ch);
        } else if ch.is_ascii_whitespace() {
            if token == keyword {
                return true;
            }
            token.clear();
        } else {
            token.push(ch);
        }
    }
    quote.is_none() && token == keyword
}

fn find_decl_end(bytes: &[u8], start: usize) -> Option<usize> {
    let mut quote: Option<u8> = None;
    let mut i = start;
    while let Some(&b) = bytes.get(i) {
        if let Some(q) = quote {
            if b == q {
                quote = None;
            }
        } else if b == b'"' || b == b'\'' {
            quote = Some(b);
        } else if b == b'>' {
            return Some(i);
        }
        i += 1;
    }
    None
}

/// Extract declared general entities and their replacement text from a part's DOCTYPE internal subset.
/// Returns an incomplete `Observed` when an external subset, parameter entity,
/// external general entity, or declaration budget prevents full resolution.
pub(crate) fn parse_doctype_entities(raw: &[u8], cap: usize) -> (Observed<HashSet<String>>, BTreeMap<String, String>) {
    observation_contract! {
        rules: "-";
        collections: "access.invalidate*2,parser.parse_doctype_entities*1,type.BTreeMap*5,type.HashSet*5,type.Observed*6";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    let text = String::from_utf8_lossy(raw);
    let bytes = text.as_bytes();
    let mut quote: Option<u8> = None;
    let mut open_bracket = None;
    let mut i = 0;
    while let Some(&b) = bytes.get(i) {
        if let Some(q) = quote {
            if b == q {
                quote = None;
            }
        } else if b == b'"' || b == b'\'' {
            quote = Some(b);
        } else if b == b'[' {
            open_bracket = Some(i);
            break;
        }
        i += 1;
    }
    let header = open_bracket.and_then(|idx| text.get(..idx)).unwrap_or(text.as_ref());
    // The first name is the root element. A lone SYSTEM or PUBLIC is legal there.
    // Keep checking the full header when anything follows, including a second keyword.
    let root_only = matches!(header.trim_matches(xml_space), "SYSTEM" | "PUBLIC");
    if quote.is_some() || (!root_only && (has_unquoted_keyword(header, "SYSTEM") || has_unquoted_keyword(header, "PUBLIC"))) {
        let mut obs = Observed::complete(HashSet::new());
        obs.invalidate("external DOCTYPE subset");
        return (obs, BTreeMap::new());
    }
    let Some(open) = open_bracket else {
        return (Observed::complete(HashSet::new()), BTreeMap::new());
    };
    let Some(close) = text.rfind(']').filter(|&c| c > open) else {
        let mut obs = Observed::complete(HashSet::new());
        obs.invalidate("unterminated DOCTYPE internal subset");
        return (obs, BTreeMap::new());
    };
    let subset = text.get(open + 1..close).unwrap_or_default();
    let sb = subset.as_bytes();
    let mut set = HashSet::new();
    let mut decl_texts = BTreeMap::new();
    let mut unresolved = false;
    let mut pos = 0;
    while let Some(&b) = sb.get(pos) {
        if b.is_ascii_whitespace() {
            pos += 1;
            continue;
        }
        if sb.get(pos..pos + 4) == Some(b"<!--") {
            let Some(rel_end) = subset.get(pos + 4..).and_then(|s| s.find("-->")) else {
                unresolved = true;
                break;
            };
            pos += 4 + rel_end + 3;
            continue;
        }
        if sb.get(pos..pos + 2) == Some(b"<?") {
            let Some(rel_end) = subset.get(pos + 2..).and_then(|s| s.find("?>")) else {
                unresolved = true;
                break;
            };
            pos += 2 + rel_end + 2;
            continue;
        }
        if b == b'%' {
            unresolved = true;
            break;
        }
        if sb.get(pos..pos + 2) == Some(b"<!") {
            let Some(decl_end) = find_decl_end(sb, pos + 2) else {
                unresolved = true;
                break;
            };
            let decl = subset.get(pos + 2..decl_end).unwrap_or_default();
            if let Some(rest) = decl.strip_prefix("ENTITY")
                && rest.starts_with(|c: char| c.is_ascii_whitespace())
            {
                let Some((name, replacement)) = internal_general_entity(rest) else {
                    unresolved = true;
                    break;
                };
                if set.len() >= cap {
                    unresolved = true;
                    break;
                }
                set.insert(name.to_string());
                decl_texts.entry(name.to_string()).or_insert_with(|| replacement.to_string());
            } else {
                // Any declaration other than <!ENTITY> makes the subset unresolvable
                // (ATTLIST defaults, parameter entities, etc. are not modelled).
                unresolved = true;
                break;
            }
            pos = decl_end + 1;
            continue;
        }
        unresolved = true;
        break;
    }
    let declared =
        if unresolved { Observed::with_status(set, Completeness::Incomplete("unresolvable DOCTYPE subset")) } else { Observed::complete(set) };
    (declared, decl_texts)
}

/// Expand the internal general entities a part references in element CONTENT, so a part whose declarations are
/// spelled through an entity (`<!ENTITY item '<Relationship .../>'>` ... `&item;`) is read as expat delivers it
/// (used for legacy `.rels` loading and `scan_part`'s `rels_content_modelled` check).
/// `None` (the part is left as it is) when anything lies outside what this models: an external or parameter
/// entity, a declaration other than `<!ENTITY>`, a reference inside a tag, an undeclared entity, a replacement
/// text with a character reference, unbalanced element markup inside an entity, recursion, or an expansion past
/// the bound.
pub(crate) fn expand_content_entities(text: &str) -> Option<String> {
    observation_contract! {
        rules: "-";
        collections: "access.is_complete*1,parser.parse_doctype_entities*1,type.Vec*1";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    let mut reader = quick_xml::Reader::from_reader(text.as_bytes());
    let mut buf = Vec::new();
    let (entities, start, end) = loop {
        let at = usize::try_from(reader.buffer_position()).ok()?;
        match reader.read_event_into(&mut buf).ok()? {
            Event::DocType(e) => {
                let (declared, entities) = parse_doctype_entities(e.as_ref(), 4096);
                if !declared.is_complete() {
                    return None;
                }
                break (entities, at, usize::try_from(reader.buffer_position()).ok()?);
            }
            Event::Eof | Event::Start(_) | Event::Empty(_) => return None,
            _ => {}
        }
        buf.clear();
    };
    let mut out = String::from(text.get(..start)?);
    // Work bound: total bytes walked including intermediates, not just output size.
    let work_limit = text.len().saturating_mul(2).saturating_add(8192);
    let mut work_done = out.len();
    expand_into(text.get(end..)?, &entities, 0, work_limit, &mut work_done, &mut out)?;
    Some(out)
}

enum EntityTag<'a> {
    Open(&'a str),
    Close(&'a str),
    Empty,
}

/// Classify a tag inside an internal general entity's replacement text (`depth > 0`) for
/// XML 1.0 §4.3.2 balanced-element enforcement, rejecting markup declarations (`<!...`).
fn classify_entity_tag(tag: &str) -> Option<EntityTag<'_>> {
    if tag.starts_with("<!") {
        return None;
    }
    if let Some(close_rest) = tag.strip_prefix("</") {
        let close_name = close_rest.strip_suffix('>')?.trim_end_matches([' ', '\t', '\r', '\n']);
        return Some(EntityTag::Close(close_name));
    }
    if tag.ends_with("/>") {
        return Some(EntityTag::Empty);
    }
    let inner = tag.get(1..tag.len().saturating_sub(1))?;
    let name = inner.split([' ', '\t', '\r', '\n', '/']).next()?;
    (!name.is_empty()).then_some(EntityTag::Open(name))
}

/// Append `src` with its entity references in content replaced by their replacement text (see
/// [`expand_content_entities`]); `None` when it cannot be done within the bounds or when an
/// entity replacement text contains unbalanced element markup.
/// `work_done` is incremented by the total bytes walked (source + intermediate expansions),
/// and must not exceed `work_limit`.
fn expand_into(
    src: &str,
    entities: &BTreeMap<String, String>,
    depth: usize,
    work_limit: usize,
    work_done: &mut usize,
    out: &mut String,
) -> Option<()> {
    observation_contract! {
        rules: "-";
        collections: "field.bytes*1,type.BTreeMap*1,type.Vec*1";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    let predefined = |name: &str| name.starts_with('#') || matches!(name, "lt" | "gt" | "amp" | "apos" | "quot");
    if depth > 4 {
        return None;
    }
    let mut open_tags = Vec::new();
    let mut at = 0;
    while at < src.len() {
        let rest = src.get(at..)?;
        let span = if let Some(body) = rest.strip_prefix("<!--") {
            body.find("-->")? + 7
        } else if let Some(body) = rest.strip_prefix("<![CDATA[") {
            body.find("]]>")? + 12
        } else if let Some(body) = rest.strip_prefix("<?") {
            body.find("?>")? + 4
        } else if rest.starts_with('<') {
            // A tag: a reference in an attribute value is not modelled.
            let mut quote = None;
            let mut length = None;
            for (index, byte) in rest.bytes().enumerate().skip(1) {
                match (quote, byte) {
                    (None, b'>') => {
                        length = Some(index + 1);
                        break;
                    }
                    (None, b'"' | b'\'') => quote = Some(byte),
                    (Some(q), _) if q == byte => quote = None,
                    (Some(_), b'&') => {
                        let name = rest.get(index + 1..)?.split(';').next()?;
                        if !predefined(name) {
                            return None;
                        }
                    }
                    _ => {}
                }
            }
            let tag_len = length?;
            if depth > 0 {
                match classify_entity_tag(rest.get(..tag_len)?)? {
                    EntityTag::Open(name) => open_tags.push(name),
                    EntityTag::Close(name) if open_tags.pop() != Some(name) => return None,
                    EntityTag::Close(_) | EntityTag::Empty => {}
                }
            }
            tag_len
        } else if rest.starts_with('&') {
            let semi = rest.find(';')?;
            let name = rest.get(1..semi)?;
            if !predefined(name) {
                let value = entities.get(name)?;
                if value.contains('%') || value.contains("&#") {
                    return None;
                }
                // Charge work for the source reference and the replacement text.
                *work_done = work_done.saturating_add(semi + 1).saturating_add(value.len());
                if *work_done > work_limit {
                    return None;
                }
                expand_into(value, entities, depth + 1, work_limit, work_done, out)?;
                at += semi + 1;
                continue;
            }
            semi + 1
        } else {
            rest.find(['<', '&']).unwrap_or(rest.len())
        };
        out.push_str(rest.get(..span)?);
        // Charge work for bytes walked in source.
        *work_done = work_done.saturating_add(span);
        if *work_done > work_limit {
            return None;
        }
        at += span;
    }
    if depth > 0 && !open_tags.is_empty() {
        return None;
    }
    Some(())
}

/// Extract the name and replacement text of a literal internal general entity.
fn internal_general_entity(tail: &str) -> Option<(&str, &str)> {
    let tail = tail.trim_start();
    if tail.starts_with('%') {
        return None;
    }
    let (name, value) = tail.split_once(|c: char| c.is_ascii_whitespace())?;
    let (literal, trailing) = split_quoted_literal(value.trim_start())?;
    (!name.is_empty() && trailing.trim().is_empty()).then_some((name, literal))
}

/// Extract a complete quoted literal and the remaining declaration text.
fn split_quoted_literal(text: &str) -> Option<(&str, &str)> {
    let (quote, rest) = if let Some(rest) = text.strip_prefix('"') {
        ('"', rest)
    } else {
        let rest = text.strip_prefix('\'')?;
        ('\'', rest)
    };
    rest.split_once(quote)
}

/// Scan the next named general entity reference (`&name;`) starting at or after `offset`, returning
/// `(name, next_offset)` while skipping numeric character references (`&#...;`) and predefined XML entities.
fn next_named_entity_ref(text: &str, mut offset: usize) -> Option<(&str, usize)> {
    while let Some(rel_amp) = text.get(offset..)?.find('&') {
        let amp = offset + rel_amp;
        let after_amp = amp + 1;
        let tail = text.get(after_amp..)?;
        let token_len = tail.find(|c: char| c == '&' || c == '<' || c.is_ascii_whitespace()).unwrap_or(tail.len());
        let Some(rel_semi) = tail.get(..token_len)?.find(';') else {
            offset = after_amp;
            continue;
        };
        let end = after_amp + rel_semi;
        let candidate = text.get(after_amp..end)?;
        offset = end + 1;
        if !candidate.is_empty()
            && !candidate.starts_with('#')
            && !candidate.chars().any(|c| c.is_ascii_whitespace() || c == '&' || c == '<')
            && !matches!(candidate, "lt" | "gt" | "amp" | "apos" | "quot")
        {
            return Some((candidate, end + 1));
        }
    }
    None
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum EntityValueStatus {
    Plain,
    Unchecked,
    Recursive,
}

/// Check an entity's replacement text for direct/indirect recursion and unexpanded markup/references,
/// memoizing verified acyclic nodes and charging a shared per-part work budget.
fn check_entity_value(
    start: &str,
    decl_texts: &BTreeMap<String, String>,
    entity_status: &mut HashMap<String, EntityValueStatus>,
    work_remaining: &mut usize,
) -> EntityValueStatus {
    observation_contract! {
        rules: "-";
        collections: "type.BTreeMap*1,type.HashMap*3,type.Vec*1";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    if let Some(cached) = entity_status.get(start) {
        return *cached;
    }
    let Some((start_key, _)) = decl_texts.get_key_value(start) else {
        return EntityValueStatus::Unchecked;
    };
    let mut stack: Vec<(&str, usize)> = vec![(start_key.as_str(), 0)];
    let mut visit_state: HashMap<&str, bool> = HashMap::from([(start_key.as_str(), true)]);
    while let Some((cur, offset)) = stack.last_mut() {
        let Some(val) = decl_texts.get(*cur) else {
            visit_state.insert(*cur, false);
            stack.pop();
            continue;
        };
        if *work_remaining == 0 {
            return EntityValueStatus::Unchecked;
        }
        *work_remaining -= 1;
        if let Some((next, next_offset)) = next_named_entity_ref(val, *offset) {
            *offset = next_offset;
            match visit_state.get(next).copied() {
                Some(true) => return EntityValueStatus::Recursive,
                Some(false) => {}
                None => {
                    if let Some(cached) = entity_status.get(next) {
                        if *cached == EntityValueStatus::Recursive {
                            return EntityValueStatus::Recursive;
                        }
                        visit_state.insert(next, false);
                    } else if let Some((next_key, _)) = decl_texts.get_key_value(next) {
                        visit_state.insert(next_key.as_str(), true);
                        stack.push((next_key.as_str(), 0));
                    }
                }
            }
        } else {
            let finished = *cur;
            stack.pop();
            visit_state.insert(finished, false);
            let status = if val.find(['<', '&']).is_some() { EntityValueStatus::Unchecked } else { EntityValueStatus::Plain };
            entity_status.insert(finished.to_string(), status);
        }
    }
    entity_status.get(start).copied().unwrap_or(EntityValueStatus::Unchecked)
}

/// Check a general entity reference: numeric character references for `XML-INVALID-CHAR`, and named
/// references against the five predefined XML 1.0 entities and complete DOCTYPE internal subset declarations.
fn scan_general_ref(
    part: &str,
    content: &[u8],
    entities: Option<&CompleteSet<String>>,
    decl_texts: &BTreeMap<String, String>,
    entity_status: &mut HashMap<String, EntityValueStatus>,
    work_remaining: &mut usize,
    acc: &mut Acc,
) -> GeneralRefOutcome {
    observation_contract! {
        rules: "XML-INVALID-CHAR";
        collections: "access.missing*1,field.first*1,type.BTreeMap*1,type.CompleteSet*1,type.HashMap*1";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    let body = String::from_utf8_lossy(content);
    if content.first() == Some(&b'#') {
        if let Some(desc) = bad_char_ref(&format!("&{body};")) {
            acc.add(&crate::XML_INVALID_CHAR, Some(part.to_string()), format!("{part} contains {desc}, which is illegal in XML 1.0"));
        }
        return GeneralRefOutcome::Ok;
    }
    if matches!(body.as_ref(), "lt" | "gt" | "amp" | "apos" | "quot") {
        return GeneralRefOutcome::Ok;
    }
    let name = body.into_owned();
    if decl_texts.get(&name).is_some() {
        return match check_entity_value(&name, decl_texts, entity_status, work_remaining) {
            EntityValueStatus::Plain => GeneralRefOutcome::Ok,
            EntityValueStatus::Unchecked => GeneralRefOutcome::UncheckedReplacement,
            EntityValueStatus::Recursive => GeneralRefOutcome::Malformed(format!("recursive entity reference `&{name};`")),
        };
    }
    let Some(declared) = entities else {
        return GeneralRefOutcome::UnresolvedSubset;
    };
    if declared.missing(&name) {
        return GeneralRefOutcome::Malformed(format!("undefined entity reference `&{};`", clip_echo(&name)));
    }
    GeneralRefOutcome::Ok
}

/// Well-formedness of the references inside attribute values (XML 1.0 §3.1, §4.1): a `&` must start
/// `&name;`, `&#N;` or `&#xH;`. Named references go through [`scan_general_ref`], the check text content
/// uses, so an undefined entity is malformed and an unverifiable DOCTYPE subset is noted, as in text.
/// Numeric references are only checked for syntax here; `scan_attr_refs` reports illegal characters.
/// Sets `out.malformed` and returns `true` for the first malformed reference.
fn check_attr_general_refs(
    part: &str,
    attrs: &[Attribute],
    entity_refs: &mut EntityRefNotes,
    out: &mut PartScan,
    acc: &mut Acc,
    mut resolve: impl FnMut(&[u8], &mut Acc) -> GeneralRefOutcome,
) -> bool {
    for a in attrs {
        let value = String::from_utf8_lossy(a.value.as_ref());
        let mut rest: &str = &value;
        while let Some(idx) = rest.find('&') {
            let after = &rest[idx + 1..];
            let Some(end) = after.find(';') else {
                out.malformed = Some("a `&` in an attribute value that does not start a reference".to_string());
                return true;
            };
            let body = &after[..end];
            if !attr_ref_body_ok(body) {
                out.malformed = Some(format!("a `&` in an attribute value that does not start a valid reference (`&{};`)", clip_echo(body)));
                return true;
            }
            if !body.starts_with('#') {
                match resolve(body.as_bytes(), acc) {
                    GeneralRefOutcome::Malformed(msg) => {
                        out.malformed = Some(msg);
                        return true;
                    }
                    GeneralRefOutcome::UnresolvedSubset if !entity_refs.unresolved_subset => {
                        acc.note(format!(
                            "{part} uses a named entity reference with an unresolvable DOCTYPE subset; entity declarations could not be verified"
                        ));
                        acc.set_incomplete();
                        entity_refs.unresolved_subset = true;
                    }
                    // As in text content: restore the global completion barrier and Incomplete for
                    // attribute-carried unchecked replacements so collections without per-attribute
                    // loss tracking do not run joins on incomplete sets, while leaving
                    // `unchecked_replacement_content` false so comment readers keep readable entries.
                    GeneralRefOutcome::UncheckedReplacement if !entity_refs.rels_content_modelled && !entity_refs.unchecked_replacement => {
                        acc.note(format!(
                            "{part} uses a named entity reference whose replacement text contains markup or references and was not expanded"
                        ));
                        acc.set_incomplete();
                        entity_refs.unchecked_replacement = true;
                    }
                    _ => {}
                }
            }
            rest = &after[end + 1..];
        }
    }
    false
}

/// At most 24 characters of `text`, with an ellipsis when cut, for echoing attribute text in a message.
fn clip_echo(text: &str) -> String {
    const MAX: usize = 24;
    match text.char_indices().nth(MAX) {
        Some((cut, _)) => format!("{}…", &text[..cut]),
        None => text.to_string(),
    }
}

/// Whether the text between `&` and `;` is a character reference (`#N`, `#xH`) or an XML name.
fn attr_ref_body_ok(body: &str) -> bool {
    observation_contract! {
        rules: "-";
        collections: "field.bytes*2";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    if let Some(num) = body.strip_prefix('#') {
        return match num.strip_prefix('x') {
            Some(hex) => !hex.is_empty() && hex.bytes().all(|b| b.is_ascii_hexdigit()),
            None => !num.is_empty() && num.bytes().all(|b| b.is_ascii_digit()),
        };
    }
    let mut chars = body.chars();
    let start_ok = chars.next().is_some_and(|c| c == ':' || is_ncname_start_char(c));
    start_ok && chars.all(|c| c == ':' || is_ncname_char(c))
}

/// `XML-INVALID-CHAR` for an illegal character reference inside any attribute value.
fn scan_attr_refs(part: &str, attrs: &[Attribute], acc: &mut Acc) {
    observation_contract! {
        rules: "XML-INVALID-CHAR";
        collections: "-";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    for a in attrs {
        let value = String::from_utf8_lossy(a.value.as_ref()).into_owned();
        let mut rest: &str = &value;
        while let Some(idx) = rest.find("&#") {
            let after = &rest[idx..];
            if let Some(desc) = bad_char_ref(after) {
                acc.add(&crate::XML_INVALID_CHAR, Some(part.to_string()), format!("{part} contains {desc}, which is illegal in XML 1.0"));
                break;
            }
            rest = &after[2..];
        }
    }
}

/// Return a description of the first character in `text` that is illegal in XML 1.0. XML 1.0 §2.2
/// allows only tab, LF, CR, U+0020–U+D7FF, U+E000–U+FFFD and U+10000–U+10FFFF. The scan runs over
/// the decoded content, so it never rejects a legal part for its encoding.
pub(crate) fn invalid_literal_char(text: &str) -> Option<String> {
    for c in text.chars() {
        if !xml_char_ok(c as u32) {
            return Some(format!("character U+{:04X}", c as u32));
        }
    }
    None
}

/// Determine whether a Unicode codepoint is a legal XML 1.0 character.
fn xml_char_ok(u: u32) -> bool {
    u == 0x9 || u == 0xA || u == 0xD || (0x20..=0xD7FF).contains(&u) || (0xE000..=0xFFFD).contains(&u) || (0x10000..=0x10FFFF).contains(&u)
}

/// If `s` starts with a `&#…;` character reference to an illegal character, describe it.
fn bad_char_ref(s: &str) -> Option<String> {
    observation_contract! {
        rules: "-";
        collections: "field.first*1";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    let b = s.as_bytes();
    if b.first() != Some(&b'&') || b.get(1) != Some(&b'#') {
        return None;
    }
    let (radix, mut i) = match b.get(2) {
        Some(b'x' | b'X') => (16u32, 3),
        _ => (10u32, 2),
    };
    let mut value: u32 = 0;
    let mut any = false;
    while let Some(&c) = b.get(i) {
        let Some(d) = digit(c, radix) else { break };
        value = value.saturating_mul(radix).saturating_add(d);
        any = true;
        i += 1;
    }
    if !any || b.get(i) != Some(&b';') {
        return None;
    }
    if xml_char_ok(value) { None } else { Some(format!("a character reference to U+{value:04X}")) }
}

/// Parse an ASCII byte as a digit in the given radix (up to 16).
fn digit(c: u8, radix: u32) -> Option<u32> {
    let v = match c {
        b'0'..=b'9' => u32::from(c - b'0'),
        b'a'..=b'f' => u32::from(c - b'a') + 10,
        b'A'..=b'F' => u32::from(c - b'A') + 10,
        _ => return None,
    };
    (v < radix).then_some(v)
}

/// `w:num`/`w:abstractNum` definitions from a numbering part.
#[derive(Default)]
pub(crate) struct NumberingDefs {
    pub num_ids: Vec<DecimalId>,
    pub abstract_ids: Vec<DecimalId>,
    /// Each `w:num`'s `numId` and the `w:abstractNumId` it references, if any.
    pub num_to_abstract: Vec<(DecimalId, Option<DecimalId>)>,
    /// The per-category budget was exhausted while parsing.
    pub capped: bool,
}

/// Whether an open tag in an auxiliary parser should be processed or skipped (H3).
enum AuxOpen<'a> {
    /// The element lies inside a skipped `mc:AlternateContent` subtree (carries its resolved
    /// identity so callers that scope skipped-definition loss can inspect it without collecting).
    Skip(ElemId<'a>),
    /// The element crosses the depth limit: stop parsing and do not process it (J1).
    Stop,
    /// The element's resolved identity and attributes.
    Process(ElemId<'a>, Vec<Attribute<'a>>),
}

/// Resolve an open tag for an auxiliary parser: apply the depth bound (H1/J1), the AlternateContent
/// suppression (H3/J5), and read its attributes. `None` means the attribute list is malformed, which
/// the caller treats exactly as a parse failure. `Stop` means the element crossed the depth limit;
/// the caller must stop before reading another event and must not process the element.
fn aux_open<'a>(
    guard: &mut ParseGuard,
    alt: &mut AltSuppress,
    res: &'a NamespaceResolver,
    e: &'a BytesStart<'_>,
    empty: bool,
) -> Option<AuxOpen<'a>> {
    aux_open_with(guard, alt, None, res, e, empty)
}

/// Shared implementation for [`aux_open`]; when `mc` is `Some((scope, decls))`, uses the bounded
/// MC-binding decision (resolved `NS_MC` or declared MC-possible unresolved binding, excluding
/// provably foreign wrappers and undeclared prefixes) instead of resolved `NS_MC` only.
fn aux_open_with<'a>(
    guard: &mut ParseGuard,
    alt: &mut AltSuppress,
    mut mc: Option<(&mut McNsScope, &BTreeMap<String, String>)>,
    res: &'a NamespaceResolver,
    e: &'a BytesStart<'_>,
    empty: bool,
) -> Option<AuxOpen<'a>> {
    observation_contract! {
        rules: "-";
        collections: "type.BTreeMap*1";
        scope: "one open element in an auxiliary parser, with optional bounded MC-namespace scope";
        loss: "source unavailable or malformed; XML event/depth budget; unresolved namespace or unreadable attribute; undeclared/unmodelled entity or expansion bound";
        fallback: "stop on depth limit, skip on AlternateContent suppression, and propagate unresolved identity or attribute taint to ParseGuard";
        package_loss: "independent";
    }

    if !empty && !guard.enter() {
        return Some(AuxOpen::Stop);
    }
    let id = resolve_elem(res, e.name());
    let is_alt = match mc.as_mut() {
        Some((scope, decls)) => {
            scope.push(e.attributes().with_checks(false).flatten(), res);
            scope.is_alternate_content(&id, decls)
        }
        None => is_alternate_content(&id),
    };
    if alt.open(is_alt, empty) {
        return Some(AuxOpen::Skip(id));
    }
    // An element of unresolved namespace with a watched local name may be a definition. With a bounded MC
    // scope (the comment parsers), a binding provably foreign to every watched namespace of that local name
    // cannot be one, exactly as for a skipped element.
    if id.unknown.is_some() {
        let watch = guard.watch;
        guard.unresolved |= watch.iter().filter(|&&(_, local)| local == id.local).any(|&(ns, _)| match mc.as_mut() {
            Some((scope, decls)) => match TargetUri::from_ns(ns) {
                Some(target) => scope.elem_could_be(&id, target, decls),
                None => true,
            },
            None => true,
        });
    }
    let attrs = attrs_of(e)?;
    // The identifier of a `w:` definition is a join input: one this parse cannot read (an unresolved prefix, or a
    // value spelled through an entity) is an unknown definition, never an absent one. Extension parsers (`w15`,
    // `w16cid`) check only their own key attributes via `attr_unknown` so unrelated attributes (`w15:done`,
    // `w16cid:durableId`) never poison their definition sets.
    let watched_w = id.w() && guard.watch.iter().any(|&(ns, local)| ns == NS_W && local == id.local);
    guard.unresolved |= watched_w
        && attrs.iter().any(|a| {
            a.key.as_namespace_binding().is_none()
                && (matches!(res.resolve_attribute(a.key).0, ResolveResult::Unknown(_)) || crate::xml::attr_value_legacy(a).is_none())
        });
    Some(AuxOpen::Process(id, attrs))
}

/// Parse a numbering part. `None` when it does not parse. `guard.exhausted()` marks the result
/// partial (H1).
pub(crate) fn parse_numbering(text: &str, cap: usize, guard: &mut ParseGuard) -> Option<NumberingDefs> {
    observation_contract! {
        rules: "NUM-DANGLING";
        collections: "parser.parse_numbering*1,type.Vec*3";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    let mut reader = XmlReader::new(text);
    let mut buf = Vec::new();
    let mut defs = NumberingDefs::default();
    let mut in_num: Option<usize> = None;
    let mut alt = AltSuppress::new();
    // One entry per open `Start` element: whether it was an active `w:num` whose context must be
    // cleared on its matching close. A skipped (suppressed) `w:num` leaves `in_num` untouched (J5).
    let mut num_frames: Vec<bool> = Vec::new();
    loop {
        if !guard.tick() {
            break;
        }
        match reader.read_event_into(&mut buf) {
            Err(_) => return None,
            Ok(Event::Eof) => break,
            Ok(Event::Start(e)) => {
                let mut opened_num = false;
                match aux_open(guard, &mut alt, reader.resolver(), &e, false) {
                    None => return None,
                    Some(AuxOpen::Stop) => break,
                    Some(AuxOpen::Skip(_)) => {}
                    Some(AuxOpen::Process(id, attrs)) => {
                        opened_num = numbering_open(&mut defs, &mut in_num, &id, &attrs, reader.resolver(), false, cap);
                    }
                }
                num_frames.push(opened_num);
            }
            Ok(Event::Empty(e)) => match aux_open(guard, &mut alt, reader.resolver(), &e, true) {
                None => return None,
                Some(AuxOpen::Stop) => break,
                Some(AuxOpen::Skip(_)) => {}
                Some(AuxOpen::Process(id, attrs)) => {
                    numbering_open(&mut defs, &mut in_num, &id, &attrs, reader.resolver(), true, cap);
                }
            },
            Ok(Event::End(e)) => {
                alt.close(e.name().local_name().as_ref());
                guard.leave();
                if num_frames.pop().unwrap_or(false) {
                    in_num = None;
                }
            }
            _ => {}
        }
        buf.clear();
    }
    Some(defs)
}

/// Handle one open tag in the numbering parser. Returns `true` when it opened an active `w:num`
/// context (whose matching close must clear `in_num`), so a suppressed `w:num` cannot erase an
/// outer active context (J5).
fn numbering_open(
    defs: &mut NumberingDefs,
    in_num: &mut Option<usize>,
    id: &ElemId,
    attrs: &[Attribute],
    res: &NamespaceResolver,
    empty: bool,
    cap: usize,
) -> bool {
    observation_contract! {
        rules: "-";
        collections: "field.abstract_ids*2,field.num_ids*2,field.num_to_abstract*3";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    if !id.w() {
        return false;
    }
    match id.local.as_str() {
        "abstractNum" => {
            if let Some(x) = attr_ns_legacy(attrs, res, NS_W, b"abstractNumId").map(DecimalId::parse) {
                if defs.abstract_ids.len() >= cap {
                    defs.capped = true;
                } else {
                    defs.abstract_ids.push(x);
                }
            }
            false
        }
        "num" => {
            if let Some(x) = attr_ns_legacy(attrs, res, NS_W, b"numId").map(DecimalId::parse) {
                if defs.num_ids.len() >= cap {
                    defs.capped = true;
                    *in_num = None;
                    return false;
                }
                defs.num_ids.push(x.clone());
                defs.num_to_abstract.push((x, None));
                if !empty {
                    *in_num = Some(defs.num_to_abstract.len().saturating_sub(1));
                }
                !empty
            } else {
                *in_num = None;
                false
            }
        }
        "abstractNumId" => {
            if let (Some(i), Some(v)) = (*in_num, attr_ns_legacy(attrs, res, NS_W, b"val").map(DecimalId::parse))
                && let Some(slot) = defs.num_to_abstract.get_mut(i)
            {
                slot.1 = Some(v);
            }
            false
        }
        _ => false,
    }
}

/// The `w:numId/@w:val` values referenced by `w:numPr` in a styles part. `None` when it does not
/// parse. `w:numId` `0` is handled by the caller (it is a sentinel, not a reference). References
/// inside a skipped `mc:AlternateContent` branch are not collected (H3).
pub(crate) fn parse_style_num_ids(text: &str, cap: usize, guard: &mut ParseGuard) -> Option<(Vec<DecimalId>, bool)> {
    observation_contract! {
        rules: "NUM-DANGLING";
        collections: "parser.parse_style_num_ids*1,type.Vec*3";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    let mut reader = XmlReader::new(text);
    let mut buf = Vec::new();
    let mut out = Vec::new();
    let mut capped = false;
    let mut alt = AltSuppress::new();
    loop {
        if !guard.tick() {
            break;
        }
        match reader.read_event_into(&mut buf) {
            Err(_) => return None,
            Ok(Event::Eof) => break,
            Ok(Event::Start(e)) => match aux_open(guard, &mut alt, reader.resolver(), &e, false) {
                None => return None,
                Some(AuxOpen::Stop) => break,
                Some(AuxOpen::Skip(_)) => {}
                Some(AuxOpen::Process(id, attrs)) => {
                    push_style_num_id(&mut out, &mut capped, &id, &attrs, reader.resolver(), cap);
                }
            },
            Ok(Event::Empty(e)) => match aux_open(guard, &mut alt, reader.resolver(), &e, true) {
                None => return None,
                Some(AuxOpen::Stop) => break,
                Some(AuxOpen::Skip(_)) => {}
                Some(AuxOpen::Process(id, attrs)) => {
                    push_style_num_id(&mut out, &mut capped, &id, &attrs, reader.resolver(), cap);
                }
            },
            Ok(Event::End(e)) => {
                alt.close(e.name().local_name().as_ref());
                guard.leave();
            }
            _ => {}
        }
        buf.clear();
    }
    Some((out, capped))
}

/// Extract and append a `w:numId/@w:val` reference to the list, respecting the capacity cap.
fn push_style_num_id(out: &mut Vec<DecimalId>, capped: &mut bool, id: &ElemId, attrs: &[Attribute], res: &NamespaceResolver, cap: usize) {
    observation_contract! {
        rules: "-";
        collections: "type.Vec*1";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    if id.w()
        && id.local == "numId"
        && let Some(v) = attr_ns_legacy(attrs, res, NS_W, b"val").map(DecimalId::parse)
    {
        if out.len() >= cap {
            *capped = true;
        } else {
            out.push(v);
        }
    }
}

/// The `w:style/@w:styleId` values of a styles part. `None` when it does not parse. Definitions
/// inside a skipped `mc:AlternateContent` branch are not collected (H3).
pub(crate) fn parse_style_ids(text: &str, cap: usize, guard: &mut ParseGuard) -> Option<(HashSet<StyleId>, bool)> {
    observation_contract! {
        rules: "REF-STYLE";
        collections: "parser.parse_style_ids*1,type.HashSet*2,type.Vec*1";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    let mut reader = XmlReader::new(text);
    let mut buf = Vec::new();
    let mut defs = HashSet::new();
    let mut capped = false;
    let mut alt = AltSuppress::new();
    loop {
        if !guard.tick() {
            break;
        }
        match reader.read_event_into(&mut buf) {
            Err(_) => return None,
            Ok(Event::Eof) => break,
            Ok(Event::Start(e)) => match aux_open(guard, &mut alt, reader.resolver(), &e, false) {
                None => return None,
                Some(AuxOpen::Stop) => break,
                Some(AuxOpen::Skip(_)) => {}
                Some(AuxOpen::Process(id, attrs)) => {
                    push_style_id(&mut defs, &mut capped, &id, &attrs, reader.resolver(), cap);
                }
            },
            Ok(Event::Empty(e)) => match aux_open(guard, &mut alt, reader.resolver(), &e, true) {
                None => return None,
                Some(AuxOpen::Stop) => break,
                Some(AuxOpen::Skip(_)) => {}
                Some(AuxOpen::Process(id, attrs)) => {
                    push_style_id(&mut defs, &mut capped, &id, &attrs, reader.resolver(), cap);
                }
            },
            Ok(Event::End(e)) => {
                alt.close(e.name().local_name().as_ref());
                guard.leave();
            }
            _ => {}
        }
        buf.clear();
    }
    Some((defs, capped))
}

/// One `w:style` definition from a styles part: its id, primary name
/// (the first `w:name` child's value), and declared type, as written.
#[derive(Default)]
pub(crate) struct StyleDef {
    /// The `w:style/@w:styleId` value, if present.
    pub id: Option<StyleId>,
    /// The first `w:name/@w:val` inside the style, if present.
    pub name: Option<String>,
    /// Whether a `w:name` child was seen at all: the FIRST name
    /// element owns the primary-name slot even when it carries no
    /// value, so a later sibling never replaces it.
    pub name_seen: bool,
    /// The `w:style/@w:type` value, if present.
    pub style_type: Option<String>,
}

/// The style definitions of a styles part, for the vocabulary rules:
/// the definitions (capped at `cap`), whether the cap dropped any,
/// and the total number of `w:style` elements seen. `None` when the
/// part does not parse. Definitions inside a skipped
/// `mc:AlternateContent` branch are not collected.
pub(crate) fn parse_style_defs(text: &str, cap: usize, guard: &mut ParseGuard) -> Option<(Vec<StyleDef>, bool, usize)> {
    observation_contract! {
        rules: "-";
        collections: "parser.parse_style_defs*1,type.Vec*4";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    let mut reader = XmlReader::new(text);
    let mut buf = Vec::new();
    let mut defs: Vec<StyleDef> = Vec::new();
    let mut capped = false;
    let mut total = 0usize;
    // Frame discipline: a definition opens only for a `w:style` that is
    // a direct child of the part root (depth 2), and only its own
    // matching end tag closes it. A nested or foreign-namespace element
    // also named `style`, and anything inside a suppressed
    // AlternateContent branch, can neither open nor close a definition,
    // and a `w:name` counts only as the open style's direct child
    // (depth 3) - so names are never transferred between styles.
    let mut depth = 0usize;
    let mut current: Option<StyleDef> = None;
    let mut alt = AltSuppress::new();
    loop {
        if !guard.tick() {
            break;
        }
        match reader.read_event_into(&mut buf) {
            Err(_) => return None,
            Ok(Event::Eof) => {
                // An unclosed style, or any unbalanced frame, means the
                // part did not parse: report failure rather than
                // silently discarding the unfinished definition.
                if current.is_some() || depth != 0 {
                    return None;
                }
                break;
            }
            Ok(Event::Start(e)) => {
                depth += 1;
                match aux_open(guard, &mut alt, reader.resolver(), &e, false) {
                    None => return None,
                    Some(AuxOpen::Stop) => break,
                    Some(AuxOpen::Skip(_)) => {}
                    Some(AuxOpen::Process(id, attrs)) => {
                        if id.w() && id.local == "style" && depth == 2 {
                            total += 1;
                            current = Some(StyleDef {
                                id: attr_ns_legacy(&attrs, reader.resolver(), NS_W, b"styleId").map(StyleId::from),
                                style_type: attr_ns_legacy(&attrs, reader.resolver(), NS_W, b"type"),
                                ..StyleDef::default()
                            });
                        } else if id.w()
                            && id.local == "name"
                            && depth == 3
                            && let Some(def) = current.as_mut()
                            && !def.name_seen
                        {
                            def.name_seen = true;
                            def.name = attr_ns_legacy(&attrs, reader.resolver(), NS_W, b"val");
                        }
                    }
                }
            }
            Ok(Event::Empty(e)) => {
                depth += 1;
                let outcome = aux_open(guard, &mut alt, reader.resolver(), &e, true);
                depth -= 1;
                match outcome {
                    None => return None,
                    Some(AuxOpen::Stop) => break,
                    Some(AuxOpen::Skip(_)) => {}
                    Some(AuxOpen::Process(id, attrs)) => {
                        if id.w() && id.local == "style" && depth + 1 == 2 {
                            total += 1;
                            if defs.len() >= cap {
                                capped = true;
                            } else {
                                defs.push(StyleDef {
                                    id: attr_ns_legacy(&attrs, reader.resolver(), NS_W, b"styleId").map(StyleId::from),
                                    style_type: attr_ns_legacy(&attrs, reader.resolver(), NS_W, b"type"),
                                    ..StyleDef::default()
                                });
                            }
                        } else if id.w()
                            && id.local == "name"
                            && depth + 1 == 3
                            && let Some(def) = current.as_mut()
                            && !def.name_seen
                        {
                            def.name_seen = true;
                            def.name = attr_ns_legacy(&attrs, reader.resolver(), NS_W, b"val");
                        }
                    }
                }
            }
            Ok(Event::End(e)) => {
                let id = resolve_elem(reader.resolver(), e.name());
                alt.close(e.name().local_name().as_ref());
                guard.leave();
                if id.w()
                    && id.local == "style"
                    && depth == 2
                    && let Some(def) = current.take()
                {
                    if defs.len() >= cap {
                        capped = true;
                    } else {
                        defs.push(def);
                    }
                }
                depth = depth.saturating_sub(1);
            }
            _ => {}
        }
        buf.clear();
    }
    Some((defs, capped, total))
}

/// The `w:font/@w:name` values of a fontTable part (capped), or
/// `None` when the part does not parse.
pub(crate) fn parse_font_names(text: &str, cap: usize, guard: &mut ParseGuard) -> Option<(Vec<String>, bool)> {
    observation_contract! {
        rules: "-";
        collections: "parser.parse_font_names*1,parser.parse_part_names*1,type.Vec*1";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    parse_part_names(text, cap, guard, NS_W, "font", true)
}

/// The `property/@name` values of a custom-properties part (capped),
/// or `None` when the part does not parse. The elements live in the
/// custom-properties namespace and the attribute is unprefixed.
pub(crate) fn parse_custom_prop_names(text: &str, cap: usize, guard: &mut ParseGuard) -> Option<(Vec<String>, bool)> {
    observation_contract! {
        rules: "-";
        collections: "parser.parse_custom_prop_names*1,parser.parse_part_names*1,type.Vec*1";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    parse_part_names(text, cap, guard, NS_CUSTOM_PROPS, "property", false)
}

/// The custom-properties namespace (docProps/custom.xml).
const NS_CUSTOM_PROPS: &str = "http://schemas.openxmlformats.org/officeDocument/2006/custom-properties";

/// Shared walker for the two name-list parts: collect the name
/// attribute of every `elem` element in namespace `ns` — as a
/// `w:`-style namespaced attribute when `namespaced_attr`, else as
/// the unprefixed attribute of the same local name.
fn parse_part_names(text: &str, cap: usize, guard: &mut ParseGuard, ns: &str, elem: &str, namespaced_attr: bool) -> Option<(Vec<String>, bool)> {
    observation_contract! {
        rules: "-";
        collections: "parser.parse_part_names*1,type.Vec*5";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    let mut reader = XmlReader::new(text);
    let mut buf = Vec::new();
    let mut names: Vec<String> = Vec::new();
    let mut capped = false;
    let mut alt = AltSuppress::new();
    // Raw frame depth, so an unbalanced (truncated) part reports a
    // parse failure at EOF instead of a partial name list as success.
    let mut depth = 0usize;
    loop {
        if !guard.tick() {
            break;
        }
        let handle = |id: &ElemId, attrs: &[Attribute], res: &NamespaceResolver, names: &mut Vec<String>, capped: &mut bool| {
            if id.ns == Some(ns.as_bytes()) && id.local == elem {
                let value = if namespaced_attr { attr_ns_legacy(attrs, res, NS_W, b"name") } else { attr_plain_legacy(attrs, b"name") };
                if let Some(v) = value {
                    if names.len() >= cap {
                        *capped = true;
                    } else {
                        names.push(v);
                    }
                }
            }
        };
        match reader.read_event_into(&mut buf) {
            Err(_) => return None,
            Ok(Event::Eof) => {
                if depth != 0 {
                    return None;
                }
                break;
            }
            Ok(Event::Start(e)) => {
                depth += 1;
                match aux_open(guard, &mut alt, reader.resolver(), &e, false) {
                    None => return None,
                    Some(AuxOpen::Stop) => break,
                    Some(AuxOpen::Skip(_)) => {}
                    Some(AuxOpen::Process(id, attrs)) => handle(&id, &attrs, reader.resolver(), &mut names, &mut capped),
                }
            }
            Ok(Event::Empty(e)) => match aux_open(guard, &mut alt, reader.resolver(), &e, true) {
                None => return None,
                Some(AuxOpen::Stop) => break,
                Some(AuxOpen::Skip(_)) => {}
                Some(AuxOpen::Process(id, attrs)) => handle(&id, &attrs, reader.resolver(), &mut names, &mut capped),
            },
            Ok(Event::End(e)) => {
                alt.close(e.name().local_name().as_ref());
                guard.leave();
                depth = depth.saturating_sub(1);
            }
            _ => {}
        }
        buf.clear();
    }
    Some((names, capped))
}

/// Extract and insert a `w:style/@w:styleId` definition into the set, respecting the capacity cap.
fn push_style_id(defs: &mut HashSet<StyleId>, capped: &mut bool, id: &ElemId, attrs: &[Attribute], res: &NamespaceResolver, cap: usize) {
    observation_contract! {
        rules: "-";
        collections: "type.HashSet*1";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    if id.w()
        && id.local == "style"
        && let Some(v) = attr_ns_legacy(attrs, res, NS_W, b"styleId")
    {
        if defs.len() >= cap {
            *capped = true;
        } else {
            defs.insert(v.into());
        }
    }
}

/// The `w:attachedSchema/@w:val` values of a settings part. `None` when it does not parse.
pub(crate) fn parse_attached_schemas(text: &str, cap: usize, guard: &mut ParseGuard) -> Option<(Vec<String>, bool)> {
    observation_contract! {
        rules: "CUSTOMXML-SCHEMA";
        collections: "parser.parse_attached_schemas*1,type.Vec*3";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    let mut reader = XmlReader::new(text);
    let mut buf = Vec::new();
    let mut out = Vec::new();
    let mut capped = false;
    let mut alt = AltSuppress::new();
    loop {
        if !guard.tick() {
            break;
        }
        match reader.read_event_into(&mut buf) {
            Err(_) => return None,
            Ok(Event::Eof) => break,
            Ok(Event::Start(e)) => match aux_open(guard, &mut alt, reader.resolver(), &e, false) {
                None => return None,
                Some(AuxOpen::Stop) => break,
                Some(AuxOpen::Skip(_)) => {}
                Some(AuxOpen::Process(id, attrs)) => {
                    push_attached_schema(&mut out, &mut capped, &id, &attrs, reader.resolver(), cap);
                }
            },
            Ok(Event::Empty(e)) => match aux_open(guard, &mut alt, reader.resolver(), &e, true) {
                None => return None,
                Some(AuxOpen::Stop) => break,
                Some(AuxOpen::Skip(_)) => {}
                Some(AuxOpen::Process(id, attrs)) => {
                    push_attached_schema(&mut out, &mut capped, &id, &attrs, reader.resolver(), cap);
                }
            },
            Ok(Event::End(e)) => {
                alt.close(e.name().local_name().as_ref());
                guard.leave();
            }
            _ => {}
        }
        buf.clear();
    }
    Some((out, capped))
}

/// Extract and append a `w:attachedSchema/@w:val` target to the list, respecting the capacity cap.
fn push_attached_schema(out: &mut Vec<String>, capped: &mut bool, id: &ElemId, attrs: &[Attribute], res: &NamespaceResolver, cap: usize) {
    observation_contract! {
        rules: "-";
        collections: "type.Vec*1";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    if id.w()
        && id.local == "attachedSchema"
        && let Some(v) = attr_ns_legacy(attrs, res, NS_W, b"val")
    {
        if out.len() >= cap {
            *capped = true;
        } else {
            out.push(v);
        }
    }
}

/// The `ds:schemaRef/@ds:uri` values of a customXml itemProperties part (empty when it does not
/// parse).
pub(crate) fn parse_custom_xml_schemas(text: &str, cap: usize, guard: &mut ParseGuard) -> (Vec<String>, bool) {
    observation_contract! {
        rules: "CUSTOMXML-SCHEMA";
        collections: "parser.parse_custom_xml_schemas*1,type.Vec*4";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    let mut reader = XmlReader::new(text);
    let mut buf = Vec::new();
    let mut out = Vec::new();
    let mut capped = false;
    let mut alt = AltSuppress::new();
    loop {
        if !guard.tick() {
            break;
        }
        match reader.read_event_into(&mut buf) {
            Err(_) => return (Vec::new(), false),
            Ok(Event::Eof) => break,
            Ok(Event::Start(e)) => match aux_open(guard, &mut alt, reader.resolver(), &e, false) {
                None | Some(AuxOpen::Skip(_)) => {}
                Some(AuxOpen::Stop) => break,
                Some(AuxOpen::Process(id, attrs)) => {
                    push_custom_xml_schema(&mut out, &mut capped, &id, &attrs, reader.resolver(), cap);
                }
            },
            Ok(Event::Empty(e)) => match aux_open(guard, &mut alt, reader.resolver(), &e, true) {
                None | Some(AuxOpen::Skip(_)) => {}
                Some(AuxOpen::Stop) => break,
                Some(AuxOpen::Process(id, attrs)) => {
                    push_custom_xml_schema(&mut out, &mut capped, &id, &attrs, reader.resolver(), cap);
                }
            },
            Ok(Event::End(e)) => {
                alt.close(e.name().local_name().as_ref());
                guard.leave();
            }
            _ => {}
        }
        buf.clear();
    }
    (out, capped)
}

/// Extract and append a `ds:schemaRef/@ds:uri` target to the list, respecting the capacity cap.
fn push_custom_xml_schema(out: &mut Vec<String>, capped: &mut bool, id: &ElemId, attrs: &[Attribute], res: &NamespaceResolver, cap: usize) {
    observation_contract! {
        rules: "-";
        collections: "type.Vec*1";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    if id.local_w(NS_DS)
        && id.local == "schemaRef"
        && let Some(v) = attr_ns_legacy(attrs, res, NS_DS, b"uri")
    {
        if out.len() >= cap {
            *capped = true;
        } else {
            out.push(v);
        }
    }
}

/// `w15:commentEx` entries: `(paraId, paraIdParent)`.
#[derive(Default)]
pub(crate) struct CommentEx {
    pub entries: Vec<(HexId, Option<HexId>)>,
    /// The per-category budget was exhausted while parsing.
    pub capped: bool,
    /// A `commentEx` element or its `paraId` attribute had an unresolved namespace or unreadable value,
    /// so the set of defined `commentEx` `paraId`s is incomplete.
    pub unresolved: bool,
    /// A `commentEx` element had an unreadable `paraIdParent` attribute (unresolved prefix or
    /// entity-spelled value), so that entry's parent reference could not be checked.
    pub parent_unresolved: bool,
}

/// Tracks DOCTYPE entity classifications for an auxiliary parser so an unexamined general reference
/// in element content marks [`ParseGuard::unexamined_entity`] instead of silently dropping
/// delivered definitions, classifying each declaration once rather than rescanning per reference.
#[derive(Default)]
struct AuxEntities {
    /// Cached per-entity classification (`Plain` vs `Unchecked`), computed once when the DOCTYPE
    /// subset is parsed. Any entity absent from this map (unresolvable subset or undeclared) is
    /// treated as unexamined.
    status: HashMap<String, EntityValueStatus>,
    /// Retained first internal general entity declarations from the DOCTYPE subset, used by
    /// bounded `AlternateContent` namespace classification.
    decls: BTreeMap<String, String>,
}

impl AuxEntities {
    /// Classify entity declarations from an internal DOCTYPE subset once using [`parse_doctype_entities`].
    fn on_doctype(&mut self, raw: &[u8], cap: usize) {
        observation_contract! {
            rules: "-";
            collections: "field.decls*1,field.status*3,parser.parse_doctype_entities*1";
            scope: "source-local bounded extraction; no implicit document owner";
            loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
            fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
            package_loss: "independent";
        }

        let (_declared, decl_texts) = parse_doctype_entities(raw, cap);
        self.status.clear();
        self.status.reserve(decl_texts.len());
        for (name, val) in &decl_texts {
            let kind = if val.find(['<', '&']).is_some() { EntityValueStatus::Unchecked } else { EntityValueStatus::Plain };
            self.status.insert(name.clone(), kind);
        }
        self.decls = decl_texts;
    }

    /// Whether a general reference in element content is unexamined (markup/nested-reference
    /// replacement, unmodelled DOCTYPE subset, or undeclared entity) and could deliver watched
    /// definition elements.
    fn ref_unexamined(&self, content: &[u8]) -> bool {
        observation_contract! {
            rules: "-";
            collections: "field.first*1,field.status*2";
            scope: "source-local bounded extraction; no implicit document owner";
            loss: "source unavailable or malformed; XML event/depth budget; category allocation cap; unexamined entity replacement text; unresolvable DOCTYPE subset";
            fallback: "treat any content general reference that is not a character reference, predefined entity, or plain-text internal entity as unexamined so watched definition sets withhold absence";
            package_loss: "independent";
        }

        if content.first() == Some(&b'#') || matches!(content, b"lt" | b"gt" | b"amp" | b"apos" | b"quot") {
            return false;
        }
        if self.status.is_empty() {
            return true;
        }
        let Ok(name) = std::str::from_utf8(content) else {
            return true;
        };
        !matches!(self.status.get(name), Some(EntityValueStatus::Plain))
    }
}

/// Parse a commentsExtended part. `None` when it does not parse.
pub(crate) fn parse_comments_extended(text: &str, cap: usize, guard: &mut ParseGuard) -> Option<CommentEx> {
    observation_contract! {
        rules: "COMMENTEX-LINK";
        collections: "field.decls*8,parser.parse_comments_extended*1,type.Vec*1";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap; unresolved namespace or unreadable paraId key attribute; unreadable paraIdParent reference attribute; skipped mc:AlternateContent subtree (resolved MC or declared MC-possible unresolved namespace) with possible commentEx paraId key or unexamined entity; unexamined entity replacement text; unresolvable DOCTYPE subset";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set; unreadable paraIdParent withholds only that parent-reference edge while keeping the commentEx definition set usable";
        package_loss: "independent";
    }

    let mut reader = XmlReader::new(text);
    let mut buf = Vec::new();
    let mut out = CommentEx::default();
    let mut alt = AltSuppress::new();
    let mut mc_scope = McNsScope::default();
    let mut entities = AuxEntities::default();
    loop {
        if !guard.tick() {
            break;
        }
        match reader.read_event_into(&mut buf) {
            Err(_) => return None,
            Ok(Event::Eof) => break,
            Ok(Event::Start(e)) => match aux_open_with(guard, &mut alt, Some((&mut mc_scope, &entities.decls)), reader.resolver(), &e, false) {
                None => return None,
                Some(AuxOpen::Stop) => break,
                Some(AuxOpen::Skip(id)) => {
                    if id.local == "commentEx" && mc_scope.elem_could_be(&id, TargetUri::W15, &entities.decls) {
                        let attrs = attrs_of(&e)?;
                        if has_possible_key(&attrs, reader.resolver(), &mut mc_scope, &entities.decls, TargetUri::W15, b"paraId") {
                            guard.skipped_alt = true;
                        }
                    }
                }
                Some(AuxOpen::Process(id, attrs)) => {
                    push_comment_ex(&mut out, &id, &attrs, reader.resolver(), &mut mc_scope, &entities.decls, cap);
                }
            },
            Ok(Event::Empty(e)) => {
                match aux_open_with(guard, &mut alt, Some((&mut mc_scope, &entities.decls)), reader.resolver(), &e, true) {
                    None => return None,
                    Some(AuxOpen::Stop) => break,
                    Some(AuxOpen::Skip(id)) => {
                        if id.local == "commentEx" && mc_scope.elem_could_be(&id, TargetUri::W15, &entities.decls) {
                            let attrs = attrs_of(&e)?;
                            if has_possible_key(&attrs, reader.resolver(), &mut mc_scope, &entities.decls, TargetUri::W15, b"paraId") {
                                guard.skipped_alt = true;
                            }
                        }
                    }
                    Some(AuxOpen::Process(id, attrs)) => {
                        push_comment_ex(&mut out, &id, &attrs, reader.resolver(), &mut mc_scope, &entities.decls, cap);
                    }
                }
                mc_scope.pop();
            }
            Ok(Event::End(e)) => {
                alt.close(e.name().local_name().as_ref());
                mc_scope.pop();
                guard.leave();
            }
            Ok(Event::DocType(e)) => entities.on_doctype(e.as_ref(), cap),
            Ok(Event::GeneralRef(e)) => {
                if alt.depth == 0 {
                    if !guard.unexamined_entity && entities.ref_unexamined(e.as_ref()) {
                        guard.unexamined_entity = true;
                    }
                } else if !guard.skipped_alt && entities.ref_unexamined(e.as_ref()) {
                    guard.skipped_alt = true;
                }
            }
            _ => {}
        }
        buf.clear();
    }
    Some(out)
}

/// Extract and append a `w15:commentEx` entry with paragraph and parent IDs, respecting capacity.
fn push_comment_ex(
    out: &mut CommentEx,
    id: &ElemId,
    attrs: &[Attribute],
    res: &NamespaceResolver,
    mc_scope: &mut McNsScope,
    decls: &BTreeMap<String, String>,
    cap: usize,
) {
    observation_contract! {
        rules: "-";
        collections: "field.entries*2,type.BTreeMap*1";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    if !id.local_w(NS_W15) || id.local != "commentEx" {
        return;
    }
    if attr_unknown_bounded(attrs, res, mc_scope, decls, TargetUri::W15, b"paraId") {
        out.unresolved = true;
    }
    if attr_unknown_bounded(attrs, res, mc_scope, decls, TargetUri::W15, b"paraIdParent") {
        out.parent_unresolved = true;
    }
    if let Some(para) = attr_ns_legacy(attrs, res, NS_W15, b"paraId") {
        let para = HexId::parse(para);
        let parent = attr_ns_legacy(attrs, res, NS_W15, b"paraIdParent").map(HexId::parse);
        if out.entries.len() >= cap {
            out.capped = true;
        } else {
            out.entries.push((para, parent));
        }
    }
}

/// The `w16cid:commentId/@w16cid:paraId` values of a commentsIds part. `None` when it does not
/// parse.
pub(crate) fn parse_comments_ids(text: &str, cap: usize, guard: &mut ParseGuard) -> Option<(Vec<HexId>, bool)> {
    observation_contract! {
        rules: "COMMENTEX-LINK";
        collections: "field.decls*8,parser.parse_comments_ids*1,type.Vec*3";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap; unresolved namespace or unreadable key attribute; skipped mc:AlternateContent subtree (resolved MC or declared MC-possible unresolved namespace) with possible commentId paraId key or unexamined entity; unexamined entity replacement text; unresolvable DOCTYPE subset";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    let mut reader = XmlReader::new(text);
    let mut buf = Vec::new();
    let mut out = Vec::new();
    let mut capped = false;
    let mut alt = AltSuppress::new();
    let mut mc_scope = McNsScope::default();
    let mut entities = AuxEntities::default();
    loop {
        if !guard.tick() {
            break;
        }
        match reader.read_event_into(&mut buf) {
            Err(_) => return None,
            Ok(Event::Eof) => break,
            Ok(Event::Start(e)) => match aux_open_with(guard, &mut alt, Some((&mut mc_scope, &entities.decls)), reader.resolver(), &e, false) {
                None => return None,
                Some(AuxOpen::Stop) => break,
                Some(AuxOpen::Skip(id)) => {
                    if id.local == "commentId" && mc_scope.elem_could_be(&id, TargetUri::W16Cid, &entities.decls) {
                        let attrs = attrs_of(&e)?;
                        if has_possible_key(&attrs, reader.resolver(), &mut mc_scope, &entities.decls, TargetUri::W16Cid, b"paraId") {
                            guard.skipped_alt = true;
                        }
                    }
                }
                Some(AuxOpen::Process(id, attrs)) => {
                    let push = push_comment_id(&mut out, &id, &attrs, reader.resolver(), &mut mc_scope, &entities.decls, cap);
                    capped |= push.capped;
                    guard.unresolved |= push.unresolved;
                }
            },
            Ok(Event::Empty(e)) => {
                match aux_open_with(guard, &mut alt, Some((&mut mc_scope, &entities.decls)), reader.resolver(), &e, true) {
                    None => return None,
                    Some(AuxOpen::Stop) => break,
                    Some(AuxOpen::Skip(id)) => {
                        if id.local == "commentId" && mc_scope.elem_could_be(&id, TargetUri::W16Cid, &entities.decls) {
                            let attrs = attrs_of(&e)?;
                            if has_possible_key(&attrs, reader.resolver(), &mut mc_scope, &entities.decls, TargetUri::W16Cid, b"paraId") {
                                guard.skipped_alt = true;
                            }
                        }
                    }
                    Some(AuxOpen::Process(id, attrs)) => {
                        let push = push_comment_id(&mut out, &id, &attrs, reader.resolver(), &mut mc_scope, &entities.decls, cap);
                        capped |= push.capped;
                        guard.unresolved |= push.unresolved;
                    }
                }
                mc_scope.pop();
            }
            Ok(Event::End(e)) => {
                alt.close(e.name().local_name().as_ref());
                mc_scope.pop();
                guard.leave();
            }
            Ok(Event::DocType(e)) => entities.on_doctype(e.as_ref(), cap),
            Ok(Event::GeneralRef(e)) => {
                if alt.depth == 0 {
                    if !guard.unexamined_entity && entities.ref_unexamined(e.as_ref()) {
                        guard.unexamined_entity = true;
                    }
                } else if !guard.skipped_alt && entities.ref_unexamined(e.as_ref()) {
                    guard.skipped_alt = true;
                }
            }
            _ => {}
        }
        buf.clear();
    }
    Some((out, capped))
}

/// Extract and append a `w16cid:commentId/@w16cid:paraId` entry to the list, respecting capacity.
fn push_comment_id(
    out: &mut Vec<HexId>,
    id: &ElemId,
    attrs: &[Attribute],
    res: &NamespaceResolver,
    mc_scope: &mut McNsScope,
    decls: &BTreeMap<String, String>,
    cap: usize,
) -> CommentIdPush {
    observation_contract! {
        rules: "-";
        collections: "type.BTreeMap*1,type.Vec*1";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    let mut push = CommentIdPush { capped: false, unresolved: false };
    if !id.local_w(NS_W16CID) || id.local != "commentId" {
        return push;
    }
    if attr_unknown_bounded(attrs, res, mc_scope, decls, TargetUri::W16Cid, b"paraId") {
        push.unresolved = true;
    }
    if let Some(v) = attr_ns_legacy(attrs, res, NS_W16CID, b"paraId") {
        if out.len() >= cap {
            push.capped = true;
        } else {
            out.push(HexId::parse(v));
        }
    }
    push
}

/// Outcome flags from one [`push_comment_id`] call, OR-ed into the caller's running flags.
struct CommentIdPush {
    capped: bool,
    unresolved: bool,
}

/// An element's attributes, or `None` when the attribute list is malformed (a duplicate or an
/// unterminated value).
fn attrs_of<'a>(e: &'a BytesStart<'_>) -> Option<Vec<Attribute<'a>>> {
    observation_contract! {
        rules: "-";
        collections: "type.Vec*2";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    let mut attrs = Vec::new();
    for a in e.attributes() {
        attrs.push(a.ok()?);
    }
    Some(attrs)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn malformed_xml_declaration_marks_part_malformed() {
        let malformed = [
            r#"<?xml version="1.0" wrong="yes"?><r/>"#,
            r#"<?xml version="1.0" standalone="maybe"?><r/>"#,
            r#" <?xml version="1.0"?><r/>"#,
            r#"<r/><?xml version="1.0"?>"#,
        ];
        for xml in malformed {
            let mut acc = Acc::with_limits(crate::Limits::default());
            let scan = scan_part("word/extra.xml", xml, PartRole::Main, &mut acc);
            assert!(scan.malformed.is_some(), "{xml}");
        }
        for decl in ["", r#"<?xml version="1.0" standalone="yes"?>"#, r#"<?xml version="1.0" encoding="UTF-8"?>"#] {
            let mut acc = Acc::with_limits(crate::Limits::default());
            let xml = format!("{decl}<r/>");
            let scan = scan_part("word/extra.xml", &xml, PartRole::Main, &mut acc);
            assert!(scan.malformed.is_none(), "{decl}");
        }
    }

    #[test]
    fn paths_conflict_deep_paths_compare_linearly_and_branch_zero_conflicts() {
        let len = 100_000u32;
        let a: ParaPath = (0..len).map(|i| (i * 2 + 1, if i + 1 == len { 0 } else { 1 })).collect();
        let b: ParaPath = (0..len).map(|i| (i * 2 + 2, 2)).collect();
        let start = std::time::Instant::now();
        assert!(paths_conflict(&a, &b));
        let mut disjoint_b = a.clone();
        disjoint_b[len as usize - 2].1 = 2;
        assert!(!paths_conflict(&a, &disjoint_b));
        let mut branch_zero_pair = a.clone();
        branch_zero_pair[len as usize - 1].1 = 1;
        assert!(paths_conflict(&a, &branch_zero_pair), "branch 0 in either occurrence does not excuse a collision");
        assert!(start.elapsed() < std::time::Duration::from_secs(1), "deep path comparison took {:?}", start.elapsed());
    }

    #[test]
    fn external_id_keywords_as_root_names_keep_internal_entities() {
        for root in ["SYSTEM", "PUBLIC", "ordinary"] {
            let xml = |tail: &str| format!(r#"<!DOCTYPE {root}{tail}[<!ENTITY ns "urn:example">]><{root}>&ns;</{root}>"#);
            for gap in ["", " ", "\t\r\n"] {
                let part = xml(gap);
                assert_eq!(expand_content_entities(&part), Some(format!("<{root}>urn:example</{root}>")));
                let mut acc = Acc::with_limits(crate::Limits::default());
                let scan = scan_part("word/document.xml", &part, PartRole::Main, &mut acc);
                assert!(scan.syntax_complete && scan.malformed.is_none(), "{root}: {:?}", acc.finish());
            }
            for external in [r#" SYSTEM "other.dtd" "#, r#" PUBLIC "label" "other.dtd" "#] {
                assert!(expand_content_entities(&xml(external)).is_none(), "{root}{external}");
            }
        }
    }

    #[test]
    fn entity_replacement_with_markup_or_refs_marks_syntax_and_facts_incomplete() {
        let mut acc = Acc::with_limits(crate::Limits::default());
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?><!DOCTYPE w:document [<!ENTITY m "<w:p/>">]><w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p><w:r><w:t>&m;</w:t></w:r></w:p></w:body></w:document>"#;
        let scan = scan_part("word/document.xml", xml, PartRole::Main, &mut acc);
        assert!(scan.malformed.is_none());
        assert!(!scan.syntax_complete);
        assert!(!scan.facts_complete);
        assert!(!scan.facts.bookmarks.is_complete());
    }

    #[test]
    fn unchecked_entity_replacement_suppresses_later_extra_field_end_but_keeps_earlier() {
        // Entity supplies begin, visible markup supplies end -> no FLD-UNBALANCED, verdict Incomplete.
        let mut acc = Acc::with_limits(crate::Limits::default());
        let balanced_via_entity = r#"<?xml version="1.0" encoding="UTF-8"?><!DOCTYPE w:document [<!ENTITY b "<w:fldChar w:fldCharType='begin'/>">]><w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p><w:r>&b;<w:fldChar w:fldCharType="end"/></w:r></w:p></w:body></w:document>"#;
        let _ = scan_part("word/document.xml", balanced_via_entity, PartRole::Main, &mut acc);
        let report = acc.finish();
        assert_eq!(report.verdict, crate::Verdict::Incomplete, "{report:?}");
        assert!(!report.findings.iter().any(|f| f.rule == "FLD-UNBALANCED"), "{report:?}");

        // Extra end BEFORE unchecked replacement stays proven (1 extra end, not 2).
        let mut acc2 = Acc::with_limits(crate::Limits::default());
        let earlier_and_later = r#"<?xml version="1.0" encoding="UTF-8"?><!DOCTYPE w:document [<!ENTITY b "<w:fldChar w:fldCharType='begin'/>">]><w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p><w:r><w:fldChar w:fldCharType="end"/>&b;<w:fldChar w:fldCharType="end"/></w:r></w:p></w:body></w:document>"#;
        let _ = scan_part("word/document.xml", earlier_and_later, PartRole::Main, &mut acc2);
        let report2 = acc2.finish();
        let f = report2.findings.iter().find(|f| f.rule == "FLD-UNBALANCED").expect("earlier extra end survives");
        assert!(f.message.contains("1 w:fldChar end(s)"), "unexpected count: {f:?}");
    }

    #[test]
    fn content_reference_under_unresolvable_subset_withholds_later_extra_field_end() {
        let doc = |subset: &str, reference: &str| {
            format!(
                r#"<?xml version="1.0" encoding="UTF-8"?><!DOCTYPE w:document [{subset}]><w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p><w:r>{reference}<w:fldChar w:fldCharType="end"/></w:r></w:p></w:body></w:document>"#
            )
        };
        // Control: the same stray end with no unexamined reference is a proven FLD-UNBALANCED.
        let mut acc = Acc::with_limits(crate::Limits::default());
        let control = scan_part("word/document.xml", &doc("", ""), PartRole::Main, &mut acc);
        assert!(control.syntax_complete);
        assert!(acc.finish().findings.iter().any(|f| f.rule == "FLD-UNBALANCED"));

        // A content reference whose subset cannot be resolved could deliver the matching begin.
        let mut acc = Acc::with_limits(crate::Limits::default());
        let unresolved = doc(r#"<!ENTITY % pe "<!ENTITY para '<w:p/>'>">%pe;"#, "&para;");
        let scan = scan_part("word/document.xml", &unresolved, PartRole::Main, &mut acc);
        assert!(!scan.syntax_complete);
        let report = acc.finish();
        assert!(!report.findings.iter().any(|f| f.rule == "FLD-UNBALANCED"), "{report:?}");
        assert_eq!(report.verdict, crate::Verdict::Incomplete, "{report:?}");
    }

    #[test]
    fn entity_chain_memoization_and_work_budget_scale_linearly() {
        let mut decls = String::new();
        for i in 0..9_999usize {
            decls.push_str(&format!(r#"<!ENTITY e{i} "&e{};">"#, i + 1));
        }
        decls.push_str(r#"<!ENTITY e9999 "x">"#);
        let refs = "&e0;".repeat(1_000);
        let xml = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?><!DOCTYPE w:document [{decls}]><w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p><w:r><w:t>{refs}</w:t></w:r></w:p></w:body></w:document>"#
        );
        let start = std::time::Instant::now();
        let mut acc = Acc::with_limits(crate::Limits::default());
        let scan = scan_part("word/document.xml", &xml, PartRole::Main, &mut acc);
        assert!(scan.malformed.is_none(), "{:?}", scan.malformed);
        assert!(start.elapsed() < std::time::Duration::from_secs(2), "entity traversal took {:?}", start.elapsed());

        // Exhausted work budget yields Unchecked (Incomplete) rather than unbounded work or false pass.
        let mut tiny_decls = BTreeMap::new();
        for i in 0..20usize {
            tiny_decls.insert(format!("k{i}"), format!("&k{};", i + 1));
        }
        tiny_decls.insert("k20".to_string(), "ok".to_string());
        let mut cache = HashMap::new();
        let mut budget = 5usize;
        assert!(matches!(check_entity_value("k0", &tiny_decls, &mut cache, &mut budget), EntityValueStatus::Unchecked));
        assert_eq!(budget, 0);
    }

    #[test]
    fn next_named_entity_ref_repeated_ampersand_scales_linearly() {
        let text = format!("{}&target;", "& ".repeat(50_000));
        let start = std::time::Instant::now();
        let found = next_named_entity_ref(&text, 0);
        assert_eq!(found, Some(("target", text.len())));
        assert!(start.elapsed() < std::time::Duration::from_millis(200), "scanning took {:?}", start.elapsed());
    }

    #[test]
    fn omml_name_list_matches_ecma_376_shared_math_elements() {
        // Strictly ascending so binary_search is valid and duplicates are impossible.
        assert!(OMML_NAMES.windows(2).all(|w| w[0] < w[1]));
        let mut expected: Vec<&str> = crate::model::ELEMENTS.iter().filter_map(|el| el.name.strip_prefix("m:")).collect();
        expected.sort_unstable();
        assert_eq!(expected.len(), 124, "ECMA-376 Part 1 §22.1.2 defines 124 OMML elements");
        assert_eq!(OMML_NAMES, expected.as_slice());
        for name in ["defJc", "deg", "wrapIndent", "wrapRight"] {
            assert!(is_omml_name(name), "ECMA-376 OMML element {name} must be recognised");
        }
        for bogus in ["gc", "wrap"] {
            assert!(!is_omml_name(bogus), "non-ECMA name {bogus} must not be recognised as OMML");
        }
    }

    #[test]
    fn unresolved_comment_range_note_names_comment_pairing() {
        let mut acc = Acc::with_limits(crate::Limits::default());
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?><!DOCTYPE w:document [<!ENTITY ns "http://schemas.openxmlformats.org/wordprocessingml/2006/main">]><w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:u="&ns;"><w:body><w:p><w:commentRangeStart w:id="1"/><u:commentRangeEnd w:id="1"/></w:p></w:body></w:document>"#;
        let _ = scan_part("word/document.xml", xml, PartRole::Main, &mut acc);
        let report = acc.finish();
        assert_eq!(report.verdict, crate::Verdict::Incomplete, "{report:?}");
        assert!(
            report.coverage_notes.iter().any(|n| n.contains("comment") && n.contains("namespace is not resolved")),
            "pairing coverage note must name comment ranges: {:?}",
            report.coverage_notes
        );
    }

    #[test]
    fn unresolved_field_char_withholds_nothing_when_a_noncanonical_marker_suppresses_field_pairing() {
        let scan = |fields: &str| {
            let mut acc = Acc::with_limits(crate::Limits::default());
            let xml = format!(
                r#"<?xml version="1.0" encoding="UTF-8"?><!DOCTYPE w:document [<!ENTITY ns "http://schemas.openxmlformats.org/wordprocessingml/2006/main">]><w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:u="&ns;"><w:body><w:p><w:r>{fields}<u:fldChar w:fldCharType="end"/></w:r></w:p></w:body></w:document>"#
            );
            let _ = scan_part("word/document.xml", &xml, PartRole::Main, &mut acc);
            acc.finish()
        };
        let pairing_note = |report: &crate::Report| report.coverage_notes.iter().any(|n| n.contains("namespace is not resolved"));

        // An open begin the unresolved fldChar may close: field pairing could not be examined.
        let canonical = scan(r#"<w:fldChar w:fldCharType="begin"/>"#);
        assert_eq!(canonical.verdict, crate::Verdict::Incomplete, "{canonical:?}");
        assert!(pairing_note(&canonical), "{canonical:?}");

        // A noncanonical marker turns the part's field pairing check off whatever the unresolved element is.
        let noncanonical = scan(r#"<w:fldChar w:fldCharType="Begin"/><w:fldChar w:fldCharType="begin"/>"#);
        assert!(!pairing_note(&noncanonical), "{noncanonical:?}");
        assert_eq!(noncanonical.verdict, crate::Verdict::Pass, "{noncanonical:?}");
    }

    #[test]
    fn skipped_alternate_content_pairing_note_avoids_positional_overclaim() {
        // A completed mc:AlternateContent precedes the only range start in the part; the pairing
        // coverage note must describe the skipped content and withheld completion checks without
        // claiming a range was open across the skipped AlternateContent.
        let mut acc = Acc::with_limits(crate::Limits::default());
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?><w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006"><w:body><w:p><mc:AlternateContent><mc:Choice Requires="w14"><w:r/></mc:Choice><mc:Fallback><w:r/></mc:Fallback></mc:AlternateContent><w:commentRangeStart w:id="1"/></w:p></w:body></w:document>"#;
        let _ = scan_part("word/document.xml", xml, PartRole::Main, &mut acc);
        let report = acc.finish();
        assert_eq!(report.verdict, crate::Verdict::Incomplete, "{report:?}");
        let pairing_notes: Vec<&str> =
            report.coverage_notes.iter().map(String::as_str).filter(|n| n.contains("comment") && n.contains("mc:AlternateContent")).collect();
        assert_eq!(pairing_notes.len(), 1, "expected one pairing coverage note naming comment and mc:AlternateContent: {:?}", report.coverage_notes);
        let pairing_note = pairing_notes[0];
        assert!(
            pairing_note.contains("completion-dependent pairing checks were not run"),
            "note must describe the withheld completion checks: {pairing_note}"
        );
        assert!(
            !pairing_note.contains("across skipped") && !pairing_note.contains("open "),
            "note must not claim a range was open across skipped mc:AlternateContent: {pairing_note}"
        );
    }

    #[test]
    fn scanner_attr_accessors_preserve_taint_and_match_pre_change() {
        use crate::xml::RefKindMask;
        use quick_xml::XmlVersion;

        let pre = RefKindMask::PREDEFINED_XML;
        let chr = RefKindMask::CHAR_REF;
        let ent = RefKindMask::GENERAL_ENTITY;

        let xml = concat!(
            r#"<w:p xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main""#,
            r#" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships""#,
            r#" r:clean="rId1""#,
            r#" r:pre="a&amp;b""#,
            r#" r:chr="r&#x49;d1""#,
            r#" r:ent="&hid;""#,
            r#" r:prechr="&lt;&#x49;""#,
            r#" r:preent="&amp;&hid;""#,
            r#" r:chrent="&#x49;&hid;""#,
            r#" r:all="&gt;&#x49;&hid;""#,
            r#" r:bad="&#0;""#,
            r#" plainClean="42""#,
            r#" plainChr="&#52;2""#,
            r#" plainEnt="&num;""#,
            r#" plainCombo="&amp;&#52;&num;""#,
            r#"/>"#,
        );
        let mut reader = XmlReader::new(xml);
        let mut buf = Vec::new();
        let event = reader.read_event_into(&mut buf);
        assert!(matches!(event, Ok(Event::Empty(_))), "expected empty w:p element");
        let Ok(Event::Empty(e)) = event else { return };
        let attrs = attrs_of(&e);
        assert!(attrs.is_some(), "expected valid attributes");
        let Some(attrs) = attrs else { return };
        let res = reader.resolver();

        // Namespaced accessor checks.
        assert_eq!(attr_ns_value(&attrs, res, NS_R, b"clean"), Some(AttrValue::Clean("rId1".to_string())));
        assert_eq!(attr_ns_value(&attrs, res, NS_R, b"pre"), Some(AttrValue::Escaped("a&b".to_string(), pre)));
        assert_eq!(attr_ns_value(&attrs, res, NS_R, b"chr"), Some(AttrValue::Escaped("rId1".to_string(), chr)));
        assert_eq!(attr_ns_value(&attrs, res, NS_R, b"ent"), Some(AttrValue::Escaped("&hid;".to_string(), ent)));
        assert_eq!(attr_ns_value(&attrs, res, NS_R, b"prechr"), Some(AttrValue::Escaped("<I".to_string(), pre | chr)));
        assert_eq!(attr_ns_value(&attrs, res, NS_R, b"preent"), Some(AttrValue::Escaped("&&hid;".to_string(), pre | ent)));
        assert_eq!(attr_ns_value(&attrs, res, NS_R, b"chrent"), Some(AttrValue::Escaped("I&hid;".to_string(), chr | ent)));
        assert_eq!(attr_ns_value(&attrs, res, NS_R, b"all"), Some(AttrValue::Escaped(">I&hid;".to_string(), pre | chr | ent)));
        assert_eq!(attr_ns_value(&attrs, res, NS_R, b"bad"), None);

        // Plain and DML accessor checks.
        assert_eq!(attr_plain_value(&attrs, b"plainClean"), Some(AttrValue::Clean("42".to_string())));
        assert_eq!(attr_plain_value(&attrs, b"plainChr"), Some(AttrValue::Escaped("42".to_string(), chr)));
        assert_eq!(attr_plain_value(&attrs, b"plainEnt"), Some(AttrValue::Escaped("&num;".to_string(), ent)));
        assert_eq!(attr_plain_value(&attrs, b"plainCombo"), Some(AttrValue::Escaped("&4&num;".to_string(), pre | chr | ent)));

        assert_eq!(dml_attr_value(&attrs, b"plainChr"), Some(("&#52;2", Some(AttrValue::Escaped("42".to_string(), chr)))));
        assert_eq!(dml_attr_value(&attrs, b"plainEnt"), Some(("&num;", Some(AttrValue::Escaped("&num;".to_string(), ent)))));

        // Byte-identical comparison against pre-change quick-xml normalization on every attribute.
        let pre_change_ns = |name: &[u8]| {
            attrs
                .iter()
                .find(|a| ns_matches(res.resolve_attribute(a.key).0, NS_R) && a.key.local_name().as_ref() == name)
                .and_then(|a| a.normalized_value(XmlVersion::Implicit1_0).ok().map(Cow::into_owned))
        };
        for name in [b"clean" as &[u8], b"pre", b"chr", b"ent", b"prechr", b"preent", b"chrent", b"all", b"bad", b"missing"] {
            assert_eq!(attr_ns_legacy(&attrs, res, NS_R, name), pre_change_ns(name));
        }

        let pre_change_plain = |name: &[u8]| {
            attrs
                .iter()
                .find(|a| {
                    let k = a.key.as_ref();
                    !k.contains(&b':') && k == name
                })
                .and_then(|a| a.normalized_value(XmlVersion::Implicit1_0).ok().map(Cow::into_owned))
        };
        for name in [b"plainClean" as &[u8], b"plainChr", b"plainEnt", b"plainCombo", b"missing"] {
            assert_eq!(attr_plain_legacy(&attrs, name), pre_change_plain(name));
            assert_eq!(
                dml_attr_values_legacy(&attrs, name).map(|(_, norm)| norm),
                attrs.iter().find(|a| a.key.as_ref() == name).map(|a| a.normalized_value(XmlVersion::Implicit1_0).ok().map(Cow::into_owned))
            );
        }
    }

    #[test]
    fn mc_choice_requires_reads_through_attr_value() {
        let eval = |requires_attr: &str| {
            let xml = format!(
                r#"<mc:Choice xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006" xmlns:wps="http://schemas.microsoft.com/office/word/2010/wordprocessingShape"{requires_attr}/>"#
            );
            let mut reader = XmlReader::new(&xml);
            let mut buf = Vec::new();
            let Ok(Event::Empty(e)) = reader.read_event_into(&mut buf) else {
                return None;
            };
            let attrs = attrs_of(&e)?;
            let decls = declarations(&attrs);
            Some(choice_requires_state(&attrs, reader.resolver(), &[], &decls))
        };

        assert!(matches!(eval(""), Some(ChoiceState::Supported)));
        assert!(matches!(eval(r#" Requires="wps""#), Some(ChoiceState::Supported)));
        assert!(matches!(eval(r#" Requires="w&#x70;s""#), Some(ChoiceState::Supported)));
        assert!(matches!(eval(r#" Requires="&cap;""#), Some(ChoiceState::Unresolved)));
        assert!(matches!(eval(r#" Requires="w&#x70;s &cap;""#), Some(ChoiceState::Unresolved)));
        assert!(matches!(eval(r#" Requires="&#0;""#), Some(ChoiceState::Unresolved)));
    }

    #[test]
    fn read_mc_ignorable_distinguishes_general_entity_and_malformed_char_ref_fallbacks() {
        use quick_xml::name::QName;
        let attr = |raw: &'static [u8]| Attribute { key: QName(b"mc:Ignorable"), value: Cow::Borrowed(raw) };
        let mut decls = BTreeMap::new();
        decls.insert("u".to_string(), "zz".to_string());

        assert!(matches!(read_mc_ignorable(&attr(b"w14"), Some(&decls)), IgnorableAttr::Operative(ref v) if v == "w14"));
        assert!(matches!(read_mc_ignorable(&attr(b"&u;"), Some(&decls)), IgnorableAttr::DeliberatelyExpandedEntity(ref v) if v == "zz"));
        assert!(matches!(
            read_mc_ignorable(&attr(b"&#0;"), Some(&decls)),
            IgnorableAttr::DeliberatelyExpandedMalformedOrMixedFallback(ref v) if v == "\0"
        ));
        assert!(matches!(
            read_mc_ignorable(&attr(b"&u; &#0;"), Some(&decls)),
            IgnorableAttr::DeliberatelyExpandedMalformedOrMixedFallback(ref v) if v == "zz \0"
        ));
        assert!(matches!(read_mc_ignorable(&attr(b"&u;"), None), IgnorableAttr::Unreadable));
        assert!(matches!(read_mc_ignorable(&attr(b"&#0;"), None), IgnorableAttr::Unreadable));
        assert!(matches!(read_mc_ignorable(&attr(b"&u; &#0;"), None), IgnorableAttr::Unreadable));
    }

    #[test]
    fn duplicate_xmlns_prefix_is_marked_unresolved_without_false_undeclared_prefix() {
        let xml = r#"<p:elem xmlns:p="urn:a" xmlns:p="urn:b"/>"#;
        let mut reader = XmlReader::new(xml);
        let mut buf = Vec::new();
        let ev = reader.read_event_into(&mut buf);
        assert!(matches!(ev, Ok(Event::Empty(_))));
        if let Ok(Event::Empty(e)) = ev {
            let decls = own_declarations(&e);
            assert!(nearest_binding(&[], &decls, "p") == Binding::Unresolved);
        }

        // Full scan_part reports XML-MALFORMED for the duplicate xmlns:p without a false XML-UNDECLARED-PREFIX.
        let doc = concat!(
            r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">"#,
            r#"<w:body><p:elem xmlns:p="urn:a" xmlns:p="urn:b"/></w:body></w:document>"#,
        );
        let mut acc = Acc::with_limits(crate::Limits::default());
        let scan = scan_part("word/document.xml", doc, PartRole::Main, &mut acc);
        assert!(scan.malformed.is_some(), "duplicate xmlns:p must report malformed XML");
        assert!(scan.unknown_prefixes.is_empty(), "duplicate xmlns:p must not report a false undeclared prefix: {:?}", scan.unknown_prefixes);
    }

    #[test]
    fn fld_char_present_non_operative_type_suppresses_balance_while_absent_and_canonical_keep_checking() {
        let scan_fields = |doctype: &str, body_runs: &str| {
            let xml = format!(
                r#"<?xml version="1.0" encoding="UTF-8"?>{doctype}<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p><w:r>{body_runs}</w:r></w:p></w:body></w:document>"#
            );
            let mut acc = Acc::with_limits(crate::Limits::default());
            let _ = scan_part("word/document.xml", &xml, PartRole::Main, &mut acc);
            acc.finish()
        };

        // 1. begin + fldChar with entity-tainted (or otherwise rejected) w:fldCharType + no end
        //    sets fld_noncanonical and suppresses FLD-UNBALANCED.
        let tainted_unclosed =
            scan_fields(r#"<!DOCTYPE w:document [<!ENTITY e "end">]>"#, r#"<w:fldChar w:fldCharType="begin"/><w:fldChar w:fldCharType="&e;"/>"#);
        assert!(
            !tainted_unclosed.findings.iter().any(|f| f.rule == "FLD-UNBALANCED"),
            "entity-tainted w:fldCharType must suppress unclosed begin: {tainted_unclosed:?}"
        );

        let tainted_extra_end =
            scan_fields(r#"<!DOCTYPE w:document [<!ENTITY b "begin">]>"#, r#"<w:fldChar w:fldCharType="end"/><w:fldChar w:fldCharType="&b;"/>"#);
        assert!(
            !tainted_extra_end.findings.iter().any(|f| f.rule == "FLD-UNBALANCED"),
            "entity-tainted w:fldCharType must suppress extra end: {tainted_extra_end:?}"
        );

        let rejected_char_ref = scan_fields("", r#"<w:fldChar w:fldCharType="begin"/><w:fldChar w:fldCharType="&#1;"/>"#);
        assert!(
            !rejected_char_ref.findings.iter().any(|f| f.rule == "FLD-UNBALANCED"),
            "present-but-rejected w:fldCharType must suppress unclosed begin: {rejected_char_ref:?}"
        );

        // 2. fldChar with NO w:fldCharType attribute + unbalanced canonical markers keeps firing.
        let absent_with_unclosed_begin = scan_fields("", r#"<w:fldChar w:fldCharType="begin"/><w:fldChar/>"#);
        assert!(
            absent_with_unclosed_begin.findings.iter().any(|f| f.rule == "FLD-UNBALANCED" && f.message.contains("1 unclosed w:fldChar begin(s)")),
            "absent w:fldCharType must not suppress unclosed begin: {absent_with_unclosed_begin:?}"
        );

        let absent_with_extra_end = scan_fields("", r#"<w:fldChar/><w:fldChar w:fldCharType="end"/>"#);
        assert!(
            absent_with_extra_end.findings.iter().any(|f| f.rule == "FLD-UNBALANCED" && f.message.contains("1 w:fldChar end(s)")),
            "absent w:fldCharType must not suppress extra end: {absent_with_extra_end:?}"
        );

        // 3. Canonical flows (begin/separate/end balanced and unbalanced) are unchanged.
        let canonical_balanced =
            scan_fields("", r#"<w:fldChar w:fldCharType="begin"/><w:fldChar w:fldCharType="separate"/><w:fldChar w:fldCharType="end"/>"#);
        assert!(
            !canonical_balanced.findings.iter().any(|f| f.rule == "FLD-UNBALANCED"),
            "balanced canonical field must not report FLD-UNBALANCED: {canonical_balanced:?}"
        );

        let canonical_unclosed = scan_fields("", r#"<w:fldChar w:fldCharType="begin"/><w:fldChar w:fldCharType="separate"/>"#);
        assert!(
            canonical_unclosed.findings.iter().any(|f| f.rule == "FLD-UNBALANCED" && f.message.contains("1 unclosed w:fldChar begin(s)")),
            "unclosed canonical field must report FLD-UNBALANCED: {canonical_unclosed:?}"
        );

        let canonical_extra_end = scan_fields("", r#"<w:fldChar w:fldCharType="separate"/><w:fldChar w:fldCharType="end"/>"#);
        assert!(
            canonical_extra_end.findings.iter().any(|f| f.rule == "FLD-UNBALANCED" && f.message.contains("1 w:fldChar end(s)")),
            "canonical extra end must report FLD-UNBALANCED: {canonical_extra_end:?}"
        );
    }

    fn make_fld_docx(document_xml: &str) -> Vec<u8> {
        use std::io::{Cursor, Write};
        use zip::write::SimpleFileOptions;

        let ct = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/word/document.xml" ContentType="{}"/></Types>"#,
            crate::package::MAIN_CONTENT_TYPE
        );
        let rels = r#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/></Relationships>"#;
        let mut w = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let opts = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
        for (name, data) in [("[Content_Types].xml", ct.as_bytes()), ("_rels/.rels", rels.as_bytes()), ("word/document.xml", document_xml.as_bytes())]
        {
            w.start_file(name, opts).unwrap();
            w.write_all(data).unwrap();
        }
        w.finish().unwrap().into_inner()
    }

    fn scan_fld_with_prefix(doctype: &str, prefix: &str, body_runs: &str) -> (PartScan, crate::Report) {
        let xml = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>{doctype}<w:document xmlns:w="{NS_W}" xmlns:{prefix}="{NS_W}"><w:body><w:p><w:r>{body_runs}</w:r></w:p></w:body></w:document>"#
        );
        let mut acc = Acc::with_limits(crate::Limits::default());
        let scan = scan_part("word/document.xml", &xml, PartRole::Main, &mut acc);
        (scan, acc.finish())
    }

    #[test]
    fn fld_char_presence_fallback_requires_valid_ncname_prefix() {
        // Reviewer reproducer: permissively bound char-ref prefix `&#119;` + non-operative
        // value `&amp;` must NOT count as present and must keep FLD-UNBALANCED live (Verdict::Fail).
        let char_ref_doc = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?><w:document xmlns:w="{NS_W}" xmlns:&#119;="{NS_W}"><w:body><w:p><w:r><w:fldChar w:fldCharType="begin"/><w:fldChar &#119;:fldCharType="&amp;"/></w:r></w:p></w:body></w:document>"#
        );
        let report = crate::validate_bytes(&make_fld_docx(&char_ref_doc));
        assert_eq!(report.verdict, crate::Verdict::Fail, "char-ref prefix reproducer must grade Fail: {report:?}");
        assert!(
            report.findings.iter().any(|f| f.rule == "FLD-UNBALANCED" && f.message.contains("1 unclosed w:fldChar begin(s)")),
            "char-ref prefix reproducer must report FLD-UNBALANCED: {report:?}"
        );

        // Invalid NCName prefixes must not satisfy the presence fallback.
        for bad_prefix in ["&#119;", "", "1w", "-w", "w&a;"] {
            let (_, unclosed) =
                scan_fld_with_prefix("", bad_prefix, &format!(r#"<w:fldChar w:fldCharType="begin"/><w:fldChar {bad_prefix}:fldCharType="&amp;"/>"#));
            assert_eq!(unclosed.verdict, crate::Verdict::Fail, "bad prefix {bad_prefix:?} must keep Fail: {unclosed:?}");
            assert!(
                unclosed.findings.iter().any(|f| f.rule == "FLD-UNBALANCED"),
                "bad prefix {bad_prefix:?} must not suppress unclosed begin: {unclosed:?}"
            );

            let (_, extra_end) =
                scan_fld_with_prefix("", bad_prefix, &format!(r#"<w:fldChar {bad_prefix}:fldCharType="&amp;"/><w:fldChar w:fldCharType="end"/>"#));
            assert_eq!(extra_end.verdict, crate::Verdict::Fail, "bad prefix {bad_prefix:?} must keep Fail on extra end: {extra_end:?}");
            assert!(
                extra_end.findings.iter().any(|f| f.rule == "FLD-UNBALANCED"),
                "bad prefix {bad_prefix:?} must not suppress extra end: {extra_end:?}"
            );
        }

        // Valid NCName prefix aliases with non-operative values still suppress FLD-UNBALANCED
        // while completing syntax cleanly.
        for good_prefix in ["w1", "_w-1.a"] {
            let (tainted_scan, tainted) = scan_fld_with_prefix(
                r#"<!DOCTYPE w:document [<!ENTITY e "end">]>"#,
                good_prefix,
                &format!(r#"<w:fldChar w:fldCharType="begin"/><w:fldChar {good_prefix}:fldCharType="&e;"/>"#),
            );
            assert!(
                tainted_scan.syntax_complete,
                "valid NCName alias {good_prefix:?} with entity-tainted value must complete syntax: {:?}",
                tainted_scan.malformed
            );
            assert!(
                !tainted.findings.iter().any(|f| f.rule == "FLD-UNBALANCED"),
                "valid NCName alias {good_prefix:?} with entity-tainted value must still suppress FLD-UNBALANCED: {tainted:?}"
            );

            let (rejected_scan, rejected) = scan_fld_with_prefix(
                "",
                good_prefix,
                &format!(r#"<w:fldChar w:fldCharType="begin"/><w:fldChar {good_prefix}:fldCharType="&amp;"/>"#),
            );
            assert!(
                rejected_scan.syntax_complete,
                "valid NCName alias {good_prefix:?} with rejected value must complete syntax: {:?}",
                rejected_scan.malformed
            );
            assert!(
                !rejected.findings.iter().any(|f| f.rule == "FLD-UNBALANCED"),
                "valid NCName alias {good_prefix:?} with rejected value must still suppress FLD-UNBALANCED: {rejected:?}"
            );
        }
    }

    #[test]
    fn fld_char_unified_selection_ignores_malformed_prefix_values_and_preserves_canonical_order() {
        // Readable canonical ("end") and noncanonical ("other") values on a malformed prefix must
        // be invisible to both value lookup and presence handling (no silent Pass).
        for bad_prefix in ["&#119;", "", "1w", "-w", "w&a;"] {
            for val in ["end", "other"] {
                let (_, report) = scan_fld_with_prefix(
                    "",
                    bad_prefix,
                    &format!(r#"<w:fldChar w:fldCharType="begin"/><w:fldChar {bad_prefix}:fldCharType="{val}"/>"#),
                );
                assert_eq!(report.verdict, crate::Verdict::Fail, "bad prefix {bad_prefix:?} with readable {val:?} must not pass: {report:?}");
                assert!(
                    report.findings.iter().any(|f| f.rule == "FLD-UNBALANCED" && f.message.contains("1 unclosed w:fldChar begin(s)")),
                    "bad prefix {bad_prefix:?} with readable {val:?} must leave begin unclosed: {report:?}"
                );
            }
        }

        // End-to-end DOCX reproducers for readable values on char-ref prefix `&#119;`.
        for val in ["end", "other"] {
            let doc = format!(
                r#"<?xml version="1.0" encoding="UTF-8"?><w:document xmlns:w="{NS_W}" xmlns:&#119;="{NS_W}"><w:body><w:p><w:r><w:fldChar w:fldCharType="begin"/><w:fldChar &#119;:fldCharType="{val}"/></w:r></w:p></w:body></w:document>"#
            );
            let report = crate::validate_bytes(&make_fld_docx(&doc));
            assert_eq!(report.verdict, crate::Verdict::Fail, "char-ref prefix with {val:?} must grade Fail: {report:?}");
            assert!(
                report.findings.iter().any(|f| f.rule == "FLD-UNBALANCED" && f.message.contains("1 unclosed w:fldChar begin(s)")),
                "char-ref prefix with {val:?} must report FLD-UNBALANCED: {report:?}"
            );
        }

        // Malformed-prefix attribute preceding (or following) a genuine canonical w:fldCharType="end":
        // the genuine canonical attribute still governs regardless of attribute order.
        for bad_val in ["other", "begin", "&amp;"] {
            let (bal_scan, bal_report) = scan_fld_with_prefix(
                "",
                "&#119;",
                &format!(r#"<w:fldChar w:fldCharType="begin"/><w:fldChar &#119;:fldCharType="{bad_val}" w:fldCharType="end"/>"#),
            );
            assert!(bal_scan.syntax_complete, "preceding bad attr ({bad_val:?}) + canonical end must complete syntax: {:?}", bal_scan.malformed);
            assert_eq!(
                bal_report.verdict,
                crate::Verdict::Pass,
                "preceding bad attr ({bad_val:?}) must let canonical end close begin: {bal_report:?}"
            );

            // Two begins + one (bad-attr + canonical end) must report 1 unclosed begin (proving
            // the canonical end actually decremented depth AND the bad attr did not set fld_noncanonical).
            let (dec_scan, dec_report) = scan_fld_with_prefix(
                "",
                "&#119;",
                &format!(
                    r#"<w:fldChar w:fldCharType="begin"/><w:fldChar w:fldCharType="begin"/><w:fldChar &#119;:fldCharType="{bad_val}" w:fldCharType="end"/>"#
                ),
            );
            assert!(dec_scan.syntax_complete, "two begins + bad attr ({bad_val:?}) + canonical end must complete syntax: {:?}", dec_scan.malformed);
            assert!(
                dec_report.findings.iter().any(|f| f.rule == "FLD-UNBALANCED" && f.message.contains("1 unclosed w:fldChar begin(s)")),
                "preceding bad attr ({bad_val:?}) must let canonical end decrement depth: {dec_report:?}"
            );

            // Standalone (bad-attr + canonical end) and reverse order both report 1 extra end.
            for elem in [
                format!(r#"<w:fldChar &#119;:fldCharType="{bad_val}" w:fldCharType="end"/>"#),
                format!(r#"<w:fldChar w:fldCharType="end" &#119;:fldCharType="{bad_val}"/>"#),
            ] {
                let (extra_scan, extra_report) = scan_fld_with_prefix("", "&#119;", &elem);
                assert!(
                    extra_scan.syntax_complete,
                    "bad attr ({bad_val:?}) + canonical end ({elem}) must complete syntax: {:?}",
                    extra_scan.malformed
                );
                assert!(
                    extra_report.findings.iter().any(|f| f.rule == "FLD-UNBALANCED" && f.message.contains("1 w:fldChar end(s)")),
                    "bad attr ({bad_val:?}) must let canonical end count as extra end ({elem}): {extra_report:?}"
                );
            }
        }

        // Valid NCName prefix aliases with canonical "end" close "begin" cleanly.
        for good_prefix in ["w1", "_w-1.a"] {
            let (canonical_scan, canonical) =
                scan_fld_with_prefix("", good_prefix, &format!(r#"<w:fldChar w:fldCharType="begin"/><w:fldChar {good_prefix}:fldCharType="end"/>"#));
            assert!(
                canonical_scan.syntax_complete,
                "valid NCName alias {good_prefix:?} with canonical \"end\" must complete syntax: {:?}",
                canonical_scan.malformed
            );
            assert_eq!(
                canonical.verdict,
                crate::Verdict::Pass,
                "valid NCName alias {good_prefix:?} with canonical \"end\" must close begin: {canonical:?}"
            );
        }
    }

    #[test]
    fn r6_r5_3_mc_matcher_enforces_real_byte_budget() {
        // Direct counter-based regression test matching Astra delta-5 R5-3:
        // `&a;` referencing a decimal char ref for 'h' (104) padded with leading zeros + `ttp`.
        // Total input bytes: 22 (fits <= 512), 522 (> 512), 1,036 (> 512).
        let short_val = format!("&#{}104;ttp", "0".repeat(10)); // 19 bytes + 3 (`&a;`) = 22 bytes
        let mut short_decls = BTreeMap::new();
        short_decls.insert("a".to_string(), short_val);
        let mut state = UriMatchState::new();
        let res = match_uri_slice(b"&a;", NS_MC.as_bytes(), &short_decls, 0, &mut state);
        assert!(res == McMatch::Continue, "22-byte padded input must continue matching");
        assert_eq!(state.matched, 4, "22-byte padded input must match \"http\"");
        assert_eq!(state.work, 22, "work must count actual consumed bytes (22), not loop iterations");

        for (zeros, total_bytes) in [(510usize, 522usize), (1024usize, 1036usize)] {
            let val = format!("&#{}104;ttp", "0".repeat(zeros));
            assert_eq!(3 + val.len(), total_bytes);
            let mut decls = BTreeMap::new();
            decls.insert("a".to_string(), val);
            let mut state = UriMatchState::new();
            let res = match_uri_slice(b"&a;", NS_MC.as_bytes(), &decls, 0, &mut state);
            assert!(res == McMatch::Uncertain, "{total_bytes}-byte padded input must return Uncertain on byte budget exhaustion");
            assert_eq!(state.matched, 0, "{total_bytes}-byte over-budget token must not be decoded");
            assert!(state.work <= 512, "{total_bytes}-byte budget work must stay <= 512, got {}", state.work);
        }

        // Ordinary short bindings still classify accurately.
        let mut decls = BTreeMap::new();
        decls.insert("a".to_string(), "urn:vendor".to_string());
        decls.insert("yr".to_string(), "2006".to_string());
        assert!(!binding_could_be_uri(b"&a;", NS_MC.as_bytes(), &decls), "short foreign entity must classify Foreign");
        assert!(
            binding_could_be_uri(b"http://schemas.openxmlformats.org/markup-compatibility/&yr;", NS_MC.as_bytes(), &decls),
            "short exact MC entity must classify possible"
        );

        // Over-budget entity name (>512 bytes before `;`) returns Uncertain without scanning past 512 bytes.
        let long_name = format!("&{};", "a".repeat(600));
        let mut state = UriMatchState::new();
        assert!(match_uri_slice(long_name.as_bytes(), NS_MC.as_bytes(), &decls, 0, &mut state) == McMatch::Uncertain);
        assert!(state.work <= URI_MATCH_MAX_BYTES, "over-budget name must stop within 512 bytes, got {}", state.work);

        // Foreign prefix with trailing bytes beyond 512 (including invalid UTF-8) stops at byte 0
        // without running an upfront whole-slice UTF-8 pass.
        let mut huge_foreign = b"urn:vendor:".to_vec();
        huge_foreign.resize(2048, b'x');
        huge_foreign.push(0xFF);
        let mut state = UriMatchState::new();
        assert!(match_uri_slice(&huge_foreign, NS_MC.as_bytes(), &decls, 0, &mut state) == McMatch::Foreign);
        assert_eq!(state.work, 1, "diverging byte 0 must stop immediately after 1 byte");

        // R5-1: wildcard literal-segment checks around unavailable references (middle, suffix, and over-budget suffix).
        let empty = BTreeMap::new();
        let mc_head = "http://schemas.openxmlformats.org/markup-compatibility/";
        assert!(!binding_could_be_uri(format!("{mc_head}&a;X").as_bytes(), NS_MC.as_bytes(), &empty), "incompatible suffix X must be Foreign");
        assert!(!binding_could_be_uri(format!("{mc_head}&a;X&b;").as_bytes(), NS_MC.as_bytes(), &empty), "incompatible middle X must be Foreign");
        assert!(!binding_could_be_uri(b"&a;X", NS_MC.as_bytes(), &empty), "leading unknown + incompatible suffix X must be Foreign");
        assert!(binding_could_be_uri(format!("{mc_head}&a;").as_bytes(), NS_MC.as_bytes(), &empty), "prefix-only unknown must stay Uncertain");
        assert!(binding_could_be_uri(format!("{mc_head}&a;6").as_bytes(), NS_MC.as_bytes(), &empty), "compatible suffix 6 must stay Uncertain");
        assert!(
            binding_could_be_uri(format!("{mc_head}&a;00&b;6").as_bytes(), NS_MC.as_bytes(), &empty),
            "compatible middle+suffix must stay Uncertain"
        );
        assert!(
            !binding_could_be_uri(format!("{mc_head}&a;00&b;2").as_bytes(), NS_MC.as_bytes(), &empty),
            "out-of-order middle+suffix must be Foreign"
        );
        let over_budget_suffix = format!("{mc_head}&a;&#{}88;", "0".repeat(500));
        assert!(
            binding_could_be_uri(over_budget_suffix.as_bytes(), NS_MC.as_bytes(), &empty),
            "over-budget suffix ref must stay Uncertain within 512 bytes"
        );
    }

    #[test]
    fn r7_matcher_generated_ref_buffered_segment_and_crlf_bound() {
        let mc_head = "http://schemas.openxmlformats.org/markup-compatibility/";
        let empty = BTreeMap::new();

        // R6-1: generated reference from nested numeric ampersand (`&#38;` / `&#x26;`) becomes an
        // opaque gap so the outer literal suffix `X` still proves Foreign, while `b="2006"` (no
        // suffix) and `b="200"` (suffix `6`) remain possible and do not interpret `b;` as literal.
        for amp in ["&#38;", "&#x26;"] {
            let mut decls = BTreeMap::new();
            decls.insert("b".to_string(), "2007".to_string());
            decls.insert("a".to_string(), format!("{amp}b;"));
            decls.insert("c".to_string(), "&a;X".to_string());
            assert!(
                !binding_could_be_uri(format!("{mc_head}&a;X").as_bytes(), NS_MC.as_bytes(), &decls),
                "R6-1 outer suffix X after generated ref ({amp}) must classify Foreign"
            );
            assert!(
                !binding_could_be_uri(format!("{mc_head}&c;").as_bytes(), NS_MC.as_bytes(), &decls),
                "R6-1 nested enclosing suffix X after generated ref ({amp}) must classify Foreign"
            );
            assert!(
                !binding_could_be_uri(b"&a;X", NS_W15.as_bytes(), &decls),
                "R6-1 skipped-key binding &a;X against NS_W15 ({amp}) must classify Foreign"
            );

            let mut decls_exact = BTreeMap::new();
            decls_exact.insert("b".to_string(), "2006".to_string());
            decls_exact.insert("a".to_string(), format!("{amp}b;"));
            let mut decls_prefix = BTreeMap::new();
            decls_prefix.insert("b".to_string(), "200".to_string());
            decls_prefix.insert("a".to_string(), format!("{amp}b;"));
            assert!(
                binding_could_be_uri(format!("{mc_head}&a;").as_bytes(), NS_MC.as_bytes(), &decls_exact)
                    && !binding_could_be_uri(format!("{mc_head}&a;6").as_bytes(), NS_MC.as_bytes(), &decls_exact)
                    && binding_could_be_uri(format!("{mc_head}&a;6").as_bytes(), NS_MC.as_bytes(), &decls_prefix),
                "R6-1/R7-2 ({amp}) b=2006 no-suffix and b=200 + suffix `6` stay possible while b=2006 + `6` (H20066) is Foreign"
            );
        }

        // R6-2: incompatible buffered literal segment (`02`, `X`) is rejected before an over-budget
        // padded reference triggers Uncertain, while compatible `00` leaves the padded token unread.
        let pad500 = "0".repeat(500);
        for mid in ["02", "X"] {
            let raw = format!("{mc_head}&a;{mid}&#{pad500}54;");
            let mut state = UriMatchState::new();
            let res = match_uri_slice(raw.as_bytes(), NS_MC.as_bytes(), &empty, 0, &mut state);
            assert!(res == McMatch::Foreign, "R6-2 incompatible middle {mid:?} before padded ref must return Foreign");
            assert!(state.work < 100, "R6-2 middle {mid:?} should reject before scanning padded ref, got work={}", state.work);
        }
        for code in ["54", "55"] {
            let raw = format!("{mc_head}&a;00&#{pad500}{code};");
            let mut state = UriMatchState::new();
            let res = match_uri_slice(raw.as_bytes(), NS_MC.as_bytes(), &empty, 0, &mut state);
            assert!(res == McMatch::Uncertain, "R6-2 compatible middle 00 + over-budget ref ({code}) must return Uncertain");
            assert!(state.work <= URI_MATCH_MAX_BYTES, "R6-2 budget must stay <= 512, got {}", state.work);
        }

        // R6-3: 511-byte decimal ref for 'h' + CR at byte 512 must classify identically regardless
        // of byte 513 (LF vs X), staying strictly within the 512-byte budget.
        let ref_511 = format!("&#{}104;", "0".repeat(505));
        assert_eq!(ref_511.len(), 511);
        for (label, tail) in [("cr-lf", "\r\n"), ("cr-x", "\rX"), ("cr-only", "\r")] {
            let input = format!("{ref_511}{tail}");
            let mut state = UriMatchState::new();
            let res = match_uri_slice(input.as_bytes(), NS_MC.as_bytes(), &empty, 0, &mut state);
            assert!(res == McMatch::Foreign, "R6-3 ({label}) against NS_MC must return Foreign");
            assert_eq!(state.work, 512, "R6-3 ({label}) work must be 512");
            assert_eq!(state.matched, 1, "R6-3 ({label}) matched must be 1");
        }
        // Even against a synthetic target containing space at index 1, byte 513 (LF vs X) must NOT
        // change classification: both must return Uncertain without inspecting byte 513.
        for (label, tail) in [("cr-lf", "\r\n"), ("cr-x", "\rX")] {
            let input = format!("{ref_511}{tail}");
            let mut state = UriMatchState::new();
            let res = match_uri_slice(input.as_bytes(), b"h x", &empty, 0, &mut state);
            assert!(res == McMatch::Uncertain, "R6-3 ({label}) against space target must return Uncertain");
            assert_eq!(state.work, 512, "R6-3 ({label}) against space target work must be 512");
            assert_eq!(state.matched, 2, "R6-3 ({label}) against space target matched must be 2");
        }
        // Same via `&a;` with 502 leading zeroes (3 + 508 = 511 bytes before CR at byte 512).
        let mut cr_decls = BTreeMap::new();
        cr_decls.insert("a".to_string(), format!("&#{}104;", "0".repeat(502)));
        for (label, input) in [("entity-crlf", b"&a;\r\n".as_slice()), ("entity-crx", b"&a;\rX".as_slice())] {
            let mut state = UriMatchState::new();
            let res = match_uri_slice(input, NS_MC.as_bytes(), &cr_decls, 0, &mut state);
            assert!(res == McMatch::Foreign, "R6-3 ({label}) must return Foreign");
            assert_eq!(state.work, 512, "R6-3 ({label}) work must be 512");
            assert_eq!(state.matched, 1, "R6-3 ({label}) matched must be 1");
        }

        // R6-5: verify deferred decision contract — `H&a;2` and `H&a;6` both return `Continue`
        // from `match_uri_slice` (since both occur in `"2006"`), and only `finish` distinguishes them.
        let mut state_2 = UriMatchState::new();
        assert!(match_uri_slice(format!("{mc_head}&a;2").as_bytes(), NS_MC.as_bytes(), &empty, 0, &mut state_2) == McMatch::Continue);
        assert!(state_2.wildcard && !state_2.finish(NS_MC.as_bytes()));
        let mut state_6 = UriMatchState::new();
        assert!(match_uri_slice(format!("{mc_head}&a;6").as_bytes(), NS_MC.as_bytes(), &empty, 0, &mut state_6) == McMatch::Continue);
        assert!(state_6.wildcard && state_6.finish(NS_MC.as_bytes()));
    }

    #[test]
    fn r8_matcher_generated_ref_resolves_and_resumes_in_replacement() {
        let mc_head = "http://schemas.openxmlformats.org/markup-compatibility/";

        for amp in ["&#38;", "&#x26;"] {
            // R7-1a: inner literal after generated ref (`b=""`, `a="{amp}b;2007"`, `H&a;`) must resolve
            // `b` and resume scanning `2007` in the same replacement -> Foreign.
            let mut decls_empty_b = BTreeMap::new();
            decls_empty_b.insert("b".to_string(), String::new());
            decls_empty_b.insert("a".to_string(), format!("{amp}b;2007"));
            let mut state = UriMatchState::new();
            let res = match_uri_slice(format!("{mc_head}&a;").as_bytes(), NS_MC.as_bytes(), &decls_empty_b, 0, &mut state);
            assert!(res == McMatch::Foreign, "R7-1 ({amp}) inner 2007 after generated ref must return Foreign");
            assert!(!state.wildcard, "R7-1 ({amp}) known b must resolve without wildcard");
            assert!(state.work < 100, "R7-1 ({amp}) inner 2007 work should stay small, got {}", state.work);

            // R7-1b: no following literal — `b="2007"`, `a="{amp}b;"`, `H&a;` must match `a="&b;"` -> Foreign.
            let mut decls_2007 = BTreeMap::new();
            decls_2007.insert("b".to_string(), "2007".to_string());
            decls_2007.insert("a".to_string(), format!("{amp}b;"));
            assert!(
                !binding_could_be_uri(format!("{mc_head}&a;").as_bytes(), NS_MC.as_bytes(), &decls_2007),
                "R7-1 ({amp}) known b=2007 with no trailing literal must classify Foreign"
            );

            // R7-1c: non-empty `b="2006"` with inner literal `X` (`a="{amp}b;X"`) -> Foreign.
            let mut decls_inner_x = BTreeMap::new();
            decls_inner_x.insert("b".to_string(), "2006".to_string());
            decls_inner_x.insert("a".to_string(), format!("{amp}b;X"));
            assert!(
                !binding_could_be_uri(format!("{mc_head}&a;").as_bytes(), NS_MC.as_bytes(), &decls_inner_x),
                "R7-1 ({amp}) b=2006 + inner X must classify Foreign"
            );

            // R7-2: `b="2006"` + outer `6` (`H20066`) is Foreign when `b` resolves, while `b="200"` + outer `6`
            // (`H2006`) and `b="2006"` + no suffix (`H2006`) stay possible/matching.
            let mut decls_2006 = BTreeMap::new();
            decls_2006.insert("b".to_string(), "2006".to_string());
            decls_2006.insert("a".to_string(), format!("{amp}b;"));
            assert!(
                !binding_could_be_uri(format!("{mc_head}&a;6").as_bytes(), NS_MC.as_bytes(), &decls_2006),
                "R7-2 ({amp}) b=2006 + suffix 6 (H20066) must classify Foreign"
            );
            assert!(
                binding_could_be_uri(format!("{mc_head}&a;").as_bytes(), NS_MC.as_bytes(), &decls_2006),
                "R7-1 ({amp}) b=2006 no-suffix control must match"
            );
            let mut decls_200 = BTreeMap::new();
            decls_200.insert("b".to_string(), "200".to_string());
            decls_200.insert("a".to_string(), format!("{amp}b;"));
            assert!(
                binding_could_be_uri(format!("{mc_head}&a;6").as_bytes(), NS_MC.as_bytes(), &decls_200),
                "R7-2 ({amp}) b=200 + suffix 6 control must match"
            );

            // R7-1d: multiple generated refs in one replacement (`b="2"`, `d="006"`).
            let mut decls_multi = BTreeMap::new();
            decls_multi.insert("b".to_string(), "2".to_string());
            decls_multi.insert("d".to_string(), "006".to_string());
            decls_multi.insert("mid_x".to_string(), format!("{amp}b;X{amp}d;"));
            decls_multi.insert("tail_x".to_string(), format!("{amp}b;{amp}d;X"));
            decls_multi.insert("ok".to_string(), format!("{amp}b;{amp}d;"));
            assert!(
                !binding_could_be_uri(format!("{mc_head}&mid_x;").as_bytes(), NS_MC.as_bytes(), &decls_multi),
                "R7-1 ({amp}) two generated refs with middle X must classify Foreign"
            );
            assert!(
                !binding_could_be_uri(format!("{mc_head}&tail_x;").as_bytes(), NS_MC.as_bytes(), &decls_multi),
                "R7-1 ({amp}) two generated refs with trailing X must classify Foreign"
            );
            assert!(
                binding_could_be_uri(format!("{mc_head}&ok;").as_bytes(), NS_MC.as_bytes(), &decls_multi),
                "R7-1 ({amp}) matching two generated refs control must match"
            );

            // R7-1e: unavailable generated name (`b` absent from `decls`) with complete token boundary
            // enters wildcard for `b` and resumes scanning the remainder of `a`.
            let mut decls_unavail = BTreeMap::new();
            decls_unavail.insert("a".to_string(), format!("{amp}b;2007"));
            decls_unavail.insert("ok6".to_string(), format!("{amp}b;6"));
            decls_unavail.insert("mid_x".to_string(), format!("{amp}b;X{amp}d;"));
            decls_unavail.insert("tail_x".to_string(), format!("{amp}b;{amp}d;X"));
            assert!(
                !binding_could_be_uri(format!("{mc_head}&a;").as_bytes(), NS_MC.as_bytes(), &decls_unavail),
                "R7-1 ({amp}) unavailable b + inner 2007 must classify Foreign"
            );
            assert!(
                binding_could_be_uri(format!("{mc_head}&ok6;").as_bytes(), NS_MC.as_bytes(), &decls_unavail),
                "R7-1 ({amp}) unavailable b + compatible inner 6 must stay possible"
            );
            assert!(
                !binding_could_be_uri(format!("{mc_head}&mid_x;").as_bytes(), NS_MC.as_bytes(), &decls_unavail),
                "R7-1 ({amp}) unavailable b/d + inner middle X must classify Foreign"
            );
            assert!(
                !binding_could_be_uri(format!("{mc_head}&tail_x;").as_bytes(), NS_MC.as_bytes(), &decls_unavail),
                "R7-1 ({amp}) unavailable b/d + inner trailing X must classify Foreign"
            );

            // R7-1f: nested generated reference chain (`a -> b -> c`).
            let mut decls_nested = BTreeMap::new();
            decls_nested.insert("c".to_string(), "2007".to_string());
            decls_nested.insert("b".to_string(), format!("{amp}c;"));
            decls_nested.insert("a".to_string(), format!("{amp}b;"));
            assert!(
                !binding_could_be_uri(format!("{mc_head}&a;").as_bytes(), NS_MC.as_bytes(), &decls_nested),
                "R7-1 ({amp}) nested generated refs to 2007 must classify Foreign"
            );
            decls_nested.insert("c".to_string(), "2006".to_string());
            assert!(
                binding_could_be_uri(format!("{mc_head}&a;").as_bytes(), NS_MC.as_bytes(), &decls_nested),
                "R7-1 ({amp}) nested generated refs to 2006 must match"
            );

            // R7-1h: skipped-key targets (`NS_W15` / `NS_W16CID`) with `xmlns:z="&a;"`.
            assert!(
                !binding_could_be_uri(b"&a;", NS_W15.as_bytes(), &decls_empty_b),
                "R7-1 ({amp}) skipped-key inner 2007 must classify Foreign for NS_W15"
            );
            assert!(
                !binding_could_be_uri(b"&a;", NS_W16CID.as_bytes(), &decls_empty_b),
                "R7-1 ({amp}) skipped-key inner 2007 must classify Foreign for NS_W16CID"
            );
            let mut decls_w15 = BTreeMap::new();
            decls_w15.insert("b".to_string(), NS_W15.to_string());
            decls_w15.insert("a".to_string(), format!("{amp}b;"));
            assert!(binding_could_be_uri(b"&a;", NS_W15.as_bytes(), &decls_w15), "R7-1 ({amp}) skipped-key exact NS_W15 must match");
            assert!(
                !binding_could_be_uri(b"&a;", NS_W16CID.as_bytes(), &decls_w15),
                "R7-1 ({amp}) skipped-key NS_W15 must classify Foreign for NS_W16CID"
            );
        }
    }

    #[test]
    fn r8_matcher_generated_ref_boundaries_depth_and_budget() {
        let mc_head = "http://schemas.openxmlformats.org/markup-compatibility/";

        for amp in ["&#38;", "&#x26;"] {
            // R7-1g: boundary not provably established (char ref in delimiter or name, generated char ref,
            // incomplete token, invalid name) must keep opaque wildcard gap and never feed name/delimiter.
            let mut decls_opaque = BTreeMap::new();
            decls_opaque.insert("b".to_string(), String::new());
            decls_opaque.insert("char_semi_foreign".to_string(), format!("{amp}b&#59;2007"));
            decls_opaque.insert("char_semi_match".to_string(), format!("{amp}b&#59;2006"));
            decls_opaque.insert("char_name_match".to_string(), format!("{amp}&#98;;2006"));
            decls_opaque.insert("gen_char_6".to_string(), format!("{amp}#54;"));
            decls_opaque.insert("incomplete".to_string(), format!("{amp}b"));
            decls_opaque.insert("bare".to_string(), amp.to_string());
            decls_opaque.insert("bad_name".to_string(), format!("{amp}0;2007"));
            for name in ["char_semi_foreign", "char_semi_match", "char_name_match", "incomplete", "bare", "bad_name"] {
                assert!(
                    binding_could_be_uri(format!("{mc_head}&{name};").as_bytes(), NS_MC.as_bytes(), &decls_opaque),
                    "R7-1 ({amp}) unestablished boundary `{name}` must preserve uncertainty"
                );
            }
            assert!(
                binding_could_be_uri(format!("{mc_head}200&gen_char_6;").as_bytes(), NS_MC.as_bytes(), &decls_opaque),
                "R7-1 ({amp}) generated char ref #54 ('6') must stay possible (no false Foreign)"
            );
            assert!(
                !binding_could_be_uri(format!("{mc_head}&char_semi_match;X").as_bytes(), NS_MC.as_bytes(), &decls_opaque),
                "R7-1 ({amp}) outer X after unestablished boundary must still classify Foreign"
            );
        }

        // Depth cap and self-recursion under generated references stay bounded.
        let mut depth_decls = BTreeMap::new();
        for idx in 1..=7 {
            depth_decls.insert(format!("e{idx}"), format!("&#38;e{};", idx + 1));
        }
        depth_decls.insert("e8".to_string(), "&#38;e9;X".to_string());
        depth_decls.insert("e8_ok".to_string(), "&#38;e9;".to_string());
        depth_decls.insert("e9".to_string(), "2007".to_string());
        assert!(
            !binding_could_be_uri(format!("{mc_head}&e1;").as_bytes(), NS_MC.as_bytes(), &depth_decls),
            "R7-1 depth-8 generated ref still resumes at inner X -> Foreign"
        );
        depth_decls.insert("e7".to_string(), "&#38;e8_ok;".to_string());
        assert!(
            binding_could_be_uri(format!("{mc_head}&e1;").as_bytes(), NS_MC.as_bytes(), &depth_decls),
            "R7-1 depth-8 generated ref without inner mismatch stays possible"
        );
        let mut cycle_decls = BTreeMap::new();
        cycle_decls.insert("loop".to_string(), "&#38;loop;".to_string());
        assert!(binding_could_be_uri(format!("{mc_head}&loop;").as_bytes(), NS_MC.as_bytes(), &cycle_decls));

        // Predefined generated reference (`&#38;amp;`) expands to literal '&' and resumes.
        let mut predef_decls = BTreeMap::new();
        predef_decls.insert("a".to_string(), "&#38;amp;".to_string());
        assert!(binding_could_be_uri(b"h&a;x", b"h&x", &predef_decls));
        assert!(!binding_could_be_uri(format!("{mc_head}&a;2006").as_bytes(), NS_MC.as_bytes(), &predef_decls));

        // Shared 512-byte budget boundaries on the generated reference token itself.
        // Prefix is `&a;` (3 bytes); remaining 509 bytes before byte 512.
        for (label, pad_zeros, tail, expected) in [
            // 3 + (5 + 504) = 512 bytes consumed by `&a;` + `&#000...38;`; unread `b;X` -> Uncertain.
            ("amp-ends-at-512-unread-token", 504usize, "b;X", McMatch::Uncertain),
            // 3 + (5 + 503) = 511 bytes consumed by `&a;` + `&#000...38;`; `b` is byte 512, `;` is 513 -> Uncertain.
            ("semi-at-513", 503, "b;X", McMatch::Uncertain),
            // 3 + (5 + 502) + 2 (`b;`) = 512 bytes; unread `X` is byte 513 -> Uncertain.
            ("tail-at-513", 502, "b;X", McMatch::Uncertain),
            // 3 + (5 + 501) + 2 (`b;`) + 1 (`X`) = 512 bytes; `X` is decisive at byte 512 -> Foreign.
            ("tail-at-512", 501, "b;X", McMatch::Foreign),
        ] {
            let mut bdecls = BTreeMap::new();
            bdecls.insert("b".to_string(), String::new());
            bdecls.insert("a".to_string(), format!("&#{}38;{tail}", "0".repeat(pad_zeros)));
            let mut state = UriMatchState::new();
            let res = match_uri_slice(b"&a;", NS_MC.as_bytes(), &bdecls, 0, &mut state);
            assert!(res == expected, "R7-1 budget ({label}) mismatch: work={}", state.work);
            assert_eq!(state.work, URI_MATCH_MAX_BYTES, "R7-1 budget ({label}) must stop at 512");
        }
    }
}
