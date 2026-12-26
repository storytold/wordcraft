//! Streaming XML scan: well-formedness, namespace-prefix resolution, illegal XML characters,
//! markup-compatibility ignorable prefixes and `mc:AlternateContent` suppression, story-part
//! reference/id collection, structural checks and the small auxiliary parsers for numbering,
//! settings and the comment-threading parts.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::rc::Rc;

use crate::xml::{AttrValue, XmlReader};
use quick_xml::events::attributes::Attribute;
use quick_xml::events::{BytesStart, Event};
use quick_xml::name::{Namespace, NamespaceError, NamespaceResolver, QName, ResolveResult};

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
            collections: "access.invalidate*14,field.bookmarks*1,field.comment_defs*1,field.comment_para_ids*1,field.comment_refs*1,field.docpr*1,field.endnote_defs*1,field.endnote_refs*1,field.footer_refs*1,field.footnote_defs*1,field.footnote_refs*1,field.header_refs*1,field.num_ids*1,field.revisions*1,field.style_refs*1";
            scope: "source-local bounded extraction; no implicit document owner";
            loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
            fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
            package_loss: "independent";
        }

        self.comment_defs.invalidate(reason);
        self.comment_refs.invalidate(reason);
        self.comment_para_ids.invalidate(reason);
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
    /// All XML events and story facts were examined; absence joins may use this part.
    pub facts_complete: bool,
    /// XML events completed independently of individual fact/reference allocation caps.
    pub syntax_complete: bool,
    #[cfg(test)]
    pub events_spent: usize,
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
    /// The local names of the definitions this parse collects (empty: none are watched).
    watch: &'static [&'static str],
    /// An element of unknown namespace with a watched local name was met: it may be a definition the parse
    /// could not collect, so the collected set cannot establish an absence.
    unresolved: bool,
}

impl ParseGuard {
    /// Create a new parse guard with the given event and depth limits.
    pub(crate) fn new(max_events: usize, max_depth: usize) -> ParseGuard {
        ParseGuard { max_events, max_depth, events: 0, depth: 0, exhausted: false, reason: None, watch: &[], unresolved: false }
    }

    /// Name the definition elements this parse collects: one of unresolved namespace may be another of them.
    pub(crate) fn watching(mut self, locals: &'static [&'static str]) -> ParseGuard {
        self.watch = locals;
        self
    }

    /// Whether a watched definition element could not be collected because its namespace is unresolved.
    pub(crate) fn unresolved(&self) -> bool {
        self.unresolved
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

    #[cfg(test)]
    pub(crate) fn events(&self) -> usize {
        self.events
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

    /// Handle an open tag. Returns `true` while inside a subtree that must be skipped; an
    /// `mc:AlternateContent` open tag itself is skipped.
    fn open(&mut self, id: &ElemId, empty: bool) -> bool {
        observation_contract! {
            rules: "-";
            collections: "field.frames*2";
            scope: "source-local bounded extraction; no implicit document owner";
            loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
            fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
            package_loss: "independent";
        }

        let is_alt = is_alternate_content(id);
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

/// Check whether an element identifier corresponds to `mc:AlternateContent`.
fn is_alternate_content(id: &ElemId) -> bool {
    id.ns == Some(NS_MC.as_bytes()) && id.local == "AlternateContent"
}

/// Possible terminal-block outcomes for a table cell, across the interpretations
/// its unresolved namespace bindings permit.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum TcEnd {
    /// Every interpretation leaves no known terminal table: a paragraph, a wrapper
    /// that may hold one, or no block yet.
    #[default]
    NoKnownTable,
    /// Every interpretation leaves a terminal table: the one non-paragraph ending
    /// calibration shows Word rejecting.
    Table,
    /// Whether the cell ends in a table depends on an unresolved element.
    PossibleTable,
}

impl TcEnd {
    /// Combine the outcome so far with a candidate that is terminal only under one
    /// interpretation: agreement keeps the outcome, disagreement leaves it possible.
    fn with_unresolved_block(self, candidate: Self) -> Self {
        if self == candidate { self } else { Self::PossibleTable }
    }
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
    /// A direct-child unexamined named entity reference (`UnresolvedSubset` or `UncheckedReplacement`)
    /// was seen since the last known block in this cell. It could supply a later block.
    tc_unchecked_entity: bool,
    /// The cell's terminal outcome if none of the inherited unresolved bindings is
    /// WordprocessingML, folded with any locally declared candidates.
    tc_end: TcEnd,
    /// The last direct block each inherited unresolved binding could supply, keyed by
    /// the binding's raw value: prefixes declared with the same value share one
    /// binding (their namespace names come from the same replacement text), while a
    /// tag declaring a different value starts a separate candidate.
    tc_binding_ends: TcBindingEnds,
    is_del: bool,
    is_wrapper: bool,
    /// This frame is an `mc:AlternateContent` element.
    alt: bool,
    /// For an `mc:Choice` / `mc:Fallback` frame that assigned the
    /// enclosing block's current branch: the `(branch, in_selected_branch, in_pending_fallback)`
    /// tuple to restore when this frame closes.
    alt_branch_prev: Option<(u32, bool, bool)>,
    /// The element was opened inside a skipped `mc:AlternateContent` subtree, so its closing event
    /// must not touch the frame counters or report structural findings.
    suppressed: bool,
}

type OpenBindings = HashMap<u64, Vec<(Rc<[u8]>, usize)>>;

/// A namespace binding's raw value with its fingerprint, computed once when the
/// binding is declared.
#[derive(Clone)]
struct BindingKey {
    value: Rc<[u8]>,
    fingerprint: u64,
}

/// The last direct block each unresolved binding of a cell could supply, indexed
/// by the binding's fingerprint.
#[derive(Default)]
struct TcBindingEnds {
    by_hash: HashMap<u64, Vec<(Rc<[u8]>, TcEnd)>>,
}

impl TcBindingEnds {
    fn record(&mut self, key: BindingKey, end: TcEnd) {
        observation_contract! {
            rules: "-";
            collections: "field.by_hash*1";
            scope: "one cell's unresolved binding candidates";
            loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
            fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
            package_loss: "independent";
        }

        let bucket = self.by_hash.entry(key.fingerprint).or_default();
        if let Some(slot) = bucket.iter_mut().find(|(k, _)| Rc::ptr_eq(k, &key.value) || k[..] == key.value[..]) {
            slot.1 = end;
        } else {
            bucket.push((key.value, end));
        }
    }

    fn clear(&mut self) {
        observation_contract! {
            rules: "-";
            collections: "field.by_hash*3,type.HashMap*1";
            scope: "one cell's unresolved binding candidates";
            loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
            fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
            package_loss: "independent";
        }

        // `HashMap::clear` scans the whole table; drop a grown one instead.
        if self.by_hash.capacity() > 64 {
            self.by_hash = HashMap::new();
        } else {
            self.by_hash.clear();
        }
    }

    fn ends(&self) -> impl Iterator<Item = TcEnd> + '_ {
        observation_contract! {
            rules: "-";
            collections: "field.by_hash*1";
            scope: "one cell's unresolved binding candidates";
            loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
            fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
            package_loss: "independent";
        }

        self.by_hash.values().flatten().map(|(_, end)| *end)
    }
}

#[derive(Default)]
struct State {
    /// Checks whose judgement depended on the identity of an element of unresolved namespace and so were not made
    /// (by rule id): the part reports them as undecided rather than passing them silently.
    withheld: BTreeSet<&'static str>,
    /// Checks whose judgement depended on an unexamined entity reference and so were not made
    /// (by rule id): reported separately from unresolved-namespace withholdings so the note names the cause.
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
    /// Content was skipped under an `AlternateContent` wrapper whose namespace stayed unresolved and no
    /// markup-compatibility wrapper was open: what the wrapper held was never examined.
    unresolved_alt_content: bool,
    /// A `w:footnote` / `w:endnote` element was skipped inside an `AlternateContent` subtree of any kind
    /// (folded by role into `note_loss`): a listing entry or definition there was never examined.
    alt_skipped_note: (bool, bool),
    /// The `NOTE_*` collections an attribute or parent of unresolved namespace left unestablished.
    note_loss: u8,
    declared: Vec<Vec<String>>,
    /// Per-scope namespace declarations as `(prefix, entity)` pairs, pushed and popped in
    /// lockstep with `declared`: `entity` is `Some(name)` when the declaration's whole raw value
    /// is spelled `&name;`. An `AlternateContent` candidate refutes the markup-compatibility
    /// reading from these spellings; the spelling never becomes a binding for any consumer.
    binding_entities: Vec<Vec<(String, Option<String>)>>,
    /// Raw `xmlns:prefix` values per open element scope, parallel to `declared`:
    /// cell-ending candidates are keyed by the binding value in effect, which the
    /// prefix-only `declared` stack does not retain.
    ns_values: Vec<Vec<(String, BindingKey)>>,
    /// Seeds the binding fingerprints of this part's scan, so they cannot be
    /// precomputed offline.
    hash_state: std::collections::hash_map::RandomState,
    /// The canonical allocation of each raw value declared in a currently open
    /// scope, by fingerprint, with the number of open declarations sharing it.
    open_bindings: OpenBindings,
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
    /// Root owner's field-pairing state (outside any `w:txbxContent`) (#8926).
    fld_root: FieldOwner,
    /// Open, resolved, unsuppressed `w:txbxContent` field-pairing owners (#8926).
    fld_boxes: Vec<FieldOwner>,
    /// Closed `w:txbxContent` aggregate `(required, canonical, possible)` (#8926).
    fld_closed: FieldDepth,
    /// Provisional #8926 tie state (Q1 seam; see `reserves_8926_pair`).
    fld_tie: FieldTie,
    fld_extra_end: usize,
    /// A noncanonical spelling makes field balance unreliable for this story (#8850).
    fld_noncanonical: bool,
    /// A content entity reference had an unexamined or unresolved replacement
    /// (`UncheckedReplacement` or `UnresolvedSubset`), so field markup in this part
    /// cannot be completely observed (#8911).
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
    /// One coverage note per part that contains `mc:AlternateContent`.
    alt_noted: bool,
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

/// The wire encoding determined from a BOM or aligned-at-0 UTF-16 `<` prefix, before consulting
/// the XML declaration.
#[derive(Clone, Copy)]
enum WireEncoding {
    Utf8,
    Utf16Le,
    Utf16Be,
}

impl WireEncoding {
    fn into_encoding(self) -> Encoding {
        match self {
            WireEncoding::Utf8 => Encoding::Utf8,
            WireEncoding::Utf16Le => Encoding::Utf16Le,
            WireEncoding::Utf16Be => Encoding::Utf16Be,
        }
    }
}

/// The encoding a part declares (or its shape when it has no declaration).
enum Encoding {
    Utf8,
    Utf16Le,
    Utf16Be,
    Other(String),
}

/// Strip at most one residual BOM of `wire` after the initial BOM strip, matching the single
/// leading U+FEFF that `quick_xml::Reader` and [`reader_counted_str`] discount.
fn strip_residual_bom(wire: WireEncoding, rest: &[u8]) -> &[u8] {
    match wire {
        WireEncoding::Utf8 => rest.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(rest),
        WireEncoding::Utf16Le => rest.strip_prefix(&[0xFF, 0xFE]).unwrap_or(rest),
        WireEncoding::Utf16Be => rest.strip_prefix(&[0xFE, 0xFF]).unwrap_or(rest),
    }
}

/// Decode a part to text once, strictly: honour a byte-order mark, then the aligned-at-0 UTF-16
/// `<` prefix (`3C 00` / `00 3C`) and XML declaration (`UTF-8` / `UTF-16LE` / `UTF-16BE`),
/// defaulting to UTF-8. Invalid UTF-8, an unpaired surrogate or a truncated trailing unit is a
/// decode failure, never a lossy `U+FFFD` substitution. A part declaring an unsupported encoding
/// is reported as such; every consumer reads the one decoded representation.
pub(crate) fn decode_strict(bytes: &[u8]) -> Result<String, DecodeError> {
    let (encoding, rest) = xml_encoding(bytes)?;
    match encoding {
        Encoding::Utf8 => {
            let counted = strip_residual_bom(WireEncoding::Utf8, rest);
            let text = std::str::from_utf8(counted).map_err(|e| DecodeError::Malformed(format!("invalid UTF-8: {e}")))?;
            if rest.len() == counted.len() { Ok(text.to_owned()) } else { Ok(format!("\u{feff}{text}")) }
        }
        Encoding::Utf16Le => decode_utf16_strict(rest, true),
        Encoding::Utf16Be => decode_utf16_strict(rest, false),
        Encoding::Other(enc) => Err(DecodeError::Unsupported(enc)),
    }
}

/// Determine the wire encoding of `bytes` before reading the declaration.
///
/// Recognized BOM signatures (`EF BB BF` UTF-8, `FF FE` UTF-16LE, `FE FF` UTF-16BE) run first and
/// are never preempted by inference. For a BOM-less part (bytes not already carrying a recognized
/// BOM signature), UTF-16 is claimed only when markup begins at byte 0 in an aligned UTF-16 view
/// (`3C 00` for UTF-16LE or `00 3C` for UTF-16BE); every other BOM-less part takes the UTF-8
/// fallback by construction.
fn wire_encoding(bytes: &[u8]) -> (WireEncoding, &[u8]) {
    if let Some(rest) = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        (WireEncoding::Utf8, rest)
    } else if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        (WireEncoding::Utf16Le, rest)
    } else if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        (WireEncoding::Utf16Be, rest)
    } else if bytes.starts_with(&[b'<', 0x00]) {
        (WireEncoding::Utf16Le, bytes)
    } else if bytes.starts_with(&[0x00, b'<']) {
        (WireEncoding::Utf16Be, bytes)
    } else {
        (WireEncoding::Utf8, bytes)
    }
}

/// A supported declaration can still contradict the bytes. Use the same BOM accounting
/// and bounded declaration reader as decoding, without treating the disagreement as a
/// decode failure or skipping the other checks.
pub(crate) fn utf8_declares_utf16(bytes: &[u8]) -> bool {
    let (wire, rest) = wire_encoding(bytes);
    if !matches!(wire, WireEncoding::Utf8) {
        return false;
    }
    let Declared::Encoding(enc) = declared_encoding(wire, strip_residual_bom(wire, rest)) else { return false };
    matches!(enc.trim().to_ascii_lowercase().as_str(), "utf-16" | "utf-16le" | "utf-16be")
}

