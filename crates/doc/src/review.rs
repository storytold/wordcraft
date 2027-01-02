use super::{Blocks, Deserialize, Document, Serialize};
use crate::para::next_rev;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Comment {
    pub author: String,
    pub initials: String,
    /// ISO 8601.
    pub date: String,
    /// Reply to this comment id.
    pub parent: Option<u32>,
    pub resolved: bool,
    /// `Document::parts` id of the comment text.
    pub part: u32,
    /// Word's durable id for the comment (`w16cid:durableId`, hex), kept across saves so Word
    /// keeps tracking the same comment. `None` for comments made here: the writer assigns one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub durable_id: Option<String>,
    /// The comment's UTC timestamp: from the file (`w16cex:dateUtc`, where `date` is local time),
    /// or the time WordCraft stamped the comment with.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub date_utc: Option<String>,
    /// Which comment this is, among all the program has open (not part of equality, and not
    /// saved). Comment ids are reused once a comment is deleted, and every document counts its
    /// own from the start; an edit, a reply or an undo leaves the stamp as it is, and a copy of
    /// the comment gets a new one. Copied text names its comments by it (#11741).
    #[serde(skip, default = "next_rev")]
    pub stamp: u64,
}

impl Default for Comment {
    fn default() -> Self {
        Self {
            author: String::new(),
            initials: String::new(),
            date: String::new(),
            parent: None,
            resolved: false,
            part: 0,
            durable_id: None,
            date_utc: None,
            stamp: next_rev(),
        }
    }
}

