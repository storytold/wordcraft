use super::{Blocks, Deserialize, Document, Pos, Serialize};
use crate::para::{InlineObject, OBJ};

impl Document {
    /// `p` moved past the comment-end markers right after it. A click at the end of text carrying a
    /// comment lands before its invisible end marker; typing or breaking the paragraph there would
    /// otherwise extend the marked range. A comment's range is fixed once made — change it by
    /// commenting again. Mirrors [`Document::past_field_ends`].
    pub fn past_comment_ends(&self, p: &Pos) -> Pos {
        let Some(para) = self.para_at(p) else { return p.clone() };
        let mut off = p.off;
        for (at, o) in para.objects_with_offsets().skip_while(|(at, _)| *at < p.off) {
            if at != off || !matches!(o, InlineObject::CommentEnd { .. }) {
                break;
            }
            off += OBJ.len_utf8();
        }
        Pos { off, ..p.clone() }
    }

    /// `p` moved past any run of range-field and comment end markers, alternating kinds included.
    /// Each helper stops at the other kind's marker, so one pass is not enough for `CommentEnd`,
    /// `FieldEnd`, `CommentEnd`; every pass advances or we are done.
    pub fn past_end_markers(&self, p: &Pos) -> Pos {
        let mut at = p.clone();
        loop {
            let next = self.past_comment_ends(&self.past_field_ends(&at));
            if next.off == at.off {
                return at;
            }
            at = next;
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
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