fn xml_encoding(bytes: &[u8]) -> Result<(Encoding, &[u8]), DecodeError> {
    let (wire, rest) = wire_encoding(bytes);
    let counted = strip_residual_bom(wire, rest);
    let encoding = match declared_encoding(wire, counted) {
        Declared::Unterminated => return Err(DecodeError::IncompleteDeclaration),
        Declared::None => wire.into_encoding(),
        Declared::Encoding(enc) => match enc.trim().to_ascii_lowercase().as_str() {
            "utf-8" | "utf8" | "utf-16le" | "utf-16be" | "utf-16" => wire.into_encoding(),
            other => Encoding::Other(other.to_string()),
        },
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

/// The text `quick_xml::Reader` counts against: it strips one leading U+FEFF without advancing
/// `buffer_position`, so raw-text offsets and byte-derived budgets would otherwise shift when
/// `xml_encoding` leaves a second BOM in the decoded text.
pub(crate) fn reader_counted_str(text: &str) -> &str {
    text.strip_prefix('\u{feff}').unwrap_or(text)
}

/// The bytes `quick_xml::Reader` counts against (see [`reader_counted_str`]).
pub(crate) fn reader_counted_bytes(text: &str) -> &[u8] {
    reader_counted_str(text).as_bytes()
}

/// Look for a declaration at its XML prolog position and identify its form for grading.
pub(crate) fn doctype_in_prolog(text: &str) -> Option<DoctypeForm> {
    let counted = reader_counted_bytes(text);
    let mut reader = quick_xml::Reader::from_str(text);
    loop {
        let offset = reader.buffer_position() as usize;
        match reader.read_event() {
            Ok(Event::Decl(_) | Event::Comment(_) | Event::PI(_) | Event::Text(_)) => {}
            Ok(Event::DocType(decl)) => {
                // The reader accepts a case-insensitive keyword. XML requires the exact keyword
                // followed by XML whitespace.
                if !matches!(counted.get(offset..).and_then(|s| s.strip_prefix(b"<!DOCTYPE")), Some([b' ' | b'\t' | b'\r' | b'\n', ..])) {
                    return None;
                }
                let form = std::str::from_utf8(&decl).map_or(DoctypeForm::Other, doctype_form);
                return Some(form);
            }
            _ => return None,
        }
    }
}

/// Whether the DOCTYPE declaration the reader delivered sits in the envelope the
/// prolog check recognizes: the exact `<!DOCTYPE` keyword at the prolog position,
/// a header carrying a single root-element Name (and at most an external
/// identifier) before the subset, and nothing but XML whitespace after the
/// internal subset's closing bracket.
/// The subset parser stops at the last bracket and would ignore a suffix, and the
/// declaration inventory's completeness says nothing about the envelope, so the
/// AlternateContent refutation may draw on the subset only when this holds.
fn doctype_envelope_recognized(text: &str, decl: &[u8]) -> bool {
    if doctype_in_prolog(text).is_none() {
        return false;
    }
    let Ok(decl) = std::str::from_utf8(decl) else { return false };
    let b = decl.as_bytes();
    let mut depth = 0usize;
    let mut quote: Option<u8> = None;
    let mut i = 0usize;
    while i < b.len() {
        let c = b[i];
        match quote {
            Some(q) => {
                if c == q {
                    quote = None;
                }
                i += 1;
            }
            None if depth > 0 && b[i..].starts_with(b"<!--") => match decl[i + 4..].find("-->") {
                Some(end) => i += 4 + end + 3,
                None => return false,
            },
            None if depth > 0 && b[i..].starts_with(b"<?") => match decl[i + 2..].find("?>") {
                Some(end) => i += 2 + end + 2,
                None => return false,
            },
            None => match c {
                b'"' | b'\'' => {
                    quote = Some(c);
                    i += 1;
                }
                b'[' => {
                    if depth == 0 && !doctype_header_recognized(&decl[..i]) {
                        return false;
                    }
                    depth += 1;
                    i += 1;
                }
                b']' => {
                    if depth == 0 {
                        return false;
                    }
                    depth -= 1;
                    i += 1;
                    if depth == 0 {
                        return decl[i..].chars().all(xml_space);
                    }
                }
                _ => i += 1,
            },
        }
    }
    // The scan ended without a recognized subset close: either there is no
    // internal subset (which contributes no entities) or the brackets never
    // balanced back to the close whose suffix was checked. Neither may supply
    // entity evidence.
    false
}

/// Whether the text before the internal subset's opening bracket is the header
/// the envelope recognizes: optional XML whitespace, a single XML Name (the root
/// element), an optional external identifier, and nothing else (XML 1.0,
/// production 28). A missing name, a non-name, or junk after the name means the
/// declaration the reader delivered is not the declaration it appears to be.
fn doctype_header_recognized(header: &str) -> bool {
    let header = header.trim_matches(xml_space);
    if header.is_empty() {
        return false;
    }
    let name_end = header.find(xml_space).unwrap_or(header.len());
    if !craft_xml::is_name(&header[..name_end]) {
        return false;
    }
    let tail = header[name_end..].trim_start_matches(xml_space);
    tail.is_empty() || external_id_only(tail).is_some()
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
                "ENTITY" if is_literal_general_entity_form(tail) => DoctypeForm::InternalEntity,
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

fn decode_u16(unit: [u8; 2], little_endian: bool) -> u16 {
    if little_endian { u16::from_le_bytes(unit) } else { u16::from_be_bytes(unit) }
}

/// Parse the `encoding` pseudo-attribute from the body of an XML declaration (between `<?xml` and
/// `?>`), requiring XML 1.0 whitespace before each pseudo-attribute name so neither lookalike
/// attribute names nor quoted values match.
fn extract_declared_encoding<I: Iterator<Item = char>>(chars: I) -> Declared {
    let mut chars = chars.peekable();
    loop {
        let mut saw_ws = false;
        while chars.next_if(|&c| xml_space(c)).is_some() {
            saw_ws = true;
        }
        if chars.peek().is_none() || !saw_ws {
            return Declared::None;
        }
        const TARGET: &[u8] = b"encoding";
        let mut is_encoding = true;
        let mut name_len = 0usize;
        while let Some(&c) = chars.peek() {
            if xml_space(c) || c == '=' {
                break;
            }
            if c == '"' || c == '\'' {
                return Declared::None;
            }
            if TARGET.get(name_len).copied().map(char::from) != Some(c) {
                is_encoding = false;
            }
            name_len += 1;
            chars.next();
        }
        is_encoding &= name_len == TARGET.len();
        if name_len == 0 {
            return Declared::None;
        }
        while chars.next_if(|&c| xml_space(c)).is_some() {}
        if chars.next() != Some('=') {
            return Declared::None;
        }
        while chars.next_if(|&c| xml_space(c)).is_some() {}
        let Some(quote @ ('"' | '\'')) = chars.next() else {
            return Declared::None;
        };
        let mut value = String::new();
        let mut closed = false;
        for c in chars.by_ref() {
            if c == quote {
                closed = true;
                break;
            }
            if is_encoding {
                value.push(c);
            }
        }
        if !closed {
            return Declared::None;
        }
        if is_encoding {
            return Declared::Encoding(value);
        }
    }
}

/// The `encoding` pseudo-attribute of an XML declaration, if `bytes` (already post-BOM-accounting)
/// begins at byte 0 with exact `<?xml` followed by XML 1.0 whitespace. The declaration is scanned
/// in full within [`DECLARATION_SCAN_BOUND`] counted UTF-8 bytes, not just its first 512 bytes (H6).
fn declared_encoding(wire: WireEncoding, bytes: &[u8]) -> Declared {
    observation_contract! {
        rules: "-";
        collections: "field.bytes*1";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    match wire {
        WireEncoding::Utf8 => {
            if !matches!(bytes.strip_prefix(b"<?xml"), Some([b' ' | b'\t' | b'\r' | b'\n', ..])) {
                return Declared::None;
            }
            let scan = &bytes[..bytes.len().min(DECLARATION_SCAN_BOUND)];
            let Some(end) = find_bytes(&scan[5..], b"?>") else {
                return if bytes.len() > DECLARATION_SCAN_BOUND { Declared::Unterminated } else { Declared::None };
            };
            let body = String::from_utf8_lossy(&scan[5..5 + end]);
            extract_declared_encoding(body.chars())
        }
        WireEncoding::Utf16Le | WireEncoding::Utf16Be => {
            let little_endian = matches!(wire, WireEncoding::Utf16Le);
            let (units, _) = bytes.as_chunks::<2>();
            let starts_decl = units.len() >= 6
                && b"<?xml".iter().enumerate().all(|(i, &b)| decode_u16(units[i], little_endian) == u16::from(b))
                && matches!(decode_u16(units[5], little_endian), 0x20 | 0x09 | 0x0D | 0x0A);
            if !starts_decl {
                return Declared::None;
            }
            let mut utf8_len = 5usize;
            let mut unit_idx = 5usize;
            let mut prev_q = false;
            let mut body_end = None;
            let mut exceeded_bound = false;
            for decoded in char::decode_utf16(units[5..].iter().map(|&u| decode_u16(u, little_endian))) {
                let (ch, u8_len, u16_len) = match decoded {
                    Ok(c) => (c, c.len_utf8(), c.len_utf16()),
                    Err(_) => ('\u{FFFD}', '\u{FFFD}'.len_utf8(), 1),
                };
                if utf8_len + u8_len > DECLARATION_SCAN_BOUND {
                    exceeded_bound = true;
                    break;
                }
                utf8_len += u8_len;
                if prev_q && ch == '>' {
                    body_end = Some(unit_idx - 1);
                    break;
                }
                prev_q = ch == '?';
                unit_idx += u16_len;
            }
            let Some(end) = body_end else {
                return if exceeded_bound { Declared::Unterminated } else { Declared::None };
            };
            extract_declared_encoding(
                char::decode_utf16(units[5..end].iter().map(|&u| decode_u16(u, little_endian))).map(|r| r.unwrap_or('\u{FFFD}')),
            )
        }
    }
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

/// Classify a part with no `<` markup without running the XML event loop, so scanner event counts
/// agree across BOM multiplicity on no-markup parts (R3). Returns `None` when `<` is present.
fn no_markup_malformed_reason(counted: &str) -> Option<String> {
    if counted.find('<').is_some() {
        return None;
    }
    let trimmed = counted.trim_start_matches([' ', '\t', '\r', '\n']);
    Some(if trimmed.is_empty() {
        "the part has no document element".to_string()
    } else if trimmed.starts_with('&') {
        let mut probe = quick_xml::Reader::from_str(trimmed);
        match probe.read_event() {
            Err(e) => e.to_string(),
            Ok(Event::GeneralRef(_)) => "a reference before the document element".to_string(),
            _ => "text before the document element".to_string(),
        }
    } else {
        "text before the document element".to_string()
    })
}

fn eof_malformed_reason(unclosed: bool, root_count: usize) -> Option<String> {
    if unclosed {
        Some("unclosed element at end of part".to_string())
    } else if root_count == 0 {
        Some("the part has no document element".to_string())
    } else {
        None
    }
}

/// Scan one part. Well-formedness, illegal characters, namespace findings, structural findings and
/// `XML-INVALID-CHAR` reference findings are added to `acc`; the collected story facts and every
/// `r:id`/`r:embed`/`r:link` value come back on the `PartScan`.
pub(crate) fn scan_part(part: &str, text: &str, role: PartRole, acc: &mut Acc) -> PartScan {
    observation_contract! {
        rules: "STRUCT-TC-NO-P";
        collections: "access.into_complete_set*2,access.invalidate*2,field.binding_entities*2,field.content_part_exemptions*2,field.content_parts*2,field.declared*8,field.frames*10,field.note_listings*1,field.note_listings_e*1,field.note_listings_f*1,field.para_ids*1,field.special_notes*2,field.unknown_prefixes*2,parser.parse_doctype_entities*1,type.BTreeMap*2,type.HashMap*1,type.HashSet*1,type.Observed*1,type.Vec*10";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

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
        facts_complete: false,
        syntax_complete: false,
        #[cfg(test)]
        events_spent: 0,
    };
    let mut root_count = 0usize;
    let mut events = 0usize;
    let mut budget_stopped = false;
    let mut doctype_seen = false;
    let mut complete_entities = Observed::complete(HashSet::new()).into_complete_set();
    let mut entity_decls = BTreeMap::new();
    let mut plain_entities: Option<BTreeMap<String, String>> = None;
    let mut entity_status = HashMap::new();
    let mut entity_work = acc.limits.events;
    // A relationships part's entity-wrapped content is examined by the relationship walk, which reads the
    // expansion (`package::load_rels`); the markup it delivers is not unexamined here.
    let rels_content_modelled = part.to_ascii_lowercase().ends_with(".rels") && expand_content_entities(text).is_some();
    let mut entity_refs = EntityRefNotes { unresolved_subset: false, unchecked_replacement: false, rels_content_modelled };
    // Parts with no `<` markup cannot contain a document element, DOCTYPE, or facts. Classify them
    // without spending XML scanner events so event budgets agree across BOM multiplicity (R3).
    out.malformed = no_markup_malformed_reason(reader_counted_str(text));
    let mut reader = XmlReader::new(text);
    while out.malformed.is_none() {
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
                state.unresolved_alt_content |= in_unresolved_alt(&state);
                note_alt_skipped_note(&mut state, &id, was_suppressed);
                let decls = declarations(&attrs);
                state.declared.push(decls);
                state.binding_entities.push(entity_declarations(&attrs));
                push_ns_scope(&mut state, &attrs);
                note_unresolved_element(&mut state, &mut id, &[]);
                record_root_profile(&mut state, is_root, &id);
                let is_alt = enter_alt(&mut state, &id, e.name().as_ref(), part, acc, &[], plain_entities.as_ref());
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
                    note_skipped_fld_char(&mut state, &id, &attrs, reader.resolver());
                }
                let frame = Frame {
                    alt: is_alt,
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
                state.unresolved_alt_content |= in_unresolved_alt(&state);
                note_alt_skipped_note(&mut state, &id, was_suppressed);
                let decls = declarations(&attrs);
                let entity_decls_own = entity_declarations(&attrs);
                note_unresolved_element(&mut state, &mut id, &decls);
                record_root_profile(&mut state, is_root, &id);
                let is_alt = enter_alt(&mut state, &id, e.name().as_ref(), part, acc, &entity_decls_own, plain_entities.as_ref());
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
                    note_skipped_fld_char(&mut state, &id, &attrs, reader.resolver());
                }
                if is_alt {
                    exit_alt(&mut state, part, &mut out, acc);
                }
                // An empty branch element opens and closes at once:
                // restore the block's previous branch value.
                close_fld_branch(&mut state, branch_prev);
                restore_branch(&mut state, branch_prev);
            }
            Ok(Event::End(_)) => {
                state.declared.pop();
                state.binding_entities.pop();
                pop_ns_scope(&mut state);
                if let Some(f) = state.frames.pop() {
                    if f.alt {
                        exit_alt(&mut state, part, &mut out, acc);
                    }
                    // A closing branch element restores the block's
                    // previous branch value (branch membership is
                    // scoped to the branch element's subtree).
                    close_fld_branch(&mut state, f.alt_branch_prev);
                    restore_branch(&mut state, f.alt_branch_prev);
                    if !f.suppressed {
                        close_fld_scope(&mut state, f.is_p, f.is_txbx_content);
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
                // A completely resolved subset contributes its plain-text expansions, so an
                // AlternateContent candidate can refute the markup-compatibility reading.
                // The refutation draws only on a subset delivered inside a recognized
                // DOCTYPE envelope; a complete declaration inventory alone does not
                // establish that the envelope was one.
                plain_entities =
                    complete_entities.as_ref().filter(|_| doctype_envelope_recognized(text, e.as_ref())).map(|_| plain_text_entities(&entity_decls));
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
    #[cfg(test)]
    {
        out.events_spent = events;
    }
    flush_unclosed_pending_dml(&mut state, &mut out, acc.limits.findings_per_rule);
    fld_release_hold(&mut state);
    if out.malformed.is_none() && !budget_stopped {
        out.malformed = eof_malformed_reason(!state.frames.is_empty(), root_count);
    }
    // Pairing reports split into three classes. PREFIX-ESTABLISHED reports are true of the scanned
    // prefix alone (monotone), so they are emitted on every scan. Extra `w:fldChar` `end` reports
    // need the whole XML walk (`xml_walk_complete`) with no unexamined/unresolved content entity
    // reference (`!state.fld_state_unknown`), because a later noncanonical `w:fldCharType`
    // observed by the ordinary field tracker suppresses them for the whole part (#8850, #8911).
    // Attribute-path `UncheckedReplacement` leaves `out.syntax_complete` false without setting
    // `state.fld_state_unknown` (an attribute value cannot introduce field markup), so gating
    // `finish_extra_field_end` on `xml_walk_complete` keeps `syntax_complete`'s public semantics
    // unchanged while preventing an attribute-only entity alias from suppressing a directly
    // observed extra `end`.
    // COMPLETION-DEPENDENT reports need the whole unskipped, uncapped part; emitting them from a
    // truncated state would invent findings the rest of the part might contradict. A budget/cap
    // stop already marked INCOMPLETE at its own site; on the malformed path, a withheld check that
    // would have reported something marks the run INCOMPLETE below (the malformed part itself is
    // Warning-only by calibration).
    let skipped_content = state.alt_noted;
    let xml_walk_complete = out.malformed.is_none() && !budget_stopped;
    let scan_complete = xml_walk_complete && !state.fact_capped && !state.refs_capped && !skipped_content && !entity_refs.unchecked_replacement;
    out.facts_complete = scan_complete;
    out.syntax_complete = xml_walk_complete && !entity_refs.unchecked_replacement;
    if !out.syntax_complete || role.conflicting() {
        state.facts.invalidate("XML source or role incomplete");
    } else if skipped_content {
        state.facts.invalidate("mc:AlternateContent subtree skipped");
    }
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
    finish_extra_field_end(&state, part, xml_walk_complete, acc);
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

/// Entity-reference note flags for one part's scan, plus whether the relationships walk reads the
/// part's entity expansion for coverage.
struct EntityRefNotes {
    unresolved_subset: bool,
    unchecked_replacement: bool,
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
/// a direct child (its unexpanded replacement text could deliver a block element such as `w:p`).
/// Direct-child only: an entity reference nested inside `w:p` or any other element in the cell
/// does not set the flag.
fn mark_tc_unchecked_entity(state: &mut State) {
    observation_contract! {
        rules: "STRUCT-END-P,STRUCT-TC-NO-P";
        collections: "field.frames*1";
        scope: "direct-child unexamined entity reference in an open w:tc frame";
        loss: "XML event/depth budget";
        fallback: "mark the immediately enclosing w:tc frame so close_cell withholds STRUCT-TC-NO-P when no known block is present and STRUCT-END-P when the reference could follow a terminal table";
        package_loss: "independent";
    }
    if let Some(f) = state.frames.last_mut()
        && f.is_tc
        && !f.suppressed
    {
        f.tc_unchecked_entity = true;
    }
}

/// Emit completion-dependent pairing or budget incompleteness notes once scanning stops.
fn note_scan_incomplete(part: &str, state: &State, out: &PartScan, scan_complete: bool, skipped_content: bool, acc: &mut Acc) {
    if scan_complete {
        finish_completion(state, part, acc);
    } else if out.malformed.is_some() && (completion_dependent_pending(state) || extra_field_end_pending(state)) {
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

/// Whether an unresolved `AlternateContent` candidate's namespace is definitely NOT the
/// markup-compatibility namespace: the nearest declaration of its prefix (the element's own
/// scope first, then each enclosing scope outward) is spelled as a single general entity
/// reference whose plain-text expansion in the part's completely resolved internal subset is
/// a different namespace. The expansion only refutes — it never establishes a binding — and
/// a definite markup-compatibility expansion, a nearer declaration of any other form, or no
/// definite expansion at all leaves the unresolved treatment untouched.
fn alt_entity_refuted(
    state: &State,
    id: &ElemId,
    qname: &[u8],
    own: &[(String, Option<String>)],
    entities: Option<&BTreeMap<String, String>>,
) -> bool {
    observation_contract! {
        rules: "-";
        collections: "field.binding_entities*1,type.BTreeMap*1";
        scope: "one unresolved AlternateContent candidate and the namespace declarations in scope for it";
        loss: "no definite plain-text expansion for the candidate's binding";
        fallback: "the candidate keeps the unresolved treatment (it may be the markup-compatibility element)";
        package_loss: "independent";
    }

    let Some(entities) = entities else { return false };
    let Some(prefix) = id.unknown.as_deref() else { return false };
    // The resolver spells an unresolved default namespace and a malformed explicit
    // prefix with the same empty string. Only the raw name tells them apart: the
    // default declaration may be borrowed only by a genuinely unprefixed name, and
    // a supplied prefix must be a name matching the reported one.
    match qname.iter().position(|&b| b == b':') {
        None => {
            if !prefix.is_empty() {
                return false;
            }
        }
        Some(colon) => {
            let Ok(raw) = std::str::from_utf8(&qname[..colon]) else { return false };
            if raw != prefix || !craft_xml::is_name(raw) {
                return false;
            }
        }
    }
    for scope in std::iter::once(own).chain(state.binding_entities.iter().rev().map(|scope| scope.as_slice())) {
        let mut found: Option<&Option<String>> = None;
        let mut duplicated = false;
        for (p, entity) in scope {
            if p == prefix {
                if found.is_some() {
                    duplicated = true;
                }
                found = Some(entity);
            }
        }
        let Some(entity) = found else { continue };
        if duplicated {
            return false;
        }
        let Some(name) = entity else { return false };
        return entities.get(name).is_some_and(|text| text.as_bytes() != NS_MC.as_bytes());
    }
    false
}

/// Whether an `AlternateContent` wrapper whose namespace stayed unresolved is open and no
/// markup-compatibility wrapper is: content under it is skipped without being examined.
fn in_unresolved_alt(state: &State) -> bool {
    observation_contract! {
        rules: "-";
        collections: "field.alt_stack*2";
        scope: "the open AlternateContent wrappers of one part scan";
        loss: "none; the open wrappers are fully held";
        fallback: "not applicable";
        package_loss: "independent";
    }

    state.alt_stack.iter().any(|c| !c.is_mc) && !state.alt_stack.iter().any(|c| c.is_mc)
}

/// Record a `w:footnote` / `w:endnote` skipped inside an `AlternateContent` subtree, resolved or not: a listing
/// entry or definition there was never examined, so its collection is unestablished.
fn note_alt_skipped_note(state: &mut State, id: &ElemId, suppressed: bool) {
    if suppressed && id.w() {
        state.alt_skipped_note.0 |= id.local == "footnote";
        state.alt_skipped_note.1 |= id.local == "endnote";
    }
}

/// Handle an `mc:AlternateContent` opening tag: bump the suppression depth, note it once per part,
/// and stop the immediately enclosing `w:tc` from being reported empty (its block content is in a
/// branch we deliberately do not read).
fn enter_alt(
    state: &mut State,
    id: &ElemId,
    qname: &[u8],
    part: &str,
    acc: &mut Acc,
    own: &[(String, Option<String>)],
    entities: Option<&BTreeMap<String, String>>,
) -> bool {
    observation_contract! {
        rules: "-";
        collections: "field.alt_stack*2,field.frames*1,type.BTreeMap*1,type.Vec*1";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    // An `AlternateContent` of unresolved namespace may be the markup-compatibility one: it is treated as that,
    // so its branches are skipped exactly as the literal spelling's are (nothing in them is established).
    // The one exception is a refuted candidate: its binding is spelled as a single entity reference
    // whose definite plain-text expansion is a foreign namespace, so it is not the
    // markup-compatibility element at all and earns neither the note nor the branch skip.
    let is_mc = id.ns == Some(NS_MC.as_bytes());
    let mut is_alt = id.local == "AlternateContent" && (is_mc || id.unresolved);
    if is_alt && !is_mc && alt_entity_refuted(state, id, qname, own, entities) {
        is_alt = false;
    }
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
            f.tc_unchecked_entity = false;
            f.tc_end = TcEnd::NoKnownTable;
            f.tc_binding_ends.clear();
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
    observation_contract! {
        rules: "-";
        collections: "-";
        scope: "one element's frame";
        loss: "none; the frame starts empty";
        fallback: "not applicable";
        package_loss: "independent";
    }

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
        tc_end: TcEnd::NoKnownTable,
        tc_binding_ends: TcBindingEnds::default(),
        is_del: w && local == "del",
        is_wrapper: w && matches!(local, "ins" | "del" | "moveFrom" | "moveTo"),
        alt: false,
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
        collections: "field.ends*1,field.withheld*2,field.withheld_entity*2";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    if !f.is_tc || !role.is_main() {
        return;
    }
    // Each retained candidate can be the last block, with its binding read as
    // WordprocessingML and the competing bindings read as foreign: the ending is
    // decided only when every interpretation agrees.
    let mut outcome = f.tc_end;
    for end in f.tc_binding_ends.ends() {
        outcome = outcome.with_unresolved_block(end);
    }
    match outcome {
        // The entity could expand to a paragraph after this table. Its replacement
        // was not examined, so the table is only the last *known* block.
        TcEnd::Table if f.tc_unchecked_entity => {
            state.withheld_entity.insert("STRUCT-END-P");
        }
        TcEnd::Table => acc.add(&crate::STRUCT_END_P, Some(part.to_string()), format!("w:tc in {part} does not end with a paragraph")),
        TcEnd::PossibleTable => {
            state.withheld.insert("STRUCT-END-P");
        }
        TcEnd::NoKnownTable => {}
    }
    if !f.tc_has_block && !f.tc_unchecked_entity {
        acc.add(&crate::STRUCT_TC_NO_P, Some(part.to_string()), format!("w:tc in {part} has no block-level content"));
    }
    // A cell whose only block-level candidate is an element of unresolved namespace was not judged.
    if f.tc_unresolved_candidate && !f.tc_known_block {
        state.withheld.insert("STRUCT-TC-NO-P");
    }
    // A cell with a direct-child unexamined entity reference and no known block was not judged:
    // its unexpanded replacement text could deliver a block element such as w:p.
    if f.tc_unchecked_entity && !f.tc_known_block {
        state.withheld_entity.insert("STRUCT-TC-NO-P");
    }
}

/// Report the checks an unresolved element or unexamined entity reference left undecided: the part
/// is incomplete, never silently passed.
fn note_withheld(state: &State, part: &str, acc: &mut Acc) {
    observation_contract! {
        rules: "-";
        collections: "field.withheld*2,field.withheld_entity*2,type.Vec*2";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "an element of unresolved namespace or an unexamined entity reference that a check's inputs depend on";
        fallback: "withhold the check; note it and take the incomplete path";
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
            "{part}: {} could not be decided because an unexamined entity reference may expand to an element the check depends on",
            rules.join(", ")
        ));
        acc.set_incomplete();
    }
}

/// A block-level child satisfies its enclosing `w:tc` (ECMA-376 Part 1 §17.4.65: a cell with no
/// block content is corrupt). Only the immediately enclosing frame is checked, so a run-level
/// `w:sdt` inside a `w:p` does not satisfy the cell. Also record the terminal block kind.
fn mark_block_content(state: &mut State, id: &ElemId, attrs: &[Attribute], own_on_stack: bool) {
    observation_contract! {
        rules: "-";
        collections: "field.frames*2,field.ns_values*1";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    if !(id.w() || id.unresolved) || !matches!(id.local.as_str(), "p" | "tbl" | "sdt" | "customXml" | "altChunk") {
        return;
    }
    // A nested table is the only calibrated non-paragraph ending. A wrapper can
    // contain a terminal paragraph that this check does not inspect, so every
    // other block kind leaves no known terminal table.
    let end = if id.local == "tbl" { TcEnd::Table } else { TcEnd::NoKnownTable };
    if id.unresolved {
        // It may be a paragraph or a table (by its local name): the cell has block
        // content whose terminal kind is a candidate, keyed by the namespace
        // binding in effect for its prefix. Only the immediately enclosing
        // frame can consume the candidate, so it is checked before the
        // binding is resolved: the resolution searches the declaration
        // scopes and is wasted on any other parent. Inherited keys share
        // the binding stack's Rc<[u8]> without copying the raw value.
        let Some(f) = state.frames.last_mut().filter(|f| f.is_tc) else {
            return;
        };
        f.tc_has_block = true;
        f.tc_unresolved_candidate = true;
        match cell_binding_key(&state.ns_values, &state.open_bindings, &state.hash_state, id, attrs, own_on_stack) {
            Some(key) => f.tc_binding_ends.record(key, end),
            None => f.tc_end = f.tc_end.with_unresolved_block(end),
        }
        return;
    }
    if let Some(f) = state.frames.last_mut()
        && f.is_tc
    {
        f.tc_has_block = true;
        f.tc_known_block = true;
        // A known block after an entity settles the ending up to this point.
        f.tc_unchecked_entity = false;
        f.tc_end = end;
        f.tc_binding_ends.clear();
    }
}

/// The binding key for an unresolved element's cell-ending candidate: the raw
/// namespace value in effect for its prefix. An element that does not redeclare
/// the prefix, or redeclares it with a raw value an open scope already carries,
/// shares that scope's key (and its allocation); a divergent own redeclaration
/// is a candidate of its own, keyed by that value. A prefix declared nowhere
/// keys by its own name. Only an element without an unresolved prefix has no
/// key. A start tag's own declarations are already on the binding stack; an
/// empty tag's are read from its attributes, and never retained.
fn cell_binding_key(
    ns_values: &[Vec<(String, BindingKey)>],
    open_bindings: &OpenBindings,
    hash_state: &std::collections::hash_map::RandomState,
    id: &ElemId<'_>,
    attrs: &[Attribute<'_>],
    own_on_stack: bool,
) -> Option<BindingKey> {
    observation_contract! {
        rules: "-";
        collections: "type.Vec*1";
        scope: "one unresolved element and the namespace declarations in scope for it";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    let prefix = id.unknown.as_deref()?;
    let ancestor = ns_values.iter().rev().find_map(|scope| scope.iter().find(|(p, _)| p == prefix).map(|(_, v)| v));
    // The declared prefix of an attribute: a bare `xmlns` declares the
    // default namespace, whose prefix is the empty name an unresolved
    // default-namespace element carries.
    let own = if own_on_stack {
        None
    } else {
        attrs
            .iter()
            .filter_map(|a| {
                let key = a.key.as_ref();
                if key == b"xmlns" {
                    Some((&b""[..], &a.value))
                } else {
                    key.strip_prefix(b"xmlns:").filter(|p| !p.is_empty()).map(|p| (p, &a.value))
                }
            })
            .find(|(p, _)| *p == prefix.as_bytes())
            .map(|(_, v)| v)
    };
    Some(match (own, ancestor) {
        (Some(value), Some(inherited)) if value[..] == inherited.value[..] => inherited.clone(),
        (Some(value), _) => open_or_fresh_binding(open_bindings, hash_state, &value[..]),
        (None, Some(inherited)) => inherited.clone(),
        (None, None) => open_or_fresh_binding(open_bindings, hash_state, prefix.as_bytes()),
    })
}

/// The key of a raw value that no scope will retain: an open scope's canonical
/// allocation when one carries the same bytes (no refcount taken), else a new one.
fn open_or_fresh_binding(open_bindings: &OpenBindings, hash_state: &std::collections::hash_map::RandomState, bytes: &[u8]) -> BindingKey {
    observation_contract! {
        rules: "-";
        collections: "-";
        scope: "one namespace value";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    let fingerprint = std::hash::BuildHasher::hash_one(hash_state, bytes);
    let open = open_bindings.get(&fingerprint).and_then(|bucket| bucket.iter().find(|(k, _)| k[..] == *bytes));
    BindingKey { value: open.map_or_else(|| Rc::from(bytes), |(k, _)| Rc::clone(k)), fingerprint }
}

/// Open one element's declaration scope: each raw value shares the canonical
/// allocation of an equal value declared in any open scope (or becomes it).
fn push_ns_scope(state: &mut State, attrs: &[Attribute]) {
    observation_contract! {
        rules: "-";
        collections: "field.ns_values*1,type.Vec*1";
        scope: "one element's namespace declarations";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    let mut scope = Vec::new();
    for a in attrs {
        let key = a.key.as_ref();
        let prefix = if key == b"xmlns" {
            lossy(b"")
        } else {
            match key.strip_prefix(b"xmlns:") {
                Some(p) if !p.is_empty() => lossy(p),
                _ => continue,
            }
        };
        let fingerprint = std::hash::BuildHasher::hash_one(&state.hash_state, &a.value[..]);
        let bucket = state.open_bindings.entry(fingerprint).or_default();
        let value = if let Some((k, open)) = bucket.iter_mut().find(|(k, _)| k[..] == a.value[..]) {
            *open += 1;
            Rc::clone(k)
        } else {
            let k: Rc<[u8]> = Rc::from(&a.value[..]);
            bucket.push((Rc::clone(&k), 1));
            k
        };
        scope.push((prefix, BindingKey { value, fingerprint }));
    }
    state.ns_values.push(scope);
}

/// Close the innermost declaration scope, releasing its canonical allocations.
fn pop_ns_scope(state: &mut State) {
    observation_contract! {
        rules: "-";
        collections: "field.ns_values*1,type.HashMap*1";
        scope: "one element's namespace declarations";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    let Some(scope) = state.ns_values.pop() else {
        return;
    };
    for (_, key) in scope {
        let Some(bucket) = state.open_bindings.get_mut(&key.fingerprint) else {
            continue;
        };
        if let Some(i) = bucket.iter().position(|(k, _)| Rc::ptr_eq(k, &key.value)) {
            bucket[i].1 -= 1;
            if bucket[i].1 == 0 {
                bucket.swap_remove(i);
            }
        }
        if bucket.is_empty() {
            state.open_bindings.remove(&key.fingerprint);
        }
    }
    if state.open_bindings.is_empty() && state.open_bindings.capacity() > 64 {
        state.open_bindings = HashMap::new();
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
    mark_block_content(state, id, attrs, true);
    check_math_placement(state, id, role, part, acc);
    check_protection(id, attrs, res, role, part, acc);
    check_header_source(state, id, role, part, acc);
    check_para_ids(state, id, attrs, res, role, part, acc);
    record_compat_flag(state, id, attrs, res, role);
    record_note_pr(state, id, attrs, res, role);
    if id.w() && id.local == "del" {
        state.del_depth += 1;
    }
    open_fld_scope(state, id);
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

    mark_block_content(state, id, attrs, false);
    check_math_placement(state, id, role, part, acc);
    check_protection(id, attrs, res, role, part, acc);
    check_header_source(state, id, role, part, acc);
    check_para_ids(state, id, attrs, res, role, part, acc);
    record_compat_flag(state, id, attrs, res, role);
    record_note_pr(state, id, attrs, res, role);
    if id.w() && id.local == "tc" && role.is_main() {
        acc.add(&crate::STRUCT_TC_NO_P, Some(part.to_string()), format!("w:tc in {part} has no block-level content"));
    }
    if id.w() && id.local == "p" {
        open_fld_scope(state, id);
        close_fld_scope(state, true, false);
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
        collections: "field.comment_defs*1,field.comment_para_ids*1,field.comment_range_end_ids*1,field.comment_range_start_ids*1,field.comment_refs*1";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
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

/// Ordered field-depth triple `(lo, canon, hi)` satisfying `lo <= canon <= hi` (#8926).
///
/// - `lo`: canonical begins still required under the active pairing policy.
/// - `canon`: residual canonical opening capacity if noncanonical markers were neutral.
/// - `hi`: upper bound including all possible openings from noncanonical markers.
#[derive(Default, Clone, Copy)]
struct FieldDepth {
    lo: u64,
    canon: u64,
    hi: u64,
}

#[derive(Clone, Copy)]
enum FieldCoord {
    Lo,
    Canon,
    Hi,
}

impl FieldDepth {
    fn open(&mut self) {
        self.lo = self.lo.saturating_add(1);
        self.canon = self.canon.saturating_add(1);
        self.hi = self.hi.saturating_add(1);
    }

    fn widen(&mut self) {
        self.lo = self.lo.saturating_sub(1);
        self.hi = self.hi.saturating_add(1);
    }

    fn debit(&mut self) {
        self.lo = self.lo.saturating_sub(1);
        self.canon = self.canon.saturating_sub(1);
        self.hi = self.hi.saturating_sub(1);
    }

    fn add_assign(&mut self, other: FieldDepth) {
        self.lo = self.lo.saturating_add(other.lo);
        self.canon = self.canon.saturating_add(other.canon);
        self.hi = self.hi.saturating_add(other.hi);
    }

    fn add(self, other: FieldDepth) -> FieldDepth {
        FieldDepth { lo: self.lo.saturating_add(other.lo), canon: self.canon.saturating_add(other.canon), hi: self.hi.saturating_add(other.hi) }
    }

    fn coord(self, coord: FieldCoord) -> u64 {
        match coord {
            FieldCoord::Lo => self.lo,
            FieldCoord::Canon => self.canon,
            FieldCoord::Hi => self.hi,
        }
    }
}

/// Per-owner field-pairing state (root document or one open `w:txbxContent`) (#8926).
///
/// `A = c + l` componentwise is the owner's effective interval; paragraph close transfers all
/// three coordinates of `l` into `c` and clears `l` (M1), leaving `A` invariant. `pref` (`f` in
/// the design) counts local possible openers that arrived while a foreign requirement existed and
/// `A.lo == 0` (M2); it orders debits ahead of foreign requirements without supplying extra
/// opening capacity (`0 <= pref <= A.hi - A.canon`).
#[derive(Default)]
struct FieldOwner {
    c: FieldDepth,
    l: FieldDepth,
    para_depth: usize,
    pref: u64,
}

impl FieldOwner {
    fn total(&self) -> FieldDepth {
        self.c.add(self.l)
    }

    /// Debit one unit from the first positive coordinate in `L.lo, C.lo, L.canon, C.canon, L.hi,
    /// C.hi` order, applying the elementary debit to that coordinate's whole triple so `A = C + L`
    /// sees the exact elementary debit transition.
    fn debit(&mut self) -> bool {
        if self.l.lo > 0 {
            self.l.debit();
            true
        } else if self.c.lo > 0 {
            self.c.debit();
            true
        } else if self.l.canon > 0 {
            self.l.debit();
            true
        } else if self.c.canon > 0 {
            self.c.debit();
            true
        } else if self.l.hi > 0 {
            self.l.debit();
            true
        } else if self.c.hi > 0 {
            self.c.debit();
            true
        } else {
            false
        }
    }
}

/// Provisional #8926 tie state tracking consecutive visible balance events `(b, Begin, e)` in
/// one owner (Q1 seam; see [`reserves_8926_pair`]).
///
/// Owner indices use `0` for `State::fld_root` and `1 + i` for `State::fld_boxes[i]`.
#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum FieldTie {
    #[default]
    None,
    /// Immediately preceding visible balance event was a canonical `begin` entered inside a
    /// paragraph of `owner` at `Rq == 0`. The `bool` is `true` once that paragraph segment ends.
    EligibleBegin(usize, bool),
    /// Exact operative `"Begin"` held inside a later paragraph segment of `owner` pending the
    /// next visible balance event (or segment/owner/scan end).
    HeldBegin(usize),
}

/// Provisional Q1 policy switch (#8926, PR #12027 review 6515136267): `false` while the
/// provisional Fail for the isolated `[begin]` / `[Begin end]` reservation case is deferred
/// pending reference consumer measurement. Flipping this single constant back to `true`
/// re-enables [`reserves_8926_pair`] without redesign.
const Q1_RESERVE_8926_PAIR: bool = false;

/// Shape predicate for the isolated Q1 reservation seam (#8926): exact operative `"Begin"`
/// immediately following an eligible paragraph `begin` (entered at zero part-wide required depth
/// `Rq == 0` in the same owner, whose paragraph segment has already ended) while the current owner
/// is inside a later paragraph segment.
fn matches_8926_pair_shape(operative: Option<&str>, tie: FieldTie, cur_owner: usize, in_para: bool) -> bool {
    operative == Some("Begin") && in_para && matches!(tie, FieldTie::EligibleBegin(owner, true) if owner == cur_owner)
}

/// Provisional Q1 validator policy (#8926): whether a noncanonical `w:fldCharType` value arriving
/// in a paragraph segment should be held as the first half of a reserved `(Begin, end)` pair.
///
/// This predicate is the single seam isolating Q1 (literal regression precedence vs. spelling
/// uniformity) pending consumer measurement; no Word alias or paragraph-break semantics are
/// assumed. Currently deferred (`Q1_RESERVE_8926_PAIR == false`), preserving the pre-PR non-Fail
/// outcome for the isolated reservation shape until reference behavior has been measured.
fn reserves_8926_pair(operative: Option<&str>, tie: FieldTie, cur_owner: usize, in_para: bool) -> bool {
    Q1_RESERVE_8926_PAIR && matches_8926_pair_shape(operative, tie, cur_owner, in_para)
}

/// Active owner index (`0` = root, `1..=fld_boxes.len()` = innermost open `w:txbxContent`).
fn fld_cur_owner_idx(state: &State) -> usize {
    observation_contract! {
        rules: "-";
        collections: "field.fld_boxes*1";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    state.fld_boxes.len()
}

/// Borrow the live field-pairing owner at `idx` (`0` = root, `1 + i` = `fld_boxes[i]`).
fn fld_owner(state: &State, idx: usize) -> &FieldOwner {
    observation_contract! {
        rules: "-";
        collections: "field.fld_boxes*1";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    idx.checked_sub(1).and_then(|i| state.fld_boxes.get(i)).unwrap_or(&state.fld_root)
}

/// Mutably borrow the live field-pairing owner at `idx` (`0` = root, `1 + i` = `fld_boxes[i]`).
fn fld_owner_mut(state: &mut State, idx: usize) -> &mut FieldOwner {
    observation_contract! {
        rules: "-";
        collections: "field.fld_boxes*1";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    if let Some(owner) = idx.checked_sub(1).and_then(|i| state.fld_boxes.get_mut(i)) { owner } else { &mut state.fld_root }
}

/// Part-wide required depth `Rq`: `D.required` plus `A.lo` across all live owners (#8926).
/// Callers inspecting final or stopped-scan state release any held `Begin` first via
/// [`fld_release_hold`].
fn fld_unclosed_begins(state: &State) -> u64 {
    observation_contract! {
        rules: "-";
        collections: "field.fld_boxes*1";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    let base = state.fld_closed.lo.saturating_add(state.fld_root.total().lo);
    state.fld_boxes.iter().map(|owner| owner.total().lo).fold(base, u64::saturating_add)
}

/// Clear preference `f` in every live owner whose foreign requirement (`Rq - A.lo`) is zero.
fn fld_clear_stale_prefs(state: &mut State) {
    observation_contract! {
        rules: "-";
        collections: "field.fld_boxes*1";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    let rq = fld_unclosed_begins(state);
    if rq.saturating_sub(state.fld_root.total().lo) == 0 {
        state.fld_root.pref = 0;
    }
    for owner in &mut state.fld_boxes {
        if rq.saturating_sub(owner.total().lo) == 0 {
            owner.pref = 0;
        }
    }
}

/// Apply one ordinary noncanonical marker `X` to `owner_idx` (including when releasing a held
/// `Begin` in its original owner). Updates `pref` from pre-event counts, widens `L` or `C`, and
/// clears stale preferences across live owners.
fn fld_apply_ordinary_x(state: &mut State, owner_idx: usize) {
    let rq = fld_unclosed_begins(state);
    let owner = fld_owner_mut(state, owner_idx);
    if owner.total().lo == 0 && rq > 0 {
        owner.pref = owner.pref.saturating_add(1);
    }
    if owner.l.lo > 0 {
        owner.l.widen();
    } else if owner.c.lo > 0 {
        owner.c.widen();
    } else if owner.para_depth > 0 {
        owner.l.widen();
    } else {
        owner.c.widen();
    }
    fld_clear_stale_prefs(state);
}

/// Release any held `Begin` in its original owner as one ordinary `X` and clear the hold.
fn fld_release_hold(state: &mut State) {
    if let FieldTie::HeldBegin(owner_idx) = state.fld_tie {
        state.fld_tie = FieldTie::None;
        fld_apply_ordinary_x(state, owner_idx);
    }
}

/// End the active paragraph segment of `owner_idx`: release any hold for that owner, transfer all
/// three `L` coordinates into `C` (retaining `pref`), clear `L`, and mark an eligible preceding
/// `begin` from that segment as continuing.
fn fld_end_segment(state: &mut State, owner_idx: usize) {
    if matches!(state.fld_tie, FieldTie::HeldBegin(held) if held == owner_idx) {
        fld_release_hold(state);
    }
    let owner = fld_owner_mut(state, owner_idx);
    let local = std::mem::take(&mut owner.l);
    owner.c.add_assign(local);
    if matches!(state.fld_tie, FieldTie::EligibleBegin(owner, false) if owner == owner_idx) {
        state.fld_tie = FieldTie::EligibleBegin(owner_idx, true);
    }
}

/// Enter a resolved, unsuppressed `w:p` or `w:txbxContent` scope for field pairing (#8926).
fn open_fld_scope(state: &mut State, id: &ElemId) {
    observation_contract! {
        rules: "-";
        collections: "field.fld_boxes*1";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    if !id.w() {
        return;
    }
    match id.local.as_str() {
        "txbxContent" => state.fld_boxes.push(FieldOwner::default()),
        "p" => {
            let cur = fld_cur_owner_idx(state);
            if fld_owner(state, cur).para_depth > 0 {
                fld_end_segment(state, cur);
            }
            let owner = fld_owner_mut(state, cur);
            owner.para_depth = owner.para_depth.saturating_add(1);
        }
        _ => {}
    }
}

/// Exit a resolved, unsuppressed `w:p` or `w:txbxContent` scope for field pairing (#8926).
fn close_fld_scope(state: &mut State, is_p: bool, is_txbx_content: bool) {
    observation_contract! {
        rules: "-";
        collections: "field.fld_boxes*1";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    if is_p {
        let cur = fld_cur_owner_idx(state);
        fld_end_segment(state, cur);
        let owner = fld_owner_mut(state, cur);
        owner.para_depth = owner.para_depth.saturating_sub(1);
    } else if is_txbx_content {
        let exiting = fld_cur_owner_idx(state);
        if exiting == 0 {
            return;
        }
        if matches!(state.fld_tie, FieldTie::HeldBegin(owner) if owner == exiting) {
            fld_release_hold(state);
        }
        if matches!(state.fld_tie, FieldTie::EligibleBegin(owner, _) if owner == exiting) {
            state.fld_tie = FieldTie::None;
        }
        if let Some(box_owner) = state.fld_boxes.pop() {
            state.fld_closed.add_assign(box_owner.total());
        }
    }
}

/// Debit the first live owner from `top` down to `0` (inclusive) whose total interval has a
/// positive `coord` coordinate.
fn fld_debit_first_down_from(state: &mut State, top: usize, coord: FieldCoord) -> bool {
    for idx in (0..=top).rev() {
        let owner = fld_owner_mut(state, idx);
        if owner.total().coord(coord) > 0 {
            owner.debit();
            return true;
        }
    }
    false
}

/// Route one unreserved canonical `w:fldChar` `end` through priorities 1–7 (#8926).
fn fld_debit_end(state: &mut State) {
    let cur = fld_cur_owner_idx(state);
    // Priority 1: current A.lo > 0. Priority 2: current preference f > 0.
    let cur_owner = fld_owner_mut(state, cur);
    if cur_owner.total().lo > 0 {
        cur_owner.debit();
        fld_clear_stale_prefs(state);
        return;
    }
    if cur_owner.pref > 0 {
        cur_owner.pref -= 1;
        cur_owner.debit();
        fld_clear_stale_prefs(state);
        return;
    }
    // Priority 3: closed-box required openings (D.required > 0).
    if state.fld_closed.lo > 0 {
        state.fld_closed.debit();
        fld_clear_stale_prefs(state);
        return;
    }
    // Priority 4: suspended owners with A.lo > 0, nearest first.
    if cur > 0 && fld_debit_first_down_from(state, cur - 1, FieldCoord::Lo) {
        fld_clear_stale_prefs(state);
        return;
    }
    // Priority 5: remaining canonical capacity (current, suspended nearest first, then D).
    if fld_debit_first_down_from(state, cur, FieldCoord::Canon) {
        return;
    }
    if state.fld_closed.canon > 0 {
        state.fld_closed.debit();
        return;
    }
    // Priority 6: remaining possible capacity (current, suspended nearest first, then D) (M3).
    if fld_debit_first_down_from(state, cur, FieldCoord::Hi) {
        return;
    }
    if state.fld_closed.hi > 0 {
        state.fld_closed.debit();
        return;
    }
    // Priority 7: existing prefix fallback.
    if state.fld_state_unknown {
    } else if state.fld_unresolved_seen {
        state.fld_end_withheld = true;
    } else if state.fld_alt_begins > 0 {
        state.fld_alt_begins -= 1;
        state.fld_end_withheld = true;
    } else {
        state.fld_extra_end += 1;
    }
}

/// Process one visible `w:fldChar` balance event (after selecting `w:fldCharType` and filtering
/// inert `"separate"`). Returns `true` iff an incoming `"end"` completed a held #8926 pair.
fn record_fld_char_kind(state: &mut State, kind: Option<&str>) -> bool {
    let cur = fld_cur_owner_idx(state);
    if kind == Some("end") && matches!(state.fld_tie, FieldTie::HeldBegin(owner) if owner == cur) {
        state.fld_tie = FieldTie::None;
        return true;
    }
    if matches!(state.fld_tie, FieldTie::HeldBegin(_)) {
        fld_release_hold(state);
    }
    match kind {
        Some("begin") => {
            let rq_before = fld_unclosed_begins(state);
            let owner = fld_owner_mut(state, cur);
            let in_para = owner.para_depth > 0;
            if in_para {
                owner.l.open();
            } else {
                owner.c.open();
            }
            state.fld_tie = if in_para && rq_before == 0 { FieldTie::EligibleBegin(cur, false) } else { FieldTie::None };
        }
        Some("end") => {
            state.fld_tie = FieldTie::None;
            fld_debit_end(state);
        }
        // Noncanonical spellings, empty strings, and present entity-tainted or rejected values
        // are visible balance events X. Check the isolated Q1 seam before widening.
        Some(_) | None => {
            // Port ruling (#12027 rebase onto #12018): upstream's part-wide noncanonical
            // flag is set as before, so upstream's suppression conditions on the
            // field-balance reports stay operative alongside the matcher.
            state.fld_noncanonical = true;
            let in_para = fld_owner(state, cur).para_depth > 0;
            if reserves_8926_pair(kind, state.fld_tie, cur, in_para) {
                state.fld_tie = FieldTie::HeldBegin(cur);
            } else {
                state.fld_tie = FieldTie::None;
                fld_apply_ordinary_x(state, cur);
            }
        }
    }
    false
}

/// Process one visible `w:fldChar` element in the part-wide ordered field matcher (#8926).
fn record_fld_char(state: &mut State, attrs: &[Attribute], res: &NamespaceResolver) {
    let Some(attr) = select_fld_char_type(attrs, res) else {
        return;
    };
    let operative = crate::xml::attr_value_legacy(attr);
    let kind = operative.as_deref();
    if kind == Some("separate") {
        return;
    }
    let _ = record_fld_char_kind(state, kind);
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
        "fldChar" => record_fld_char(state, attrs, res),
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
        fallback: "suppress completion-dependent absence on scan loss; independent finish_prefix duplicate findings survive";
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
        fallback: "suppress completion-dependent absence on scan loss; independent finish_prefix duplicate findings survive";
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
        fallback: "suppress completion-dependent absence on scan loss; independent finish_prefix duplicate findings survive";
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
        fallback: "suppress completion-dependent absence on scan loss; independent finish_prefix duplicate findings survive";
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
        fallback: "suppress completion-dependent absence on scan loss; independent finish_prefix duplicate findings survive";
        package_loss: "independent";
    }

    Observed::complete(values.iter().collect::<HashSet<_>>()).into_complete_set()
}

/// Prefix-established pairing reports: their truth is decided by the scanned prefix alone, so they
/// are monotone (a longer scan cannot make them false) and are emitted on every scan, complete or
/// not. The rules in this class are:
///
/// - `STRUCT-MOVE-UNPAIRED` for a duplicate move range-start id — once an id has appeared twice in
///   the prefix, the duplicate exists regardless of the rest.
/// - `PARAID-DUP` for a repeated `w14:paraId` value in the part — same reasoning.
///
/// Extra `w:fldChar` `end` markers are NOT in this class: because a later noncanonical
/// `w:fldCharType` observed by the ordinary field tracker suppresses them for the whole part
/// (#8850), reporting them from a truncated prefix would not be monotone (#8911). They are emitted
/// by [`finish_extra_field_end`].
fn finish_prefix(state: &State, part: &str, acc: &mut Acc) {
    observation_contract! {
        rules: "PARAID-DUP";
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
}

/// Whether [`finish_extra_field_end`] would emit `FLD-UNBALANCED` once the XML walk completes.
fn extra_field_end_pending(state: &State) -> bool {
    state.fld_extra_end > 0 && !state.fld_noncanonical && !state.fld_state_unknown
}

/// Report extra `w:fldChar` `end` markers at field depth 0 only after the part's XML walk has
/// completed (`xml_walk_complete`) and no content entity reference left field markup unexamined
/// (`!state.fld_state_unknown`). Because a later noncanonical `w:fldCharType` spelling observed by
/// the ordinary field tracker suppresses the report (#8850), emitting it on a truncated walk or
/// with an unexamined/unresolved content entity reference violates prefix/budget monotonicity
/// (#8911). It is gated on `xml_walk_complete` and `!state.fld_state_unknown` rather than
/// `syntax_complete` or `scan_complete` so attribute-path unchecked entity replacements (which
/// cannot introduce field markup), `mc:AlternateContent` blocks, and capped unrelated
/// fact/reference tables keep the same full-part behaviour as before.
fn finish_extra_field_end(state: &State, part: &str, xml_walk_complete: bool, acc: &mut Acc) {
    observation_contract! {
        rules: "FLD-UNBALANCED";
        collections: "-";
        scope: "source-local full XML walk; suppressed by a noncanonical w:fldCharType observed by the ordinary field tracker";
        loss: "malformed XML; XML event/depth/declaration budget; unexpanded or unresolved content entity replacement";
        fallback: "suppress extra-field-end on incomplete XML walk or unexpanded/unresolved content entity replacement; mark the part incomplete via budget, entity, or malformed pairing note";
        package_loss: "independent";
    }

    if xml_walk_complete && extra_field_end_pending(state) {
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
        fallback: "suppress completion-dependent absence on scan loss; independent finish_prefix duplicate findings survive";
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
    let unclosed = fld_unclosed_begins(state);
    if unclosed > 0 && !state.fld_noncanonical && !state.fld_state_unknown && open(FAMILY_FIELD) {
        acc.add(&crate::FLD_UNBALANCED, Some(part.to_string()), format!("{part} has {unclosed} unclosed w:fldChar begin(s)"));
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

    ((fld_unclosed_begins(state) > 0 || state.fld_end_withheld) && !state.fld_noncanonical)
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
    (families & FAMILY_FIELD != 0 && !state.fld_noncanonical && (fld_unclosed_begins(state) > 0 || state.fld_end_withheld))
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
    let (footnote, endnote) = (state.unresolved_note.0 || state.alt_skipped_note.0, state.unresolved_note.1 || state.alt_skipped_note.1);
    let any = role.conflicting();
    let mut loss = state.note_loss | if state.note_capped { NOTE_ALL } else { 0 };
    // A settings listing may sit inside an AlternateContent subtree skipped
    // for an unresolved wrapper: its entries were never examined, so both
    // listings of a settings part are unestablished.
    if state.unresolved_alt_content && (role.is_settings() || any) {
        loss |= NOTE_LIST_F | NOTE_LIST_E;
    }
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
                if let Some(number) = name.strip_prefix('#') {
                    let code = match number.strip_prefix(['x', 'X']) {
                        Some(hex) => u32::from_str_radix(hex, 16).ok()?,
                        None => number.parse().ok()?,
                    };
                    out.push(char::from_u32(code)?);
                } else {
                    let replacement = decls.get(name)?;
                    // Test the bound against the borrowed replacement before
                    // spending any per-byte work on it: a replacement that
                    // cannot fit yields no value whatever its content, so
                    // neither the plain-text scan below nor the copy is
                    // spent on it, only to be rejected by the length check
                    // below, after the match.
                    if out.len().saturating_add(replacement.len()) > 8192 {
                        return None;
                    }
                    if replacement.find(['&', '<']).is_some() {
                        return None;
                    }
                    out.push_str(replacement);
                }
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

/// The namespace declarations in `attrs` as `(prefix, entity)` pairs (the empty prefix is the
/// default namespace): `entity` is `Some(name)` when the declaration's whole raw value is
/// spelled `&name;`, and `None` for any other value — a literal, a reference with company, or a
/// malformed spelling. The pairs record how a binding was spelled, never what it binds.
fn entity_declarations(attrs: &[Attribute]) -> Vec<(String, Option<String>)> {
    observation_contract! {
        rules: "-";
        collections: "type.Vec*2";
        scope: "the namespace declarations on one element";
        loss: "a declaration value that is not a single general entity reference";
        fallback: "record the declaration with no entity spelling; it still scopes its prefix";
        package_loss: "independent";
    }

    let mut v = Vec::new();
    for a in attrs {
        let prefix = if a.key.as_ref() == b"xmlns" {
            String::new()
        } else if let Some(p) = a.key.as_ref().strip_prefix(b"xmlns:") {
            if p.is_empty() {
                continue;
            }
            lossy(p)
        } else {
            continue;
        };
        let entity = std::str::from_utf8(a.value.as_ref()).ok().and_then(|raw| {
            let name = raw.strip_prefix('&')?.strip_suffix(';')?;
            craft_xml::is_name(name).then(|| name.to_string())
        });
        v.push((prefix, entity));
    }
    v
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
        if matches!(b, b' ' | b'\t' | b'\r' | b'\n') {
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
                && rest.starts_with(xml_space)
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

/// The internal-subset entities whose replacement text is plain: no reference, markup, or
/// parameter marker of its own, and no `]]>` sequence, so a namespace declaration spelled
/// `&name;` expands to this text (inside an attribute value each tab, line feed and carriage
/// return in it becomes a space; the stored literal keeps them raw, which does not matter
/// for the markup-compatibility comparison, as that namespace has no whitespace). Any other
/// replacement (a chained or recursive reference, markup, an invalid character) establishes
/// nothing and is left out.
fn plain_text_entities(decls: &BTreeMap<String, String>) -> BTreeMap<String, String> {
    observation_contract! {
        rules: "-";
        collections: "type.BTreeMap*2";
        scope: "the declared general entities of one part's completely resolved internal subset";
        loss: "a replacement text that is not plain (reference, markup, or invalid character)";
        fallback: "omit the entity; a binding spelled through it stays unresolved";
        package_loss: "independent";
    }

    decls
        .iter()
        .filter(|(_, value)| value.find(['<', '&', '%']).is_none() && value.find("]]>").is_none() && value.chars().all(craft_xml::is_xml_char))
        .map(|(name, value)| (name.clone(), value.clone()))
        .collect()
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

    let counted = reader_counted_str(text);
    counted.find('<')?;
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
            Event::Text(e) if !is_whitespace(&e) => return None,
            _ => {}
        }
        buf.clear();
    };
    let mut out = String::from(counted.get(..start)?);
    // Work bound: total bytes walked including intermediates, not just output size.
    let work_limit = counted.len().saturating_mul(2).saturating_add(8192);
    let mut work_done = out.len();
    expand_into(counted.get(end..)?, &entities, 0, work_limit, &mut work_done, &mut out)?;
    if out.starts_with('\u{feff}') {
        return None;
    }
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
    let (name, literal) = literal_general_entity_parts(tail)?;
    // A malformed name cannot contribute an entity or make the subset look complete.
    craft_xml::is_name(name).then_some((name, literal))
}

/// Whether a declaration is a literal internal general entity, for form grading only: the lenient
/// whitespace handling (any Unicode whitespace around the quoted literal) and name-agnostic parse the
/// classifier has always used, so a DOCTYPE the measured (MainDocument, InternalEntity) cell covers
/// does not fall to the unmeasured form because of which whitespace or name it spells.
fn is_literal_general_entity_form(tail: &str) -> bool {
    let tail = tail.trim_start();
    if tail.starts_with('%') {
        return false;
    }
    let Some((name, value)) = tail.split_once(|c: char| c.is_ascii_whitespace()) else { return false };
    let Some((_, trailing)) = split_quoted_literal(value.trim_start()) else { return false };
    !name.is_empty() && trailing.trim().is_empty()
}

/// Split a literal internal general entity declaration for entity extraction, regardless of name validity.
fn literal_general_entity_parts(tail: &str) -> Option<(&str, &str)> {
    // Separators in a declaration are XML whitespace only: Unicode trimming would also
    // strip legal name-start characters such as U+1680, merging two distinct entity
    // names into one key, and ASCII whitespace beyond the four XML separators (form
    // feed, vertical tab) does not separate a name from its value. Names here are exact.
    let tail = tail.trim_start_matches(xml_space);
    if tail.starts_with('%') {
        return None;
    }
    let (name, value) = tail.split_once(xml_space)?;
    let (literal, trailing) = split_quoted_literal(value.trim_start_matches(xml_space))?;
    trailing.trim_matches(xml_space).is_empty().then_some((name, literal))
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
                    // As in text content: a relationships part with modelled content reads the
                    // expansion itself, so only other parts record the unexamined replacement.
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
    /// The element lies inside a skipped `mc:AlternateContent` subtree.
    Skip,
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
    if !empty && !guard.enter() {
        return Some(AuxOpen::Stop);
    }
    let id = resolve_elem(res, e.name());
    if alt.open(&id, empty) {
        return Some(AuxOpen::Skip);
    }
    let watched = guard.watch.iter().any(|w| *w == id.local);
    guard.unresolved |= id.unknown.is_some() && watched;
    let attrs = attrs_of(e)?;
    // The identifier of a definition is a join input: one this parse cannot read (an unresolved prefix, or a value
    // spelled through an entity) is an unknown definition, never an absent one.
    guard.unresolved |= watched
        && id.w()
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
                    Some(AuxOpen::Skip) => {}
                    Some(AuxOpen::Process(id, attrs)) => {
                        opened_num = numbering_open(&mut defs, &mut in_num, &id, &attrs, reader.resolver(), false, cap);
                    }
                }
                num_frames.push(opened_num);
            }
            Ok(Event::Empty(e)) => match aux_open(guard, &mut alt, reader.resolver(), &e, true) {
                None => return None,
                Some(AuxOpen::Stop) => break,
                Some(AuxOpen::Skip) => {}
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
                Some(AuxOpen::Skip) => {}
                Some(AuxOpen::Process(id, attrs)) => {
                    push_style_num_id(&mut out, &mut capped, &id, &attrs, reader.resolver(), cap);
                }
            },
            Ok(Event::Empty(e)) => match aux_open(guard, &mut alt, reader.resolver(), &e, true) {
                None => return None,
                Some(AuxOpen::Stop) => break,
                Some(AuxOpen::Skip) => {}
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
                Some(AuxOpen::Skip) => {}
                Some(AuxOpen::Process(id, attrs)) => {
                    push_style_id(&mut defs, &mut capped, &id, &attrs, reader.resolver(), cap);
                }
            },
            Ok(Event::Empty(e)) => match aux_open(guard, &mut alt, reader.resolver(), &e, true) {
                None => return None,
                Some(AuxOpen::Stop) => break,
                Some(AuxOpen::Skip) => {}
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
                    Some(AuxOpen::Skip) => {}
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
                    Some(AuxOpen::Skip) => {}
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
/// The core-properties namespace (docProps/core.xml).
pub(crate) const NS_CORE_PROPS: &str = "http://schemas.openxmlformats.org/package/2006/metadata/core-properties";
/// The Dublin Core Terms namespace (`dcterms:created`, `dcterms:modified`, `dcterms:W3CDTF`).
const NS_DCTERMS: &str = "http://purl.org/dc/terms/";
/// The XML Schema Instance namespace (`xsi:type`).
const NS_XSI: &str = "http://www.w3.org/2001/XMLSchema-instance";
/// Byte cap for a single captured core-property timestamp text value.
const CORE_TIMESTAMP_VALUE_CAP: usize = 256;

/// Which `dcterms:W3CDTF`-typed timestamp element in a core-properties part was observed.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum CoreTimestampKind {
    Created,
    Modified,
}

impl CoreTimestampKind {
    /// Display element name for diagnostics.
    pub(crate) fn elem_name(self) -> &'static str {
        match self {
            Self::Created => "dcterms:created",
            Self::Modified => "dcterms:modified",
        }
    }

    /// Machine-readable path segment (`coreprops/{segment}/{reason}`).
    pub(crate) fn path_segment(self) -> &'static str {
        match self {
            Self::Created => "dcterms-created",
            Self::Modified => "dcterms-modified",
        }
    }
}

/// One `dcterms:created` or `dcterms:modified` element typed `dcterms:W3CDTF` extracted from a
/// core-properties part. Direct character data is captured without whitespace trimming after
/// XML 1.0 §2.11 physical line-ending normalization (`\r\n` and lone `\r` -> `\n`; `&#13;` stays `\r`).
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct CoreTimestamp {
    pub kind: CoreTimestampKind,
    /// Captured UTF-8 direct character data (prefix up to [`CORE_TIMESTAMP_VALUE_CAP`] bytes).
    pub value: String,
    /// True if the normalized direct character data exceeded [`CORE_TIMESTAMP_VALUE_CAP`] bytes.
    pub truncated: bool,
    /// Total UTF-8 byte length of normalized direct character data (saturating).
    pub byte_len: usize,
    /// True iff every normalized direct text byte omitted past [`CORE_TIMESTAMP_VALUE_CAP`] was an ASCII digit.
    pub overflow_all_ascii_digits: bool,
    /// True if the element contained a nested child element (`Start` or `Empty`).
    pub has_child: bool,
    /// True if the element contained an unresolvable general entity reference at any depth.
    pub unresolved_entity: bool,
}

impl CoreTimestamp {
    fn new(kind: CoreTimestampKind) -> Self {
        Self {
            kind,
            value: String::new(),
            truncated: false,
            byte_len: 0,
            overflow_all_ascii_digits: true,
            has_child: false,
            unresolved_entity: false,
        }
    }
}

/// Whether an element identity is the OOXML core-properties root `{NS_CORE_PROPS}coreProperties`.
fn is_core_properties_root(id: &ElemId<'_>) -> bool {
    id.ns == Some(NS_CORE_PROPS.as_bytes()) && id.local == "coreProperties"
}

/// Whether an element identity is a Markup Compatibility wrapper (`mc:AlternateContent`,
/// `mc:Choice`, or `mc:Fallback`) whose unwrapping leaves its children at the enclosing depth.
fn is_mc_wrapper(id: &ElemId<'_>) -> bool {
    id.ns == Some(NS_MC.as_bytes()) && matches!(id.local.as_str(), "AlternateContent" | "Choice" | "Fallback")
}

/// Streaming state for [`parse_coreprops_timestamps`].
struct CorePropsWalk {
    depth: usize,
    roots: usize,
    in_root: bool,
    foreign_root: bool,
    /// Shallowest open non-MC ancestor depth strictly below `cp:coreProperties` (`>= 2`).
    /// While `Some(_)`, an ordinary element separates any descendant from the core root,
    /// so candidates inside skipped `mc:AlternateContent` branches lie outside the direct-child
    /// carrier contract.
    ordinary_ancestor_depth: Option<usize>,
    alt_skipped_created: usize,
    alt_skipped_modified: usize,
    active: Option<CoreTimestamp>,
    active_child_depth: usize,
}

impl CorePropsWalk {
    fn record_alt_skipped(&mut self, kind: CoreTimestampKind) {
        match kind {
            CoreTimestampKind::Created => self.alt_skipped_created = self.alt_skipped_created.saturating_add(1),
            CoreTimestampKind::Modified => self.alt_skipped_modified = self.alt_skipped_modified.saturating_add(1),
        }
    }

    fn on_start(&mut self, e: &BytesStart<'_>, res: &NamespaceResolver, guard: &mut ParseGuard, alt: &mut AltSuppress) -> Option<bool> {
        if self.depth == 0 {
            if self.roots >= 1 {
                return None;
            }
            self.roots += 1;
        }
        self.depth += 1;
        if let Some(ts) = self.active.as_mut() {
            if !guard.enter() {
                return Some(false);
            }
            ts.has_child = true;
            self.active_child_depth += 1;
            return Some(true);
        }
        match aux_open(guard, alt, res, e, false)? {
            AuxOpen::Stop => return Some(false),
            AuxOpen::Skip => {
                if self.depth == 1 {
                    self.foreign_root = true;
                } else if self.in_root && self.ordinary_ancestor_depth.is_none() {
                    let id = resolve_elem(res, e.name());
                    if !is_mc_wrapper(&id) {
                        if let Some(kind) = skipped_alt_core_timestamp_kind(&id, e, res)? {
                            self.record_alt_skipped(kind);
                        }
                        self.ordinary_ancestor_depth = Some(self.depth);
                    }
                }
            }
            AuxOpen::Process(id, attrs) => {
                if self.depth == 1 {
                    self.in_root = is_core_properties_root(&id);
                    self.foreign_root = !self.in_root;
                } else if self.in_root {
                    if self.depth == 2
                        && let Some(kind) = core_timestamp_kind(&id, &attrs, res)
                    {
                        self.active = Some(CoreTimestamp::new(kind));
                    }
                    self.ordinary_ancestor_depth.get_or_insert(self.depth);
                }
            }
        }
        Some(true)
    }

    fn on_empty(
        &mut self,
        e: &BytesStart<'_>,
        res: &NamespaceResolver,
        guard: &mut ParseGuard,
        alt: &mut AltSuppress,
    ) -> Option<(bool, Option<CoreTimestamp>)> {
        if self.depth == 0 {
            if self.roots >= 1 {
                return None;
            }
            self.roots += 1;
        }
        if !guard.enter() {
            return Some((false, None));
        }
        if let Some(ts) = self.active.as_mut() {
            ts.has_child = true;
            guard.leave();
            return Some((true, None));
        }
        let open = aux_open(guard, alt, res, e, true);
        guard.leave();
        match open? {
            AuxOpen::Stop => return Some((false, None)),
            AuxOpen::Skip => {
                if self.depth == 0 {
                    self.foreign_root = true;
                } else if self.in_root && self.ordinary_ancestor_depth.is_none() {
                    let id = resolve_elem(res, e.name());
                    if let Some(kind) = skipped_alt_core_timestamp_kind(&id, e, res)? {
                        self.record_alt_skipped(kind);
                    }
                }
            }
            AuxOpen::Process(id, attrs) => {
                if self.depth == 0 {
                    self.foreign_root = !is_core_properties_root(&id);
                } else if self.depth == 1
                    && self.in_root
                    && let Some(kind) = core_timestamp_kind(&id, &attrs, res)
                {
                    return Some((true, Some(CoreTimestamp::new(kind))));
                }
            }
        }
        Some((true, None))
    }

    fn on_end(&mut self, local: &[u8], guard: &mut ParseGuard, alt: &mut AltSuppress) -> Option<CoreTimestamp> {
        let mut inside_child = false;
        let finished = if self.active.is_some() {
            if self.active_child_depth > 0 {
                self.active_child_depth -= 1;
                inside_child = true;
                None
            } else {
                self.active.take()
            }
        } else {
            None
        };
        if !inside_child {
            alt.close(local);
        }
        guard.leave();
        if self.ordinary_ancestor_depth == Some(self.depth) {
            self.ordinary_ancestor_depth = None;
        }
        self.depth = self.depth.saturating_sub(1);
        if self.depth == 0 {
            self.in_root = false;
            self.ordinary_ancestor_depth = None;
        }
        finished
    }
}

/// Non-fatal coverage loss recorded during [`parse_coreprops_timestamps`].
#[derive(Clone, Copy, Default)]
pub(crate) struct CorePropsLoss {
    pub(crate) capped: bool,
    pub(crate) ns_budget_exhausted: bool,
    pub(crate) doctype_unevaluated: bool,
    pub(crate) foreign_root: bool,
    pub(crate) alt_skipped_created: usize,
    pub(crate) alt_skipped_modified: usize,
}

/// Classification of a prolog `DOCTYPE` declaration in `core.xml`.
#[derive(Clone, Copy, PartialEq, Eq)]
enum CorePropsDoctype {
    Bare,
    Unevaluated,
}

/// Well-formedness and walk state for [`parse_coreprops_timestamps`].
struct CorePropsParseState {
    walk: CorePropsWalk,
    alt: AltSuppress,
    at_start: bool,
    doctype_seen: bool,
    doctype_unevaluated: bool,
    namespace_work: usize,
    ns_budget_exhausted: bool,
}

impl CorePropsParseState {
    fn loss(&self, capped: bool) -> CorePropsLoss {
        CorePropsLoss {
            capped,
            ns_budget_exhausted: self.ns_budget_exhausted,
            doctype_unevaluated: self.doctype_unevaluated,
            foreign_root: self.walk.foreign_root,
            alt_skipped_created: self.walk.alt_skipped_created,
            alt_skipped_modified: self.walk.alt_skipped_modified,
        }
    }

    /// Process one non-EOF XML event. Returns `None` on malformation, `Some((keep_going, finished))` otherwise.
    fn step(
        &mut self,
        event: Event<'_>,
        res: &NamespaceResolver,
        guard: &mut ParseGuard,
        counted: &[u8],
        offset: usize,
    ) -> Option<(bool, Option<CoreTimestamp>)> {
        let result = match event {
            Event::Start(e) => match coreprops_tag_well_formed(&e, res, &mut self.namespace_work) {
                crate::package::OpcAttributesStatus::Valid => (self.walk.on_start(&e, res, guard, &mut self.alt)?, None),
                crate::package::OpcAttributesStatus::Malformed => return None,
                crate::package::OpcAttributesStatus::BudgetExhausted => {
                    self.ns_budget_exhausted = true;
                    (false, None)
                }
            },
            Event::Empty(e) => match coreprops_tag_well_formed(&e, res, &mut self.namespace_work) {
                crate::package::OpcAttributesStatus::Valid => self.walk.on_empty(&e, res, guard, &mut self.alt)?,
                crate::package::OpcAttributesStatus::Malformed => return None,
                crate::package::OpcAttributesStatus::BudgetExhausted => {
                    self.ns_budget_exhausted = true;
                    (false, None)
                }
            },
            Event::End(e) => (true, self.walk.on_end(e.name().local_name().as_ref(), guard, &mut self.alt)),
            Event::Text(e) => {
                check_coreprops_text(&e, self.walk.depth)?;
                append_core_timestamp_bytes(&mut self.walk.active, self.walk.active_child_depth, e.as_ref())?;
                (true, None)
            }
            Event::CData(e) => {
                (self.walk.depth > 0).then_some(())?;
                append_core_timestamp_bytes(&mut self.walk.active, self.walk.active_child_depth, e.as_ref())?;
                (true, None)
            }
            Event::GeneralRef(e) => {
                (self.walk.depth > 0).then_some(())?;
                append_core_timestamp_ref(&mut self.walk.active, self.walk.active_child_depth, &e)?;
                (true, None)
            }
            Event::Comment(e) => ((!e.ends_with(b"-") && !e.windows(2).any(|w| w == b"--")).then_some(true)?, None),
            Event::PI(e) => (coreprops_pi_well_formed(&e).then_some(true)?, None),
            Event::Decl(e) => ((self.at_start && crate::package::opc_xml_decl_valid(&e)).then_some(true)?, None),
            Event::DocType(e) => {
                if self.doctype_seen || self.walk.depth > 0 || self.walk.roots > 0 {
                    return None;
                }
                let kind = classify_coreprops_doctype(counted, offset, e.as_ref())?;
                self.doctype_seen = true;
                if kind == CorePropsDoctype::Unevaluated {
                    self.doctype_unevaluated = true;
                }
                (true, None)
            }
            Event::Eof => (true, None),
        };
        self.at_start = false;
        Some(result)
    }
}

fn classify_coreprops_doctype(counted: &[u8], offset: usize, raw_decl: &[u8]) -> Option<CorePropsDoctype> {
    if !matches!(counted.get(offset..).and_then(|s| s.strip_prefix(b"<!DOCTYPE")), Some([b' ' | b'\t' | b'\r' | b'\n', ..])) {
        return None;
    }
    let decl = std::str::from_utf8(raw_decl).ok()?.trim_matches(xml_space);
    let (name, rest) = match decl.find(|ch| xml_space(ch) || ch == '[') {
        Some(pos) => (&decl[..pos], &decl[pos..]),
        None => (decl, ""),
    };
    if name.is_empty() || !crate::package::valid_element_name(name.as_bytes()) {
        return None;
    }
    let tail = rest.trim_start_matches(xml_space);
    if tail.is_empty() {
        return Some(CorePropsDoctype::Bare);
    }
    let subset_tail = if tail.starts_with('[') {
        tail
    } else {
        let after_ext = strip_coreprops_external_id(tail)?;
        if after_ext.is_empty() {
            return Some(CorePropsDoctype::Unevaluated);
        }
        after_ext
    };
    coreprops_internal_subset_framed(subset_tail).then_some(CorePropsDoctype::Unevaluated)
}

fn is_xml_pubid_char(ch: char) -> bool {
    matches!(
        ch,
        ' ' | '\r'
            | '\n'
            | 'a'..='z'
            | 'A'..='Z'
            | '0'..='9'
            | '-'
            | '\''
            | '('
            | ')'
            | '+'
            | ','
            | '.'
            | '/'
            | ':'
            | '='
            | '?'
            | ';'
            | '!'
            | '*'
            | '#'
            | '@'
            | '$'
            | '_'
            | '%'
    )
}

fn strip_coreprops_external_id(tail: &str) -> Option<&str> {
    let (keyword, rest) = tail.split_once(xml_space)?;
    let rest = rest.trim_start_matches(xml_space);
    let system_part = match keyword {
        "SYSTEM" => rest,
        "PUBLIC" => {
            let (pubid, after_pub) = split_quoted_literal(rest)?;
            if !pubid.chars().all(is_xml_pubid_char) || !after_pub.starts_with(xml_space) {
                return None;
            }
            after_pub.trim_start_matches(xml_space)
        }
        _ => return None,
    };
    let (_, after_sys) = split_quoted_literal(system_part)?;
    Some(after_sys.trim_start_matches(xml_space))
}

fn coreprops_internal_subset_framed(tail: &str) -> bool {
    let Some(mut s) = tail.strip_prefix('[') else {
        return false;
    };
    loop {
        s = s.trim_start_matches(xml_space);
        if let Some(after_close) = s.strip_prefix(']') {
            return after_close.is_empty();
        }
        let Some(next) = step_coreprops_subset_item(s) else {
            return false;
        };
        s = next;
    }
}

fn step_coreprops_subset_item(s: &str) -> Option<&str> {
    if let Some(rest) = s.strip_prefix("<!--") {
        let (body, after) = rest.split_once("-->")?;
        return (!body.ends_with('-') && !body.as_bytes().windows(2).any(|w| w == b"--")).then_some(after);
    }
    if let Some(rest) = s.strip_prefix("<?") {
        let (body, after) = rest.split_once("?>")?;
        let target = body.split_once(xml_space).map_or(body, |(t, _)| t);
        let valid = !target.eq_ignore_ascii_case("xml") && target.as_bytes().iter().all(|&b| b != b':') && craft_xml::is_name(target);
        return valid.then_some(after);
    }
    if let Some(rest) = s.strip_prefix("<!") {
        let end = find_decl_end_strict(rest.as_bytes())?;
        let (keyword, body) = rest.get(..end)?.split_once(xml_space)?;
        if !matches!(keyword, "ENTITY" | "ATTLIST" | "ELEMENT" | "NOTATION") || body.trim_matches(xml_space).is_empty() {
            return None;
        }
        return rest.get(end + 1..);
    }
    if let Some(rest) = s.strip_prefix('%') {
        let (name, after) = rest.split_once(';')?;
        return (!name.is_empty() && craft_xml::is_name(name)).then_some(after);
    }
    None
}

fn find_decl_end_strict(bytes: &[u8]) -> Option<usize> {
    let mut quote: Option<u8> = None;
    for (i, &b) in bytes.iter().enumerate() {
        if let Some(q) = quote {
            if b == q {
                quote = None;
            }
        } else if b == b'"' || b == b'\'' {
            quote = Some(b);
        } else if b == b'<' {
            return None;
        } else if b == b'>' {
            return Some(i);
        }
    }
    None
}

fn coreprops_tag_well_formed(e: &BytesStart<'_>, res: &NamespaceResolver, namespace_work: &mut usize) -> crate::package::OpcAttributesStatus {
    if matches!(crate::xml::resolve_element(res, e.name()).0, ResolveResult::Unknown(_)) || !crate::package::valid_element_name(e.name().as_ref()) {
        return crate::package::OpcAttributesStatus::Malformed;
    }
    crate::package::opc_attributes_valid(res, e, namespace_work)
}

fn check_coreprops_text(e: &quick_xml::events::BytesText<'_>, depth: usize) -> Option<()> {
    if depth == 0 { is_whitespace(e).then_some(()) } else { (!e.as_ref().windows(3).any(|w| w == b"]]>")).then_some(()) }
}

fn coreprops_pi_well_formed(e: &quick_xml::events::BytesPI<'_>) -> bool {
    let target = e.target();
    !target.eq_ignore_ascii_case(b"xml") && target.iter().all(|&b| b != b':') && std::str::from_utf8(target).is_ok_and(craft_xml::is_name)
}

/// Extract `dcterms:created` and `dcterms:modified` elements typed `dcterms:W3CDTF` under
/// `cp:coreProperties` (capped). Raw text is preserved verbatim without trimming.
/// Returns `None` if the XML does not parse or is not XML 1.0 well-formed.
pub(crate) fn parse_coreprops_timestamps(text: &str, cap: usize, guard: &mut ParseGuard) -> Option<(Vec<CoreTimestamp>, CorePropsLoss)> {
    observation_contract! {
        rules: "COREPROP-TIMESTAMP";
        collections: "parser.parse_coreprops_timestamps*1,type.Vec*4";
        scope: "source-local bounded extraction of raw dcterms:W3CDTF element text; no trimming";
        loss: "source unavailable or malformed; unexpected document element; mc:AlternateContent-skipped timestamps; XML event/depth/namespace budget; element count cap; per-value capture cap";
        fallback: "retain completed prefix elements on budget loss; record skipped timestamps under mc:AlternateContent; return per-value truncation and bounded overflow-shape facts so caller abstains/marks Incomplete on unresolved entities first, grades modified with a nested child as an observed nested-child error, grades truncated modified matching a measured overlong shape (G82 300 digits / G86 canonical UTC + 260 digits) as an observed overlong error, and abstains/marks Incomplete on any other truncated value";
        package_loss: "independent";
    }

    if !text.chars().all(craft_xml::is_xml_char) {
        return None;
    }
    let counted_str = reader_counted_str(text);
    counted_str.find('<')?;
    let counted = counted_str.as_bytes();
    let mut reader = XmlReader::new(text);
    let mut buf = Vec::new();
    let mut out: Vec<CoreTimestamp> = Vec::new();
    let mut capped = false;
    let mut state = CorePropsParseState {
        walk: CorePropsWalk {
            depth: 0,
            roots: 0,
            in_root: false,
            foreign_root: false,
            ordinary_ancestor_depth: None,
            alt_skipped_created: 0,
            alt_skipped_modified: 0,
            active: None,
            active_child_depth: 0,
        },
        alt: AltSuppress::new(),
        at_start: true,
        doctype_seen: false,
        doctype_unevaluated: false,
        namespace_work: counted.len().saturating_mul(16),
        ns_budget_exhausted: false,
    };

    loop {
        if !guard.tick() {
            break;
        }
        let offset = reader.buffer_position() as usize;
        let event = match reader.read_event_into(&mut buf) {
            Ok(event) => event,
            // The per-element declaration cap is our reader's limit, not a property of the document.
            Err(quick_xml::Error::Namespace(NamespaceError::TooManyDeclarations(_))) => {
                state.ns_budget_exhausted = true;
                break;
            }
            Err(_) => return None,
        };
        if matches!(event, Event::Eof) {
            return (state.walk.depth == 0 && state.walk.roots == 1).then_some((out, state.loss(capped)));
        }
        let (keep_going, finished) = state.step(event, reader.resolver(), guard, counted, offset)?;
        if let Some(ts) = finished {
            if out.len() >= cap {
                capped = true;
            } else {
                out.push(ts);
            }
        }
        if !keep_going {
            break;
        }
        buf.clear();
    }
    Some((out, state.loss(capped)))
}

/// Append UTF-8 text or CDATA bytes to an active core-property timestamp element, normalizing
/// XML 1.0 §2.11 physical line endings (`\r\n` and lone `\r` -> `\n`) before bounded capture.
/// Each `Event::Text` / `Event::CData` delivered by [`XmlReader`] (`quick-xml` `Reader<&[u8]>`
/// with `allow_dangling_amp = false`) spans a maximal contiguous source run up to `<`, `&`, `]]>`,
/// or EOF, so adjacent bytes of a physical `\r\n` pair cannot straddle two calls.
fn append_core_timestamp_bytes(active: &mut Option<CoreTimestamp>, child_depth: usize, raw: &[u8]) -> Option<()> {
    if let Some(ts) = active.as_mut()
        && child_depth == 0
    {
        let chunk = std::str::from_utf8(raw).ok()?;
        let bytes = chunk.as_bytes();
        let mut pos = 0;
        let mut i = 0;
        while let Some(&b) = bytes.get(i) {
            if b == b'\r' {
                if pos < i {
                    append_bounded_timestamp(ts, chunk.get(pos..i)?);
                }
                append_bounded_timestamp(ts, "\n");
                i += if bytes.get(i + 1) == Some(&b'\n') { 2 } else { 1 };
                pos = i;
            } else {
                i += 1;
            }
        }
        if pos < chunk.len() {
            append_bounded_timestamp(ts, chunk.get(pos..)?);
        }
    }
    Some(())
}

/// Resolve and append a character or predefined XML entity reference inside an active core-property timestamp.
/// Character references are validated everywhere in the document so illegal code points cannot claim completion.
/// Unresolved general entity references are recorded at any nesting depth inside the active timestamp while text
/// capture and byte counting remain restricted to direct text (`child_depth == 0`).
fn append_core_timestamp_ref(active: &mut Option<CoreTimestamp>, child_depth: usize, e: &quick_xml::events::BytesRef<'_>) -> Option<()> {
    match e.resolve_char_ref() {
        Ok(Some(ch)) => {
            if !craft_xml::is_xml_char(ch) {
                return None;
            }
            if let Some(ts) = active.as_mut().filter(|_| child_depth == 0) {
                let mut tmp = [0u8; 4];
                append_bounded_timestamp(ts, ch.encode_utf8(&mut tmp));
            }
        }
        Ok(None) => {
            if let Some(ts) = active.as_mut() {
                let predefined = match e.as_ref() {
                    b"lt" => Some("<"),
                    b"gt" => Some(">"),
                    b"amp" => Some("&"),
                    b"quot" => Some("\""),
                    b"apos" => Some("'"),
                    _ => None,
                };
                match predefined {
                    Some(text) if child_depth == 0 => append_bounded_timestamp(ts, text),
                    Some(_) => {}
                    None => ts.unresolved_entity = true,
                }
            }
        }
        Err(_) => return None,
    }
    Some(())
}

/// Identify a `dcterms:created` or `dcterms:modified` element skipped under `mc:AlternateContent`
/// whose `xsi:type` resolves to `{NS_DCTERMS}W3CDTF`.
/// Returns `None` if reading attributes fails (malformed XML).
fn skipped_alt_core_timestamp_kind(id: &ElemId<'_>, e: &BytesStart<'_>, res: &NamespaceResolver) -> Option<Option<CoreTimestampKind>> {
    if id.ns != Some(NS_DCTERMS.as_bytes()) || !matches!(id.local.as_str(), "created" | "modified") {
        return Some(None);
    }
    let attrs = attrs_of(e)?;
    Some(core_timestamp_kind(id, &attrs, res))
}

/// Match `dcterms:created` or `dcterms:modified` carrying `xsi:type` resolved to `{NS_DCTERMS}W3CDTF`.
fn core_timestamp_kind(id: &ElemId<'_>, attrs: &[Attribute<'_>], res: &NamespaceResolver) -> Option<CoreTimestampKind> {
    if id.ns != Some(NS_DCTERMS.as_bytes()) {
        return None;
    }
    let kind = match id.local.as_str() {
        "created" => CoreTimestampKind::Created,
        "modified" => CoreTimestampKind::Modified,
        _ => return None,
    };
    let xsi_type = attr_ns_value(attrs, res, NS_XSI, b"type")?;
    let qname = xsi_type.operative()?.trim_matches(xml_space);
    if qname.is_empty() {
        return None;
    }
    let (ns, local) = crate::xml::resolve_element(res, QName(qname.as_bytes()));
    if ns_matches(ns, NS_DCTERMS) && local.as_ref() == b"W3CDTF" { Some(kind) } else { None }
}

/// Append `chunk` into `ts` without exceeding [`CORE_TIMESTAMP_VALUE_CAP`] bytes in `ts.value` or
/// splitting a UTF-8 code point, while retaining total UTF-8 byte length and whether every byte
/// omitted past the cap was an ASCII digit.
fn append_bounded_timestamp(ts: &mut CoreTimestamp, chunk: &str) {
    ts.byte_len = ts.byte_len.saturating_add(chunk.len());
    if ts.truncated {
        if !chunk.as_bytes().iter().all(u8::is_ascii_digit) {
            ts.overflow_all_ascii_digits = false;
        }
        return;
    }
    if ts.value.len().saturating_add(chunk.len()) <= CORE_TIMESTAMP_VALUE_CAP {
        ts.value.push_str(chunk);
        return;
    }
    ts.truncated = true;
    let mut split = 0;
    for (idx, ch) in chunk.char_indices() {
        if ts.value.len().saturating_add(idx + ch.len_utf8()) > CORE_TIMESTAMP_VALUE_CAP {
            break;
        }
        split = idx + ch.len_utf8();
    }
    ts.value.push_str(&chunk[..split]);
    if !chunk.as_bytes()[split..].iter().all(u8::is_ascii_digit) {
        ts.overflow_all_ascii_digits = false;
    }
}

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
                    Some(AuxOpen::Skip) => {}
                    Some(AuxOpen::Process(id, attrs)) => handle(&id, &attrs, reader.resolver(), &mut names, &mut capped),
                }
            }
            Ok(Event::Empty(e)) => match aux_open(guard, &mut alt, reader.resolver(), &e, true) {
                None => return None,
                Some(AuxOpen::Stop) => break,
                Some(AuxOpen::Skip) => {}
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
                Some(AuxOpen::Skip) => {}
                Some(AuxOpen::Process(id, attrs)) => {
                    push_attached_schema(&mut out, &mut capped, &id, &attrs, reader.resolver(), cap);
                }
            },
            Ok(Event::Empty(e)) => match aux_open(guard, &mut alt, reader.resolver(), &e, true) {
                None => return None,
                Some(AuxOpen::Stop) => break,
                Some(AuxOpen::Skip) => {}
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
                None | Some(AuxOpen::Skip) => {}
                Some(AuxOpen::Stop) => break,
                Some(AuxOpen::Process(id, attrs)) => {
                    push_custom_xml_schema(&mut out, &mut capped, &id, &attrs, reader.resolver(), cap);
                }
            },
            Ok(Event::Empty(e)) => match aux_open(guard, &mut alt, reader.resolver(), &e, true) {
                None | Some(AuxOpen::Skip) => {}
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
}

/// Parse a commentsExtended part. `None` when it does not parse.
pub(crate) fn parse_comments_extended(text: &str, cap: usize, guard: &mut ParseGuard) -> Option<CommentEx> {
    observation_contract! {
        rules: "COMMENTEX-LINK";
        collections: "parser.parse_comments_extended*1,type.Vec*1";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    let mut reader = XmlReader::new(text);
    let mut buf = Vec::new();
    let mut out = CommentEx::default();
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
                Some(AuxOpen::Skip) => {}
                Some(AuxOpen::Process(id, attrs)) => {
                    push_comment_ex(&mut out, &id, &attrs, reader.resolver(), cap);
                }
            },
            Ok(Event::Empty(e)) => match aux_open(guard, &mut alt, reader.resolver(), &e, true) {
                None => return None,
                Some(AuxOpen::Stop) => break,
                Some(AuxOpen::Skip) => {}
                Some(AuxOpen::Process(id, attrs)) => {
                    push_comment_ex(&mut out, &id, &attrs, reader.resolver(), cap);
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
    Some(out)
}

/// Extract and append a `w15:commentEx` entry with paragraph and parent IDs, respecting capacity.
fn push_comment_ex(out: &mut CommentEx, id: &ElemId, attrs: &[Attribute], res: &NamespaceResolver, cap: usize) {
    observation_contract! {
        rules: "-";
        collections: "field.entries*2";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    if id.local_w(NS_W15)
        && id.local == "commentEx"
        && let Some(para) = attr_ns_legacy(attrs, res, NS_W15, b"paraId")
    {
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
        collections: "parser.parse_comments_ids*1,type.Vec*3";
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
                Some(AuxOpen::Skip) => {}
                Some(AuxOpen::Process(id, attrs)) => {
                    push_comment_id(&mut out, &mut capped, &id, &attrs, reader.resolver(), cap);
                }
            },
            Ok(Event::Empty(e)) => match aux_open(guard, &mut alt, reader.resolver(), &e, true) {
                None => return None,
                Some(AuxOpen::Stop) => break,
                Some(AuxOpen::Skip) => {}
                Some(AuxOpen::Process(id, attrs)) => {
                    push_comment_id(&mut out, &mut capped, &id, &attrs, reader.resolver(), cap);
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

/// Extract and append a `w16cid:commentId/@w16cid:paraId` entry to the list, respecting capacity.
fn push_comment_id(out: &mut Vec<HexId>, capped: &mut bool, id: &ElemId, attrs: &[Attribute], res: &NamespaceResolver, cap: usize) {
    observation_contract! {
        rules: "-";
        collections: "type.Vec*1";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    if id.local_w(NS_W16CID)
        && id.local == "commentId"
        && let Some(v) = attr_ns_legacy(attrs, res, NS_W16CID, b"paraId")
    {
        if out.len() >= cap {
            *capped = true;
        } else {
            out.push(HexId::parse(v));
        }
    }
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
    fn doctype_in_prolog_tracks_reader_stripped_leading_bom() {
        let decl = r#"<?xml version="1.0"?><!DOCTYPE w15:commentsEx [<!ENTITY e "v">]><w15:commentsEx/>"#;
        assert!(matches!(doctype_in_prolog(decl), Some(DoctypeForm::InternalEntity)));
        assert!(matches!(doctype_in_prolog(&format!("\u{feff}{decl}")), Some(DoctypeForm::InternalEntity)));
        assert!(matches!(
            doctype_in_prolog("\u{feff}<!DOCTYPE w15:commentsEx [<!ENTITY e \"v\">]><w15:commentsEx/>"),
            Some(DoctypeForm::InternalEntity)
        ));
        // A triple raw BOM leaves two U+FEFF chars in decoded text; the reader strips only the first.
        assert!(matches!(doctype_in_prolog(&format!("\u{feff}\u{feff}{decl}")), Some(DoctypeForm::InternalEntity)));
        // A non-leading U+FEFF is not stripped by the reader and must stay counted.
        assert!(matches!(
            doctype_in_prolog(" \u{feff}<!DOCTYPE w15:commentsEx [<!ENTITY e \"v\">]><w15:commentsEx/>"),
            Some(DoctypeForm::InternalEntity)
        ));
        // Keyword casing and whitespace checks still apply behind a leading U+FEFF.
        assert!(doctype_in_prolog("\u{feff}<?xml version=\"1.0\"?><!doctype w15:commentsEx [<!ENTITY e \"v\">]><w15:commentsEx/>").is_none());
        assert!(doctype_in_prolog("\u{feff}<!DOCTYPE[<!ENTITY e \"v\">]><w15:commentsEx/>").is_none());
    }

    #[test]
    fn decode_strict_bomless_utf16_aligned_at_zero_only() {
        let to_utf16 = |s: &str, le: bool| -> Vec<u8> { s.encode_utf16().flat_map(|u| if le { u.to_le_bytes() } else { u.to_be_bytes() }).collect() };
        // Retained aligned-at-0 claim (`3C 00` LE / `00 3C` BE): valid XML, CJK-namespaced root,
        // PI-prefixed XML, complete rejected triples, and truncated openers starting with `<` at
        // byte 0 decode strictly as UTF-16, fail strictly on truncation or unpaired surrogates,
        // and recover the valid prefix.
        for xml in [
            "<r/>",
            r#"<雪:coreProperties xmlns:雪="http://schemas.openxmlformats.org/package/2006/metadata/core-properties"/>"#,
            "<?\u{013C}\u{4141}?><r/>",
            "<?\u{3C01}\u{4141}?><r/>",
            "<1>",
            "<1/>",
            "<!>",
            "<a@>",
            "<a<>",
            "<",
            "<!",
            "<?",
            "</",
            "<a",
        ] {
            for le in [true, false] {
                let raw = to_utf16(xml, le);
                assert_eq!(decode_strict(&raw), Ok(xml.to_string()), "at-0 xml={xml:?}, le={le}");
                assert_eq!(decoded_prefix(&raw).as_deref(), Some(xml), "at-0 prefix xml={xml:?}, le={le}");

                let mut truncated = raw.clone();
                truncated.push(0x00);
                assert!(
                    matches!(decode_strict(&truncated), Err(DecodeError::Malformed(msg)) if msg.contains("truncated unit")),
                    "truncated at-0 xml={xml:?}, le={le}"
                );
                assert_eq!(decoded_prefix(&truncated).as_deref(), Some(xml), "truncated prefix xml={xml:?}, le={le}");

                let mut surrogate = raw;
                surrogate.extend_from_slice(&if le { 0xD800u16.to_le_bytes() } else { 0xD800u16.to_be_bytes() });
                assert!(
                    matches!(decode_strict(&surrogate), Err(DecodeError::Malformed(msg)) if msg.contains("unpaired surrogate")),
                    "surrogate at-0 xml={xml:?}, le={le}"
                );
                assert_eq!(decoded_prefix(&surrogate).as_deref(), Some(xml), "surrogate prefix xml={xml:?}, le={le}");
            }
        }
    }

    #[test]
    fn decode_strict_bomless_utf16_leading_whitespace_takes_utf8_fallback() {
        const UTF8_BOM: &[u8] = &[0xEF, 0xBB, 0xBF];
        let to_utf16 = |s: &str, le: bool| -> Vec<u8> { s.encode_utf16().flat_map(|u| if le { u.to_le_bytes() } else { u.to_be_bytes() }).collect() };
        // Accepted limitation under the scope cut: genuine BOM-less UTF-16 with leading XML
        // whitespace is missed and takes the UTF-8 fallback at 0 BOMs (matching 1-BOM UTF-8 on
        // the raw bytes), while BOM-bearing UTF-16 (1/2 BOMs) decodes normally.
        for prefix in [" ", "\t", "\r", "\n", " \t\r\n"] {
            let xml = format!("{prefix}<r/>");
            for le in [true, false] {
                let raw = to_utf16(&xml, le);
                let expected_utf8 = String::from_utf8(raw.clone()).expect("ASCII UTF-16 bytes are valid UTF-8");
                assert_eq!(decode_strict(&raw), Ok(expected_utf8.clone()), "leading-ws fallback prefix={prefix:?}, le={le}");
                assert_eq!(
                    decode_strict(&[UTF8_BOM, &raw].concat()),
                    Ok(expected_utf8.clone()),
                    "leading-ws raw utf8-bom1 prefix={prefix:?}, le={le}"
                );
                assert_eq!(decoded_prefix(&raw).as_deref(), Some(expected_utf8.as_str()), "leading-ws prefix={prefix:?}, le={le}");

                let bom: &[u8] = if le { &[0xFF, 0xFE] } else { &[0xFE, 0xFF] };
                let marked = [bom, &raw].concat();
                assert_eq!(decode_strict(&marked), Ok(xml.clone()), "marked leading-ws prefix={prefix:?}, le={le}");
                let mut truncated = marked.clone();
                truncated.push(0x00);
                assert!(matches!(decode_strict(&truncated), Err(DecodeError::Malformed(_))), "marked trunc prefix={prefix:?}, le={le}");
                assert_eq!(decoded_prefix(&truncated).as_deref(), Some(xml.as_str()), "marked trunc prefix={prefix:?}, le={le}");
                let mut surrogate = marked;
                surrogate.extend_from_slice(&if le { 0xD800u16.to_le_bytes() } else { 0xD800u16.to_be_bytes() });
                assert!(matches!(decode_strict(&surrogate), Err(DecodeError::Malformed(_))), "marked surr prefix={prefix:?}, le={le}");
                assert_eq!(decoded_prefix(&surrogate).as_deref(), Some(xml.as_str()), "marked surr prefix={prefix:?}, le={le}");
            }
        }
        // No-markup whitespace-only BOM-less byte pairs and stray-NUL controls without an at-0
        // `3C 00`/`00 3C` prefix stay on the UTF-8 fallback.
        for ws in [" ", "\t", "\r", "\n", "\r\n\t "] {
            for le in [true, false] {
                let raw = to_utf16(ws, le);
                let expected_utf8 = String::from_utf8(raw.clone()).expect("ASCII UTF-16 bytes are valid UTF-8");
                assert_eq!(decode_strict(&raw), Ok(expected_utf8.clone()), "ws-only fallback ws={ws:?}, le={le}");
                assert_eq!(decoded_prefix(&raw).as_deref(), Some(expected_utf8.as_str()), "ws-only fallback ws={ws:?}, le={le}");
            }
        }
        for (raw, expected) in [
            (&[0x00, b'\n'][..], "\0\n"),
            (&[b'\n', 0x00], "\n\0"),
            (b" \0<r/>", " \0<r/>"),
            (b"\0 <r/>", "\0 <r/>"),
            (&[0x00, 0x00, 0x00, b'<'], "\0\0\0<"),
            (&[0x00, 0x00, b'<', 0x00], "\0\0<\0"),
            (&[0x00, 0x00], "\0\0"),
            (&[b'\n', 0x00, b'a'], "\n\0a"),
            (b"", ""),
        ] {
            assert_eq!(decode_strict(raw), Ok(expected.to_string()), "control={raw:?}");
        }
    }

    #[test]
    fn decode_strict_bomless_utf16_non_at_zero_takes_utf8_fallback() {
        const UTF8_BOM: &[u8] = &[0xEF, 0xBB, 0xBF];
        let to_utf16 = |s: &str, le: bool| -> Vec<u8> { s.encode_utf16().flat_map(|u| if le { u.to_le_bytes() } else { u.to_be_bytes() }).collect() };
        // Under the scope cut, no BOM-less byte pattern past byte 0 may claim UTF-16. Every
        // non-at-0 pre-markup sample (not carrying a recognized BOM signature) takes the UTF-8
        // fallback by construction, matching prepending a UTF-8 BOM to those raw bytes, while
        // BOM-bearing UTF-16 (1/2 BOMs) decodes normally.
        for sample in [
            "\r\n\u{00A0}<!DOCTYPE cp:coreProperties><r/>",
            "\r\n\u{2003}<!DOCTYPE cp:coreProperties><r/>",
            "\u{00A0}<!DOCTYPE cp:coreProperties><r/>",
            "\u{2003}<!DOCTYPE cp:coreProperties><r/>",
            "\u{0100}<!DOCTYPE cp:coreProperties><r/>",
            "\r\n\u{0100}<!DOCTYPE cp:coreProperties><r/>",
            "\u{0100}<r/>",
            "\u{0000}<!DOCTYPE cp:coreProperties><r/>",
            "x<!DOCTYPE cp:coreProperties><r/>",
            "\r\n\u{1F600}<!DOCTYPE cp:coreProperties><r/>",
            "\u{1F600}<!DOCTYPE cp:coreProperties><r/>",
            "\r\n\u{00A0}<r/>",
            "\u{013C}\u{4141}<!DOCTYPE cp:coreProperties><r/>",
            "\u{3C01}\u{4141}<!DOCTYPE cp:coreProperties><r/>",
        ] {
            for le in [true, false] {
                let raw = to_utf16(sample, le);
                let raw_with_utf8_bom = [UTF8_BOM, &raw].concat();
                assert_eq!(decode_strict(&raw), decode_strict(&raw_with_utf8_bom), "bomless fallback sample={sample:?}, le={le}");
                assert_eq!(decoded_prefix(&raw), decoded_prefix(&raw_with_utf8_bom), "bomless prefix sample={sample:?}, le={le}");

                let bom: &[u8] = if le { &[0xFF, 0xFE] } else { &[0xFE, 0xFF] };
                let marked = [bom, &raw].concat();
                assert_eq!(decode_strict(&marked), Ok(sample.to_string()), "marked sample={sample:?}, le={le}");
                assert_eq!(decoded_prefix(&marked).as_deref(), Some(sample), "marked prefix sample={sample:?}, le={le}");
            }
        }
        // Stray-byte and interior-NUL UTF-8 controls stay UTF-8.
        for raw in
            [&b" \0ab<\0"[..], b"\0 ab\0<", b" \0<r>foo<\0/r>", b"<r>a\0</r>b", b"<r>x<\0a\0</r>", b"fo<r>x<\0!\0>", b"\r\n\0<r/>", b"\r\n<\0r/>"]
        {
            let expected = std::str::from_utf8(raw).expect("valid utf8 control");
            assert_eq!(decode_strict(raw), Ok(expected.to_string()), "control={raw:?}");
            assert_eq!(decoded_prefix(raw).as_deref(), Some(expected), "prefix control={raw:?}");
        }
        // BOM-bearing UTF-16 truncation or unpaired surrogate after pre-markup units still fails
        // strictly and recovers the valid prefix.
        for sample in ["\r\n\u{00A0}<r/>", "\u{0100}<!DOCTYPE cp:coreProperties><r/>"] {
            for le in [true, false] {
                let bom: &[u8] = if le { &[0xFF, 0xFE] } else { &[0xFE, 0xFF] };
                let mut trunc = [bom, &to_utf16(sample, le)].concat();
                trunc.push(0x01);
                assert!(
                    matches!(decode_strict(&trunc), Err(DecodeError::Malformed(msg)) if msg.contains("truncated unit")),
                    "marked trunc {sample:?} le={le}"
                );
                assert_eq!(decoded_prefix(&trunc).as_deref(), Some(sample), "marked trunc prefix {sample:?} le={le}");
                let mut surr = [bom, &to_utf16(sample, le)].concat();
                surr.extend_from_slice(&if le { 0xD800u16.to_le_bytes() } else { 0xD800u16.to_be_bytes() });
                assert!(
                    matches!(decode_strict(&surr), Err(DecodeError::Malformed(msg)) if msg.contains("unpaired surrogate")),
                    "marked surr {sample:?} le={le}"
                );
                assert_eq!(decoded_prefix(&surr).as_deref(), Some(sample), "marked surr prefix {sample:?} le={le}");
            }
        }
        // Incomplete post-0 byte sequences stay on the UTF-8 fallback.
        assert_eq!(decode_strict(&[0x0D, 0x00, 0x0A, 0x00, 0x09, 0x00, 0x20, 0x00, 0x3C]), Ok("\r\0\n\0\t\0 \0<".to_string()));
        assert_eq!(decode_strict(&[0x00, 0x0D, 0x00, 0x0A, 0x00, 0x09, 0x00, 0x20, 0x00]), Ok("\0\r\0\n\0\t\0 \0".to_string()));
    }

    #[test]
    fn decode_strict_bomless_fallback_non_at_zero_controls() {
        // Round-8 Finding 1 tripwire shapes and earlier non-at-0 controls all stay on the UTF-8
        // fallback by construction because their first two bytes are neither `3C 00` nor `00 3C`.
        for raw in [
            &b"\0x<\0a\0>\0"[..],
            b"x\0\0<\0a\0>",
            b"\0&amp;<\0a\0>\0",
            b"x\0&amp;y\0<\0a\0>\0",
            b"\0 <\0a\0>\0",
            b" \0<!DOCTYPE r><r/>xx<\0a\0>\0",
            b"\0a\0<r/>",
            "<é><\0a\0>\0</é>".as_bytes(),
            "a<é><\0a\0>\0</é>".as_bytes(),
            "<雪><\0a\0>\0</雪>".as_bytes(),
            "<\u{10000}><\0a\0>\0</\u{10000}>".as_bytes(),
            &[0x00, 0x20, 0x00, 0x3C],
            &[0x20, 0x00, 0x3C, 0x00],
            b"\0 \0<r/>",
            b" \0<1>x<\0a\0>\0",
            b" \0<>xx<\0a\0>\0",
        ] {
            let expected = std::str::from_utf8(raw).expect("valid utf8 control");
            assert_eq!(decode_strict(raw), Ok(expected.to_string()), "control={raw:?}");
            assert_eq!(decoded_prefix(raw).as_deref(), Some(expected), "prefix control={raw:?}");
        }
        // Trailing 0xFF: stays UTF-8, reports invalid UTF-8 at index 26, and recovers the prefix.
        let ff_payload = [b" \0<!DOCTYPE r><r/>xx<\0a\0>\0".as_slice(), &[0xFF]].concat();
        assert!(
            matches!(decode_strict(&ff_payload), Err(DecodeError::Malformed(ref msg)) if msg.contains("invalid UTF-8") && msg.ends_with("index 26")),
            "ff_payload: {:?}",
            decode_strict(&ff_payload)
        );
        assert_eq!(decoded_prefix(&ff_payload).as_deref(), Some(" \0<!DOCTYPE r><r/>xx<\0a\0>\0"));

        // No-markup parts without recognized BOM signatures stay on the UTF-8 fallback at 0 BOMs.
        assert_eq!(decode_strict(&[b'a', 0x00]), Ok("a\0".to_string()));
        assert_eq!(decode_strict(&[0x00, b'a']), Ok("\0a".to_string()));
        assert_eq!(decode_strict(&[0x03, 0x20]), Ok("\x03 ".to_string()));
        assert_eq!(decode_strict(&[0x20, 0x03]), Ok(" \x03".to_string()));
        for (raw, expected_idx) in [(&[0xA0u8, 0x00][..], "index 0"), (&[0x00, 0xA0], "index 1")] {
            assert!(
                matches!(decode_strict(raw), Err(DecodeError::Malformed(msg)) if msg.contains("invalid UTF-8") && msg.ends_with(expected_idx)),
                "raw={raw:?}"
            );
        }
    }

    #[test]
    fn decode_strict_bomless_at_zero_collision_controls() {
        const UTF8_BOM: &[u8] = &[0xEF, 0xBB, 0xBF];
        // Retained at-0 collision probe: raw bytes beginning `3C 00` (`<\0...`) claim UTF-16LE and
        // raw bytes beginning `00 3C` (`\0<...`) claim UTF-16BE at 0 BOMs, whereas prepending a
        // UTF-8 BOM keeps the UTF-8 reading.
        for (raw, expected_bom0, expected_bom1) in
            [(&[0x3Cu8, 0x00][..], "<", "<\0"), (&[0x00, 0x3C], "<", "\0<"), (b"<\0a/>x", "<\u{2F61}\u{783E}", "<\0a/>x")]
        {
            assert_eq!(decode_strict(raw), Ok(expected_bom0.to_string()), "at-0 bom0 {raw:?}");
            assert_eq!(decode_strict(&[UTF8_BOM, raw].concat()), Ok(expected_bom1.to_string()), "at-0 bom1 {raw:?}");
        }
        for (raw, expected_bom1) in [
            (&b"<\0r/>"[..], "<\0r/>"),
            (b"\0<1/>", "\0<1/>"),
            (b"\0<\0a\0<r/>", "\0<\0a\0<r/>"),
            (b"\0<!DOCTYPE cp:coreProperties><r/>", "\0<!DOCTYPE cp:coreProperties><r/>"),
        ] {
            assert!(
                matches!(decode_strict(raw), Err(DecodeError::Malformed(msg)) if msg.contains("truncated unit")),
                "odd-length at-0 {raw:?} fails UTF-16 truncation"
            );
            assert_eq!(decode_strict(&[UTF8_BOM, raw].concat()), Ok(expected_bom1.to_string()), "at-0 bom1 {raw:?}");
        }
        assert!(
            matches!(decode_strict(b"\0<!DOCTYPE cp:coreProperties><r/> "), Ok(s) if s.starts_with('<') && !s.contains('\0')),
            "even-length 34-byte 00 3C payload is claimed BE and drops NUL"
        );
        // Delta-7 Finding 3 (m3): `b"<\0\0\0"` still decodes a NUL under the LE claim, `b"<\0p:x/> "`
        // loses both `p:x` and NUL, and declaration handling preempts odd-length UTF-16 truncation
        // to `Unsupported("windows-1252")` on 99-byte unmarked LE/BE + `0x78`.
        assert_eq!(decode_strict(b"<\0\0\0"), Ok("<\0".to_string()));
        assert_eq!(decode_strict(&[UTF8_BOM, b"<\0\0\0"].concat()), Ok("<\0\0\0".to_string()));
        assert!(matches!(decode_strict(b"<\0p:x/> "), Ok(s) if s.starts_with('<') && !s.contains('\0')));
        let unsup = r#"<?xml version="1.0" encoding="windows-1252"?><r/>"#;
        for (label, mut raw) in [
            ("LE+0x78", unsup.encode_utf16().flat_map(u16::to_le_bytes).collect::<Vec<u8>>()),
            ("BE+0x78", unsup.encode_utf16().flat_map(u16::to_be_bytes).collect::<Vec<u8>>()),
        ] {
            raw.push(0x78);
            assert_eq!(raw.len(), 99, "{label} length");
            assert_eq!(decode_strict(&raw), Err(DecodeError::Unsupported("windows-1252".to_string())), "m3 decl preemption {label}");
            assert!(decode_strict(&[UTF8_BOM, &raw].concat()).is_ok(), "m3 UTF-8 BOM control decodes with NULs {label}");
        }
    }

    #[test]
    fn decode_strict_bom_signature_preemption_controls() {
        const UTF8_BOM: &[u8] = &[0xEF, 0xBB, 0xBF];
        // Finding 6 + delta-7 Finding 2 (M2) signature preemption: BOM signatures run before
        // inference and are unchanged.
        let ef_bb_bf_a0 = [0xEFu8, 0xBB, 0xBF, 0xA0];
        for (extra, expected_idx) in [(0usize, "index 0"), (1, "index 0"), (2, "index 3")] {
            let raw = [UTF8_BOM.repeat(extra), ef_bb_bf_a0.to_vec()].concat();
            assert!(matches!(decode_strict(&raw), Err(DecodeError::Malformed(msg)) if msg.ends_with(expected_idx)), "EFBBBF A0 +{extra}");
        }
        let ef_bb_bf_20 = [0xEFu8, 0xBB, 0xBF, 0x20];
        assert_eq!(decode_strict(&ef_bb_bf_20), Ok(" ".to_string()));
        assert_eq!(decode_strict(&[UTF8_BOM, &ef_bb_bf_20].concat()), Ok("\u{feff} ".to_string()));
        assert_eq!(decode_strict(&[UTF8_BOM, UTF8_BOM, &ef_bb_bf_20].concat()), Ok("\u{feff}\u{feff} ".to_string()));
        // Lone U+FFFE in LE (`FE FF`) and BE (`FF FE`) reads as an empty opposite-order BOM.
        for bom_bytes in [[0xFEu8, 0xFF], [0xFF, 0xFE]] {
            assert_eq!(decode_strict(&bom_bytes), Ok(String::new()));
            assert!(matches!(decode_strict(&[UTF8_BOM, &bom_bytes].concat()), Err(DecodeError::Malformed(msg)) if msg.ends_with("index 0")));
        }
        // M2: prepended `EF BB BF` before an ASCII root (even byte length) or `U+FFFE` before a
        // byte-swapped ASCII root selects a clean document in the matching unmarked UTF-16 order.
        let clean = "<r/>";
        let sig_bytes = [UTF8_BOM, b" ", clean.as_bytes()].concat(); // 8 bytes -> even
        let be_units: Vec<u16> = sig_bytes.as_chunks::<2>().0.iter().map(|&p| u16::from_be_bytes(p)).collect();
        let be_logical = String::from_utf16(&be_units).expect("valid BMP");
        assert!(be_logical.starts_with("\u{EFBB}\u{BF20}"));
        let be_raw: Vec<u8> = be_logical.encode_utf16().flat_map(u16::to_be_bytes).collect();
        assert_eq!(decode_strict(&be_raw), Ok(" <r/>".to_string()));
        let swapped: String = String::from_utf16(&clean.encode_utf16().map(u16::swap_bytes).collect::<Vec<_>>()).expect("valid BMP");
        let fffe_swapped = format!("\u{FFFE}{swapped}");
        let le_raw: Vec<u8> = fffe_swapped.encode_utf16().flat_map(u16::to_le_bytes).collect();
        let be_raw_fffe: Vec<u8> = fffe_swapped.encode_utf16().flat_map(u16::to_be_bytes).collect();
        assert_eq!(decode_strict(&le_raw), Ok(clean.to_string()));
        assert_eq!(decode_strict(&be_raw_fffe), Ok(clean.to_string()));
    }

    #[test]
    fn scan_part_no_markup_events_agree_across_bom_multiplicity() {
        // R3 / F4: reconcile-by-construction — no-markup parts (including Finding 6 signature
        // preemption shapes) spend 0 general scanner events and 0 coreprops timestamp guard ticks
        // across all 9 encoding x BOM variants (and 3-BOM controls), matching undecoded forms.
        let encode_variants = |s: &str, bom_count: usize| -> [(&'static str, Vec<u8>); 3] {
            let utf8 = [0xEFu8, 0xBB, 0xBF].repeat(bom_count).into_iter().chain(s.bytes()).collect();
            let utf16_le = [0xFFu8, 0xFE].repeat(bom_count).into_iter().chain(s.encode_utf16().flat_map(u16::to_le_bytes)).collect();
            let utf16_be = [0xFEu8, 0xFF].repeat(bom_count).into_iter().chain(s.encode_utf16().flat_map(u16::to_be_bytes)).collect();
            [("utf8", utf8), ("utf16le", utf16_le), ("utf16be", utf16_be)]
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
            "&amp;",
            " &amp;",
        ] {
            for bom_count in 0..=3 {
                for (enc, raw) in encode_variants(sample, bom_count) {
                    let (events_spent, guard_events) = match decode_strict(&raw) {
                        Ok(text) => {
                            let mut acc = Acc::with_limits(crate::Limits::default());
                            let scanned = scan_part("docProps/core.xml", &text, PartRole::Unknown, &mut acc);
                            assert!(scanned.malformed.is_some(), "sample={sample:?} ({enc}, bom={bom_count})");
                            assert!(expand_content_entities(&text).is_none(), "sample={sample:?} ({enc}, bom={bom_count})");
                            let mut guard = ParseGuard::new(crate::Limits::default().events, crate::Limits::default().depth);
                            assert!(parse_coreprops_timestamps(&text, 16, &mut guard).is_none(), "sample={sample:?} ({enc}, bom={bom_count})");
                            (scanned.events_spent, guard.events())
                        }
                        Err(DecodeError::Malformed(_)) => (0, 0),
                        Err(other) => panic!("unexpected decode error {other:?} on sample={sample:?} ({enc}, bom={bom_count})"),
                    };
                    assert_eq!(events_spent, 0, "scan_part events mismatch on sample={sample:?} ({enc}, bom={bom_count})");
                    assert_eq!(guard_events, 0, "coreprops guard events mismatch on sample={sample:?} ({enc}, bom={bom_count})");
                }
            }
        }
        // Finding 3 `<1>` at byte 0: spends 2 general scanner events identically across all 9 forms.
        for bom_count in 0..=2 {
            for (enc, raw) in encode_variants("<1>", bom_count) {
                let text = decode_strict(&raw).unwrap_or_else(|e| panic!("<1> ({enc}, bom={bom_count}): {e:?}"));
                let mut acc = Acc::with_limits(crate::Limits::default());
                let scanned = scan_part("docProps/core.xml", &text, PartRole::Unknown, &mut acc);
                assert_eq!(scanned.events_spent, 2, "<1> scan_part events ({enc}, bom={bom_count})");
            }
        }
    }

    #[test]
    fn scan_part_r9_m1_raw_fallback_and_u413c_counters() {
        // Delta-7 Finding 1 (M1): raw UTF-8 fallback can parse a valid document at 0 BOMs (8 scan
        // events and 8 timestamp ticks vs 0/0 on marked UTF-16 forms), and lone U+413C introduces
        // raw `<` (`<A` / `A<`) so its unmarked UTF-16 forms spend non-zero scanner events.
        let encode_variants = |s: &str, bom_count: usize| -> [(&'static str, Vec<u8>); 3] {
            let utf8 = [0xEFu8, 0xBB, 0xBF].repeat(bom_count).into_iter().chain(s.bytes()).collect();
            let utf16_le = [0xFFu8, 0xFE].repeat(bom_count).into_iter().chain(s.encode_utf16().flat_map(u16::to_le_bytes)).collect();
            let utf16_be = [0xFEu8, 0xFF].repeat(bom_count).into_iter().chain(s.encode_utf16().flat_map(u16::to_be_bytes)).collect();
            [("utf8", utf8), ("utf16le", utf16_le), ("utf16be", utf16_be)]
        };
        let clean_core = concat!(
            r#"<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" "#,
            r#"xmlns:dcterms="http://purl.org/dc/terms/" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">"#,
            r#"<dcterms:modified xsi:type="dcterms:W3CDTF">2026-12-02T15:04:05Z</dcterms:modified>"#,
            r#"</cp:coreProperties>"#,
        );
        let padded = format!("  {clean_core} ").into_bytes();
        assert_eq!(padded.len(), 304);
        for (target_enc, units) in [
            ("utf16le", padded.as_chunks::<2>().0.iter().map(|&p| u16::from_le_bytes(p)).collect::<Vec<u16>>()),
            ("utf16be", padded.as_chunks::<2>().0.iter().map(|&p| u16::from_be_bytes(p)).collect::<Vec<u16>>()),
        ] {
            let logical = String::from_utf16(&units).expect("valid BMP");
            assert!(logical.starts_with('\u{2020}'));
            for bom_count in 0..=2 {
                let raw = encode_variants(&logical, bom_count).into_iter().find(|(e, _)| *e == target_enc).unwrap().1;
                let text = decode_strict(&raw).expect("valid text");
                let mut acc = Acc::with_limits(crate::Limits::default());
                let scanned = scan_part("docProps/core.xml", &text, PartRole::Unknown, &mut acc);
                let mut guard = ParseGuard::new(crate::Limits::default().events, crate::Limits::default().depth);
                let parsed = parse_coreprops_timestamps(&text, 16, &mut guard);
                let expected = if bom_count == 0 { 8 } else { 0 };
                assert_eq!(scanned.events_spent, expected, "M1 {target_enc} bom={bom_count} scan events");
                assert_eq!(guard.events(), expected, "M1 {target_enc} bom={bom_count} timestamp ticks");
                assert_eq!(parsed.is_some(), bom_count == 0, "M1 {target_enc} bom={bom_count} timestamps");
            }
        }
        for bom_count in 0..=2 {
            for (enc, raw) in encode_variants("\u{413C}", bom_count) {
                let text = decode_strict(&raw).expect("valid text");
                let mut acc = Acc::with_limits(crate::Limits::default());
                let scanned = scan_part("docProps/core.xml", &text, PartRole::Unknown, &mut acc);
                assert_eq!(scanned.events_spent > 0, bom_count == 0 && enc != "utf8", "M1 lone U+413C ({enc}, bom={bom_count})");
            }
        }
    }

    #[test]
    fn decode_strict_anchors_xml_declaration_and_scan_bound_across_bom_multiplicity() {
        const UTF8_BOM: &[u8] = &[0xEF, 0xBB, 0xBF];
        let encode_variants = |xml: &str, bom_count: usize| -> [(&'static str, Vec<u8>); 3] {
            let utf8 = UTF8_BOM.repeat(bom_count).into_iter().chain(xml.bytes()).collect();
            let utf16_le = [0xFFu8, 0xFE].repeat(bom_count).into_iter().chain(xml.encode_utf16().flat_map(u16::to_le_bytes)).collect();
            let utf16_be = [0xFEu8, 0xFF].repeat(bom_count).into_iter().chain(xml.encode_utf16().flat_map(u16::to_be_bytes)).collect();
            [("utf8", utf8), ("utf16le", utf16_le), ("utf16be", utf16_be)]
        };

        // Processing instructions, comments, non-XML whitespace after `<?xml`, and non-`encoding`
        // pseudo-attributes starting at byte 0 are never mistaken for an unsupported encoding decl
        // across all 9 encoding x BOM variants.
        let at_zero_decodable_shapes = [
            "<?xml-model href='a.rng' encoding='windows-1252'?><r/>".to_string(),
            "<?xml\u{000C}version=\"1.0\" encoding=\"windows-1252\"?><r/>".to_string(),
            "<?xml\u{00A0}version=\"1.0\" encoding=\"windows-1252\"?><r/>".to_string(),
            "<?xml version=\"1.0\" myencoding=\"windows-1252\"?><r/>".to_string(),
            "<?xml version=\"encoding='windows-1252'\"?><r/>".to_string(),
            "<?xml version=\"1.0\" encoding=\"UTF-16\"?><r/>".to_string(),
            format!("<!-- <?xml {} --><r/>", " ".repeat(DECLARATION_SCAN_BOUND)),
            format!("<?xml-model {}?><r/>", " ".repeat(DECLARATION_SCAN_BOUND)),
        ];
        for xml in &at_zero_decodable_shapes {
            for bom_count in 0..=2 {
                let expected = if bom_count == 2 { format!("\u{feff}{xml}") } else { xml.clone() };
                for (enc, bytes) in encode_variants(xml, bom_count) {
                    assert_eq!(decode_strict(&bytes), Ok(expected.clone()), "decodable at-0 ({enc}, bom={bom_count}) len={}", xml.len());
                }
            }
        }
        // Leading-whitespace shapes: UTF-8 (0/1/2) and BOM-bearing UTF-16 (1/2) decode identically,
        // while BOM-less UTF-16 (0) takes the UTF-8 fallback under the scope cut.
        let leading_ws_shapes = [
            "\n<?xml-model href='a.rng' encoding='windows-1252'?><r/>",
            "\r\n<?xml-model href=\"a.rng\" encoding=\"windows-1252\"?><r/>",
            "\n<?xml version=\"1.0\" encoding=\"windows-1252\"?><r/>",
        ];
        for xml in leading_ws_shapes {
            for bom_count in 0..=2 {
                let expected = if bom_count == 2 { format!("\u{feff}{xml}") } else { xml.to_string() };
                for (enc, bytes) in encode_variants(xml, bom_count) {
                    if bom_count == 0 && enc != "utf8" {
                        assert_eq!(decode_strict(&bytes), decode_strict(&[UTF8_BOM, &bytes].concat()), "leading-ws fallback ({enc}, bom=0)");
                    } else {
                        assert_eq!(decode_strict(&bytes), Ok(expected.clone()), "decodable leading-ws ({enc}, bom={bom_count})");
                    }
                }
            }
        }

        // Real unsupported encoding declaration at start rejects identically across all 9 variants,
        // while 3 BOMs place a U+FEFF before `<?xml` so all 3 encodings decode instead.
        let unsupported = r#"<?xml version="1.0" encoding="windows-1252"?><r/>"#;
        for bom_count in 0..=2 {
            for (enc, bytes) in encode_variants(unsupported, bom_count) {
                assert_eq!(decode_strict(&bytes), Err(DecodeError::Unsupported("windows-1252".to_string())), "unsupported ({enc}, bom={bom_count})");
            }
        }
        for (enc, bytes) in encode_variants(unsupported, 3) {
            assert_eq!(decode_strict(&bytes), Ok(format!("\u{feff}\u{feff}{unsupported}")), "unsupported bom=3 ({enc})");
        }

        // DECLARATION_SCAN_BOUND applies identically in counted UTF-8 bytes across ASCII, 3-byte
        // BMP (`\u{20AC}`), and 4-byte surrogate-pair (`\u{1F600}`) characters at 0/1/2 BOMs.
        let bound_pairs = [
            (
                "ascii exact/over",
                format!("<?xml version='1.0' {}?><r/>", " ".repeat(DECLARATION_SCAN_BOUND - 22)),
                format!("<?xml version='1.0' {}?><r/>", " ".repeat(DECLARATION_SCAN_BOUND - 21)),
            ),
            (
                "3-byte BMP exact/over",
                format!("<?xml version='1.0' {}?><r/>", "\u{20AC}".repeat((DECLARATION_SCAN_BOUND - 22) / 3)),
                format!("<?xml version='1.0' {} ?><r/>", "\u{20AC}".repeat((DECLARATION_SCAN_BOUND - 22) / 3)),
            ),
            (
                "4-byte surrogate-pair exact/over",
                format!("<?xml version='1.0' {}  ?><r/>", "\u{1F600}".repeat((DECLARATION_SCAN_BOUND - 24) / 4)),
                format!("<?xml version='1.0' {}   ?><r/>", "\u{1F600}".repeat((DECLARATION_SCAN_BOUND - 24) / 4)),
            ),
        ];
        for (label, exact, over) in &bound_pairs {
            assert_eq!(exact.len() - "<r/>".len(), DECLARATION_SCAN_BOUND, "{label} exact length");
            assert_eq!(over.len() - "<r/>".len(), DECLARATION_SCAN_BOUND + 1, "{label} over length");
            for bom_count in 0..=2 {
                let expected = if bom_count == 2 { format!("\u{feff}{exact}") } else { exact.clone() };
                for (enc, bytes) in encode_variants(exact, bom_count) {
                    assert_eq!(decode_strict(&bytes), Ok(expected.clone()), "{label} exact ({enc}, bom={bom_count})");
                }
                for (enc, bytes) in encode_variants(over, bom_count) {
                    assert_eq!(decode_strict(&bytes), Err(DecodeError::IncompleteDeclaration), "{label} over ({enc}, bom={bom_count})");
                }
            }
        }
    }

    #[test]
    fn decode_strict_reports_invalid_utf8_index_against_counted_prefix() {
        const UTF8_BOM: &[u8] = &[0xEF, 0xBB, 0xBF];
        for (payload, expected_index) in [
            ([b"\r\n<!DOCTYPE cp:coreProperties>".as_slice(), &[0xFF]].concat(), 30usize),
            ([b"\r\n<!DOCTYPE cp:coreProperties>".as_slice(), &[0xC3]].concat(), 30usize),
            (vec![0xFF], 0usize),
        ] {
            let bom0 = decode_strict(&payload);
            let bom1 = decode_strict(&[UTF8_BOM, &payload].concat());
            let bom2 = decode_strict(&[UTF8_BOM, UTF8_BOM, &payload].concat());
            let Err(DecodeError::Malformed(msg0)) = &bom0 else {
                panic!("expected Malformed for bom=0: {bom0:?}");
            };
            assert!(msg0.ends_with(&format!("index {expected_index}")), "msg0={msg0}");
            assert_eq!(bom1, bom0, "bom=1 must match bom=0");
            assert_eq!(bom2, bom0, "bom=2 must match bom=0");

            // Three BOMs retain the 3rd BOM (3 bytes) as counted content before the payload.
            let bom3 = decode_strict(&[UTF8_BOM, UTF8_BOM, UTF8_BOM, &payload].concat());
            let Err(DecodeError::Malformed(msg3)) = &bom3 else {
                panic!("expected Malformed for bom=3: {bom3:?}");
            };
            assert!(msg3.ends_with(&format!("index {}", expected_index + 3)), "msg3={msg3}");
        }
    }

    #[test]
    fn doctype_envelope_requires_a_single_name_header() {
        let recognized = |decl: &str| {
            let text = format!("<!DOCTYPE{decl}><w:document/>");
            doctype_envelope_recognized(&text, decl.as_bytes())
        };
        // One root name, with or without an external identifier, then the subset.
        assert!(recognized(r#" w:document [<!ENTITY n "urn:other">]"#));
        assert!(recognized(r#" w:document SYSTEM "urn:sys" [<!ENTITY n "urn:other">]"#));
        assert!(recognized(r#" w:document PUBLIC "-//X//DTD//EN" "urn:sys" [<!ENTITY n "urn:other">]"#));
        // No name, a non-name, or junk after the name is not the declared envelope.
        assert!(!recognized(r#" [<!ENTITY n "urn:other">]"#));
        assert!(!recognized(r#" 123 [<!ENTITY n "urn:other">]"#));
        assert!(!recognized(r#" w:document extra [<!ENTITY n "urn:other">]"#));
    }

    #[test]
    fn doctype_envelope_requires_a_recognized_subset_close() {
        // The second declaration opens a bracket that never closes, so the scan
        // reaches the end of the declaration without testing any suffix.
        let decl = r#" w:document [<!ENTITY n "urn:other"><!ENTITY [ "x">] extra"#;
        let text = format!("<!DOCTYPE{decl}><w:document/>");
        assert!(!doctype_envelope_recognized(&text, decl.as_bytes()));
    }

    #[test]
    fn deliberately_expand_ignorable_entities_bounds_entity_expansion() {
        let mut decls = BTreeMap::new();
        decls.insert("big".to_string(), "x".repeat(9000));
        decls.insert("small".to_string(), "begin".to_string());
        // A replacement past the 8 KiB output bound yields no value.
        assert_eq!(deliberately_expand_ignorable_entities(b"&big;", &decls), None);
        // A short replacement is delivered verbatim, as are predefined and
        // character references.
        assert_eq!(deliberately_expand_ignorable_entities(b"&small;", &decls).as_deref(), Some("begin"));
        assert_eq!(deliberately_expand_ignorable_entities(b"a&amp;b&#33;", &decls).as_deref(), Some("a&b!"));
        // A replacement containing markup is not plain text and yields no value.
        decls.insert("markup".to_string(), "<w:p/>".to_string());
        assert_eq!(deliberately_expand_ignorable_entities(b"&markup;", &decls), None);
    }

    #[test]
    fn deliberately_expand_ignorable_entities_checks_the_bound_before_copying() {
        let mut decls = BTreeMap::new();
        decls.insert("exact".to_string(), "x".repeat(8192));
        decls.insert("over".to_string(), "x".repeat(8193));
        // Exactly at the bound the replacement is delivered; one byte over, no value.
        assert_eq!(deliberately_expand_ignorable_entities(b"&exact;", &decls).map(|v| v.len()), Some(8192));
        assert_eq!(deliberately_expand_ignorable_entities(b"&over;", &decls), None);
        // A preceding literal counts toward the same bound.
        assert_eq!(deliberately_expand_ignorable_entities(b"a&exact;", &decls), None);

        // The return value cannot distinguish a guard that runs before the
        // copy from one that copies and only then rejects: both return
        // None. The pin is therefore the
        // codebase's timing idiom: with an 8 MiB replacement, a
        // copy-then-reject path moves 32 GiB over 4,000 calls, while the
        // pre-copy guard returns immediately.
        decls.insert("huge".to_string(), "x".repeat(8 * 1024 * 1024));
        let start = std::time::Instant::now();
        for _ in 0..4_000 {
            assert_eq!(deliberately_expand_ignorable_entities(b"&huge;", &decls), None);
        }
        assert!(
            start.elapsed() < std::time::Duration::from_millis(200),
            "oversized replacements were copied before rejection: {:?}",
            start.elapsed()
        );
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
    fn expand_content_entities_slices_from_counted_view_with_leading_bom() {
        let rel = r#"<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/hyperlink" Target="https://example.com" TargetMode="External"/>"#;
        let doctype = format!(r#"<!DOCTYPE Relationships [<!ENTITY r '{rel}'>]>"#);
        let body = r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">&r;</Relationships>"#;
        let expected_body = format!(r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">{rel}</Relationships>"#);

        // Prolog shapes before DOCTYPE: none, XML declaration, comment + LF, and a PI whose
        // multi-byte UTF-8 character (`…`, 3 bytes) sits 2 bytes before `start` so raw-text
        // slicing against `buffer_position()` lands mid-codepoint on a 2-BOM part.
        for (label, prolog) in [
            ("bare doctype", ""),
            ("xml decl", r#"<?xml version="1.0" encoding="UTF-8"?>"#),
            ("comment and lf", "\n<!-- prolog -->"),
            ("multibyte pi", "<?pi \u{2026}?>"),
        ] {
            let plain = format!("{prolog}{doctype}{body}");
            let expected = format!("{prolog}{expected_body}");
            assert_eq!(expand_content_entities(&plain).as_deref(), Some(expected.as_str()), "{label} plain");
            let with_bom = format!("\u{feff}{plain}");
            assert_eq!(expand_content_entities(&with_bom).as_deref(), Some(expected.as_str()), "{label} leading U+FEFF");
            // Two leading U+FEFF chars (3 raw BOMs) leave a non-whitespace U+FEFF before DOCTYPE;
            // returning None keeps parse_rels from silently stripping the remaining U+FEFF.
            let with_two_boms = format!("\u{feff}\u{feff}{plain}");
            assert_eq!(expand_content_entities(&with_two_boms), None, "{label} double leading U+FEFF");
        }
        // A literal U+FEFF immediately after a bare DOCTYPE also must not be handed back as a
        // leading U+FEFF that parse_rels would silently strip as a BOM.
        assert_eq!(expand_content_entities(&format!("{doctype}\u{feff}{body}")), None);
    }

    #[test]
    fn expand_content_entities_budget_ignores_reader_stripped_leading_bom() {
        let rel = r#"<Relationship Id="rImg" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="../media/note.png"/>"#;
        let payload = " ".repeat(1060);
        let doctype = format!(r#"<!DOCTYPE Relationships [<!ENTITY a "{payload}"><!ENTITY r '{rel}'>]>"#);
        let refs = "&a;".repeat(5);

        for (label, prolog) in [("bare", ""), ("xml decl", r#"<?xml version="1.0" encoding="UTF-8"?>"#), ("leading lf", "\n")] {
            let make_xml = |pad_body: usize| {
                let pad = " ".repeat(pad_body);
                format!(
                    r#"{prolog}{doctype}<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">{pad}{refs}&r;</Relationships>"#
                )
            };
            // Exact counted-view work margin at pad_body=0:
            // W_0 = start + S + 2*5*payload.len() + 2*rel.len(); work_limit_0 = 2*L + 8192.
            // Each byte of pad_body increases S by 1, W_0 by 1, and work_limit_0 by 2,
            // decreasing (W_0 - work_limit_0) by exactly 1.
            let zero_pad = make_xml(0);
            let work_limit_at_zero = zero_pad.len() * 2 + 8192;
            let body_len_at_zero = zero_pad.len() - prolog.len() - doctype.len();
            let work_done_at_zero = prolog.len() + body_len_at_zero + 2 * 5 * payload.len() + 2 * rel.len();
            let margin_at_zero = isize::try_from(work_done_at_zero).unwrap() - isize::try_from(work_limit_at_zero).unwrap();
            assert!(margin_at_zero >= 7, "{label}: margin_at_zero={margin_at_zero}");

            // Check exact boundary (delta = 0: within budget) and delta = +1..=+7 (over budget,
            // spanning both the +3 net slack at base and the full +6 raw text.len() budget drift).
            for delta in [-1isize, 0, 1, 2, 3, 4, 5, 6, 7] {
                let pad_body = usize::try_from(margin_at_zero - delta).unwrap();
                let xml = make_xml(pad_body);
                let plain = expand_content_entities(&xml);
                let bom2 = expand_content_entities(&format!("\u{feff}{xml}"));
                assert_eq!(plain.is_some(), delta <= 0, "{label} delta={delta} plain");
                assert_eq!(bom2, plain, "{label} delta={delta} leading U+FEFF must match plain");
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
    fn unchecked_entity_replacement_withholds_extra_field_end() {
        // Entity supplies begin, visible markup supplies end -> no FLD-UNBALANCED, verdict Incomplete.
        let mut acc = Acc::with_limits(crate::Limits::default());
        let balanced_via_entity = r#"<?xml version="1.0" encoding="UTF-8"?><!DOCTYPE w:document [<!ENTITY b "<w:fldChar w:fldCharType='begin'/>">]><w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p><w:r>&b;<w:fldChar w:fldCharType="end"/></w:r></w:p></w:body></w:document>"#;
        let _ = scan_part("word/document.xml", balanced_via_entity, PartRole::Main, &mut acc);
        let report = acc.finish();
        assert_eq!(report.verdict, crate::Verdict::Incomplete, "{report:?}");
        assert!(!report.findings.iter().any(|f| f.rule == "FLD-UNBALANCED"), "{report:?}");

        // Extra end BEFORE unchecked replacement is also withheld once #8850 makes a later
        // noncanonical w:fldCharType suppress extra ends for the whole part (#8911): the unexpanded
        // entity could hold such a marker.
        let mut acc2 = Acc::with_limits(crate::Limits::default());
        let earlier_and_later = r#"<?xml version="1.0" encoding="UTF-8"?><!DOCTYPE w:document [<!ENTITY nc "<w:fldChar w:fldCharType='Begin'/>">]><w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p><w:r><w:fldChar w:fldCharType="end"/>&nc;<w:fldChar w:fldCharType="end"/></w:r></w:p></w:body></w:document>"#;
        let _ = scan_part("word/document.xml", earlier_and_later, PartRole::Main, &mut acc2);
        let report2 = acc2.finish();
        assert_eq!(report2.verdict, crate::Verdict::Incomplete, "{report2:?}");
        assert!(!report2.findings.iter().any(|f| f.rule == "FLD-UNBALANCED"), "{report2:?}");
        assert!(
            report2.coverage_notes.iter().any(|n| n.contains("replacement text")),
            "expected unchecked entity coverage note: {:?}",
            report2.coverage_notes
        );
    }

    #[test]
    fn attribute_unchecked_entity_replacement_keeps_extra_field_end_and_syntax_incomplete() {
        // Attribute-only UncheckedReplacement leaves `syntax_complete` and `facts_complete` false,
        // but does not set `fld_state_unknown`, so a directly observed extra `w:fldChar end` still
        // reports `FLD-UNBALANCED` (#8911).
        let mut acc = Acc::with_limits(crate::Limits::default());
        let attr_alias = r#"<?xml version="1.0" encoding="UTF-8"?><!DOCTYPE w:document [<!ENTITY a "00000001"><!ENTITY alias "&a;">]><w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p w:rsidR="&alias;"><w:r><w:fldChar w:fldCharType="end"/></w:r></w:p></w:body></w:document>"#;
        let scan = scan_part("word/unused.xml", attr_alias, PartRole::Unknown, &mut acc);
        assert!(scan.malformed.is_none(), "{:?}", scan.malformed);
        assert!(!scan.syntax_complete, "syntax_complete public semantics must stay false on attribute UncheckedReplacement");
        assert!(!scan.facts_complete, "facts_complete must stay false on attribute UncheckedReplacement");
        let report = acc.finish();
        assert_eq!(report.verdict, crate::Verdict::Fail, "{report:?}");
        assert!(report.findings.iter().any(|f| f.rule == "FLD-UNBALANCED" && f.part.as_deref() == Some("word/unused.xml")), "{report:?}");
        assert!(report.coverage_notes.iter().any(|n| n.contains("replacement text")), "{:?}", report.coverage_notes);

        // Contrast: the same alias on `w:fldCharType` obscures the field-char type (`fld_noncanonical`),
        // and the same alias in content sets `fld_state_unknown`; both still withhold `FLD-UNBALANCED`.
        for xml in [
            r#"<?xml version="1.0" encoding="UTF-8"?><!DOCTYPE w:document [<!ENTITY a "begin"><!ENTITY alias "&a;">]><w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p><w:r><w:fldChar w:fldCharType="&alias;"/><w:fldChar w:fldCharType="end"/></w:r></w:p></w:body></w:document>"#,
            r#"<?xml version="1.0" encoding="UTF-8"?><!DOCTYPE w:document [<!ENTITY a "00000001"><!ENTITY alias "&a;">]><w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p><w:r><w:fldChar w:fldCharType="end"/>&alias;</w:r></w:p></w:body></w:document>"#,
        ] {
            let mut acc_suppressed = Acc::with_limits(crate::Limits::default());
            let scan_suppressed = scan_part("word/unused.xml", xml, PartRole::Unknown, &mut acc_suppressed);
            assert!(scan_suppressed.malformed.is_none());
            assert!(!scan_suppressed.syntax_complete);
            let report_suppressed = acc_suppressed.finish();
            assert_eq!(report_suppressed.verdict, crate::Verdict::Incomplete, "{report_suppressed:?}");
            assert!(!report_suppressed.findings.iter().any(|f| f.rule == "FLD-UNBALANCED"), "{report_suppressed:?}");
        }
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

        // A noncanonical marker turns the part's field pairing check off part-wide regardless of
        // marker order; resolving the unresolved element cannot lift the suppression.
        let begin_then_noncanonical = scan(r#"<w:fldChar w:fldCharType="begin"/><w:fldChar w:fldCharType="Begin"/>"#);
        assert!(!pairing_note(&begin_then_noncanonical), "{begin_then_noncanonical:?}");
        assert_eq!(begin_then_noncanonical.verdict, crate::Verdict::Pass, "{begin_then_noncanonical:?}");

        let noncanonical_then_begin = scan(r#"<w:fldChar w:fldCharType="Begin"/><w:fldChar w:fldCharType="begin"/>"#);
        assert!(!pairing_note(&noncanonical_then_begin), "{noncanonical_then_begin:?}");
        assert_eq!(noncanonical_then_begin.verdict, crate::Verdict::Pass, "{noncanonical_then_begin:?}");
    }

    #[test]
    fn noncanonical_field_guard_covers_withheld_end_skipped_content_and_keeps_other_families() {
        let scan = |xml: &str| {
            let mut acc = Acc::with_limits(crate::Limits::default());
            let out = scan_part("word/document.xml", xml, PartRole::Main, &mut acc);
            (out, acc.finish())
        };
        let pairing_note = |report: &crate::Report| {
            report.coverage_notes.iter().any(|n| n.contains("pairing checks were not run") || n.contains("pairing checks could complete"))
        };

        // 1. Unresolved fldChar with fld_end_withheld: canonical control is Incomplete + note;
        //    later noncanonical marker suppresses the field pairing note part-wide.
        let unresolved_withheld = |tail: &str| {
            format!(
                r#"<?xml version="1.0" encoding="UTF-8"?><!DOCTYPE w:document [<!ENTITY ns "{NS_W}">]><w:document xmlns:w="{NS_W}" xmlns:u="&ns;"><w:body><w:p><w:r><u:fldChar w:fldCharType="begin"/><w:fldChar w:fldCharType="end"/>{tail}</w:r></w:p></w:body></w:document>"#
            )
        };
        let (_, uw_canon) = scan(&unresolved_withheld(""));
        assert_eq!(uw_canon.verdict, crate::Verdict::Incomplete, "{uw_canon:?}");
        assert!(pairing_note(&uw_canon), "{uw_canon:?}");
        let (_, uw_noncanon) = scan(&unresolved_withheld(r#"<w:fldChar w:fldCharType="Begin"/>"#));
        assert_eq!(uw_noncanon.verdict, crate::Verdict::Pass, "{uw_noncanon:?}");
        assert!(!pairing_note(&uw_noncanon), "{uw_noncanon:?}");

        // 2. Skipped mc:AlternateContent with open begin or fld_end_withheld: canonical controls
        //    are Incomplete + note; noncanonical markers suppress the pairing note part-wide.
        let skipped_ac = |after_ac: &str| {
            format!(
                r#"<?xml version="1.0" encoding="UTF-8"?><w:document xmlns:w="{NS_W}" xmlns:mc="{NS_MC}"><w:body><w:p><w:r><mc:AlternateContent><mc:Choice Requires="w"><w:fldChar w:fldCharType="begin"/></mc:Choice><mc:Fallback><w:fldChar w:fldCharType="begin"/></mc:Fallback></mc:AlternateContent>{after_ac}</w:r></w:p></w:body></w:document>"#
            )
        };
        let (_, ac_begin_canon) = scan(&skipped_ac(r#"<w:fldChar w:fldCharType="begin"/>"#));
        assert_eq!(ac_begin_canon.verdict, crate::Verdict::Incomplete, "{ac_begin_canon:?}");
        assert!(pairing_note(&ac_begin_canon), "{ac_begin_canon:?}");
        let (_, ac_begin_noncanon) = scan(&skipped_ac(r#"<w:fldChar w:fldCharType="Begin"/><w:fldChar w:fldCharType="begin"/>"#));
        assert_eq!(ac_begin_noncanon.verdict, crate::Verdict::Pass, "{ac_begin_noncanon:?}");
        assert!(!pairing_note(&ac_begin_noncanon), "{ac_begin_noncanon:?}");

        let (_, ac_end_canon) = scan(&skipped_ac(r#"<w:fldChar w:fldCharType="separate"/><w:fldChar w:fldCharType="end"/>"#));
        assert_eq!(ac_end_canon.verdict, crate::Verdict::Incomplete, "{ac_end_canon:?}");
        assert!(pairing_note(&ac_end_canon), "{ac_end_canon:?}");
        let (_, ac_end_noncanon) =
            scan(&skipped_ac(r#"<w:fldChar w:fldCharType="separate"/><w:fldChar w:fldCharType="end"/><w:fldChar w:fldCharType="Begin"/>"#));
        assert_eq!(ac_end_noncanon.verdict, crate::Verdict::Pass, "{ac_end_noncanon:?}");
        assert!(!pairing_note(&ac_end_noncanon), "{ac_end_noncanon:?}");

        // 3. Malformed EOF: canonical open begin emits Incomplete + pairing note, while
        //    fld_end_withheld + noncanonical suppresses the pairing note.
        let (mal_canon_scan, mal_canon) = scan(&format!(r#"<w:document xmlns:w="{NS_W}"><w:body><w:p><w:r><w:fldChar w:fldCharType="begin"/>"#));
        assert!(mal_canon_scan.malformed.is_some());
        assert_eq!(mal_canon.verdict, crate::Verdict::Incomplete, "{mal_canon:?}");
        assert!(pairing_note(&mal_canon), "{mal_canon:?}");

        let (mal_withheld_scan, mal_withheld) = scan(&format!(
            r#"<w:document xmlns:w="{NS_W}" xmlns:mc="{NS_MC}"><w:body><w:p><w:r><mc:AlternateContent><mc:Choice Requires="w"><w:fldChar w:fldCharType="begin"/></mc:Choice><mc:Fallback><w:fldChar w:fldCharType="begin"/></mc:Fallback></mc:AlternateContent><w:fldChar w:fldCharType="end"/><w:fldChar w:fldCharType="Begin"/>"#
        ));
        assert!(mal_withheld_scan.malformed.is_some());
        assert_eq!(mal_withheld.verdict, crate::Verdict::Pass, "{mal_withheld:?}");
        assert!(!pairing_note(&mal_withheld), "{mal_withheld:?}");

        // 4. Non-field pairing families remain independent of fld_noncanonical in both predicates.
        let (mal_bm_scan, mal_bm) = scan(&format!(
            r#"<w:document xmlns:w="{NS_W}"><w:body><w:p><w:bookmarkStart w:id="1" w:name="b"/><w:r><w:fldChar w:fldCharType="Begin"/><w:fldChar w:fldCharType="begin"/>"#
        ));
        assert!(mal_bm_scan.malformed.is_some());
        assert_eq!(mal_bm.verdict, crate::Verdict::Incomplete, "{mal_bm:?}");
        assert!(pairing_note(&mal_bm), "{mal_bm:?}");

        let (_, unres_comment) = scan(&format!(
            r#"<?xml version="1.0" encoding="UTF-8"?><!DOCTYPE w:document [<!ENTITY ns "{NS_W}">]><w:document xmlns:w="{NS_W}" xmlns:u="&ns;"><w:body><w:p><w:commentRangeStart w:id="1"/><u:commentRangeEnd w:id="1"/><w:r><w:fldChar w:fldCharType="Begin"/><w:fldChar w:fldCharType="begin"/></w:r></w:p></w:body></w:document>"#
        ));
        assert_eq!(unres_comment.verdict, crate::Verdict::Incomplete, "{unres_comment:?}");
        assert!(pairing_note(&unres_comment), "{unres_comment:?}");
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
    fn fld_char_nonoperative_type_suppresses_part_wide_absent_type_is_not_a_balance_event() {
        let scan_fields = |doctype: &str, body_runs: &str| {
            let xml = format!(
                r#"<?xml version="1.0" encoding="UTF-8"?>{doctype}<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p><w:r>{body_runs}</w:r></w:p></w:body></w:document>"#
            );
            let mut acc = Acc::with_limits(crate::Limits::default());
            let _ = scan_part("word/document.xml", &xml, PartRole::Main, &mut acc);
            acc.finish()
        };

        // 1. A fldChar with entity-tainted (or otherwise rejected) w:fldCharType enters the
        //    ordered field matcher as a noncanonical balance event that can pair with an open
        //    canonical begin or supply a possible opening for a later end (#8926). The report
        //    layer additionally applies upstream's part-wide suppression: any noncanonical
        //    event withholds both field-balance reports for the part (port ruling).
        let tainted_unclosed =
            scan_fields(r#"<!DOCTYPE w:document [<!ENTITY e "end">]>"#, r#"<w:fldChar w:fldCharType="begin"/><w:fldChar w:fldCharType="&e;"/>"#);
        assert!(
            !tainted_unclosed.findings.iter().any(|f| f.rule == "FLD-UNBALANCED"),
            "entity-tainted w:fldCharType must suppress unclosed begin: {tainted_unclosed:?}"
        );

        let tainted_before_end =
            scan_fields(r#"<!DOCTYPE w:document [<!ENTITY b "begin">]>"#, r#"<w:fldChar w:fldCharType="&b;"/><w:fldChar w:fldCharType="end"/>"#);
        assert!(
            !tainted_before_end.findings.iter().any(|f| f.rule == "FLD-UNBALANCED"),
            "entity-tainted w:fldCharType before end must suppress extra end: {tainted_before_end:?}"
        );

        let tainted_after_extra_end =
            scan_fields(r#"<!DOCTYPE w:document [<!ENTITY b "begin">]>"#, r#"<w:fldChar w:fldCharType="end"/><w:fldChar w:fldCharType="&b;"/>"#);
        assert!(
            !tainted_after_extra_end.findings.iter().any(|f| f.rule == "FLD-UNBALANCED"),
            "entity-tainted w:fldCharType after depth-0 end suppresses the extra-end report part-wide (upstream gate, port ruling): {tainted_after_extra_end:?}"
        );

        let rejected_char_ref = scan_fields("", r#"<w:fldChar w:fldCharType="begin"/><w:fldChar w:fldCharType="&#1;"/>"#);
        assert!(
            !rejected_char_ref.findings.iter().any(|f| f.rule == "FLD-UNBALANCED"),
            "present-but-rejected w:fldCharType must suppress unclosed begin: {rejected_char_ref:?}"
        );

        // 2. fldChar with NO w:fldCharType attribute is not a balance event at all (the
        //    operative-type selection returns none), so unbalanced canonical markers keep
        //    firing: the absent marker neither pairs nor suppresses.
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

        // Valid NCName prefix aliases with non-operative values still enter the ordered field
        // matcher as pairable noncanonical markers while completing syntax cleanly.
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
            // the canonical end actually decremented depth AND the bad attr was not treated as a
            // noncanonical field marker).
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
    fn nested_unresolved_table_cell_binding_withholds_cell_ending_checks() {
        let xml = concat!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#,
            r#"<!DOCTYPE w:document [ <!ENTITY e "x"> ]>"#,
            r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:u="&e;urn:short">"#,
            r#"<w:body><w:tbl><w:tr><w:tc>"#,
            r#"<u:tbl><w:tr><w:tc><u:tbl><w:tr><w:tc><u:tbl><w:tr><w:tc>"#,
            r#"</w:tc></w:tr></u:tbl></w:tc></w:tr></u:tbl></w:tc></w:tr></u:tbl>"#,
            r#"</w:tc></w:tr></w:tbl></w:body></w:document>"#,
        );
        let mut acc = Acc::with_limits(crate::Limits::default());
        let _ = scan_part("word/document.xml", xml, PartRole::Main, &mut acc);
        let report = acc.finish();
        assert!(!report.findings.iter().any(|f| f.rule == "STRUCT-END-P"), "unresolved nested tables must not decide STRUCT-END-P: {report:?}");
        // The innermost <w:tc></w:tc> is empty, so it produces exactly one STRUCT-TC-NO-P finding,
        // while the three outer cells whose direct child is <u:tbl> withhold STRUCT-END-P and STRUCT-TC-NO-P.
        assert_eq!(
            report.findings.iter().filter(|f| f.rule == "STRUCT-TC-NO-P").count(),
            1,
            "only the empty innermost w:tc should produce STRUCT-TC-NO-P: {report:?}"
        );
        assert!(
            report.coverage_notes.iter().any(|n| n.contains("STRUCT-END-P") && n.contains("could not be decided")),
            "STRUCT-END-P must be withheld via a coverage note: {report:?}"
        );
        assert!(
            report.coverage_notes.iter().any(|n| n.contains("STRUCT-TC-NO-P") && n.contains("could not be decided")),
            "STRUCT-TC-NO-P must be withheld for cells whose only block candidate is unresolved: {report:?}"
        );
    }

    fn attr<'a>(key: &'a str, value: &'a str) -> Attribute<'a> {
        Attribute { key: QName(key.as_bytes()), value: Cow::Borrowed(value.as_bytes()) }
    }

    fn unresolved(prefix: &str) -> ElemId<'static> {
        ElemId { ns: None, local: "tbl".to_string(), unknown: Some(prefix.to_string()), unresolved: true }
    }

    #[test]
    fn cell_binding_key_shares_inherited_rc_allocation() {
        let mut state = State::default();
        push_ns_scope(&mut state, &[attr("xmlns:u", "urn:shared")]);
        let id = unresolved("u");
        let k1 = cell_binding_key(&state.ns_values, &state.open_bindings, &state.hash_state, &id, &[], true).expect("inherited binding key");
        let k2 = cell_binding_key(&state.ns_values, &state.open_bindings, &state.hash_state, &id, &[], false).expect("inherited binding key");
        assert!(Rc::ptr_eq(&k1.value, &k2.value));
        assert!(Rc::ptr_eq(&k1.value, &state.ns_values[0][0].1.value));
        assert_eq!(k1.fingerprint, k2.fingerprint);
    }

    #[test]
    fn equal_raw_values_in_open_scopes_share_one_allocation() {
        let mut state = State::default();
        // Same tag, two prefixes.
        push_ns_scope(&mut state, &[attr("xmlns:u", "urn:big"), attr("xmlns:v", "urn:big")]);
        // A nested scope declares another prefix, and a distinct value.
        push_ns_scope(&mut state, &[attr("xmlns:x", "urn:big"), attr("xmlns:y", "urn:other")]);
        let value = |state: &State, scope: usize, i: usize| Rc::clone(&state.ns_values[scope][i].1.value);
        assert!(Rc::ptr_eq(&value(&state, 0, 0), &value(&state, 0, 1)));
        assert!(Rc::ptr_eq(&value(&state, 0, 0), &value(&state, 1, 0)));
        assert!(!Rc::ptr_eq(&value(&state, 0, 0), &value(&state, 1, 1)));

        // An empty tag's equal local alias reuses the open allocation; a different value does not.
        let local =
            cell_binding_key(&state.ns_values, &state.open_bindings, &state.hash_state, &unresolved("z"), &[attr("xmlns:z", "urn:big")], false)
                .expect("key");
        assert!(Rc::ptr_eq(&local.value, &value(&state, 0, 0)));
        assert_eq!(local.fingerprint, state.ns_values[0][0].1.fingerprint);
        let other =
            cell_binding_key(&state.ns_values, &state.open_bindings, &state.hash_state, &unresolved("z"), &[attr("xmlns:z", "urn:new")], false)
                .expect("key");
        assert!(!Rc::ptr_eq(&other.value, &value(&state, 0, 0)));
        // Neither retains anything once dropped.
        let held = Rc::strong_count(&local.value);
        drop(local);
        drop(other);
        assert_eq!(Rc::strong_count(&value(&state, 0, 0)), held);

        // Popping the nested scope keeps what the outer scope still declares.
        pop_ns_scope(&mut state);
        assert_eq!(state.open_bindings.len(), 1);
        pop_ns_scope(&mut state);
        assert!(state.open_bindings.is_empty());
    }

    #[test]
    fn repeated_local_allocations_do_not_miskey_later_candidates() {
        // Repeated locally declared &e; paragraphs (each a fresh allocation of
        // one raw value) followed by &f; table-then-paragraph candidates: the
        // final &f; paragraph replaces the &f; table, so the ending is decided
        // however the earlier allocations are recycled.
        let xml = concat!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#,
            r#"<!DOCTYPE w:document [ <!ENTITY e "x"> <!ENTITY f "y"> ]>"#,
            r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">"#,
            r#"<w:body><w:tbl><w:tr><w:tc>"#,
            r#"<w:p/><v:p xmlns:v="&e;"/><v:p xmlns:v="&e;"/><v:p xmlns:v="&e;"/><v:tbl xmlns:v="&f;"/><v:p xmlns:v="&f;"/>"#,
            r#"</w:tc></w:tr></w:tbl></w:body></w:document>"#,
        );
        let mut acc = Acc::with_limits(crate::Limits::default());
        let _ = scan_part("word/document.xml", xml, PartRole::Main, &mut acc);
        let report = acc.finish();
        assert!(
            !report.coverage_notes.iter().any(|n| n.contains("STRUCT-END-P") && n.contains("could not be decided")),
            "replaced candidates must decide STRUCT-END-P regardless of allocation reuse: {report:?}"
        );
    }

    #[test]
    fn locally_declared_alias_with_inherited_raw_value_decides_cell_ending() {
        // Inherited xmlns:u="&e;" and a locally declared xmlns:v="&e;" carry the
        // same raw binding: if it is WordprocessingML the final <v:p/> is a
        // paragraph; if it is foreign, the first <w:p/> is the last WML block.
        // Either way the cell does not end in a table, so STRUCT-END-P is decided.
        let xml = concat!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#,
            r#"<!DOCTYPE w:document [ <!ENTITY e "x"> ]>"#,
            r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:u="&e;">"#,
            r#"<w:body><w:tbl><w:tr><w:tc>"#,
            r#"<w:p/><u:tbl/><v:p xmlns:v="&e;"/>"#,
            r#"</w:tc></w:tr></w:tbl></w:body></w:document>"#,
        );
        let mut acc = Acc::with_limits(crate::Limits::default());
        let _ = scan_part("word/document.xml", xml, PartRole::Main, &mut acc);
        let report = acc.finish();
        assert!(
            !report.findings.iter().any(|f| f.rule == "STRUCT-END-P"),
            "locally declared alias with equal raw value must decide STRUCT-END-P: {report:?}"
        );
        assert!(
            !report.coverage_notes.iter().any(|n| n.contains("STRUCT-END-P") && n.contains("could not be decided")),
            "STRUCT-END-P must not be withheld when the alias shares the inherited raw value: {report:?}"
        );
    }

    #[test]
    fn independent_local_table_candidate_keeps_cell_ending_undecided() {
        // The inherited u candidate is replaced by a paragraph (<u:p/>), so only
        // the independent locally declared v:tbl candidate keeps the ending
        // undecided: discarding unmatched local candidates would decide it.
        let xml = concat!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#,
            r#"<!DOCTYPE w:document [ <!ENTITY e "x"> <!ENTITY f "y"> ]>"#,
            r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:u="&e;">"#,
            r#"<w:body><w:tbl><w:tr><w:tc>"#,
            r#"<w:p/><u:tbl/><v:tbl xmlns:v="&f;"/><u:p/>"#,
            r#"</w:tc></w:tr></w:tbl></w:body></w:document>"#,
        );
        let mut acc = Acc::with_limits(crate::Limits::default());
        let _ = scan_part("word/document.xml", xml, PartRole::Main, &mut acc);
        let report = acc.finish();
        assert!(
            report.coverage_notes.iter().any(|n| n.contains("STRUCT-END-P") && n.contains("could not be decided")),
            "the independent local table candidate must withhold STRUCT-END-P: {report:?}"
        );
    }

    #[test]
    fn many_distinct_local_bindings_replace_by_raw_value() {
        // 200 distinct locally declared bindings, each first a table candidate
        // and then replaced by a paragraph under the same raw value: every
        // candidate is replaced, so the ending is decided.
        let mut body = String::from("<w:p/>");
        for i in 0..200 {
            body.push_str(&format!(r#"<v:tbl xmlns:v="&e;{i}"/>"#));
        }
        for i in 0..200 {
            body.push_str(&format!(r#"<v:p xmlns:v="&e;{i}"/>"#));
        }
        let xml = format!(
            concat!(
                r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#,
                r#"<!DOCTYPE w:document [ <!ENTITY e "x"> ]>"#,
                r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">"#,
                r#"<w:body><w:tbl><w:tr><w:tc>{}</w:tc></w:tr></w:tbl></w:body></w:document>"#,
            ),
            body
        );
        let mut acc = Acc::with_limits(crate::Limits::default());
        let _ = scan_part("word/document.xml", &xml, PartRole::Main, &mut acc);
        let report = acc.finish();
        assert!(
            !report.coverage_notes.iter().any(|n| n.contains("STRUCT-END-P") && n.contains("could not be decided")),
            "all 200 distinct local candidates replaced by paragraphs must decide STRUCT-END-P: {report:?}"
        );
    }

    #[test]
    fn locally_declared_alias_with_distinct_raw_value_still_withholds_cell_ending() {
        // A locally declared alias whose raw value differs from the inherited
        // binding is a separate candidate: the cell ending stays undecided.
        let xml = concat!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#,
            r#"<!DOCTYPE w:document [ <!ENTITY e "x"> <!ENTITY f "y"> ]>"#,
            r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:u="&e;">"#,
            r#"<w:body><w:tbl><w:tr><w:tc>"#,
            r#"<w:p/><u:tbl/><v:p xmlns:v="&f;"/>"#,
            r#"</w:tc></w:tr></w:tbl></w:body></w:document>"#,
        );
        let mut acc = Acc::with_limits(crate::Limits::default());
        let _ = scan_part("word/document.xml", xml, PartRole::Main, &mut acc);
        let report = acc.finish();
        assert!(
            report.coverage_notes.iter().any(|n| n.contains("STRUCT-END-P") && n.contains("could not be decided")),
            "distinct raw values must remain separate candidates and withhold STRUCT-END-P: {report:?}"
        );
    }

    // ========================================================================
    // #8926 Cross-scope field matcher unit tests (§4D, D2, l1, Q1 seam,
    // event-cut sweeps, and exhaustive I2/I6/I9/I10/I11 + witness checks)
    // ========================================================================

    const FLD_X_ALL: [&str; 7] = ["Begin", "END", "start", "sep", "close", "", " begin "];
    const FLD_Y_ALL: [&str; 6] = ["END", "start", "sep", "close", "", " begin "];

    fn scan_fld_xml(xml: &str, limits: crate::Limits) -> (PartScan, crate::Report) {
        let mut acc = Acc::with_limits(limits);
        let scan = scan_part("word/document.xml", xml, PartRole::Main, &mut acc);
        (scan, acc.finish())
    }

    fn has_fld_unclosed(report: &crate::Report, n: usize) -> bool {
        let want = format!("{n} unclosed w:fldChar begin(s)");
        report.findings.iter().any(|f| f.rule == "FLD-UNBALANCED" && f.part.as_deref() == Some("word/document.xml") && f.message.contains(&want))
    }

    fn has_fld_extra(report: &crate::Report, n: usize) -> bool {
        let want = format!("{n} w:fldChar end(s)");
        report.findings.iter().any(|f| f.rule == "FLD-UNBALANCED" && f.part.as_deref() == Some("word/document.xml") && f.message.contains(&want))
    }

    fn has_any_fld(report: &crate::Report) -> bool {
        report.findings.iter().any(|f| f.rule == "FLD-UNBALANCED")
    }

    fn has_pairing_note(report: &crate::Report) -> bool {
        report.coverage_notes.iter().any(|n| n.contains("pairing checks were not run") || n.contains("pairing checks could complete"))
    }

    /// §4D rows 1–8 (#8911): exact event limits 5 & 6, malformed EOF, and hold release on
    /// malformed `[b] [Begin]`.
    #[test]
    fn oracle_4d_truncation_and_malformed_stops() {
        // Exact 4-start wrapper from DESIGN §4D: events 1..4 are document, body, p, r;
        // event 5 reads the first empty w:fldChar, event 6 reads the second.
        let end_xyz_open =
            format!(r#"<w:document xmlns:w="{NS_W}"><w:body><w:p><w:r><w:fldChar w:fldCharType="end"/><w:fldChar w:fldCharType="xyz"/>"#);
        let end_xyz_full = format!("{end_xyz_open}</w:r></w:p></w:body></w:document>");
        let xyz_b_open =
            format!(r#"<w:document xmlns:w="{NS_W}"><w:body><w:p><w:r><w:fldChar w:fldCharType="xyz"/><w:fldChar w:fldCharType="begin"/>"#);
        let xyz_b_full = format!("{xyz_b_open}</w:r></w:p></w:body></w:document>");

        // Rows 1 & 2: [end xyz] limit 5 (only end seen) and limit 6 (both seen). Port
        // ruling: the extra-end report is upstream's completion-gated form, so a truncated
        // walk withholds it -> I+b (events note), no FLD finding.
        for limit in [5usize, 6] {
            let limits = crate::Limits { events: limit, ..crate::Limits::default() };
            let (_, rep) = scan_fld_xml(&end_xyz_full, limits);
            assert_eq!(rep.verdict, crate::Verdict::Incomplete, "limit {limit}: {rep:?}");
            assert!(!has_any_fld(&rep), "limit {limit}: {rep:?}");
            assert!(rep.coverage_notes.iter().any(|n| n.contains("XML events")), "limit {limit}: {rep:?}");
            assert!(!has_pairing_note(&rep), "limit {limit}: {rep:?}");
        }
        // Row 3: [end xyz] malformed EOF after both -> P (extra-end report withheld on an
        // incomplete walk, port ruling; the malformed stop alone does not downgrade the
        // scan_part verdict, cf. row 8)
        let (scan_m, rep_m) = scan_fld_xml(&end_xyz_open, crate::Limits::default());
        assert!(scan_m.malformed.is_some());
        assert_eq!(rep_m.verdict, crate::Verdict::Pass, "{rep_m:?}");
        assert!(!has_any_fld(&rep_m), "{rep_m:?}");
        assert!(!has_pairing_note(&rep_m), "{rep_m:?}");
        // Row 4: [end xyz] complete -> P (the later noncanonical spelling suppresses the
        // extra-end report part-wide, upstream #8850 gate)
        let (_, rep_c) = scan_fld_xml(&end_xyz_full, crate::Limits::default());
        assert_eq!(rep_c.verdict, crate::Verdict::Pass, "{rep_c:?}");
        assert!(!has_any_fld(&rep_c), "{rep_c:?}");

        // Row 5: [xyz begin] limit 5 and limit 6 -> I+b
        for limit in [5usize, 6] {
            let limits = crate::Limits { events: limit, ..crate::Limits::default() };
            let (_, rep) = scan_fld_xml(&xyz_b_full, limits);
            assert_eq!(rep.verdict, crate::Verdict::Incomplete, "limit {limit}: {rep:?}");
            assert!(!has_any_fld(&rep), "limit {limit}: {rep:?}");
            assert!(rep.coverage_notes.iter().any(|n| n.contains("XML events")), "limit {limit}: {rep:?}");
        }
        // Row 6: [xyz begin] malformed EOF after both -> P, no FLD, no pairing note
        // (part-wide noncanonical suppression cannot be lifted by completing the XML;
        // the malformed stop alone does not downgrade the scan_part verdict, cf. rows 3 & 8)
        let (scan_xm, rep_xm) = scan_fld_xml(&xyz_b_open, crate::Limits::default());
        assert!(scan_xm.malformed.is_some());
        assert_eq!(rep_xm.verdict, crate::Verdict::Pass, "{rep_xm:?}");
        assert!(!has_any_fld(&rep_xm), "{rep_xm:?}");
        assert!(!has_pairing_note(&rep_xm), "{rep_xm:?}");
        // Row 7: [xyz begin] complete -> P (the noncanonical spelling suppresses the
        // unclosed-begin report part-wide, upstream gate, port ruling)
        let (_, rep_xc) = scan_fld_xml(&xyz_b_full, crate::Limits::default());
        assert_eq!(rep_xc.verdict, crate::Verdict::Pass, "{rep_xc:?}");
        assert!(!has_any_fld(&rep_xc), "{rep_xc:?}");

        // Row 8: [begin] [Begin] malformed EOF while second paragraph open -> P (hold released!)
        let held_eof = format!(
            r#"<w:document xmlns:w="{NS_W}"><w:body><w:p><w:r><w:fldChar w:fldCharType="begin"/></w:r></w:p><w:p><w:r><w:fldChar w:fldCharType="Begin"/>"#
        );
        let (scan_h, rep_h) = scan_fld_xml(&held_eof, crate::Limits::default());
        assert!(scan_h.malformed.is_some());
        assert_eq!(rep_h.verdict, crate::Verdict::Pass, "{rep_h:?}");
        assert!(!has_any_fld(&rep_h), "{rep_h:?}");
        assert!(!has_pairing_note(&rep_h), "{rep_h:?}");
    }

    /// §4D rows 9–17: unresolved `u:fldChar`, entity-tainted/rejected/absent types, separate-only,
    /// and skipped `mc:AlternateContent` branches.
    #[test]
    fn oracle_4d_unresolved_non_operative_and_skipped_branches() {
        // Rows 9-11: [b u:end] -> I+n (canonical control); [Begin b u:end] and [b Begin u:end]
        // -> P no note (part-wide noncanonical suppression cannot be lifted by resolving u:fldChar)
        let scan_u = |inner: &str| {
            let xml = format!(
                r#"<?xml version="1.0" encoding="UTF-8"?><!DOCTYPE w:document [<!ENTITY ns "{NS_W}">]><w:document xmlns:w="{NS_W}" xmlns:u="&ns;"><w:body><w:p><w:r>{inner}</w:r></w:p></w:body></w:document>"#
            );
            scan_fld_xml(&xml, crate::Limits::default()).1
        };
        let r9 = scan_u(r#"<w:fldChar w:fldCharType="begin"/><u:fldChar w:fldCharType="end"/>"#);
        assert_eq!(r9.verdict, crate::Verdict::Incomplete, "{r9:?}");
        assert!(!has_any_fld(&r9));
        assert!(has_pairing_note(&r9));

        let r10 = scan_u(r#"<w:fldChar w:fldCharType="Begin"/><w:fldChar w:fldCharType="begin"/><u:fldChar w:fldCharType="end"/>"#);
        assert_eq!(r10.verdict, crate::Verdict::Pass, "{r10:?}");
        assert!(!has_any_fld(&r10));
        assert!(!has_pairing_note(&r10));

        let r11 = scan_u(r#"<w:fldChar w:fldCharType="begin"/><w:fldChar w:fldCharType="Begin"/><u:fldChar w:fldCharType="end"/>"#);
        assert_eq!(r11.verdict, crate::Verdict::Pass, "{r11:?}");
        assert!(!has_any_fld(&r11));
        assert!(!has_pairing_note(&r11));

        // Rows 12-15: entity-tainted, rejected, absent, separate-only
        let scan_dt = |dt: &str, runs: &str| {
            let xml = format!(
                r#"<?xml version="1.0" encoding="UTF-8"?>{dt}<w:document xmlns:w="{NS_W}"><w:body><w:p><w:r>{runs}</w:r></w:p></w:body></w:document>"#
            );
            scan_fld_xml(&xml, crate::Limits::default()).1
        };
        assert!(!has_any_fld(&scan_dt(
            r#"<!DOCTYPE w:document [<!ENTITY e "end">]>"#,
            r#"<w:fldChar w:fldCharType="begin"/><w:fldChar w:fldCharType="&e;"/>"#
        )));
        assert!(!has_any_fld(&scan_dt(
            r#"<!DOCTYPE w:document [<!ENTITY b "begin">]>"#,
            r#"<w:fldChar w:fldCharType="&b;"/><w:fldChar w:fldCharType="end"/>"#
        )));
        assert!(!has_any_fld(&scan_dt("", r#"<w:fldChar w:fldCharType="begin"/><w:fldChar w:fldCharType="&#1;"/>"#)));
        // Port ruling: a tainted w:fldCharType anywhere in the part suppresses both
        // field-balance reports part-wide (upstream gate); an absent w:fldCharType is not
        // a balance event and suppresses nothing.
        let r13 = scan_dt(r#"<!DOCTYPE w:document [<!ENTITY b "begin">]>"#, r#"<w:fldChar w:fldCharType="end"/><w:fldChar w:fldCharType="&b;"/>"#);
        assert!(!has_any_fld(&r13), "{r13:?}");
        assert!(has_fld_unclosed(&scan_dt("", r#"<w:fldChar w:fldCharType="begin"/><w:fldChar/>"#), 1));
        assert!(has_fld_extra(&scan_dt("", r#"<w:fldChar/><w:fldChar w:fldCharType="end"/>"#), 1));
        assert!(has_fld_unclosed(&scan_dt("", r#"<w:fldChar w:fldCharType="begin"/><w:fldChar w:fldCharType="separate"/>"#), 1));

        // Rows 16-17: [AC(b/b) separate e] -> I+n, [AC(b/b) separate e e] -> E+n
        let scan_ac = |tail: &str| {
            let xml = format!(
                r#"<?xml version="1.0" encoding="UTF-8"?><w:document xmlns:w="{NS_W}" xmlns:mc="{NS_MC}"><w:body><w:p><w:r><mc:AlternateContent><mc:Choice Requires="w"><w:fldChar w:fldCharType="begin"/></mc:Choice><mc:Fallback><w:fldChar w:fldCharType="begin"/></mc:Fallback></mc:AlternateContent></w:r><w:r><w:fldChar w:fldCharType="separate"/>{tail}</w:r></w:p></w:body></w:document>"#
            );
            scan_fld_xml(&xml, crate::Limits::default()).1
        };
        let r16 = scan_ac(r#"<w:fldChar w:fldCharType="end"/>"#);
        assert_eq!(r16.verdict, crate::Verdict::Incomplete, "{r16:?}");
        assert!(!has_any_fld(&r16));
        assert!(has_pairing_note(&r16));

        let r17 = scan_ac(r#"<w:fldChar w:fldCharType="end"/><w:fldChar w:fldCharType="end"/>"#);
        assert_eq!(r17.verdict, crate::Verdict::Fail, "{r17:?}");
        assert!(has_fld_extra(&r17, 1));
        assert!(has_pairing_note(&r17));
    }

    /// §4D Unresolved wrapper controls (Q4: 9 REVISION rows + both Step-0 Addendum D2 rows),
    /// verifying BOTH the unresolved wrapper verdict and the resolved control for every row.
    #[test]
    fn oracle_4d_unresolved_wrapper_controls_and_d2() {
        #[derive(Clone, Copy)]
        enum WExpect {
            Pass,
        }
        let check = |label: &str, body_template: &str, unresolved_exp: WExpect, resolved_exp: WExpect, provisional: bool| {
            let tag = if provisional { " [PROVISIONAL †]" } else { "" };
            for (is_resolved, expected) in [(false, unresolved_exp), (true, resolved_exp)] {
                let body = if is_resolved { body_template.replace("u:", "w:") } else { body_template.to_string() };
                let xml = format!(
                    r#"<?xml version="1.0" encoding="UTF-8"?><!DOCTYPE w:document [<!ENTITY ns "{NS_W}">]><w:document xmlns:w="{NS_W}" xmlns:u="&ns;"><w:body>{body}</w:body></w:document>"#
                );
                let (_, rep) = scan_fld_xml(&xml, crate::Limits::default());
                let mode = if is_resolved { "resolved" } else { "unresolved" };
                match expected {
                    WExpect::Pass => {
                        assert!(!has_any_fld(&rep), "{label}{tag} ({mode}): expected no FLD-UNBALANCED, got {rep:?}");
                    }
                }
            }
        };

        // Rows 1-2: [u:T([b]) END], [b u:T([END])] -> P (resolved P under the port: the
        // noncanonical "END" spelling suppresses the unclosed-begin report part-wide,
        // upstream gate, port ruling; the matcher still scopes the begin to the box)
        check(
            "4D [u:T([b]) END]",
            r#"<w:p><w:r><u:txbxContent><w:p><w:r><w:fldChar w:fldCharType="begin"/></w:r></w:p></u:txbxContent><w:fldChar w:fldCharType="END"/></w:r></w:p>"#,
            WExpect::Pass,
            WExpect::Pass,
            false,
        );
        check(
            "4D [b u:T([END])]",
            r#"<w:p><w:r><w:fldChar w:fldCharType="begin"/><u:txbxContent><w:p><w:r><w:fldChar w:fldCharType="END"/></w:r></w:p></u:txbxContent></w:r></w:p>"#,
            WExpect::Pass,
            WExpect::Pass,
            false,
        );
        // Row 3: [u:T([b]) e], [b u:T([e])] -> P (resolved P)
        check(
            "4D [u:T([b]) e]",
            r#"<w:p><w:r><u:txbxContent><w:p><w:r><w:fldChar w:fldCharType="begin"/></w:r></w:p></u:txbxContent><w:fldChar w:fldCharType="end"/></w:r></w:p>"#,
            WExpect::Pass,
            WExpect::Pass,
            false,
        );
        check(
            "4D [b u:T([e])]",
            r#"<w:p><w:r><w:fldChar w:fldCharType="begin"/><u:txbxContent><w:p><w:r><w:fldChar w:fldCharType="end"/></w:r></w:p></u:txbxContent></w:r></w:p>"#,
            WExpect::Pass,
            WExpect::Pass,
            false,
        );
        // Row 4 & 5 (†, Q1 Fail deferred pending measurement): [b] [u:T(Begin) e], [b] [Begin u:T(e)] -> P (resolved P)
        check(
            "4D [b] [u:T(Begin) e]",
            r#"<w:p><w:r><w:fldChar w:fldCharType="begin"/></w:r></w:p><w:p><w:r><u:txbxContent><w:fldChar w:fldCharType="Begin"/></u:txbxContent><w:fldChar w:fldCharType="end"/></w:r></w:p>"#,
            WExpect::Pass,
            WExpect::Pass,
            true,
        );
        check(
            "4D [b] [Begin u:T(e)]",
            r#"<w:p><w:r><w:fldChar w:fldCharType="begin"/></w:r></w:p><w:p><w:r><w:fldChar w:fldCharType="Begin"/><u:txbxContent><w:fldChar w:fldCharType="end"/></u:txbxContent></w:r></w:p>"#,
            WExpect::Pass,
            WExpect::Pass,
            true,
        );
        // Row 8 (†, Q1 Fail deferred pending measurement): u:p(b) [Begin e], [b] u:p(Begin e) -> P (resolved P)
        check(
            "4D u:p(b) [Begin e]",
            r#"<u:p><w:r><w:fldChar w:fldCharType="begin"/></w:r></u:p><w:p><w:r><w:fldChar w:fldCharType="Begin"/><w:fldChar w:fldCharType="end"/></w:r></w:p>"#,
            WExpect::Pass,
            WExpect::Pass,
            true,
        );
        check(
            "4D [b] u:p(Begin e)",
            r#"<w:p><w:r><w:fldChar w:fldCharType="begin"/></w:r></w:p><u:p><w:r><w:fldChar w:fldCharType="Begin"/><w:fldChar w:fldCharType="end"/></w:r></u:p>"#,
            WExpect::Pass,
            WExpect::Pass,
            true,
        );
        // Row 9 (†, Q1 Fail deferred pending measurement): [b] [u:p(Begin) e], [b] [Begin u:p(e)] -> P (resolved P)
        check(
            "4D [b] [u:p(Begin) e]",
            r#"<w:p><w:r><w:fldChar w:fldCharType="begin"/></w:r></w:p><w:p><u:p><w:r><w:fldChar w:fldCharType="Begin"/></w:r></u:p><w:r><w:fldChar w:fldCharType="end"/></w:r></w:p>"#,
            WExpect::Pass,
            WExpect::Pass,
            true,
        );
        check(
            "4D [b] [Begin u:p(e)]",
            r#"<w:p><w:r><w:fldChar w:fldCharType="begin"/></w:r></w:p><w:p><w:r><w:fldChar w:fldCharType="Begin"/></w:r><u:p><w:r><w:fldChar w:fldCharType="end"/></w:r></u:p></w:p>"#,
            WExpect::Pass,
            WExpect::Pass,
            true,
        );

        // X-expanded rows (rows 2, 6, 7, and BOTH D2 rows — non-Q1 Error route!)
        for x in FLD_X_ALL {
            // Row 2: [u:T([X]) e], [X u:T([e])] -> P (resolved P)
            check(
                "4D [u:T([X]) e]",
                &format!(
                    r#"<w:p><w:r><u:txbxContent><w:p><w:r><w:fldChar w:fldCharType="{x}"/></w:r></w:p></u:txbxContent><w:fldChar w:fldCharType="end"/></w:r></w:p>"#
                ),
                WExpect::Pass,
                WExpect::Pass,
                false,
            );
            check(
                "4D [X u:T([e])]",
                &format!(
                    r#"<w:p><w:r><w:fldChar w:fldCharType="{x}"/><u:txbxContent><w:p><w:r><w:fldChar w:fldCharType="end"/></w:r></w:p></u:txbxContent></w:r></w:p>"#
                ),
                WExpect::Pass,
                WExpect::Pass,
                false,
            );
            // Row 6: u:p(b) [X], [b] u:p(X) -> P (resolved P)
            check(
                "4D u:p(b) [X]",
                &format!(r#"<u:p><w:r><w:fldChar w:fldCharType="begin"/></w:r></u:p><w:p><w:r><w:fldChar w:fldCharType="{x}"/></w:r></w:p>"#),
                WExpect::Pass,
                WExpect::Pass,
                false,
            );
            check(
                "4D [b] u:p(X)",
                &format!(r#"<w:p><w:r><w:fldChar w:fldCharType="begin"/></w:r></w:p><u:p><w:r><w:fldChar w:fldCharType="{x}"/></w:r></u:p>"#),
                WExpect::Pass,
                WExpect::Pass,
                false,
            );
            // Row 7: u:p(X) [e], [X] u:p(e) -> P (resolved P)
            check(
                "4D u:p(X) [e]",
                &format!(r#"<u:p><w:r><w:fldChar w:fldCharType="{x}"/></w:r></u:p><w:p><w:r><w:fldChar w:fldCharType="end"/></w:r></w:p>"#),
                WExpect::Pass,
                WExpect::Pass,
                false,
            );
            check(
                "4D [X] u:p(e)",
                &format!(r#"<w:p><w:r><w:fldChar w:fldCharType="{x}"/></w:r></w:p><u:p><w:r><w:fldChar w:fldCharType="end"/></w:r></u:p>"#),
                WExpect::Pass,
                WExpect::Pass,
                false,
            );
            // Step-0 Addendum D2 row 1: [T([b]) u:T([X]) e] -> P in both modes under the
            // port (the X fldChar is itself w:-resolved, so its noncanonical event is
            // visible in both modes and suppresses the report part-wide, upstream gate)
            check(
                "4D D2 [T([b]) u:T([X]) e]",
                &format!(
                    r#"<w:p><w:r><w:txbxContent><w:p><w:r><w:fldChar w:fldCharType="begin"/></w:r></w:p></w:txbxContent><u:txbxContent><w:p><w:r><w:fldChar w:fldCharType="{x}"/></w:r></w:p></u:txbxContent><w:fldChar w:fldCharType="end"/></w:r></w:p>"#
                ),
                WExpect::Pass,
                WExpect::Pass,
                false,
            );
            // Step-0 Addendum D2 row 2: [b T([u:T([X]) e])] -> P in both modes under the port
            // (same visibility as row 1)
            check(
                "4D D2 [b T([u:T([X]) e])]",
                &format!(
                    r#"<w:p><w:r><w:fldChar w:fldCharType="begin"/><w:txbxContent><w:p><w:r><u:txbxContent><w:p><w:r><w:fldChar w:fldCharType="{x}"/></w:r></w:p></u:txbxContent><w:fldChar w:fldCharType="end"/></w:r></w:p></w:txbxContent></w:r></w:p>"#
                ),
                WExpect::Pass,
                WExpect::Pass,
                false,
            );
        }
    }

    /// §4D Hidden markers inside the provisional pair (l1, both PROVISIONAL †):
    /// pending the Q1 measurement (`Q1_RESERVE_8926_PAIR == false`), the provisional reservation is
    /// deferred so `Begin` widens as an ordinary noncanonical marker and `e` debits canonical
    /// capacity, leaving nothing pending for `u:fldChar` or skipped `mc:AlternateContent`
    /// (matching the pre-PR Pass outcome).
    #[test]
    fn oracle_4d_hidden_markers_inside_provisional_pair() {
        // Row 1 [PROVISIONAL †, Q1 deferred]: [b] [Begin u:fldChar e] -> P, no pairing note
        let xml_u = format!(
            concat!(
                r#"<?xml version="1.0" encoding="UTF-8"?>"#,
                r#"<!DOCTYPE w:document [<!ENTITY ns "{w}">]>"#,
                r#"<w:document xmlns:w="{w}" xmlns:u="&ns;"><w:body>"#,
                r#"<w:p><w:r><w:fldChar w:fldCharType="begin"/></w:r></w:p>"#,
                r#"<w:p><w:r><w:fldChar w:fldCharType="Begin"/><u:fldChar w:fldCharType="end"/><w:fldChar w:fldCharType="end"/></w:r></w:p>"#,
                r#"</w:body></w:document>"#,
            ),
            w = NS_W,
        );
        let (_, rep_u) = scan_fld_xml(&xml_u, crate::Limits::default());
        assert_eq!(rep_u.verdict, crate::Verdict::Pass, "[PROVISIONAL †] [b] [Begin u:fldChar e]: {rep_u:?}");
        assert!(!has_any_fld(&rep_u), "{rep_u:?}");
        assert!(!rep_u.coverage_notes.iter().any(|n| n.contains("namespace is not resolved")), "{rep_u:?}");

        // Release control: removing the visible `e` leaves `Begin` widening `b` -> P, no note.
        let xml_u_rel = format!(
            concat!(
                r#"<?xml version="1.0" encoding="UTF-8"?>"#,
                r#"<!DOCTYPE w:document [<!ENTITY ns "{w}">]>"#,
                r#"<w:document xmlns:w="{w}" xmlns:u="&ns;"><w:body>"#,
                r#"<w:p><w:r><w:fldChar w:fldCharType="begin"/></w:r></w:p>"#,
                r#"<w:p><w:r><w:fldChar w:fldCharType="Begin"/><u:fldChar w:fldCharType="end"/></w:r></w:p>"#,
                r#"</w:body></w:document>"#,
            ),
            w = NS_W,
        );
        let (_, rep_u_rel) = scan_fld_xml(&xml_u_rel, crate::Limits::default());
        assert_eq!(rep_u_rel.verdict, crate::Verdict::Pass, "{rep_u_rel:?}");
        assert!(!has_any_fld(&rep_u_rel));
        assert!(!has_pairing_note(&rep_u_rel));

        // Row 2 [PROVISIONAL †, Q1 deferred]: [b] [Begin AC(b/b) e] -> P, no pairing note
        let xml_ac = format!(
            concat!(
                r#"<?xml version="1.0" encoding="UTF-8"?>"#,
                r#"<w:document xmlns:w="{w}" xmlns:mc="{mc}"><w:body>"#,
                r#"<w:p><w:r><w:fldChar w:fldCharType="begin"/></w:r></w:p>"#,
                r#"<w:p><w:r><w:fldChar w:fldCharType="Begin"/>"#,
                r#"<mc:AlternateContent><mc:Choice Requires="w"><w:fldChar w:fldCharType="begin"/></mc:Choice>"#,
                r#"<mc:Fallback><w:fldChar w:fldCharType="begin"/></mc:Fallback></mc:AlternateContent>"#,
                r#"<w:fldChar w:fldCharType="end"/></w:r></w:p>"#,
                r#"</w:body></w:document>"#,
            ),
            w = NS_W,
            mc = NS_MC,
        );
        let (_, rep_ac) = scan_fld_xml(&xml_ac, crate::Limits::default());
        assert_eq!(rep_ac.verdict, crate::Verdict::Pass, "[PROVISIONAL †] [b] [Begin AC(b/b) e]: {rep_ac:?}");
        assert!(!has_any_fld(&rep_ac), "{rep_ac:?}");
        assert!(!has_pairing_note(&rep_ac), "{rep_ac:?}");
    }

    /// Direct unit test of the isolated Q1 seam [`reserves_8926_pair`] and its shape predicate
    /// [`matches_8926_pair_shape`]. While Q1 is deferred (`Q1_RESERVE_8926_PAIR == false`),
    /// `reserves_8926_pair` returns `false` for all inputs while the isolated shape boundary stays
    /// intact for re-enabling after consumer measurement.
    #[test]
    fn q1_seam_reserves_8926_pair_isolation() {
        // Deferred policy (`Q1_RESERVE_8926_PAIR == false`): `reserves_8926_pair` returns false
        // even on the isolated reservation shape.
        assert!(!reserves_8926_pair(Some("Begin"), FieldTie::EligibleBegin(0, true), 0, true));
        assert!(!reserves_8926_pair(Some("Begin"), FieldTie::EligibleBegin(2, true), 2, true));

        // Underlying shape predicate remains isolated to exact `"Begin"` + ended eligible begin in same owner + in_para.
        assert!(matches_8926_pair_shape(Some("Begin"), FieldTie::EligibleBegin(0, true), 0, true));
        assert!(matches_8926_pair_shape(Some("Begin"), FieldTie::EligibleBegin(2, true), 2, true));
        // Wrong spelling (every Y spelling + unreadable None + canonical values)
        for y in FLD_Y_ALL {
            assert!(!matches_8926_pair_shape(Some(y), FieldTie::EligibleBegin(0, true), 0, true), "Y={y:?}");
            assert!(!reserves_8926_pair(Some(y), FieldTie::EligibleBegin(0, true), 0, true), "Y={y:?}");
        }
        assert!(!matches_8926_pair_shape(None, FieldTie::EligibleBegin(0, true), 0, true));
        assert!(!matches_8926_pair_shape(Some("begin"), FieldTie::EligibleBegin(0, true), 0, true));
        assert!(!matches_8926_pair_shape(Some("end"), FieldTie::EligibleBegin(0, true), 0, true));
        // Same segment, outside paragraph, wrong owner, or no/held tie
        assert!(!matches_8926_pair_shape(Some("Begin"), FieldTie::EligibleBegin(0, false), 0, true));
        assert!(!matches_8926_pair_shape(Some("Begin"), FieldTie::EligibleBegin(0, true), 0, false));
        assert!(!matches_8926_pair_shape(Some("Begin"), FieldTie::EligibleBegin(0, true), 1, true));
        assert!(!matches_8926_pair_shape(Some("Begin"), FieldTie::None, 0, true));
        assert!(!matches_8926_pair_shape(Some("Begin"), FieldTie::HeldBegin(0), 0, true));
    }

    /// Empty `<w:p/>` and `<w:p></w:p>` must produce identical field-pairing state transitions
    /// (segment folding `L -> C`, `FieldTie::EligibleBegin` segment-ended flip, and `HeldBegin`
    /// release) and identical scan reports in every tie-window and reservation-shape position.
    #[test]
    fn empty_paragraph_spellings_produce_identical_fld_state_and_reports() {
        fn snapshot(state: &State) -> (Vec<(u64, u64, u64, u64, u64, u64, usize, u64)>, (u64, u64, u64), FieldTie, usize) {
            let owner_snap = |o: &FieldOwner| (o.c.lo, o.c.canon, o.c.hi, o.l.lo, o.l.canon, o.l.hi, o.para_depth, o.pref);
            let mut owners = Vec::with_capacity(1 + state.fld_boxes.len());
            owners.push(owner_snap(&state.fld_root));
            for b in &state.fld_boxes {
                owners.push(owner_snap(b));
            }
            (owners, (state.fld_closed.lo, state.fld_closed.canon, state.fld_closed.hi), state.fld_tie, state.fld_extra_end)
        }

        let p_id = ElemId { ns: Some(NS_W.as_bytes()), local: "p".to_string(), unknown: None, unresolved: false };
        let box_id = ElemId { ns: Some(NS_W.as_bytes()), local: "txbxContent".to_string(), unknown: None, unresolved: false };
        let reader = XmlReader::new("");
        let res = reader.resolver();

        let apply_both = |setup: fn(&mut State, &ElemId, &ElemId)| {
            let mut s_empty = State::default();
            let mut s_pair = State::default();
            setup(&mut s_empty, &p_id, &box_id);
            setup(&mut s_pair, &p_id, &box_id);

            let mut acc_e = Acc::with_limits(crate::Limits::default());
            on_empty(&mut s_empty, &p_id, &[], res, PartRole::Main, "word/document.xml", &mut acc_e);

            let mut acc_p = Acc::with_limits(crate::Limits::default());
            on_open(&mut s_pair, &p_id, &[], res, PartRole::Main, "word/document.xml", &mut acc_p);
            close_fld_scope(&mut s_pair, true, false);

            assert!(snapshot(&s_empty) == snapshot(&s_pair), "state diverged between <w:p/> and <w:p></w:p>");
            (s_empty, s_pair)
        };

        // (a) Inside an open paragraph right after canonical `begin` (tie window):
        // both spellings fold `L` into `C` and flip `EligibleBegin(0, false)` -> `EligibleBegin(0, true)`.
        let (s_empty, _) = apply_both(|state, p_id, _| {
            open_fld_scope(state, p_id);
            record_fld_char_kind(state, Some("begin"));
        });
        assert_eq!((s_empty.fld_root.c.lo, s_empty.fld_root.c.canon, s_empty.fld_root.c.hi), (1, 1, 1));
        assert_eq!((s_empty.fld_root.l.lo, s_empty.fld_root.l.canon, s_empty.fld_root.l.hi), (0, 0, 0));
        assert_eq!(s_empty.fld_root.para_depth, 1);
        assert!(s_empty.fld_tie == FieldTie::EligibleBegin(0, true));

        // (b) Inside an open paragraph while a `HeldBegin(0)` is active: both spellings release the hold.
        let (s_held, _) = apply_both(|state, p_id, _| {
            open_fld_scope(state, p_id);
            record_fld_char_kind(state, Some("begin"));
            close_fld_scope(state, true, false);
            open_fld_scope(state, p_id);
            state.fld_tie = FieldTie::HeldBegin(0);
        });
        assert!(s_held.fld_tie == FieldTie::None);
        assert_eq!((s_held.fld_root.c.lo, s_held.fld_root.c.canon, s_held.fld_root.c.hi), (0, 1, 2));

        // (c) Between paragraphs (`para_depth == 0`) in the deferred reservation window:
        // both spellings keep `EligibleBegin(0, true)` and `para_depth == 0`.
        let (s_between, _) = apply_both(|state, p_id, _| {
            open_fld_scope(state, p_id);
            record_fld_char_kind(state, Some("begin"));
            close_fld_scope(state, true, false);
        });
        assert_eq!(s_between.fld_root.para_depth, 0);
        assert!(s_between.fld_tie == FieldTie::EligibleBegin(0, true));

        // (d) Inside a textbox paragraph right after canonical `begin`:
        // both spellings fold the textbox owner's `L` into `C` and flip `EligibleBegin(1, true)`.
        let (s_box, _) = apply_both(|state, p_id, box_id| {
            open_fld_scope(state, p_id);
            open_fld_scope(state, box_id);
            open_fld_scope(state, p_id);
            record_fld_char_kind(state, Some("begin"));
        });
        assert_eq!(s_box.fld_boxes.len(), 1);
        assert_eq!((s_box.fld_boxes[0].c.lo, s_box.fld_boxes[0].l.lo, s_box.fld_boxes[0].para_depth), (1, 0, 1));
        assert!(s_box.fld_tie == FieldTie::EligibleBegin(1, true));

        // End-to-end `scan_part` report equality for both spellings across tie-window and reservation shapes.
        let templates = [
            // Empty paragraph in tie window inside one outer paragraph
            r#"<w:p><w:r><w:fldChar w:fldCharType="begin"/></w:r>{EMPTY_P}<w:r><w:fldChar w:fldCharType="Begin"/><w:fldChar w:fldCharType="end"/></w:r></w:p>"#,
            // Deferred reservation shape with empty paragraph between paragraphs
            r#"<w:p><w:r><w:fldChar w:fldCharType="begin"/></w:r></w:p>{EMPTY_P}<w:p><w:r><w:fldChar w:fldCharType="Begin"/><w:fldChar w:fldCharType="end"/></w:r></w:p>"#,
            // Deferred reservation shape with empty paragraph inside second paragraph between Begin and end
            r#"<w:p><w:r><w:fldChar w:fldCharType="begin"/></w:r></w:p><w:p><w:r><w:fldChar w:fldCharType="Begin"/></w:r>{EMPTY_P}<w:r><w:fldChar w:fldCharType="end"/></w:r></w:p>"#,
            // Empty paragraph inside a textbox paragraph tie window
            r#"<w:p><w:r><w:txbxContent><w:p><w:r><w:fldChar w:fldCharType="begin"/></w:r>{EMPTY_P}<w:r><w:fldChar w:fldCharType="Begin"/><w:fldChar w:fldCharType="end"/></w:r></w:p></w:txbxContent></w:r></w:p>"#,
        ];
        for tmpl in templates {
            let xml_self = format!(r#"<w:document xmlns:w="{NS_W}"><w:body>{}</w:body></w:document>"#, tmpl.replace("{EMPTY_P}", "<w:p/>"));
            let xml_pair = format!(r#"<w:document xmlns:w="{NS_W}"><w:body>{}</w:body></w:document>"#, tmpl.replace("{EMPTY_P}", "<w:p></w:p>"));
            let (_, rep_self) = scan_fld_xml(&xml_self, crate::Limits::default());
            let (_, rep_pair) = scan_fld_xml(&xml_pair, crate::Limits::default());
            assert_eq!(rep_self.verdict, rep_pair.verdict, "verdict mismatch on {tmpl}");
            assert_eq!(rep_self.findings.len(), rep_pair.findings.len(), "findings mismatch on {tmpl}");
            assert_eq!(rep_self.coverage_notes, rep_pair.coverage_notes, "notes mismatch on {tmpl}");
        }
    }

    /// Event-cut sweep (I7 prefix permanence and I8 completion discipline): test every budget stop
    /// `1..=full` and every malformed EOF prefix cut on representative cross-scope streams.
    #[test]
    fn event_cut_sweep_prefix_permanence_and_completion_discipline() {
        let bodies = [
            r#"<w:p><w:r><w:fldChar w:fldCharType="end"/><w:fldChar w:fldCharType="xyz"/></w:r></w:p>"#,
            r#"<w:p><w:r><w:fldChar w:fldCharType="begin"/></w:r></w:p><w:p><w:r><w:fldChar w:fldCharType="Begin"/><w:fldChar w:fldCharType="end"/></w:r></w:p>"#,
            r#"<w:p><w:r><w:fldChar w:fldCharType="begin"/></w:r></w:p><w:p><w:r><w:fldChar w:fldCharType="Begin"/></w:r></w:p>"#,
            r#"<w:p><w:r><w:txbxContent><w:p><w:r><w:fldChar w:fldCharType="begin"/></w:r></w:p></w:txbxContent><w:fldChar w:fldCharType="Begin"/><w:fldChar w:fldCharType="end"/></w:r></w:p>"#,
            r#"<w:p><w:r><w:fldChar w:fldCharType="Begin"/><w:txbxContent><w:p><w:r><w:fldChar w:fldCharType="end"/><w:fldChar w:fldCharType="end"/></w:r></w:p></w:txbxContent></w:r></w:p>"#,
            r#"<w:p><w:r><w:fldChar w:fldCharType="begin"/></w:r></w:p><w:p><w:r><w:fldChar w:fldCharType="Begin"/><w:txbxContent><w:p><w:r><w:fldChar w:fldCharType="end"/></w:r></w:p></w:txbxContent><w:fldChar w:fldCharType="end"/></w:r></w:p>"#,
        ];

        for body in bodies {
            let xml = format!(r#"<w:document xmlns:w="{NS_W}"><w:body>{body}</w:body></w:document>"#);
            let (_, full) = scan_fld_xml(&xml, crate::Limits::default());
            let final_extra = extra_end_count(&full);
            let mut prev_extra = 0usize;

            for limit in 1..=40usize {
                let limits = crate::Limits { events: limit, ..crate::Limits::default() };
                let (_, rep) = scan_fld_xml(&xml, limits);
                let budget_hit = rep.coverage_notes.iter().any(|n| n.contains("XML events"));
                let cur_extra = extra_end_count(&rep);
                // I7: extra-end count is monotone non-decreasing across prefixes and never exceeds final.
                assert!(cur_extra >= prev_extra, "non-monotone extra end at limit {limit} on {body}: {cur_extra} < {prev_extra}");
                assert!(cur_extra <= final_extra, "excess extra end at limit {limit} on {body}: {cur_extra} > {final_extra}");
                prev_extra = cur_extra;
                // I8: an incomplete (budget-stopped) scan must never emit a completion-only begin Error.
                if budget_hit {
                    assert!(
                        !rep.findings.iter().any(|f| f.rule == "FLD-UNBALANCED" && f.message.contains("unclosed")),
                        "completion-only begin Error emitted on budget stop (limit {limit}) for {body}: {rep:?}"
                    );
                }
            }
            assert_eq!(prev_extra, final_extra, "final extra end mismatch for {body}");

            // Malformed EOF sweep at every `<` cut after `<w:body>`.
            let body_start = xml.find("<w:body>").unwrap() + "<w:body>".len();
            let mut prev_mal_extra = 0usize;
            for (offset, _) in xml[body_start..].match_indices('<') {
                let cut = &xml[..body_start + offset];
                let (scan_cut, rep_cut) = scan_fld_xml(cut, crate::Limits::default());
                assert!(scan_cut.malformed.is_some());
                let cur_extra = extra_end_count(&rep_cut);
                assert!(cur_extra >= prev_mal_extra && cur_extra <= final_extra, "malformed cut {offset} on {body}: {cur_extra}");
                prev_mal_extra = cur_extra;
                // I8: never emit completion-only begin Error on malformed scan.
                assert!(
                    !rep_cut.findings.iter().any(|f| f.rule == "FLD-UNBALANCED" && f.message.contains("unclosed")),
                    "completion-only begin Error on malformed cut {offset} for {body}: {rep_cut:?}"
                );
            }
        }

        fn extra_end_count(report: &crate::Report) -> usize {
            report
                .findings
                .iter()
                .find(|f| f.rule == "FLD-UNBALANCED" && f.message.contains("w:fldChar end(s)"))
                .and_then(|f| f.message.split("has ").nth(1)?.split(' ').next()?.parse().ok())
                .unwrap_or(0)
        }
    }

    #[derive(Clone, Copy, PartialEq, Eq, Debug)]
    enum FldEv {
        OpenP,
        CloseP,
        OpenBox,
        CloseBox,
        Begin,
        End,
        CapBegin, // exact operative "Begin"
        OtherX,   // generic Y ("sep")
    }

    #[derive(Clone, Copy)]
    enum BalEv {
        Begin,
        End,
        Odd,
    }

    fn assert_fld_i2_state(state: &State, ctx: &str) {
        let check_depth = |d: FieldDepth, name: &str| {
            assert!(d.lo <= d.canon && d.canon <= d.hi, "I2 order broken ({name}) at {ctx}: ({},{},{})", d.lo, d.canon, d.hi);
        };
        check_depth(state.fld_closed, "D");
        let rq = fld_unclosed_begins(state);
        let check_owner = |o: &FieldOwner, idx: usize| {
            check_depth(o.c, "C");
            check_depth(o.l, "L");
            let a = o.total();
            check_depth(a, "A");
            assert!(o.pref <= a.hi - a.canon, "I2 pref bound broken (owner {idx}) at {ctx}: f={} gap={}", o.pref, a.hi - a.canon);
            if rq.saturating_sub(a.lo) == 0 {
                assert_eq!(o.pref, 0, "I2 stale pref (owner {idx}) at {ctx}: f={}", o.pref);
            }
        };
        check_owner(&state.fld_root, 0);
        for (i, b) in state.fld_boxes.iter().enumerate() {
            check_owner(b, i + 1);
        }
    }

    fn step_fld_balance(state: &mut State, ev: FldEv) -> bool {
        let kind = match ev {
            FldEv::Begin => Some("begin"),
            FldEv::End => Some("end"),
            FldEv::CapBegin => Some("Begin"),
            FldEv::OtherX => Some("sep"),
            FldEv::OpenP | FldEv::CloseP | FldEv::OpenBox | FldEv::CloseBox => return false,
        };
        record_fld_char_kind(state, kind)
    }

    /// Run `events` through the scanner's field-matcher functions, checking I2 after every event.
    fn run_fld_events(events: &[FldEv]) -> (u64, usize, Vec<usize>) {
        let mut state = State::default();
        let mut reserved_end_indices = Vec::new();
        let p_id = ElemId { ns: Some(NS_W.as_bytes()), local: "p".to_string(), unknown: None, unresolved: false };
        let box_id = ElemId { ns: Some(NS_W.as_bytes()), local: "txbxContent".to_string(), unknown: None, unresolved: false };
        for (pos, &ev) in events.iter().enumerate() {
            match ev {
                FldEv::OpenP => open_fld_scope(&mut state, &p_id),
                FldEv::CloseP => close_fld_scope(&mut state, true, false),
                FldEv::OpenBox => open_fld_scope(&mut state, &box_id),
                FldEv::CloseBox => close_fld_scope(&mut state, false, true),
                FldEv::Begin | FldEv::End | FldEv::CapBegin | FldEv::OtherX => {
                    if step_fld_balance(&mut state, ev) {
                        reserved_end_indices.push(pos);
                    }
                }
            }
            assert_fld_i2_state(&state, &format!("{events:?}@{pos}"));
        }
        fld_release_hold(&mut state);
        assert_fld_i2_state(&state, &format!("{events:?}@end"));
        (fld_unclosed_begins(&state), state.fld_extra_end, reserved_end_indices)
    }

    fn cross_check_fld_xml(events: &[FldEv], expected_unclosed: u64, expected_extra: usize) {
        let mut body = String::new();
        for &ev in events {
            match ev {
                FldEv::OpenP => body.push_str("<w:p>"),
                FldEv::CloseP => body.push_str("</w:p>"),
                FldEv::OpenBox => body.push_str("<w:r><w:txbxContent>"),
                FldEv::CloseBox => body.push_str("</w:txbxContent></w:r>"),
                FldEv::Begin => body.push_str(r#"<w:r><w:fldChar w:fldCharType="begin"/></w:r>"#),
                FldEv::End => body.push_str(r#"<w:r><w:fldChar w:fldCharType="end"/></w:r>"#),
                FldEv::CapBegin => body.push_str(r#"<w:r><w:fldChar w:fldCharType="Begin"/></w:r>"#),
                FldEv::OtherX => body.push_str(r#"<w:r><w:fldChar w:fldCharType="sep"/></w:r>"#),
            }
        }
        let xml = format!(r#"<w:document xmlns:w="{NS_W}"><w:body>{body}</w:body></w:document>"#);
        let (_, rep) = scan_fld_xml(&xml, crate::Limits::default());
        // Port ruling: any noncanonical fldCharType in the part sets the part-wide flag and
        // upstream's gates suppress both field-balance reports, whatever the matcher counted.
        if events.iter().any(|&ev| matches!(ev, FldEv::CapBegin | FldEv::OtherX)) {
            assert_eq!(rep.verdict, crate::Verdict::Pass, "XML gated mismatch on {events:?}: {rep:?}");
            assert!(!has_any_fld(&rep), "XML gated mismatch on {events:?}: {rep:?}");
        } else if expected_unclosed == 0 && expected_extra == 0 {
            assert_eq!(rep.verdict, crate::Verdict::Pass, "XML mismatch on {events:?}: {rep:?}");
        } else {
            assert_eq!(rep.verdict, crate::Verdict::Fail, "XML mismatch on {events:?}: {rep:?}");
            if expected_unclosed > 0 {
                assert!(has_fld_unclosed(&rep, expected_unclosed as usize), "XML unclosed mismatch on {events:?}: {rep:?}");
            }
            if expected_extra > 0 {
                assert!(has_fld_extra(&rep, expected_extra), "XML extra mismatch on {events:?}: {rep:?}");
            }
        }
    }

    fn reserved_begin_positions(events: &[FldEv], reserved_ends: &[usize]) -> Vec<usize> {
        reserved_ends
            .iter()
            .map(|&end_pos| (0..end_pos).rev().find(|&i| matches!(events[i], FldEv::Begin | FldEv::End | FldEv::CapBegin | FldEv::OtherX)).unwrap())
            .collect()
    }

    /// I11 reference: global extra-end count treating every unreserved X as an opener (+1) and
    /// every reserved `(Begin, e)` pair as net 0.
    fn global_fld_extra_ref(events: &[FldEv], reserved_ends: &[usize]) -> usize {
        let reserved_begins = reserved_begin_positions(events, reserved_ends);
        let mut hi = 0usize;
        let mut extra = 0usize;
        for (i, &ev) in events.iter().enumerate() {
            if reserved_ends.contains(&i) || reserved_begins.contains(&i) {
                continue;
            }
            match ev {
                FldEv::Begin | FldEv::CapBegin | FldEv::OtherX => hi += 1,
                FldEv::End => {
                    if hi > 0 {
                        hi -= 1;
                    } else {
                        extra += 1;
                    }
                }
                FldEv::OpenP | FldEv::CloseP | FldEv::OpenBox | FldEv::CloseBox => {}
            }
        }
        extra
    }

    fn canonical_counter_ref(toks: &[FldEv]) -> (u64, usize) {
        let mut d = 0u64;
        let mut x = 0usize;
        for &t in toks {
            if t == FldEv::Begin {
                d += 1;
            } else if d > 0 {
                d -= 1;
            } else {
                x += 1;
            }
        }
        (d, x)
    }

    /// Ownership-respecting witness search: every clean Pass must admit an assignment of
    /// {Open, Neutral, Close(own owner only)} to each unreserved X and {Close(any owner)} to each
    /// unreserved canonical `e` ending with all owners at 0.
    fn has_fld_witness(events: &[FldEv], reserved_ends: &[usize]) -> bool {
        let reserved_begins = reserved_begin_positions(events, reserved_ends);
        let mut seq: Vec<(usize, BalEv)> = Vec::new();
        let mut stack = vec![0usize];
        let mut next_owner = 1usize;
        for (i, &ev) in events.iter().enumerate() {
            match ev {
                FldEv::OpenBox => {
                    stack.push(next_owner);
                    next_owner += 1;
                }
                FldEv::CloseBox => {
                    stack.pop();
                }
                FldEv::OpenP | FldEv::CloseP => {}
                FldEv::Begin | FldEv::End | FldEv::CapBegin | FldEv::OtherX => {
                    if !reserved_ends.contains(&i) && !reserved_begins.contains(&i) {
                        let bal = match ev {
                            FldEv::Begin => BalEv::Begin,
                            FldEv::End => BalEv::End,
                            _ => BalEv::Odd,
                        };
                        seq.push((*stack.last().unwrap(), bal));
                    }
                }
            }
        }
        let mut open = vec![0u8; next_owner];
        fn dfs(seq: &[(usize, BalEv)], idx: usize, open: &mut [u8]) -> bool {
            if idx == seq.len() {
                return open.iter().all(|&c| c == 0);
            }
            let (owner, ev) = seq[idx];
            match ev {
                BalEv::Begin => {
                    open[owner] += 1;
                    let ok = dfs(seq, idx + 1, open);
                    open[owner] -= 1;
                    ok
                }
                BalEv::End => {
                    for k in 0..open.len() {
                        if open[k] > 0 {
                            open[k] -= 1;
                            if dfs(seq, idx + 1, open) {
                                open[k] += 1;
                                return true;
                            }
                            open[k] += 1;
                        }
                    }
                    false
                }
                BalEv::Odd => {
                    if dfs(seq, idx + 1, open) {
                        return true;
                    }
                    if open[owner] > 0 {
                        open[owner] -= 1;
                        if dfs(seq, idx + 1, open) {
                            open[owner] += 1;
                            return true;
                        }
                        open[owner] += 1;
                    }
                    open[owner] += 1;
                    let ok = dfs(seq, idx + 1, open);
                    open[owner] -= 1;
                    ok
                }
            }
        }
        dfs(&seq, 0, &mut open)
    }

    fn decode_fld_tokens(len: usize, mut mask: usize) -> Vec<FldEv> {
        let alphabet = [FldEv::Begin, FldEv::End, FldEv::CapBegin, FldEv::OtherX];
        let mut toks = Vec::with_capacity(len);
        for _ in 0..len {
            toks.push(alphabet[mask % 4]);
            mask /= 4;
        }
        toks
    }

    /// Exhaustive same-owner check over lengths 1..=6 (5,460 streams): proves I2, I6, I9 (all
    /// paragraph partitions for passing streams of length 1..=5), I11, witness soundness, and XML
    /// `scan_part` agreement.
    #[test]
    fn exhaustive_same_owner_i2_i6_i9_i11_and_witness() {
        let mut xml_checked = 0usize;
        for len in 1..=6usize {
            for mask in 0..4usize.pow(len as u32) {
                let toks = decode_fld_tokens(len, mask);
                let mut single = Vec::with_capacity(len + 2);
                single.push(FldEv::OpenP);
                single.extend_from_slice(&toks);
                single.push(FldEv::CloseP);

                let (u, e, res) = run_fld_events(&single);
                assert_eq!(e, global_fld_extra_ref(&single, &res), "I11 failed on {single:?}");
                if u == 0 && e == 0 {
                    assert!(has_fld_witness(&single, &res), "no witness for Pass on {single:?}");
                }
                if toks.iter().all(|&t| matches!(t, FldEv::Begin | FldEv::End)) {
                    assert_eq!((u, e), canonical_counter_ref(&toks), "I6 canonical mismatch on {single:?}");
                }
                if len <= 3 || mask % 97 == 0 {
                    cross_check_fld_xml(&single, u, e);
                    xml_checked += 1;
                }
                if len <= 5 && u == 0 && e == 0 {
                    check_i9_all_splits(&toks);
                }
            }
        }
        assert!(xml_checked > 100);

        fn check_i9_all_splits(toks: &[FldEv]) {
            let len = toks.len();
            for split_mask in 1..(1usize << (len - 1)) {
                let mut split = Vec::with_capacity(len * 3);
                split.push(FldEv::OpenP);
                for (i, &t) in toks.iter().enumerate() {
                    split.push(t);
                    if i + 1 < len && (split_mask & (1 << i)) != 0 {
                        split.push(FldEv::CloseP);
                        split.push(FldEv::OpenP);
                    }
                }
                split.push(FldEv::CloseP);
                let (su, se, sres) = run_fld_events(&split);
                assert_eq!(se, global_fld_extra_ref(&split, &sres), "I11 failed on split {split:?}");
                if su == 0 && se == 0 {
                    assert!(has_fld_witness(&split, &sres), "no witness for split Pass {split:?}");
                } else {
                    assert!(!sres.is_empty(), "I9 violated: splitting passing {toks:?} produced ({su},{se}) without I4 reservation in {split:?}");
                    assert_eq!(se, 0, "I9 violated: splitting passing {toks:?} produced extra end in {split:?}");
                }
            }
        }
    }

    /// Exhaustive 1-box and 2-box (sibling + nested) check over lengths 2..=4: proves I2, I6
    /// canonical exactness, I11 exhaustion before extra (no owner exception), and ownership-respecting
    /// witness soundness.
    #[test]
    fn exhaustive_box_i2_i6_i11_and_witness() {
        let check_stream = |evs: &[FldEv], toks: &[FldEv]| {
            let (u, e, res) = run_fld_events(evs);
            assert_eq!(e, global_fld_extra_ref(evs, &res), "I11 box failed on {evs:?}");
            if u == 0 && e == 0 {
                assert!(has_fld_witness(evs, &res), "no witness for box Pass {evs:?}");
                // I9 on box streams: inserting a paragraph split between any two adjacent elements
                // inside either the outer paragraph or a box paragraph must not fail unless an I4
                // reservation changes.
                for cut in 1..evs.len() {
                    if matches!(evs[cut - 1], FldEv::OpenP | FldEv::CloseP | FldEv::OpenBox)
                        || matches!(evs[cut], FldEv::OpenP | FldEv::CloseP | FldEv::CloseBox)
                    {
                        continue;
                    }
                    let mut split = Vec::with_capacity(evs.len() + 2);
                    split.extend_from_slice(&evs[..cut]);
                    split.push(FldEv::CloseP);
                    split.push(FldEv::OpenP);
                    split.extend_from_slice(&evs[cut..]);
                    let (su, se, sres) = run_fld_events(&split);
                    assert_eq!(se, global_fld_extra_ref(&split, &sres), "I11 box-split failed on {split:?}");
                    if su != 0 || se != 0 {
                        assert!(sres != res && !sres.is_empty(), "I9 box-split violated on {evs:?} -> {split:?}: ({su},{se})");
                        assert_eq!(se, 0, "I9 box-split produced extra end on {split:?}");
                    }
                }
            }
            if toks.iter().all(|&t| matches!(t, FldEv::Begin | FldEv::End)) {
                assert_eq!((u, e), canonical_counter_ref(toks), "I6 box canonical mismatch on {evs:?}");
            }
        };

        for len in 2..=4usize {
            for mask in 0..4usize.pow(len as u32) {
                let toks = decode_fld_tokens(len, mask);
                for a in 0..len {
                    for b in (a + 1)..=len {
                        let mut evs = Vec::with_capacity(len + 6);
                        evs.push(FldEv::OpenP);
                        evs.extend_from_slice(&toks[..a]);
                        evs.push(FldEv::OpenBox);
                        evs.push(FldEv::OpenP);
                        evs.extend_from_slice(&toks[a..b]);
                        evs.push(FldEv::CloseP);
                        evs.push(FldEv::CloseBox);
                        evs.extend_from_slice(&toks[b..]);
                        evs.push(FldEv::CloseP);
                        check_stream(&evs, &toks);
                    }
                }
                if len <= 3 {
                    let mut sib =
                        vec![FldEv::OpenP, FldEv::OpenBox, FldEv::OpenP, toks[0], FldEv::CloseP, FldEv::CloseBox, FldEv::OpenBox, FldEv::OpenP];
                    sib.extend_from_slice(&toks[1..]);
                    sib.extend_from_slice(&[FldEv::CloseP, FldEv::CloseBox, FldEv::CloseP]);
                    check_stream(&sib, &toks);

                    let mut nest = vec![FldEv::OpenP, FldEv::OpenBox, FldEv::OpenP, toks[0], FldEv::OpenBox, FldEv::OpenP];
                    nest.extend_from_slice(&toks[1..]);
                    nest.extend_from_slice(&[FldEv::CloseP, FldEv::CloseBox, FldEv::CloseP, FldEv::CloseBox, FldEv::CloseP]);
                    check_stream(&nest, &toks);
                }
            }
        }
    }

    /// Direct matcher count assertions for cross-scope F2 textbox streams and their same-owner
    /// control: the exhaustive witness check permits a zero count because `CapBegin` can act as
    /// neutral, so pin the matcher's local-pairing preference directly.
    #[test]
    fn f2_cross_scope_textbox_matcher_counts() {
        use FldEv::*;

        let cases: &[(&str, &[FldEv], (u64, usize))] = &[
            // (a) Same-paragraph textbox: End pairs locally with box-outside CapBegin; textbox begin stays unclosed.
            ("same-paragraph textbox [T([b]) Begin e]", &[OpenP, OpenBox, OpenP, Begin, CloseP, CloseBox, CapBegin, End, CloseP], (1, 0)),
            // (b) Next-paragraph variant: textbox begin stays unclosed across paragraph boundary.
            (
                "next-paragraph textbox [T([b])] [Begin e]",
                &[OpenP, OpenBox, OpenP, Begin, CloseP, CloseBox, CloseP, OpenP, CapBegin, End, CloseP],
                (1, 0),
            ),
            // (c) Reverse nesting: End pairs locally with box CapBegin; outer begin stays unclosed.
            ("reverse nesting [b T([Begin e])]", &[OpenP, Begin, OpenBox, OpenP, CapBegin, End, CloseP, CloseBox, CloseP], (1, 0)),
            // (d) Same-owner control: Begin, CapBegin, and End share one owner, so counts are (0, 0).
            ("same-owner control [b Begin e]", &[OpenP, Begin, CapBegin, End, CloseP], (0, 0)),
        ];

        for &(label, stream, expected) in cases {
            let (unclosed, extra, _) = run_fld_events(stream);
            assert_eq!((unclosed, extra), expected, "{label}: unexpected matcher counts for {stream:?}");
        }
    }

    /// I10 Finished-field neutrality: prepending complete, passing fields (including ones with
    /// positive residual `canon` and `hi`) at a completed boundary before every passing 1..=4
    /// same-owner and 1..=2-box construction never turns Pass into Fail.
    #[test]
    fn exhaustive_i10_finished_field_neutrality() {
        let mut suffixes: Vec<Vec<FldEv>> = Vec::new();
        for len in 1..=4usize {
            for mask in 0..4usize.pow(len as u32) {
                let toks = decode_fld_tokens(len, mask);
                let mut single = vec![FldEv::OpenP];
                single.extend_from_slice(&toks);
                single.push(FldEv::CloseP);
                if matches!(run_fld_events(&single), (0, 0, _)) {
                    suffixes.push(single);
                }
                if (2..=3).contains(&len) {
                    let mut boxed = vec![FldEv::OpenP, FldEv::OpenBox, FldEv::OpenP, toks[0], FldEv::CloseP, FldEv::CloseBox];
                    boxed.extend_from_slice(&toks[1..]);
                    boxed.push(FldEv::CloseP);
                    if matches!(run_fld_events(&boxed), (0, 0, _)) {
                        suffixes.push(boxed);
                    }
                }
            }
        }
        assert!(suffixes.len() > 100);

        let prefixes: Vec<Vec<FldEv>> = vec![
            vec![FldEv::OpenP, FldEv::Begin, FldEv::End, FldEv::CloseP],
            vec![FldEv::OpenP, FldEv::Begin, FldEv::OtherX, FldEv::CloseP],
            vec![FldEv::OpenP, FldEv::Begin, FldEv::CapBegin, FldEv::End, FldEv::CloseP],
            vec![FldEv::OpenP, FldEv::Begin, FldEv::CloseP, FldEv::OpenP, FldEv::OtherX, FldEv::CloseP, FldEv::OpenP, FldEv::End, FldEv::CloseP],
            vec![
                FldEv::OpenP,
                FldEv::Begin,
                FldEv::OpenBox,
                FldEv::OpenP,
                FldEv::Begin,
                FldEv::OtherX,
                FldEv::CloseP,
                FldEv::CloseBox,
                FldEv::OpenBox,
                FldEv::OpenP,
                FldEv::End,
                FldEv::CloseP,
                FldEv::CloseBox,
                FldEv::CloseP,
            ],
            vec![FldEv::OpenP, FldEv::OtherX, FldEv::OpenBox, FldEv::OpenP, FldEv::End, FldEv::CloseP, FldEv::CloseBox, FldEv::CloseP],
            vec![FldEv::OpenP, FldEv::OpenBox, FldEv::OpenP, FldEv::OtherX, FldEv::CloseP, FldEv::CloseBox, FldEv::End, FldEv::CloseP],
        ];
        for prefix in &prefixes {
            assert!(matches!(run_fld_events(prefix), (0, 0, _)), "I10 prefix must pass: {prefix:?}");
            for suffix in &suffixes {
                let mut combined = Vec::with_capacity(prefix.len() + suffix.len());
                combined.extend_from_slice(prefix);
                combined.extend_from_slice(suffix);
                let (cu, ce, _) = run_fld_events(&combined);
                assert_eq!((cu, ce), (0, 0), "I10 violated: prefix {prefix:?} + suffix {suffix:?} => ({cu},{ce})");
            }
        }
    }
    #[test]
    fn direct_child_entity_in_tc_withholds_struct_tc_no_p_in_scan_part() {
        let scan_main = |xml: &str| {
            let mut acc = Acc::with_limits(crate::Limits::default());
            let _ = scan_part("word/document.xml", xml, PartRole::Main, &mut acc);
            acc.finish()
        };

        // Pure external subset (UnresolvedSubset) and pure complete internal subset
        // (UncheckedReplacement): directly verify Verdict::Incomplete with zero findings.
        for (label, dtd, expected_entity_note) in [
            ("UnresolvedSubset", r#"<!DOCTYPE w:document SYSTEM "ext.dtd">"#, "unresolvable DOCTYPE subset"),
            ("UncheckedReplacement", r#"<!DOCTYPE w:document [<!ENTITY block "<w:p/>">]>"#, "was not expanded"),
        ] {
            let xml = format!(
                r#"<?xml version="1.0" encoding="UTF-8"?>{dtd}<w:document xmlns:w="{NS_W}"><w:body><w:tbl><w:tr><w:tc>&block;</w:tc></w:tr></w:tbl></w:body></w:document>"#
            );
            let report = scan_main(&xml);
            assert_eq!(report.verdict, crate::Verdict::Incomplete, "{label}: {report:?}");
            assert!(report.findings.is_empty(), "{label}: {report:?}");
            assert!(report.coverage_notes.iter().any(|n| n.contains(expected_entity_note)), "{label}: {report:?}");
            assert!(
                report
                    .coverage_notes
                    .iter()
                    .any(|n| n.contains("STRUCT-TC-NO-P") && n.contains("could not be decided") && n.contains("unexamined entity reference")),
                "{label}: {report:?}"
            );
            assert!(!report.coverage_notes.iter().any(|n| n.contains("STRUCT-TC-NO-P") && n.contains("unresolved namespace")), "{label}: {report:?}");
        }

        // Per-cell isolation: a sibling empty cell still fires STRUCT-TC-NO-P while the
        // entity-only cell withholds it.
        let sibling_xml = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?><!DOCTYPE w:document [<!ENTITY block "<w:p/>">]><w:document xmlns:w="{NS_W}"><w:body><w:tbl><w:tr><w:tc>&block;</w:tc><w:tc><w:tcPr/></w:tc></w:tr></w:tbl></w:body></w:document>"#
        );
        let sibling = scan_main(&sibling_xml);
        assert_eq!(
            sibling.findings.iter().filter(|f| f.rule == "STRUCT-TC-NO-P").count(),
            1,
            "only the empty sibling cell should produce STRUCT-TC-NO-P: {sibling:?}"
        );
        assert!(
            sibling
                .coverage_notes
                .iter()
                .any(|n| n.contains("STRUCT-TC-NO-P") && n.contains("could not be decided") && n.contains("unexamined entity reference")),
            "{sibling:?}"
        );

        // Distinct causes in one part: an unresolved-namespace cell and an entity-only cell
        // produce both separately-caused withholding notes.
        let both_xml = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?><!DOCTYPE w:document [<!ENTITY e "x"><!ENTITY block "<w:p/>">]><w:document xmlns:w="{NS_W}"><w:body><w:tbl><w:tr><w:tc><q:p xmlns:q="urn:&e;"/></w:tc><w:tc>&block;</w:tc></w:tr></w:tbl></w:body></w:document>"#
        );
        let both = scan_main(&both_xml);
        assert_eq!(both.verdict, crate::Verdict::Incomplete, "{both:?}");
        assert!(both.findings.is_empty(), "{both:?}");
        assert!(both.coverage_notes.iter().any(|n| n.contains("STRUCT-TC-NO-P") && n.contains("unresolved namespace")), "{both:?}");
        assert!(both.coverage_notes.iter().any(|n| n.contains("STRUCT-TC-NO-P") && n.contains("unexamined entity reference")), "{both:?}");

        // Non-main story part: close_cell is scoped to main, so no STRUCT-TC-NO-P withhold note is emitted.
        let hdr_xml = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?><!DOCTYPE w:hdr [<!ENTITY block "<w:p/>">]><w:hdr xmlns:w="{NS_W}"><w:tbl><w:tr><w:tc>&block;</w:tc></w:tr></w:tbl></w:hdr>"#
        );
        let mut acc = Acc::with_limits(crate::Limits::default());
        let _ = scan_part("word/header1.xml", &hdr_xml, PartRole::Story, &mut acc);
        let hdr = acc.finish();
        assert!(hdr.findings.is_empty(), "{hdr:?}");
        assert!(!hdr.coverage_notes.iter().any(|n| n.contains("STRUCT-TC-NO-P")), "{hdr:?}");
    }
}