impl PartialEq for Comment {
    fn eq(&self, o: &Self) -> bool {
        // Every field is named, so a new one can't be left out unnoticed.
        let Self { author, initials, date, parent, resolved, part, durable_id, date_utc, stamp: _ } = self;
        *author == o.author
            && *initials == o.initials
            && *date == o.date
            && *parent == o.parent
            && *resolved == o.resolved
            && *part == o.part
            && *durable_id == o.durable_id
            && *date_utc == o.date_utc
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub enum RevisionKind {
    #[default]
    Insert,
    Delete,
    Format,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Revision {
    pub kind: RevisionKind,
    pub author: String,
    pub date: String,
    /// A move (ECMA-376 §17.13.5.21–28): the name linking the source (an `Delete` revision,
    /// `w:moveFrom`) with the destination (an `Insert` revision, `w:moveTo`). `None` = a plain
    /// insertion or deletion.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub move_name: Option<String>,
    /// The change's UTC timestamp: from the file (`w16du:dateUtc`, where `date` is the local time
    /// Word writes in `w:date`), or the time WordCraft stamped the change with. `None` when the
    /// file doesn't give it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub date_utc: Option<String>,
}

impl Revision {
    pub fn new(kind: RevisionKind, author: impl Into<String>, date: impl Into<String>) -> Revision {
        Revision { kind, author: author.into(), date: date.into(), move_name: None, date_utc: None }
    }

    /// A change made here: `date` is the local wall-clock time it was made at, as Word writes
    /// `w:date`, and `date_utc` the same instant in UTC.
    pub fn made_at(kind: RevisionKind, author: impl Into<String>, date: impl Into<String>, utc: impl Into<String>) -> Revision {
        Revision { kind, author: author.into(), date: date.into(), move_name: None, date_utc: Some(utc.into()) }
    }

    /// The instant changes are grouped by: the UTC time when it is known, else `date`.
    pub fn instant(&self) -> &str {
        self.date_utc.as_deref().unwrap_or(&self.date)
    }
}

impl Document {
    /// The move name of revision `idx`, when it is one end of a move.
    pub fn move_name(&self, idx: Option<u32>) -> Option<&str> {
        idx.and_then(|i| self.revisions.get(i as usize)).and_then(|r| r.move_name.as_deref())
    }
}

/// The header/footer selection flags Compare changed to show the First and Even stories it
/// inserted, with the values they had, so `Reject All` can put them back (#5837).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct CompareHfFlags {
    /// Sections whose `title_page` Compare changed: the section's ordinal index in
    /// `Document::sections()` (`None` = the last section) and the value it had.
    pub title_page: Vec<(Option<usize>, bool)>,
    /// `even_odd_headers` before Compare changed it.
    pub even_odd: Option<bool>,
}

impl Document {
    /// Whether any section carries a `compare_title_page` tag.
    pub fn has_live_compare_title_page(&self) -> bool {
        !self.live_compare_title_page().is_empty()
    }

    /// The [`CompareHfFlags::title_page`] entries of the sections tagged now.
    fn live_compare_title_page(&self) -> Vec<(Option<usize>, bool)> {
        let sections = self.sections();
        let last = sections.len().saturating_sub(1);
        sections.iter().enumerate().filter_map(|(i, (_, s))| s.compare_title_page.0.map(|orig| ((i != last).then_some(i), orig))).collect()
    }

    /// Rebuilds the record's `title_page` list from the section tags, dropping the record when
    /// nothing remains tracked.
    pub fn sync_compare_hf_title_page(&mut self) {
        let title_page = self.live_compare_title_page();
        if let Some(flags) = self.compare_hf.as_mut() {
            flags.title_page = title_page;
            if flags.title_page.is_empty() && flags.even_odd.is_none() {
                self.compare_hf = None;
            }
        }
    }

    /// Drops the record and the section tags, leaving the flags as they are.
    pub fn clear_compare_hf(&mut self) {
        self.end_compare_hf(false);
    }

    /// Puts back the `title_page` and `even_odd_headers` values from before Compare, then drops
    /// the record and the section tags.
    pub fn restore_compare_hf(&mut self) {
        self.end_compare_hf(true);
    }

    fn end_compare_hf(&mut self, restore: bool) {
        if let Some(even_odd) = self.compare_hf.take().and_then(|f| f.even_odd)
            && restore
        {
            self.settings.even_odd_headers = even_odd;
        }
        for b in &mut self.body {
            if matches!(&**b, crate::Block::Para(p) if p.section.as_ref().is_some_and(|s| s.compare_title_page.0.is_some()))
                && let crate::Block::Para(p) = std::sync::Arc::make_mut(b)
                && let Some(sec) = p.section.as_deref_mut()
                && let Some(orig) = sec.compare_title_page.0.take()
                && restore
            {
                sec.title_page = orig;
                p.touch();
            }
        }
        if let Some(orig) = self.last_section.compare_title_page.0.take()
            && restore
        {
            self.last_section.title_page = orig;
        }
    }
}

/// A building block (Insert › Quick Parts, AutoText…) kept in the document's glossary
/// (ECMA-376 §17.12: `w:docPart`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct BuildingBlock {
    /// The entry's name (`w:docPartPr/w:name`).
    pub name: String,
    /// Its gallery (`w:category/w:gallery`: `docParts` for Quick Parts, `autoTxt` for AutoText…).
    pub gallery: String,
    /// Its category within the gallery (`w:category/w:name`, e.g. "General").
    pub category: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub description: String,
    /// The entry's identity (`w:guid`), kept as read.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub guid: String,
    /// The paragraph style it's associated with (`w:style`), kept as read.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub style: String,
    /// Its types (`w:types/w:type`: `normal`, `bbPlcHdr` for a content control's placeholder…).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub types: Vec<String>,
    /// How it's inserted (`w:behaviors/w:behavior`: `content`, `p`, `pg`).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub behaviors: Vec<String>,
    /// The content (`w:docPartBody`).
    pub blocks: Blocks,
}

/// The gallery Quick Parts saves to (`w:gallery w:val="docParts"`).
pub const QUICK_PARTS_GALLERY: &str = "docParts";

/// The AutoText gallery (`w:gallery w:val="autoTxt"`).
pub const AUTO_TEXT_GALLERY: &str = "autoTxt";
