//! The app-side edits a session carries, and how they land on the document.
//!
//! An [`Edit`] is the application's own intent, not a wire message: it names a session node id
//! ([`crate::ids`]) and carries the text, the formatting or the table geometry. Nothing here
//! serialises, and nothing decodes: the shared contract, when it lands, carries these values
//! between processes; the adapter only has to apply them, in the one order the relay sequenced
//! them, to every replica alike.
//!
//! Every edit is applied through the document's own primitives
//! (`insert_text`, `delete_range`, `insert_block`, `remove_block`, `Table::insert_row`,
//! `Table::insert_col`, `Table::delete_col`), so a node keeps its formatting, its kept source
//! markup and everything the model holds that this adapter does not name. That is what lets an
//! unmodelled drawing or a custom part survive a session round-trip: the adapter never re-encodes
//! a part it does not model.
//!
//! Each applied edit reports its inverse ([`Effect::inverse`]), which is what a per-user undo stack
//! stores. The inverses of this increment are exact for formatting, for the table structure and
//! for text: [`Edit::SetFormat`] carries the previous runs, paragraph mark and paragraph
//! properties; [`Edit::DeleteRange`] carries the removed span as a [`TextFragment`] (its text,
//! runs and inline objects, so formatting and a picture, field or note reference come back with
//! it); [`Edit::RemoveBlock`] hands the removed block back whole, with the ids its nodes already
//! had; [`Edit::RemoveRow`] and the column pair do the same for table geometry. The tracked-change
//! pair [`Edit::TrackInsert`]/[`Edit::TrackDelete`] records a revision, and [`Edit::ResolveRevision`]
//! accepts or rejects it: the text it drops and the marks it clears are restored by
//! [`Edit::RestoreRevision`], whose own inverse resolves the same revision again. Nothing in an
//! inverse mints an id, so replaying one spends nothing from the replica's slice. Lists are
//! document-level definitions, so [`Edit::ApplyList`] carries the id of the list it attaches to
//! and creates that definition when it is absent; a peer that took the same id for another kind
//! is refused `Stale` rather than joining the wrong list. Parts the model does not read are never
//! re-encoded; an object restored by a fragment keeps the story id it had, so a text box's part
//! survives the undo as it survives the session.

use std::collections::HashSet;
use std::sync::Arc;

use wordcraft_doc::numbering::{AbstractNum, ListKind, Num, levels_for};
use wordcraft_doc::para::OBJ;
use wordcraft_doc::props::{CharProps, NumRef, ParaProps, VMerge};
use wordcraft_doc::table::{MAX_COLS, MAX_ROWS, MAX_TABLE_DEPTH};
use wordcraft_doc::{
    Block, Blocks, Comment, Document, InlineObject, Paragraph, Part, PartKind, Path, Pos, Revision, RevisionKind, Row, Run, StoryRef, Table,
};

use crate::ids::{BlockId, IdMap, block_node_paths, cell_paths, row_paths};

/// What [`Edit::SetFormat`] changes in a paragraph. `None` leaves that part as it is.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FormatPatch {
    /// The paragraph's whole run list.
    pub runs: Option<Vec<Run>>,
    /// The formatting of the paragraph mark.
    pub mark: Option<CharProps>,
    /// The paragraph's own properties.
    pub props: Option<ParaProps>,
}

/// A copied span of one paragraph: its stored text, the runs that cover it and the inline objects
/// that sit in it. A deletion's inverse carries this, so undo restores the formatting and the
/// objects (a picture, a field, a note reference, a text box anchor) together with the characters.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TextFragment {
    /// The paragraph's stored bytes, U+FFFC for each object.
    pub text: String,
    /// Runs covering `text` exactly, as a paragraph keeps them.
    pub runs: Vec<Run>,
    /// The objects `text` holds, in text order.
    pub objects: Vec<InlineObject>,
}

/// One end of a comment's range: a byte offset in a paragraph, with the start or the end of the
/// comment at it. The anchor is carried, not looked up, so removal is ordered against text edits of
/// the same paragraph by the relay's scope lock and restoration inserts the markers where they were.
///
/// `at` is the offset in the paragraph's stored text **as if this comment's own two markers were
/// not there**: the start is where it will be, the end is where it will be with the start's
/// placeholder taken out. That frame is stable across insertion and removal, so an inverse can put
/// the same anchors back; `apply` adds or takes out the start's one placeholder when it reads the
/// markers in the stored text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommentAnchor {
    pub block: BlockId,
    pub at: usize,
    /// `true` for the end of the range, `false` for its start.
    pub end: bool,
}

/// One comment in a thread being restored by [`Edit::InsertCommentThread`]: its id, its entry,
/// its text story and the ids its nodes had when the thread was removed.
#[derive(Clone, Debug, PartialEq)]
pub struct CommentEntry {
    pub id: u32,
    pub comment: Comment,
    pub blocks: Blocks,
    pub ids: Vec<BlockId>,
}

/// A part of the document that two commands may not share: the edits that name the same scope do
/// not commute, so the relay orders them by refusing one built on a version behind the last writer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Scope {
    /// One paragraph's text and formatting: typing, deleting, formatting and a list edit on the
    /// same paragraph are ordered.
    Paragraph(BlockId),
    /// One table's shape: row and column geometry, named by a position, is ordered against every
    /// other shape change of that table.
    Shape(BlockId),
}

/// One edit of the document's body.
#[derive(Clone, Debug, PartialEq)]
pub enum Edit {
    /// Insert `text` into the paragraph at byte `at`.
    InsertText { block: BlockId, at: usize, text: String },
    /// Delete the bytes `from..to` of the paragraph.
    DeleteRange { block: BlockId, from: usize, to: usize },
    /// Remove the top-level paragraph and with it everything the model holds for it.
    RemoveParagraph { block: BlockId },
    /// Insert a new paragraph into `story` after `after` (or at the start of the story), carrying
    /// the id every replica will know it by. `after` names a block in the same story; the body is
    /// the story when it is absent.
    InsertParagraph { story: StoryRef, after: Option<BlockId>, id: BlockId, text: String },
    /// Remove a block, a paragraph or a table, with everything inside it. The inverse carries the
    /// block whole and the ids every node already had, so a replay mints nothing.
    RemoveBlock { block: BlockId },
    /// Restore a removed block into `story` with its content and the ids it had. `ids` follows
    /// [`crate::ids::block_node_paths`]: the block itself first, then a table's rows, cells and
    /// the blocks inside them. The inverse is [`Edit::RemoveBlock`].
    InsertBlock { story: StoryRef, after: Option<BlockId>, block: Box<Block>, ids: Vec<BlockId> },
    /// Replace a paragraph's runs, paragraph mark and/or paragraph properties with the values the
    /// author computed. `None` leaves that part as it is; at least one field changes something.
    SetFormat { block: BlockId, patch: Box<FormatPatch> },
    /// Insert a copied span of a paragraph at byte `at`: its text, runs and inline objects. This
    /// is [`Edit::DeleteRange`]'s inverse and the only edit that can put an object back.
    InsertFragment { block: BlockId, at: usize, fragment: Box<TextFragment> },
    /// Insert `row` into the table at row `index`, carrying the ids of the row, its cells and the
    /// blocks inside them (the order of [`crate::ids::row_paths`]).
    InsertRow { table: BlockId, index: usize, row: Row, ids: Vec<BlockId> },
    /// Restore a removed row and the vertical-merge flags the removal repaired in the row that
    /// followed it. `merges` names `(cell, expected, previous)` for each repaired cell: the cell's
    /// stable id, the flag it holds after the removal, and the flag to put back. Only those flags
    /// are written, and only after the cell is still the expected neighbour with the expected
    /// flag, so an acknowledged edit in a surviving cell is never overwritten and a cell another
    /// peer inserted in its place is never mistaken for the original. The inverse is
    /// [`Edit::RemoveRow`].
    RestoreRow { table: BlockId, index: usize, row: Row, ids: Vec<BlockId>, merges: Vec<(BlockId, VMerge, VMerge)> },
    /// Remove the table's row `index` with its content. A removal that repairs a vertical merge
    /// answers a [`Edit::RestoreRow`] rather than the whole previous table, so the undo restores
    /// the removed row and the changed flags without touching a surviving cell's content.
    RemoveRow { table: BlockId, index: usize },
    /// Insert a grid column at grid index `index`; `ids` names the cell and the paragraph each row
    /// that gains a cell receives (two ids per row, in row order).
    InsertColumn { table: BlockId, index: usize, ids: Vec<BlockId> },
    /// Remove grid column `index`, with the content of every cell it takes away. A spanning cell
    /// shrinks instead of disappearing; a row that the removal empties is dropped. The inverse is
    /// [`Edit::ReplaceTable`] carrying the table as it was, so merged cells, content-carrying and
    /// unevenly wide columns all restore exactly.
    RemoveColumn { table: BlockId, index: usize },
    /// Make each block an item at `level` of the list `num`, whose abstract definition is
    /// `abstract_id`. [`crate::session::DocSession::list_target`] picks an existing list of `kind`
    /// or the ids of the definition this edit creates; a list id another peer took for a
    /// different kind is refused [`EditError::Stale`] so the author syncs and retries.
    ApplyList { blocks: Vec<BlockId>, level: u8, kind: ListKind, num: u32, abstract_id: u32 },
    /// Undo [`Edit::ApplyList`]: put every block's previous numbering back and drop the definition
    /// entries the forward edit created — `created_num` for the list and `created_abstract` for
    /// the abstract definition, each only when nothing else references it. An abstract definition
    /// that already existed when the list was created stays. The inverse is the same
    /// [`Edit::ApplyList`], so redo restores the same list id.
    RestoreList {
        refs: Vec<(BlockId, Option<NumRef>)>,
        level: u8,
        kind: ListKind,
        num: u32,
        abstract_id: u32,
        created_num: bool,
        created_abstract: bool,
    },
    /// Replace a table's content whole, keeping the table's own id. `ids` follows
    /// [`crate::ids::block_node_paths`] of the carried table: the table itself first, then every
    /// row, cell and block inside it. The author of a merge or a split computes the new content
    /// and mints the ids of the nodes it creates (or reuses the ids of the nodes it keeps); every
    /// replica replaces the table and records the inverse, which is the exact previous table and
    /// the ids its nodes had. This is the inverse of [`Edit::RemoveColumn`] too.
    ReplaceTable { table: BlockId, content: Box<Table>, ids: Vec<BlockId> },
    /// Insert a comment: its text story (`comment.part`) with `blocks` and the ids its nodes get,
    /// its entry in `Document::comments`, and the two `CommentStart`/`CommentEnd` markers at
    /// `anchors`. Every value is the author's, so every replica creates the same comment id, part
    /// and nodes. The inverse is [`Edit::RemoveComment`] with the same anchors.
    InsertComment { id: u32, comment: Box<Comment>, blocks: Box<Blocks>, ids: Vec<BlockId>, anchors: Vec<CommentAnchor> },
    /// Remove a comment: the `CommentStart`/`CommentEnd` markers at `anchors`, its entry and its
    /// text story. The anchors travel with the edit (the author read them from its document), so
    /// the relay orders the removal against text edits of the same paragraph and the inverse can
    /// put every marker back exactly. A reply (a comment whose `parent` names another) carries no
    /// markers: its removal is the same edit with `anchors` empty, and the inverse is
    /// [`Edit::InsertReply`].
    RemoveComment { id: u32, anchors: Vec<CommentAnchor> },
    /// Insert a reply: a comment entry whose `parent` names the root, with its text story and the
    /// ids its nodes get, but no `CommentStart`/`CommentEnd` markers — a reply shares the root's
    /// anchor. The inverse is [`Edit::RemoveComment`] with empty anchors.
    InsertReply { id: u32, comment: Box<Comment>, blocks: Box<Blocks>, ids: Vec<BlockId> },
    /// Remove a comment thread: the root `id`, every reply below it and the root's markers at
    /// `anchors`. The inverse is [`Edit::InsertCommentThread`], which restores every entry and the
    /// markers.
    RemoveCommentThread { id: u32, anchors: Vec<CommentAnchor> },
    /// Restore a removed thread: every comment entry with its text story and the ids its nodes had,
    /// root first, and the root's markers at `anchors`. Its own inverse is
    /// [`Edit::RemoveCommentThread`] for the same root.
    InsertCommentThread { root: u32, entries: Vec<CommentEntry>, anchors: Vec<CommentAnchor> },
    /// Put a removed comment back through the insertion edit it carried as its inverse. This is
    /// the explicit restore path: unlike a fresh [`Edit::InsertComment`], it may bring back an id
    /// the room retired and a range whose markers already exist (even a pair an imported document
    /// split across stories). The relay accepts it only for the entry it recorded on removal.
    RestoreComment { edit: Box<Edit> },
    /// Set a comment's resolved flag. The inverse is the same edit with the previous value.
    SetCommentResolved { id: u32, resolved: bool },
    /// Insert `text` at `at` as a tracked insertion: the new run carries the revision `revision`
    /// (appended to `Document::revisions` on every replica). The inverse is a plain
    /// [`Edit::DeleteRange`]; its own inverse brings the tracked run back.
    TrackInsert { block: BlockId, at: usize, text: String, revision: Box<Revision> },
    /// Mark `from..to` as a tracked deletion without removing the text: the runs covering the span
    /// carry `del = Some(index)` of the revision. The inverse is [`Edit::SetRevisionMarks`] with
    /// the markers the span had, so undo and redo are exact.
    TrackDelete { block: BlockId, from: usize, to: usize, revision: Box<Revision> },
    /// Set the `ins`/`del` markers of subranges of a paragraph exactly: `(from, to, ins, del)`.
    /// This is the inverse mechanism of the tracked-change edits, the way [`Edit::InsertFragment`]
    /// is the inverse of a deletion. The edit's own inverse carries the previous markers.
    SetRevisionMarks { block: BlockId, marks: Vec<(usize, usize, Option<u32>, Option<u32>)> },
    /// Accept or reject the tracked text of revision `revision` in one paragraph: accept drops the
    /// text a deletion marked and keeps an insertion (clearing its mark), reject drops the text an
    /// insertion marked and keeps a deletion (clearing its mark). [`Edit::TrackInsert`] and
    /// [`Edit::TrackDelete`] are the operations that record a revision; the index is the entry's
    /// position in `Document::revisions` on every replica. A formatting-only revision is refused
    /// [`EditError::Unsupported`] (this increment resolves tracked text, not tracked formatting); a
    /// revision with no mark here is refused [`EditError::Stale`]. The inverse is
    /// [`Edit::RestoreRevision`], which puts the marks and the dropped text back exactly.
    ResolveRevision { block: BlockId, revision: u32, accept: bool },
    /// Undo or redo [`Edit::ResolveRevision`]: put back the text it dropped (`fragments`, at their
    /// stored offsets, ascending) and the `ins`/`del` markers it cleared (`marks`). Its own inverse
    /// is the [`Edit::ResolveRevision`] that produced it, so redo resolves the same revision again.
    RestoreRevision {
        block: BlockId,
        revision: u32,
        accept: bool,
        marks: Vec<(usize, usize, Option<u32>, Option<u32>)>,
        fragments: Vec<(usize, TextFragment)>,
    },
}

impl Edit {
    /// The block whose text this edit changes, when it changes one.
    pub fn text_block(&self) -> Option<BlockId> {
        match self {
            Edit::InsertText { block, .. }
            | Edit::DeleteRange { block, .. }
            | Edit::SetFormat { block, .. }
            | Edit::InsertFragment { block, .. }
            | Edit::TrackInsert { block, .. }
            | Edit::TrackDelete { block, .. }
            | Edit::SetRevisionMarks { block, .. } => Some(*block),
            Edit::ResolveRevision { block, .. } | Edit::RestoreRevision { block, .. } => Some(*block),
            Edit::InsertComment { anchors, .. } | Edit::RemoveComment { anchors, .. } => anchors.first().map(|anchor| anchor.block),
            Edit::RemoveCommentThread { anchors, .. } | Edit::InsertCommentThread { anchors, .. } => anchors.first().map(|anchor| anchor.block),
            Edit::InsertReply { .. } => None,
            Edit::RestoreComment { edit } => edit.text_block(),
            _ => None,
        }
    }

    /// The scopes this edit does not commute over. The relay keeps the last version that wrote
    /// each scope and refuses an edit built before it as `Stale`, so two typing, formatting or
    /// list edits of one paragraph, and two positional table edits of one table, never interleave
    /// half-applied. An id-addressed structural edit carries no scope: the id map makes it land on
    /// the node it names or be refused `Gone`.
    pub fn scopes(&self) -> Vec<Scope> {
        match self {
            Edit::InsertText { block, .. }
            | Edit::DeleteRange { block, .. }
            | Edit::SetFormat { block, .. }
            | Edit::InsertFragment { block, .. }
            | Edit::TrackInsert { block, .. }
            | Edit::TrackDelete { block, .. }
            | Edit::SetRevisionMarks { block, .. } => vec![Scope::Paragraph(*block)],
            Edit::ResolveRevision { block, .. } | Edit::RestoreRevision { block, .. } => vec![Scope::Paragraph(*block)],
            Edit::InsertComment { anchors, .. } | Edit::RemoveComment { anchors, .. } => {
                let mut scopes: Vec<Scope> = anchors.iter().map(|anchor| Scope::Paragraph(anchor.block)).collect();
                scopes.sort_unstable();
                scopes.dedup();
                scopes
            }
            Edit::RemoveCommentThread { anchors, .. } | Edit::InsertCommentThread { anchors, .. } => {
                let mut scopes: Vec<Scope> = anchors.iter().map(|anchor| Scope::Paragraph(anchor.block)).collect();
                scopes.sort_unstable();
                scopes.dedup();
                scopes
            }
            Edit::InsertReply { .. } => Vec::new(),
            Edit::RestoreComment { edit } => edit.scopes(),
            Edit::SetCommentResolved { .. } => Vec::new(),
            Edit::ApplyList { blocks, .. } => blocks.iter().map(|block| Scope::Paragraph(*block)).collect(),
            Edit::RestoreList { refs, .. } => refs.iter().map(|(block, _)| Scope::Paragraph(*block)).collect(),
            Edit::InsertRow { table, .. }
            | Edit::RestoreRow { table, .. }
            | Edit::RemoveRow { table, .. }
            | Edit::InsertColumn { table, .. }
            | Edit::RemoveColumn { table, .. }
            | Edit::ReplaceTable { table, .. } => {
                vec![Scope::Shape(*table)]
            }
            Edit::RemoveParagraph { .. } | Edit::InsertParagraph { .. } | Edit::RemoveBlock { .. } | Edit::InsertBlock { .. } => Vec::new(),
        }
    }

    /// The structural edits do not commute with anything else that addresses the same container;
    /// the relay sequences them.
    pub fn is_structural(&self) -> bool {
        matches!(
            self,
            Edit::RemoveParagraph { .. }
                | Edit::InsertParagraph { .. }
                | Edit::RemoveBlock { .. }
                | Edit::InsertBlock { .. }
                | Edit::InsertRow { .. }
                | Edit::RestoreRow { .. }
                | Edit::RemoveRow { .. }
                | Edit::InsertColumn { .. }
                | Edit::RemoveColumn { .. }
                | Edit::ReplaceTable { .. }
                | Edit::InsertComment { .. }
                | Edit::RemoveComment { .. }
                | Edit::InsertReply { .. }
                | Edit::RemoveCommentThread { .. }
                | Edit::InsertCommentThread { .. }
                | Edit::RestoreComment { .. }
        )
    }

    /// The table whose row or column geometry this edit names, when it names one.
    ///
    /// A row or column is named by its position, so such an edit means one row only against the
    /// table shape its author saw; the relay refuses it when the table changed shape after the
    /// author's version.
    pub fn container(&self) -> Option<BlockId> {
        match self {
            Edit::InsertRow { table, .. }
            | Edit::RestoreRow { table, .. }
            | Edit::RemoveRow { table, .. }
            | Edit::InsertColumn { table, .. }
            | Edit::RemoveColumn { table, .. } => Some(*table),
            _ => None,
        }
    }

    /// The comment entries a creation edit brings into circulation. The relay records their ids
    /// and parts for the room's whole life: a fresh creation never takes one again, while a
    /// [`Edit::RestoreComment`] may only bring back the entry the room retired.
    pub fn minted_comment_ids(&self) -> Vec<(u32, Comment)> {
        match self {
            Edit::InsertComment { id, comment, .. } | Edit::InsertReply { id, comment, .. } => vec![(*id, comment.as_ref().clone())],
            Edit::InsertCommentThread { entries, .. } => entries.iter().map(|entry| (entry.id, entry.comment.clone())).collect(),
            Edit::RestoreComment { edit } => edit.minted_comment_ids(),
            _ => Vec::new(),
        }
    }

    /// The text the author typed, when the edit carries some.
    pub fn typed_text(&self) -> Option<&str> {
        match self {
            Edit::InsertText { text, .. } | Edit::InsertParagraph { text, .. } | Edit::TrackInsert { text, .. } => Some(text),
            _ => None,
        }
    }
}

/// Why an edit did not land. Every variant is decided before the document changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditError {
    /// The node is gone: a structural edit that was sequenced first removed it.
    Gone,
    /// The edit addresses something this increment does not model (a node kind it does not edit, a
    /// comment with replies), or it is a no-op a caller should not have built.
    Unsupported,
    /// An offset past the paragraph or inside a character.
    BadOffset,
    /// The paragraph is the body's last one, which a document keeps.
    LastParagraph,
    /// The run list or the id list does not match the text or the nodes it is meant to describe.
    Mismatch,
    /// This replica has minted every id of its slice.
    Exhausted,
    /// The edit was built on a document state another sequenced edit has changed in a way this
    /// edit cannot reuse: a list id it expected free belongs to another kind. The author syncs
    /// and builds the edit again; nothing was applied.
    Stale,
}

impl std::fmt::Display for EditError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            EditError::Gone => "the node is gone",
            EditError::Unsupported => "the node or edit is not one this adapter models",
            EditError::BadOffset => "the offset is past the paragraph or inside a character",
            EditError::LastParagraph => "a document keeps its last paragraph",
            EditError::Mismatch => "the carried runs or ids do not describe what they are applied to",
            EditError::Exhausted => "this replica has no id left to mint",
            EditError::Stale => "the edit was built on a document state that has since changed",
        })
    }
}

/// What applying an edit produced.
#[derive(Clone, Debug, PartialEq)]
pub struct Effect {
    /// The edit that takes this one back, for the per-user undo stack.
    ///
    /// Formatting and table inverses are exact: they carry the previous runs, mark and props or
    /// the removed row and its ids. [`Edit::DeleteRange`]'s inverse carries the removed span as a
    /// [`TextFragment`] (text, runs and objects), and [`Edit::RemoveBlock`]'s inverse carries the
    /// block whole, so a text or paragraph restoration puts back the formatting and the inline
    /// objects too, not only the characters.
    pub inverse: Edit,
    /// The nodes whose content the edit touched, including the ones it created.
    pub touched: Vec<BlockId>,
}

/// Apply an edit to the document, through the document's own primitives.
///
/// The caller applies one edit at a time, in the order the relay sequenced them, on every
/// replica. An edit that cannot land changes nothing.
pub fn apply(doc: &mut Document, ids: &mut IdMap, edit: &Edit) -> Result<Effect, EditError> {
    match edit {
        Edit::InsertText { block, at, text } => insert_text(doc, ids, *block, *at, text),
        Edit::DeleteRange { block, from, to } => delete_range(doc, ids, *block, *from, *to),
        Edit::RemoveParagraph { block } => remove_paragraph(doc, ids, *block),
        Edit::InsertParagraph { story, after, id, text } => insert_paragraph(doc, ids, *story, *after, *id, text),
        Edit::RemoveBlock { block } => remove_block(doc, ids, *block),
        Edit::InsertBlock { story, after, block, ids: minted } => insert_block(doc, ids, *story, *after, block, minted),
        Edit::SetFormat { block, patch } => set_format(doc, ids, *block, patch),
        Edit::InsertFragment { block, at, fragment } => insert_fragment(doc, ids, *block, *at, fragment),
        Edit::InsertRow { table, index, row, ids: minted } => insert_row(doc, ids, *table, *index, row, minted),
        Edit::RestoreRow { table, index, row, ids: minted, merges } => restore_row(doc, ids, *table, *index, row, minted, merges),
        Edit::RemoveRow { table, index } => remove_row(doc, ids, *table, *index),
        Edit::InsertColumn { table, index, ids: minted } => insert_column(doc, ids, *table, *index, minted),
        Edit::RemoveColumn { table, index } => remove_column(doc, ids, *table, *index),
        Edit::ApplyList { blocks, level, kind, num, abstract_id } => apply_list(doc, ids, blocks, *level, *kind, *num, *abstract_id),
        Edit::RestoreList { refs, level, kind, num, abstract_id, created_num, created_abstract } => restore_list(
            doc,
            ids,
            refs,
            ListState {
                level: *level,
                kind: *kind,
                num: *num,
                abstract_id: *abstract_id,
                created_num: *created_num,
                created_abstract: *created_abstract,
            },
        ),
        Edit::ReplaceTable { table, content, ids: minted } => replace_table(doc, ids, *table, content.as_ref(), minted),
        Edit::InsertComment { id, comment, blocks, ids: minted, anchors } => insert_comment(doc, ids, *id, comment, blocks, minted, anchors, false),
        Edit::RemoveComment { id, anchors } => remove_comment(doc, ids, *id, anchors),
        Edit::InsertReply { id, comment, blocks, ids: minted } => insert_reply(doc, ids, *id, comment, blocks, minted),
        Edit::RemoveCommentThread { id, anchors } => remove_comment_thread(doc, ids, *id, anchors),
        Edit::InsertCommentThread { root, entries, anchors } => insert_comment_thread(doc, ids, *root, entries, anchors, false),
        Edit::RestoreComment { edit } => match edit.as_ref() {
            Edit::InsertComment { id, comment, blocks, ids: minted, anchors } => {
                insert_comment(doc, ids, *id, comment, blocks, minted, anchors, true)
            }
            Edit::InsertReply { id, comment, blocks, ids: minted } => insert_reply(doc, ids, *id, comment, blocks, minted),
            Edit::InsertCommentThread { root, entries, anchors } => insert_comment_thread(doc, ids, *root, entries, anchors, true),
            _ => Err(EditError::Unsupported),
        },
        Edit::SetCommentResolved { id, resolved } => set_comment_resolved(doc, *id, *resolved),
        Edit::TrackInsert { block, at, text, revision } => track_insert(doc, ids, *block, *at, text, revision),
        Edit::TrackDelete { block, from, to, revision } => track_delete(doc, ids, *block, *from, *to, revision),
        Edit::SetRevisionMarks { block, marks } => set_revision_marks(doc, ids, *block, marks),
        Edit::ResolveRevision { block, revision, accept } => resolve_revision(doc, ids, *block, *revision, *accept),
        Edit::RestoreRevision { block, revision, accept, marks, fragments } => {
            restore_revision(doc, ids, *block, *revision, *accept, marks, fragments)
        }
    }
}

fn insert_text(doc: &mut Document, ids: &mut IdMap, block: BlockId, at: usize, text: &str) -> Result<Effect, EditError> {
    let (story, path) = resolve(ids, block)?;
    let para = paragraph(doc, story, &path)?;
    check_offset(para, at)?;
    // The paragraph filters U+FFFC out of the text it inserts, so the end of what landed is the
    // offset the primitive reports, not `at` plus the length of the caller's string.
    let end = doc.insert_text(&Pos::new(story, Path(path), at), text, &CharProps::default()).map_err(|_| EditError::BadOffset)?.off;
    Ok(Effect { inverse: Edit::DeleteRange { block, from: at, to: end }, touched: vec![block] })
}

fn delete_range(doc: &mut Document, ids: &mut IdMap, block: BlockId, from: usize, to: usize) -> Result<Effect, EditError> {
    let (story, path) = resolve(ids, block)?;
    let para = paragraph(doc, story, &path)?;
    if from > to {
        return Err(EditError::BadOffset);
    }
    check_offset(para, from)?;
    check_offset(para, to)?;
    // `Document::delete_range` keeps a content control's marker whose partner is outside the
    // range. The span captured here would carry that marker too, and its inverse would insert a
    // second one: refuse before the document changes rather than corrupt the control structure.
    refuse_half_controls(para, from, to)?;
    // The offsets name the paragraph's stored bytes — the coordinates `delete_range` edits in,
    // object placeholders included — so the span to put back is the same one, with its runs and
    // its objects.
    let fragment = text_fragment(para, from, to)?;
    doc.delete_range(&Pos::new(story, Path(path.clone()), from), &Pos::new(story, Path(path), to)).map_err(|_| EditError::BadOffset)?;
    Ok(Effect { inverse: Edit::InsertFragment { block, at: from, fragment: Box::new(fragment) }, touched: vec![block] })
}

/// The span `from..to` of `para` as a [`TextFragment`]: its stored text, the runs clipped to it and
/// the inline objects wholly inside it. The offsets are character boundaries, so the span can cut a
/// run but not an object placeholder.
fn text_fragment(para: &Paragraph, from: usize, to: usize) -> Result<TextFragment, EditError> {
    let text = para.text.get(from..to).ok_or(EditError::BadOffset)?.to_owned();
    let mut runs = Vec::with_capacity(para.runs.len());
    let mut start = 0usize;
    for run in &para.runs {
        let end = start.saturating_add(run.len);
        let a = start.max(from);
        let b = end.min(to);
        if b > a {
            runs.push(Run { len: b - a, props: run.props.clone() });
        }
        start = end;
    }
    let mut objects = Vec::new();
    let mut index = 0usize;
    for (at, c) in para.text.char_indices() {
        if c == OBJ {
            if at >= from
                && at.saturating_add(OBJ.len_utf8()) <= to
                && let Some(object) = para.objects.get(index)
            {
                objects.push(object.clone());
            }
            index = index.saturating_add(1);
        }
    }
    Ok(TextFragment { text, runs, objects })
}

/// Refuse a span that contains exactly one marker of a content control: `delete_range` keeps the
/// orphaned marker, and a fragment captured over the whole span would restore it twice.
///
/// A marker whose partner is in another paragraph or wraps a table is outside this walk; a start
/// left open in the paragraph or an end with no start before it is treated the same way — kept,
/// so refused.
fn refuse_half_controls(para: &Paragraph, from: usize, to: usize) -> Result<(), EditError> {
    let mut open: Vec<usize> = Vec::new();
    for (at, object) in para.objects_with_offsets() {
        match object {
            InlineObject::ControlStart { .. } => open.push(at),
            InlineObject::ControlEnd => {
                let inside = at >= from && at < to;
                match open.pop() {
                    Some(start) => {
                        if (start >= from && start < to) != inside {
                            return Err(EditError::Unsupported);
                        }
                    }
                    None => {
                        if inside {
                            return Err(EditError::Unsupported);
                        }
                    }
                }
            }
            _ => {}
        }
    }
    if open.iter().any(|at| *at >= from && *at < to) {
        return Err(EditError::Unsupported);
    }
    Ok(())
}

/// Refuse a resolution that would delete exactly one marker of a content control.
///
/// `Paragraph::delete` drains a control's start marker and leaves its end one, the same damage
/// [`refuse_half_controls`] refuses for an ordinary deletion. The resolution deletes several
/// disjoint ranges in one pass, so the check is over their union: a pair whose two markers are
/// covered by two separate removed runs is intact, and a pair with one marker covered and one
/// kept is refused.
fn refuse_half_controls_removed(para: &Paragraph, ranges: &[(usize, usize)]) -> Result<(), EditError> {
    let covered = |at: usize| ranges.iter().any(|(from, to)| at >= *from && at < *to);
    let mut open: Vec<bool> = Vec::new();
    for (at, object) in para.objects_with_offsets() {
        match object {
            InlineObject::ControlStart { .. } => open.push(covered(at)),
            InlineObject::ControlEnd => match open.pop() {
                Some(start_covered) => {
                    if start_covered != covered(at) {
                        return Err(EditError::Unsupported);
                    }
                }
                None => {
                    if covered(at) {
                        return Err(EditError::Unsupported);
                    }
                }
            },
            _ => {}
        }
    }
    if open.iter().any(|covered| *covered) {
        return Err(EditError::Unsupported);
    }
    Ok(())
}

fn insert_fragment(doc: &mut Document, ids: &mut IdMap, block: BlockId, at: usize, fragment: &TextFragment) -> Result<Effect, EditError> {
    let (story, path) = resolve(ids, block)?;
    check_offset(paragraph(doc, story, &path)?, at)?;
    let end = at.checked_add(fragment.text.len()).ok_or(EditError::BadOffset)?;
    let para = doc.para_mut(story, &Path(path)).map_err(|_| EditError::Unsupported)?;
    splice_fragment(para, at, fragment)?;
    Ok(Effect { inverse: Edit::DeleteRange { block, from: at, to: end }, touched: vec![block] })
}

/// Put `fragment` back at `at` of `para`: its text, its runs and its inline objects.
///
/// The fragment is spliced in directly, not pasted through `Document::insert_fragment`: a paste
/// gives text boxes a new story of their own, while an undo has to put the object back with the
/// story id it had, and with the run formatting it carried. Working on a `Paragraph` is also what
/// lets a revision restore build the whole result before it publishes it.
fn splice_fragment(para: &mut Paragraph, at: usize, fragment: &TextFragment) -> Result<(), EditError> {
    check_offset(para, at)?;
    check_fragment(fragment)?;
    let inserted = Paragraph { text: fragment.text.clone(), runs: fragment.runs.clone(), objects: fragment.objects.clone(), ..Paragraph::default() };
    let tail = para.split_off(at).map_err(|_| EditError::BadOffset)?;
    let props = para.props.clone();
    para.append(inserted);
    para.append(tail);
    para.props = props;
    Ok(())
}

/// A fragment must be internally consistent before it changes a paragraph: its runs cover the text
/// exactly, and it holds one object per U+FFFC.
fn check_fragment(fragment: &TextFragment) -> Result<(), EditError> {
    let mut end = 0usize;
    for run in &fragment.runs {
        if run.len == 0 {
            return Err(EditError::Mismatch);
        }
        end = end.checked_add(run.len).ok_or(EditError::Mismatch)?;
        if end > fragment.text.len() || !fragment.text.is_char_boundary(end) {
            return Err(EditError::Mismatch);
        }
    }
    if end != fragment.text.len() {
        return Err(EditError::Mismatch);
    }
    if fragment.text.chars().filter(|c| *c == OBJ).count() != fragment.objects.len() {
        return Err(EditError::Mismatch);
    }
    Ok(())
}

fn remove_paragraph(doc: &mut Document, ids: &mut IdMap, block: BlockId) -> Result<Effect, EditError> {
    let (story, path) = resolve(ids, block)?;
    if path.is_empty() || paragraph(doc, story, &path).is_err() {
        return Err(EditError::Unsupported);
    }
    let container = path.split_last().map(|(_, prefix)| prefix.to_vec()).ok_or(EditError::Unsupported)?;
    let index = last_index(&path)?;
    // A container keeps at least one block: the body keeps its last paragraph, a cell keeps a
    // paragraph to write in, a part keeps a paragraph its text can live in.
    let (len, last_is_table) = {
        let blocks = doc.container(story, &Path(path.clone())).ok_or(EditError::Unsupported)?;
        // The primitive appends a blank paragraph when the block it leaves last is a table, even
        // when the removed block was not last: removing a paragraph from `[paragraph, table]`
        // leaves the table last. That paragraph is born without an id, so the inverse cannot take
        // it away; refuse whenever the block that will survive last is a table.
        // The block that ends up last is the one before the removed block when it was last, or the
        // list's own last block otherwise.
        let surviving_at = if index + 1 == blocks.len() { index.checked_sub(1) } else { blocks.len().checked_sub(1) };
        let last_is_table = surviving_at.and_then(|at| blocks.get(at)).is_some_and(|block| matches!(block.as_ref(), Block::Table(_)));
        (blocks.len(), last_is_table)
    };
    if len <= 1 {
        return Err(EditError::LastParagraph);
    }
    // `remove_block` appends a blank paragraph when the block it leaves last is a table, at every
    // depth (a cell that held `[table, paragraph]` ends with a table once the paragraph is gone);
    // that replacement has no id either.
    if last_is_table {
        return Err(EditError::Unsupported);
    }
    let removed = doc.block(story, &Path(path.clone())).ok_or(EditError::Unsupported)?.clone();
    // The anchor is the previous sibling, or the cell itself when the removed block was first in
    // it: [`insertion_point`] reads a cell id as "the start of this cell".
    let after = if index == 0 {
        if container.is_empty() { None } else { Some(ids.id_for_story(story, &container).ok_or(EditError::Unsupported)?) }
    } else {
        let mut previous = container.clone();
        previous.push(u32::try_from(index - 1).map_err(|_| EditError::BadOffset)?);
        Some(ids.id_for_story(story, &previous).ok_or(EditError::Unsupported)?)
    };
    let restored = node_ids(ids, story, &path, &removed)?;
    doc.remove_block(story, &Path(path)).map_err(|_| EditError::Unsupported)?;
    let at = u32::try_from(index).map_err(|_| EditError::BadOffset)?;
    ids.remove_in(story, &container, at);
    Ok(Effect { inverse: Edit::InsertBlock { story, after, block: Box::new(removed), ids: restored.clone() }, touched: restored })
}

/// The ids the block at `path` already has, in the order [`block_node_paths`] walks it.
fn node_ids(ids: &IdMap, story: StoryRef, path: &[u32], block: &Block) -> Result<Vec<BlockId>, EditError> {
    let mut out = Vec::new();
    for relative in block_node_paths(block) {
        let mut node = path.to_vec();
        node.extend(relative);
        out.push(ids.id_for_story(story, &node).ok_or(EditError::Unsupported)?);
    }
    Ok(out)
}

fn remove_block(doc: &mut Document, ids: &mut IdMap, block: BlockId) -> Result<Effect, EditError> {
    let (story, path) = resolve(ids, block)?;
    if path.is_empty() {
        return Err(EditError::Unsupported);
    }
    // A block removal names a position in the list that holds it, at any depth: the body, a part
    // or the block list of a table cell. The undo of an insertion inside a cell returns to this
    // path, so a top-level-only removal would leave a restored nested paragraph that redo cannot
    // take away again.
    let container = path.split_last().map(|(_, prefix)| prefix.to_vec()).ok_or(EditError::Unsupported)?;
    let index = last_index(&path)?;
    let (len, last_is_table) = {
        let blocks = doc.container(story, &Path(path.clone())).ok_or(EditError::Unsupported)?;
        // The primitive appends a blank paragraph when the block it leaves last is a table, even
        // when the removed block was not last: removing a paragraph from `[paragraph, table]`
        // leaves the table last. That paragraph is born without an id, so the inverse cannot take
        // it away; refuse whenever the block that will survive last is a table.
        // The block that ends up last is the one before the removed block when it was last, or the
        // list's own last block otherwise.
        let surviving_at = if index + 1 == blocks.len() { index.checked_sub(1) } else { blocks.len().checked_sub(1) };
        let last_is_table = surviving_at.and_then(|at| blocks.get(at)).is_some_and(|block| matches!(block.as_ref(), Block::Table(_)));
        (blocks.len(), last_is_table)
    };
    if len <= 1 {
        return Err(EditError::LastParagraph);
    }
    // `Document::remove_block` appends a blank paragraph when the block it leaves last is a table.
    // That paragraph is born without an id, so a session could not edit it and the inverse would
    // leave it behind: refuse until the replacement's identity travels with the edit.
    if last_is_table {
        return Err(EditError::Unsupported);
    }
    // The removed nodes already have ids on every replica; the inverse hands those back instead
    // of minting new ones, so a replay spends nothing from a replica's slice and the restored
    // paragraph keeps the identities the session knew.
    let removed = doc.block(story, &Path(path.clone())).ok_or(EditError::Unsupported)?.clone();
    let restored = node_ids(ids, story, &path, &removed)?;
    // The anchor is the previous sibling, or the cell itself when the removed block was first in
    // it: [`insertion_point`] reads a cell id as "the start of this cell".
    let after = if index == 0 {
        if container.is_empty() { None } else { Some(ids.id_for_story(story, &container).ok_or(EditError::Unsupported)?) }
    } else {
        let mut previous = container.clone();
        previous.push(u32::try_from(index - 1).map_err(|_| EditError::BadOffset)?);
        Some(ids.id_for_story(story, &previous).ok_or(EditError::Unsupported)?)
    };
    doc.remove_block(story, &Path(path)).map_err(|_| EditError::Unsupported)?;
    ids.remove_in(story, &container, u32::try_from(index).map_err(|_| EditError::BadOffset)?);
    Ok(Effect { inverse: Edit::InsertBlock { story, after, block: Box::new(removed), ids: restored.clone() }, touched: restored })
}

fn insert_block(
    doc: &mut Document,
    ids: &mut IdMap,
    story: StoryRef,
    after: Option<BlockId>,
    block: &Block,
    minted: &[BlockId],
) -> Result<Effect, EditError> {
    let (container, index) = insertion_point(ids, story, after)?;
    refuse_insertion_before_terminal_table(doc, story, &container)?;
    let paths = block_node_paths(block);
    if paths.len() != minted.len() {
        return Err(EditError::Mismatch);
    }
    check_minted(ids, minted)?;
    let at = u32::try_from(index).map_err(|_| EditError::BadOffset)?;
    let mut target = container.clone();
    target.push(at);
    doc.insert_block(story, &Path(target.clone()), block.clone()).map_err(|_| EditError::Unsupported)?;
    ids.shift_in(story, &container, at, 1);
    for (relative, id) in paths.into_iter().zip(minted) {
        let mut node = target.clone();
        node.extend(relative);
        ids.put_in(story, node, *id);
    }
    let id = *minted.first().ok_or(EditError::Mismatch)?;
    Ok(Effect { inverse: Edit::RemoveBlock { block: id }, touched: minted.to_vec() })
}

/// Refuse an insertion into a block list that ends with a table. The inverse removal would be
/// refused (see `remove_block`), because the primitive would append a blank paragraph without an
/// id when the table is left last, so the forward edit must not leave an un-undoable block behind.
fn refuse_insertion_before_terminal_table(doc: &Document, story: StoryRef, container: &[u32]) -> Result<(), EditError> {
    // `Document::container` reads the parent of the path it is given; a probe path one level below
    // the container addresses the list itself, including an empty cell or the body.
    let mut probe = container.to_vec();
    probe.push(0);
    let blocks = doc.container(story, &Path(probe)).ok_or(EditError::Unsupported)?;
    if blocks.last().is_some_and(|block| matches!(block.as_ref(), Block::Table(_))) {
        return Err(EditError::Unsupported);
    }
    Ok(())
}

/// Where an insertion anchored at `after` goes: the container's path and the index in it.
///
/// `after` names the block to insert after, in the block list that holds it, or a cell to insert
/// at the cell's first block. `None` is the start of the body. The cell case is how an undo of the
/// removal of a cell's first paragraph describes a position that has no block before it.
fn insertion_point(ids: &IdMap, story: StoryRef, after: Option<BlockId>) -> Result<(Vec<u32>, usize), EditError> {
    let Some(anchor) = after else { return Ok((Vec::new(), 0)) };
    let (anchor_story, path) = resolve(ids, anchor)?;
    if anchor_story != story || path.is_empty() {
        return Err(EditError::Unsupported);
    }
    // A cell path is a multiple of three long: `[table, row, cell]`, or the same tail on a nested
    // table. A block path is one longer, a row two.
    if path.len().is_multiple_of(3) {
        return Ok((path, 0));
    }
    let container = path.split_last().map(|(_, prefix)| prefix.to_vec()).ok_or(EditError::Unsupported)?;
    let index = last_index(&path)?.saturating_add(1);
    Ok((container, index))
}

fn insert_paragraph(
    doc: &mut Document,
    ids: &mut IdMap,
    story: StoryRef,
    after: Option<BlockId>,
    id: BlockId,
    text: &str,
) -> Result<Effect, EditError> {
    let (container, index) = insertion_point(ids, story, after)?;
    refuse_insertion_before_terminal_table(doc, story, &container)?;
    if ids.path(id).is_some() {
        return Err(EditError::Unsupported);
    }
    let at = u32::try_from(index).map_err(|_| EditError::BadOffset)?;
    let mut target = container.clone();
    target.push(at);
    let block = Block::Para(Paragraph::with_text(text, CharProps::default()));
    doc.insert_block(story, &Path(target.clone()), block).map_err(|_| EditError::BadOffset)?;
    ids.shift_in(story, &container, at, 1);
    ids.put_in(story, target, id);
    Ok(Effect { inverse: Edit::RemoveParagraph { block: id }, touched: vec![id] })
}

fn set_format(doc: &mut Document, ids: &mut IdMap, block: BlockId, patch: &FormatPatch) -> Result<Effect, EditError> {
    let (story, path) = resolve(ids, block)?;
    let para = paragraph(doc, story, &path)?;
    if let Some(runs) = &patch.runs {
        check_runs(runs, &para.text)?;
    }
    if patch.runs.is_none() && patch.mark.is_none() && patch.props.is_none() {
        return Err(EditError::Unsupported);
    }
    let inverse = Edit::SetFormat {
        block,
        patch: Box::new(FormatPatch { runs: Some(para.runs.clone()), mark: Some(para.mark.clone()), props: Some(para.props.clone()) }),
    };
    let para = doc.para_mut(story, &Path(path)).map_err(|_| EditError::Unsupported)?;
    if let Some(runs) = &patch.runs {
        para.runs = runs.clone();
    }
    if let Some(mark) = &patch.mark {
        para.mark = mark.clone();
    }
    if let Some(props) = &patch.props {
        para.props = props.clone();
    }
    para.touch();
    Ok(Effect { inverse, touched: vec![block] })
}

fn insert_row(doc: &mut Document, ids: &mut IdMap, table: BlockId, index: usize, row: &Row, minted: &[BlockId]) -> Result<Effect, EditError> {
    let (story, path) = resolve(ids, table)?;
    let at = {
        let table = table_at(doc, story, &path)?;
        if table.rows.len() >= MAX_ROWS {
            return Err(EditError::Unsupported);
        }
        index.min(table.rows.len())
    };
    // `Document::insert_block` refuses a table that would nest deeper than `MAX_TABLE_DEPTH`; a
    // row reaches the same limit through the nested tables it carries, below its own table.
    if Path(path.clone()).depth().saturating_add(row_table_height(row)) > MAX_TABLE_DEPTH {
        return Err(EditError::Unsupported);
    }
    let paths = row_paths(row);
    if paths.len() != minted.len() {
        return Err(EditError::Mismatch);
    }
    check_minted(ids, minted)?;
    let at_u32 = u32::try_from(at).map_err(|_| EditError::BadOffset)?;
    ids.shift_in(story, &path, at_u32, 1);
    doc.table_mut(story, &Path(path.clone())).map_err(|_| EditError::Unsupported)?.rows.insert(at, row.clone());
    for (relative, id) in paths.into_iter().zip(minted) {
        let mut node = path.clone();
        node.push(at_u32);
        node.extend(relative);
        ids.put_in(story, node, *id);
    }
    Ok(Effect { inverse: Edit::RemoveRow { table, index: at }, touched: Vec::new() })
}

fn remove_row(doc: &mut Document, ids: &mut IdMap, table: BlockId, index: usize) -> Result<Effect, EditError> {
    let (story, path) = resolve(ids, table)?;
    let before = {
        let current = table_at(doc, story, &path)?;
        if index >= current.rows.len() {
            return Err(EditError::Gone);
        }
        if current.rows.len() <= 1 {
            // `Table::insert_row` copies an existing row: a table with none cannot get one back,
            // so the removal would not be undoable through its inverse.
            return Err(EditError::Unsupported);
        }
        current.clone()
    };
    // The row's nodes already have ids on every replica; the inverse hands those back instead of
    // minting new ones, so replaying a removal spends nothing from a replica's slice and the
    // restored nodes keep the identities the session knew.
    let restored = row_ids(ids, story, &path, index, &before.rows[index])?;
    let mut after = before.clone();
    // `Table::delete_row`, not `rows.remove`: a vertical merge that starts in the removed row has
    // to start in the row below afterwards, and only the document primitive does that repair.
    after.delete_row(index);
    // The repair may turn a cell in the row that now starts at `index` from `Continue` into
    // `Restart`. Record only those flags: the inverse restores the removed row and those flags,
    // not the whole table, so an acknowledged edit in a surviving cell is never overwritten.
    let merges: Vec<(BlockId, VMerge, VMerge)> = {
        let mut out = Vec::new();
        if let (Some(now), Some(was)) = (after.rows.get(index), before.rows.get(index + 1)) {
            let row_index = u32::try_from(index).map_err(|_| EditError::BadOffset)?;
            for (cell, (now, was)) in now.cells.iter().zip(was.cells.iter()).enumerate() {
                if now.props.vmerge == was.props.vmerge {
                    continue;
                }
                // The id is read at the cell's pre-removal path; `ids.remove_in` moves it to
                // `index` just below, and the restore resolves the same id either way.
                let mut cell_path = path.clone();
                cell_path.push(row_index.saturating_add(1));
                cell_path.push(u32::try_from(cell).map_err(|_| EditError::BadOffset)?);
                let id = ids.id_for_story(story, &cell_path).ok_or(EditError::Unsupported)?;
                out.push((id, now.props.vmerge, was.props.vmerge));
            }
        }
        out
    };
    *doc.table_mut(story, &Path(path.clone())).map_err(|_| EditError::Unsupported)? = after;
    ids.remove_in(story, &path, u32::try_from(index).map_err(|_| EditError::BadOffset)?);
    let row = before.rows[index].clone();
    let inverse = if merges.is_empty() {
        Edit::InsertRow { table, index, row, ids: restored }
    } else {
        Edit::RestoreRow { table, index, row, ids: restored, merges }
    };
    Ok(Effect { inverse, touched: Vec::new() })
}

fn restore_row(
    doc: &mut Document,
    ids: &mut IdMap,
    table: BlockId,
    index: usize,
    row: &Row,
    minted: &[BlockId],
    merges: &[(BlockId, VMerge, VMerge)],
) -> Result<Effect, EditError> {
    let (story, path) = resolve(ids, table)?;
    // Every repaired cell must still be the expected neighbour at the expected flag; check before
    // the table changes so a refusal leaves it (and the id map) exactly as it was. A cell another
    // peer inserted in its place has a different id and fails the check.
    let mut targets: Vec<(usize, VMerge)> = Vec::with_capacity(merges.len());
    {
        let current = table_at(doc, story, &path)?;
        if index > current.rows.len() {
            return Err(EditError::BadOffset);
        }
        if current.rows.len() >= MAX_ROWS {
            return Err(EditError::Unsupported);
        }
        if Path(path.clone()).depth().saturating_add(row_table_height(row)) > MAX_TABLE_DEPTH {
            return Err(EditError::Unsupported);
        }
        let row_index = u32::try_from(index).map_err(|_| EditError::BadOffset)?;
        for (cell_id, expected, previous) in merges {
            let (cell_story, cell_path) = resolve(ids, *cell_id)?;
            let expected_prefix = {
                let mut cell_path = path.clone();
                cell_path.push(row_index);
                cell_path
            };
            let Some((cell, prefix)) = cell_path.split_last() else { return Err(EditError::Unsupported) };
            if cell_story != story || prefix != expected_prefix.as_slice() {
                return Err(EditError::Unsupported);
            }
            let cell = usize::try_from(*cell).map_err(|_| EditError::Unsupported)?;
            let now = current.rows.get(index).and_then(|row| row.cells.get(cell)).ok_or(EditError::Unsupported)?;
            if now.props.vmerge != *expected {
                return Err(EditError::Unsupported);
            }
            // The repaired cell may have kept its id and flag but moved to another grid column (a
            // column inserted before it). The restored row must supply a merge cell at the current
            // grid position, or the restart and continuation would sit in different columns.
            let grid = current.grid_col(index, cell);
            let restored_cell = row_cell_at_grid(row, grid).ok_or(EditError::Unsupported)?;
            if row.cells.get(restored_cell).is_none_or(|cell| cell.props.vmerge != *expected) {
                return Err(EditError::Unsupported);
            }
            targets.push((cell, *previous));
        }
    }
    let paths = row_paths(row);
    if paths.len() != minted.len() {
        return Err(EditError::Mismatch);
    }
    check_minted(ids, minted)?;
    let at = u32::try_from(index).map_err(|_| EditError::BadOffset)?;
    ids.shift_in(story, &path, at, 1);
    doc.table_mut(story, &Path(path.clone())).map_err(|_| EditError::Unsupported)?.rows.insert(index, row.clone());
    for (relative, id) in paths.into_iter().zip(minted) {
        let mut node = path.clone();
        node.push(at);
        node.extend(relative);
        ids.put_in(story, node, *id);
    }
    if !targets.is_empty() {
        let table_now = doc.table_mut(story, &Path(path)).map_err(|_| EditError::Unsupported)?;
        let following = table_now.rows.get_mut(index + 1).ok_or(EditError::Unsupported)?;
        for (cell, previous) in targets {
            following.cells.get_mut(cell).ok_or(EditError::Unsupported)?.props.vmerge = previous;
        }
    }
    Ok(Effect { inverse: Edit::RemoveRow { table, index }, touched: Vec::new() })
}

fn insert_column(doc: &mut Document, ids: &mut IdMap, table: BlockId, index: usize, minted: &[BlockId]) -> Result<Effect, EditError> {
    let (story, path) = resolve(ids, table)?;
    let plan = {
        let table = table_at(doc, story, &path)?;
        if table.grid.len() >= MAX_COLS {
            return Err(EditError::Unsupported);
        }
        // A table whose grid is empty has no column to remove afterwards: `RemoveColumn` refuses a
        // one-column table, so the insertion would have no inverse. Refuse it before the change;
        // a column inserted into a nonempty grid is unaffected.
        if table.grid.is_empty() {
            return Err(EditError::Unsupported);
        }
        if index > table.grid.len() {
            return Err(EditError::BadOffset);
        }
        // A spanning cell widens instead of gaining a cell (`column_insert_plan` says which), so a
        // merged grid is handled: only the rows that really gain a cell carry new ids.
        column_insert_plan(table, index)?
    };
    if minted.len() != column_cells_created_from(&plan).saturating_mul(2) {
        return Err(EditError::Mismatch);
    }
    check_minted(ids, minted)?;
    let shifts = column_shifts(&path, &plan)?;
    doc.table_mut(story, &Path(path.clone())).map_err(|_| EditError::Unsupported)?.insert_col(index);
    // Every row that gains a cell moves its cells at or after it in one pass, not one scan each.
    ids.shift_many_in(story, &shifts);
    let mut minted = minted.iter();
    for (r, at) in plan.into_iter().enumerate() {
        let Some(at) = at else { continue };
        let row = u32::try_from(r).map_err(|_| EditError::BadOffset)?;
        let cell = u32::try_from(at).map_err(|_| EditError::BadOffset)?;
        let mut cell_path = with_tail(&path, row);
        cell_path.push(cell);
        let Some(cell_id) = minted.next() else { return Err(EditError::Mismatch) };
        ids.put_in(story, cell_path.clone(), *cell_id);
        let Some(block_id) = minted.next() else { return Err(EditError::Mismatch) };
        let mut block_path = cell_path;
        block_path.push(0);
        ids.put_in(story, block_path, *block_id);
    }
    Ok(Effect { inverse: Edit::RemoveColumn { table, index }, touched: Vec::new() })
}

fn remove_column(doc: &mut Document, ids: &mut IdMap, table: BlockId, index: usize) -> Result<Effect, EditError> {
    let (story, path) = resolve(ids, table)?;
    let before = table_at(doc, story, &path)?.clone();
    if before.grid.len() <= 1 {
        return Err(EditError::Unsupported);
    }
    if index >= before.grid.len() {
        return Err(EditError::BadOffset);
    }
    // A row that starts at a grid offset keeps its cells at their own columns; the model's walk and
    // this one both start at column zero, so a removal there would take a cell the column does not
    // cover. Such a table is refused rather than half-edited (`insert_column` refuses it too).
    if before.rows.iter().any(|row| row.first_grid() != 0) {
        return Err(EditError::Unsupported);
    }
    // The inverse is the table whole, so every removed cell (with its text, runs, inline objects
    // and a nested table) comes back exactly, and a vertically merged cell that the removal cut
    // is restored as it was. The author's ids are the ones already on those nodes.
    let before_ids = table_ids(ids, story, &path, &before)?;
    let mut after = before.clone();
    after.delete_col(index);
    if after == before {
        // A column that no row reaches is a no-op: replacing the table would only re-mint ids.
        return Err(EditError::Unsupported);
    }
    // Which cells the removal drops and which rows it empties, decided against the shape before
    // the change — the same walk `Table::delete_col` makes.
    let mut cell_removals = Vec::new();
    let mut dropped_rows = Vec::new();
    for (r, row) in before.rows.iter().enumerate() {
        if row.cells.is_empty() {
            dropped_rows.push(r);
            continue;
        }
        let mut x = 0usize;
        for (i, cell) in row.cells.iter().enumerate() {
            let span = cell.span();
            if index < x.saturating_add(span) {
                if span > 1 {
                    break;
                }
                if row.cells.len() == 1 {
                    dropped_rows.push(r);
                } else {
                    cell_removals.push((r, i));
                }
                break;
            }
            x = x.saturating_add(span);
        }
    }
    *doc.table_mut(story, &Path(path.clone())).map_err(|_| EditError::Unsupported)? = after;
    // A cell removal shifts only cells after it in the same row; rows are independent. Rows the
    // removal empties are dropped too. Both kinds go into one batch: the map is walked twice for
    // the whole column instead of twice per cell, which a wide table would otherwise pay with the
    // room lock held.
    let mut removals: Vec<(Vec<u32>, u32)> = Vec::with_capacity(cell_removals.len().saturating_add(dropped_rows.len()));
    for (r, i) in cell_removals {
        removals.push((with_tail(&path, u32::try_from(r).map_err(|_| EditError::BadOffset)?), u32::try_from(i).map_err(|_| EditError::BadOffset)?));
    }
    for r in dropped_rows {
        removals.push((path.clone(), u32::try_from(r).map_err(|_| EditError::BadOffset)?));
    }
    ids.remove_many_in(story, &removals);
    Ok(Effect { inverse: Edit::ReplaceTable { table, content: Box::new(before), ids: before_ids }, touched: Vec::new() })
}

/// Replace the table's content whole, keeping its own id. Every node inside gets the id the edit
/// carried; a carried id that already belongs to a node of this table is reused (a restoration),
/// one that is still live outside it is a collision and the edit is refused before any change.
fn replace_table(doc: &mut Document, ids: &mut IdMap, table: BlockId, content: &Table, minted: &[BlockId]) -> Result<Effect, EditError> {
    let (story, path) = resolve(ids, table)?;
    let before = table_at(doc, story, &path)?.clone();
    // `Document::insert_block` refuses a table nested deeper than `MAX_TABLE_DEPTH`; a replacement
    // bypasses that check because its path and the caller's agree, so the rule is applied here.
    if Path(path.clone()).depth().saturating_add(table_height(content)) > MAX_TABLE_DEPTH {
        return Err(EditError::Unsupported);
    }
    let before_ids = table_ids(ids, story, &path, &before)?;
    let paths = block_node_paths(&Block::Table(content.clone()));
    if paths.len() != minted.len() || minted.first() != Some(&table) {
        return Err(EditError::Mismatch);
    }
    check_replaceable(ids, story, &path, minted)?;
    *doc.table_mut(story, &Path(path.clone())).map_err(|_| EditError::Unsupported)? = content.clone();
    ids.forget_subtree_in(story, &path);
    for (relative, id) in paths.into_iter().zip(minted) {
        let mut node = path.clone();
        node.extend(relative);
        ids.put_in(story, node, *id);
    }
    Ok(Effect { inverse: Edit::ReplaceTable { table, content: Box::new(before), ids: before_ids }, touched: vec![table] })
}

/// What a whole-table replacement overwrites: every nested table and every paragraph inside it.
pub(crate) fn table_nodes(table: &Table) -> Vec<(Vec<u32>, NodeKind)> {
    let mut out = Vec::new();
    collect_table_nodes(table, &mut Vec::new(), &mut out, 0);
    out
}

/// Whether a node [`table_nodes`] names is a table or a paragraph.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NodeKind {
    Table,
    Para,
}

fn collect_table_nodes(table: &Table, path: &mut Vec<u32>, out: &mut Vec<(Vec<u32>, NodeKind)>, depth: usize) {
    if depth > MAX_TABLE_DEPTH {
        return;
    }
    for (r, row) in table.rows.iter().enumerate() {
        let Ok(r) = u32::try_from(r) else { continue };
        for (c, cell) in row.cells.iter().enumerate() {
            let Ok(c) = u32::try_from(c) else { continue };
            path.push(r);
            path.push(c);
            for (index, block) in cell.blocks.iter().enumerate() {
                let Ok(index) = u32::try_from(index) else { continue };
                path.push(index);
                match block.as_ref() {
                    Block::Para(_) => out.push((path.clone(), NodeKind::Para)),
                    Block::Table(inner) => {
                        out.push((path.clone(), NodeKind::Table));
                        collect_table_nodes(inner, path, out, depth.saturating_add(1));
                    }
                }
                path.pop();
            }
            path.pop();
            path.pop();
        }
    }
}

/// The scope a block-list edit takes when the list is inside a table: the id of its container.
///
/// A paragraph inserted into or removed from a cell changes that cell's block list, and a whole
/// table replacement overwrites the list. Without a scope of its own the insertion would not be
/// ordered against the replacement, and a merge built from an older snapshot could remove the
/// acknowledged paragraph. The body's block list has no id, so a top-level edit carries no scope,
/// exactly as before.
pub(crate) fn block_list_scope(ids: &IdMap, edit: &Edit) -> Option<Scope> {
    let (story, container) = match edit {
        Edit::InsertParagraph { story, after, .. } | Edit::InsertBlock { story, after, .. } => (*story, insertion_point(ids, *story, *after).ok()?.0),
        Edit::RemoveParagraph { block } | Edit::RemoveBlock { block } => {
            let story = ids.story(*block)?;
            let path = ids.path(*block)?;
            let (_, container) = path.split_last()?;
            (story, container.to_vec())
        }
        _ => return None,
    };
    if container.is_empty() {
        return None;
    }
    ids.id_for_story(story, &container).map(Scope::Shape)
}

/// The scopes a [`Edit::ReplaceTable`] does not commute over.
///
/// The table's own shape is in [`Edit::scopes`]; this adds the shape of every nested table and the
/// paragraph scope of every paragraph the replacement overwrites or creates. Two peers can
/// therefore not interleave a replacement with a text edit inside the same table: the later
/// submission is refused `Stale` and rebuilt on the synced state.
pub(crate) fn replacement_scopes(ids: &IdMap, doc: &Document, table: BlockId, content: &Table, minted: &[BlockId]) -> Vec<Scope> {
    let mut scopes = Vec::new();
    if let Ok((story, path)) = resolve(ids, table)
        && let Ok(before) = table_at(doc, story, &path)
    {
        for (relative, kind) in table_nodes(before) {
            let mut node = path.clone();
            node.extend(relative);
            let Some(id) = ids.id_for_story(story, &node) else { continue };
            scopes.push(match kind {
                NodeKind::Table => Scope::Shape(id),
                NodeKind::Para => Scope::Paragraph(id),
            });
        }
        // Every row and cell is a block list of its own: an edit that inserts or removes a
        // paragraph there takes the same `Shape` scope.
        push_container_scopes(&|node: &[u32]| ids.id_for_story(story, node), &path, before, &mut scopes, 0);
    }
    // The content's nodes already carry the ids the edit names; the walk order is the one
    // `block_node_paths` gives, so its paths line up with `minted`.
    if minted.len() > 1 {
        let mut by_path: std::collections::HashMap<Vec<u32>, BlockId> = std::collections::HashMap::with_capacity(minted.len());
        for (path, id) in block_node_paths(&Block::Table(content.clone())).into_iter().zip(minted) {
            by_path.insert(path, *id);
        }
        for (relative, kind) in table_nodes(content) {
            let Some(id) = by_path.get(&relative) else { continue };
            scopes.push(match kind {
                NodeKind::Table => Scope::Shape(*id),
                NodeKind::Para => Scope::Paragraph(*id),
            });
        }
        push_container_scopes(&|node: &[u32]| by_path.get(node).copied(), &[], content, &mut scopes, 0);
    }
    scopes
}

/// Every row and cell of `table`, at every depth, as a `Shape` scope under its own id.
///
/// `lookup` maps a path relative to `table_path` to the id the node has: the room's map for the
/// table being replaced, the edit's minted ids for the content replacing it.
fn push_container_scopes(lookup: &dyn Fn(&[u32]) -> Option<BlockId>, table_path: &[u32], table: &Table, out: &mut Vec<Scope>, depth: usize) {
    if depth > MAX_TABLE_DEPTH {
        return;
    }
    for (r, row) in table.rows.iter().enumerate() {
        let Ok(r) = u32::try_from(r) else { continue };
        let mut row_path = table_path.to_vec();
        row_path.push(r);
        if let Some(id) = lookup(&row_path) {
            out.push(Scope::Shape(id));
        }
        for (c, cell) in row.cells.iter().enumerate() {
            let Ok(c) = u32::try_from(c) else { continue };
            let mut cell_path = row_path.clone();
            cell_path.push(c);
            if let Some(id) = lookup(&cell_path) {
                out.push(Scope::Shape(id));
            }
            for (index, block) in cell.blocks.iter().enumerate() {
                let Ok(index) = u32::try_from(index) else { continue };
                if let Block::Table(inner) = block.as_ref() {
                    cell_path.push(index);
                    push_container_scopes(lookup, &cell_path, inner, out, depth.saturating_add(1));
                    cell_path.pop();
                }
            }
        }
    }
}

/// The ids the nodes of `table` already have, in the order [`block_node_paths`] walks them.
fn table_ids(ids: &IdMap, story: StoryRef, table_path: &[u32], table: &Table) -> Result<Vec<BlockId>, EditError> {
    let block = Block::Table(table.clone());
    let mut out = Vec::new();
    for relative in block_node_paths(&block) {
        let mut node = table_path.to_vec();
        node.extend(relative);
        out.push(ids.id_for_story(story, &node).ok_or(EditError::Unsupported)?);
    }
    Ok(out)
}

/// A replacement may reuse the ids of the table it replaces (surviving or moved nodes) and mint
/// new ones, but an id another live node holds would be taken from it: refuse the whole edit.
fn check_replaceable(ids: &IdMap, story: StoryRef, table_path: &[u32], minted: &[BlockId]) -> Result<(), EditError> {
    let mut seen = HashSet::with_capacity(minted.len());
    for id in minted {
        if !seen.insert(*id) {
            return Err(EditError::Mismatch);
        }
        if let Some((current_story, current)) = ids.address(*id)
            && !(current_story == story && current.len() >= table_path.len() && current.starts_with(table_path))
        {
            return Err(EditError::Mismatch);
        }
    }
    Ok(())
}

fn apply_list(
    doc: &mut Document,
    ids: &mut IdMap,
    blocks: &[BlockId],
    level: u8,
    kind: ListKind,
    num: u32,
    abstract_id: u32,
) -> Result<Effect, EditError> {
    if level > 8 || blocks.is_empty() {
        return Err(EditError::Unsupported);
    }
    let mut seen = HashSet::with_capacity(blocks.len());
    let mut paths = Vec::with_capacity(blocks.len());
    let mut refs = Vec::with_capacity(blocks.len());
    for block in blocks {
        if !seen.insert(*block) {
            return Err(EditError::Mismatch);
        }
        let (story, path) = resolve(ids, *block)?;
        let para = paragraph(doc, story, &path)?;
        refs.push((*block, para.props.numbering));
        paths.push((story, path));
    }
    // Every refusal is decided before the document changes: a taken id of another kind is stale,
    // not something to overwrite.
    let created = ensure_list(doc, kind, num, abstract_id)?;
    let reference = NumRef { num, level };
    for (story, path) in paths {
        let para = doc.para_mut(story, &Path(path)).map_err(|_| EditError::Unsupported)?;
        para.props.numbering = Some(reference);
        para.touch();
    }
    let touched = blocks.to_vec();
    Ok(Effect {
        inverse: Edit::RestoreList { refs, level, kind, num, abstract_id, created_num: created.num, created_abstract: created.abstract_id },
        touched,
    })
}

/// Which definition entries a [`Edit::ApplyList`] created: the list number and, separately, the
/// abstract definition. The split matters on undo: a list that joined an abstract definition that
/// was already there must not take that definition away with it.
#[derive(Clone, Copy, Debug, Default)]
struct ListCreated {
    num: bool,
    abstract_id: bool,
}

/// Make sure the list `num` (`abstract_id`) exists and is of `kind`; reports which entries this
/// edit created, so the inverse drops only those. A free `num` whose `abstract_id` belongs to
/// another kind, or a taken `num` that points at a different abstract, is [`EditError::Stale`]: the
/// author syncs and computes ids again.
fn ensure_list(doc: &mut Document, kind: ListKind, num: u32, abstract_id: u32) -> Result<ListCreated, EditError> {
    if num == 0 {
        // `num` 0 is "no list"; an abstract id of 0 is a real definition.
        return Err(EditError::Mismatch);
    }
    let numbering = Arc::make_mut(&mut doc.numbering);
    if let Some(existing) = numbering.num(num) {
        if existing.abstract_id != abstract_id {
            return Err(EditError::Stale);
        }
        if !numbering.level(num, 0).is_some_and(|level| kind_matches(kind, level)) {
            return Err(EditError::Stale);
        }
        return Ok(ListCreated::default());
    }
    let mut created = ListCreated::default();
    if !numbering.abstracts.iter().any(|abstract_num| abstract_num.id == abstract_id) {
        numbering.abstracts.push(AbstractNum { id: abstract_id, levels: levels_for(kind), ..AbstractNum::default() });
        created.abstract_id = true;
    } else if !numbering
        .abstracts
        .iter()
        .find(|abstract_num| abstract_num.id == abstract_id)
        .and_then(|abstract_num| abstract_num.levels.first())
        .is_some_and(|level| kind_matches(kind, level))
    {
        return Err(EditError::Stale);
    }
    if numbering.num(num).is_some() {
        // A definition appeared between the checks above: only a replay of the same list may join
        // it, and its abstract was checked already.
        return Ok(created);
    }
    numbering.nums.push(Num { id: num, abstract_id, ..Num::default() });
    created.num = true;
    Ok(created)
}

/// The list fields of a [`Edit::RestoreList`], grouped so the function that undoes a list edit
/// keeps a readable signature.
struct ListState {
    level: u8,
    kind: ListKind,
    num: u32,
    abstract_id: u32,
    created_num: bool,
    created_abstract: bool,
}

fn restore_list(doc: &mut Document, ids: &mut IdMap, refs: &[(BlockId, Option<NumRef>)], state: ListState) -> Result<Effect, EditError> {
    let mut seen = HashSet::with_capacity(refs.len());
    let mut paths = Vec::with_capacity(refs.len());
    for (block, _) in refs {
        if !seen.insert(*block) {
            return Err(EditError::Mismatch);
        }
        let (story, path) = resolve(ids, *block)?;
        if paragraph(doc, story, &path).is_err() {
            return Err(EditError::Unsupported);
        }
        paths.push((story, path));
    }
    for ((_, previous), (story, path)) in refs.iter().zip(paths) {
        let para = doc.para_mut(story, &Path(path)).map_err(|_| EditError::Unsupported)?;
        para.props.numbering = *previous;
        para.touch();
    }
    if state.created_num {
        drop_list(doc, state.num);
    }
    if state.created_abstract {
        drop_abstract(doc, state.abstract_id);
    }
    let blocks: Vec<BlockId> = refs.iter().map(|(block, _)| *block).collect();
    Ok(Effect {
        inverse: Edit::ApplyList { blocks: blocks.clone(), level: state.level, kind: state.kind, num: state.num, abstract_id: state.abstract_id },
        touched: blocks,
    })
}

/// Drop `num` when no paragraph in any story still points at it. An undo of a list application
/// removes the list it created; a list another paragraph still uses stays.
fn drop_list(doc: &mut Document, num: u32) {
    if references_list(doc, num) {
        return;
    }
    let numbering = Arc::make_mut(&mut doc.numbering);
    numbering.nums.retain(|entry| entry.id != num);
}

/// Drop `abstract_id` when no list uses it — only when this edit created the abstract definition,
/// so an undo never takes away a definition that existed before the edit.
fn drop_abstract(doc: &mut Document, abstract_id: u32) {
    let numbering = Arc::make_mut(&mut doc.numbering);
    if !numbering.nums.iter().any(|entry| entry.abstract_id == abstract_id) {
        numbering.abstracts.retain(|entry| entry.id != abstract_id);
    }
}

fn references_list(doc: &Document, num: u32) -> bool {
    let stories = std::iter::once(StoryRef::Body).chain(doc.parts.keys().map(|id| StoryRef::Part(*id)));
    for story in stories {
        let Some(blocks) = doc.story(story) else { continue };
        for path in paragraph_paths(blocks) {
            if doc.para(story, &Path(path)).and_then(|para| para.props.numbering).is_some_and(|numbering| numbering.num == num) {
                return true;
            }
        }
    }
    false
}

/// The paths of every paragraph of a block list, cells to the depth the adapter addresses.
///
/// `Document::para_paths` stops at `PARA_WALK_DEPTH` (16), one level short of the deepest table the
/// adapter and the document itself accept (`MAX_TABLE_DEPTH`, 18), so a list definition used only
/// by a paragraph at the bottom of a deep chain would look unused. This walk reaches every
/// paragraph an edit can name.
pub(crate) fn paragraph_paths(blocks: &Blocks) -> Vec<Vec<u32>> {
    let mut out = Vec::new();
    walk_paragraphs(blocks, &mut Vec::new(), &mut out, 0);
    out
}

fn walk_paragraphs(blocks: &Blocks, path: &mut Vec<u32>, out: &mut Vec<Vec<u32>>, depth: usize) {
    if depth > MAX_TABLE_DEPTH {
        return;
    }
    for (index, block) in blocks.iter().enumerate() {
        let Ok(index) = u32::try_from(index) else { continue };
        path.push(index);
        match block.as_ref() {
            Block::Para(_) => out.push(path.clone()),
            Block::Table(table) => {
                for (r, row) in table.rows.iter().enumerate() {
                    let Ok(r) = u32::try_from(r) else { continue };
                    for (c, cell) in row.cells.iter().enumerate() {
                        let Ok(c) = u32::try_from(c) else { continue };
                        path.push(r);
                        path.push(c);
                        walk_paragraphs(&cell.blocks, path, out, depth.saturating_add(1));
                        path.pop();
                        path.pop();
                    }
                }
            }
        }
        path.pop();
    }
}

/// Whether a list level is the first level of `kind`, the criterion `Numbering::find_kind` uses to
/// reuse a list across consecutive clicks.
fn kind_matches(kind: ListKind, level: &wordcraft_doc::numbering::Level) -> bool {
    levels_for(kind).first().is_some_and(|want| want.format == level.format && want.text == level.text)
}

/// Where every row that gains a cell has to move its cells, in one batch.
fn column_shifts(table_path: &[u32], plan: &[Option<usize>]) -> Result<Vec<(Vec<u32>, u32, i64)>, EditError> {
    let mut shifts = Vec::with_capacity(plan.len());
    for (r, at) in plan.iter().enumerate() {
        let Some(at) = at else { continue };
        let row = u32::try_from(r).map_err(|_| EditError::BadOffset)?;
        shifts.push((with_tail(table_path, row), u32::try_from(*at).map_err(|_| EditError::BadOffset)?, 1));
    }
    Ok(shifts)
}

/// How many rows gain a fresh cell when grid column `g` is inserted: one empty cell each, two ids
/// (the cell and its paragraph). A row whose cell only widens gains nothing.
pub fn column_cells_created(table: &Table, index: usize) -> usize {
    column_insert_plan(table, index).map_or(0, |plan| column_cells_created_from(&plan))
}

fn column_cells_created_from(plan: &[Option<usize>]) -> usize {
    plan.iter().filter(|at| at.is_some()).count()
}

/// What inserting grid column `g` does to a row's cell list: `Some(index)` is the cell a new empty
/// cell appears in front of, `None` says a cell spanning the column widens instead.
///
/// A row whose cells do not reach `g` has a gap there, and the document's own insert appends the
/// new cell after the last one instead of at `g`; removing the column again then cannot find it.
/// Such a table is refused before it changes, as is one whose rows start at a grid offset — the
/// walk here and in the model both count from column zero.
fn column_insert_plan(table: &Table, g: usize) -> Result<Vec<Option<usize>>, EditError> {
    if table.rows.iter().any(|row| row.first_grid() != 0) {
        return Err(EditError::Unsupported);
    }
    let mut plan = Vec::with_capacity(table.rows.len());
    for row in &table.rows {
        let mut x = 0usize;
        let mut placed = None;
        for (i, cell) in row.cells.iter().enumerate() {
            if g <= x {
                // The cell starts at `x`; inserting in front of it only lands in column `g` when
                // the row has no gap before it.
                if x != g {
                    return Err(EditError::Unsupported);
                }
                placed = Some(Some(i));
                break;
            }
            if g < x.saturating_add(cell.span()) {
                placed = Some(None);
                break;
            }
            x = x.saturating_add(cell.span());
        }
        match placed {
            Some(plan_for_row) => plan.push(plan_for_row),
            // The row ends before `g`: appending is only the column `g` when the row ends there.
            None => {
                if x != g {
                    return Err(EditError::Unsupported);
                }
                plan.push(Some(row.cells.len()));
            }
        }
    }
    Ok(plan)
}

fn with_tail(path: &[u32], tail: u32) -> Vec<u32> {
    let mut full = path.to_vec();
    full.push(tail);
    full
}

fn resolve(ids: &IdMap, block: BlockId) -> Result<(StoryRef, Vec<u32>), EditError> {
    ids.address(block).map(|(story, path)| (story, path.to_vec())).ok_or(EditError::Gone)
}

/// The last index of a path of any length: the index of the node in its container.
fn last_index(path: &[u32]) -> Result<usize, EditError> {
    path.last().copied().and_then(|index| usize::try_from(index).ok()).ok_or(EditError::Unsupported)
}

fn paragraph<'a>(doc: &'a Document, story: StoryRef, path: &[u32]) -> Result<&'a Paragraph, EditError> {
    doc.para(story, &Path(path.to_vec())).ok_or(EditError::Unsupported)
}

fn table_at<'a>(doc: &'a Document, story: StoryRef, path: &[u32]) -> Result<&'a Table, EditError> {
    doc.table(story, &Path(path.to_vec())).ok_or(EditError::Unsupported)
}

/// An offset must be a byte boundary of the paragraph's stored text: the coordinates every
/// document primitive takes, where an inline object is one three-byte placeholder and not its
/// rendered text.
fn check_offset(para: &Paragraph, at: usize) -> Result<(), EditError> {
    if at > para.text.len() || !para.text.is_char_boundary(at) {
        return Err(EditError::BadOffset);
    }
    Ok(())
}

/// A run list must cover the paragraph's text exactly, on character boundaries: a stale run list
/// from a text that has since changed is refused, not clamped.
fn check_runs(runs: &[Run], text: &str) -> Result<(), EditError> {
    if runs.is_empty() {
        return if text.is_empty() { Ok(()) } else { Err(EditError::Mismatch) };
    }
    let mut end = 0usize;
    for run in runs {
        if run.len == 0 {
            return Err(EditError::Mismatch);
        }
        end = end.checked_add(run.len).ok_or(EditError::Mismatch)?;
        if end > text.len() || !text.is_char_boundary(end) {
            return Err(EditError::Mismatch);
        }
    }
    if end != text.len() {
        return Err(EditError::Mismatch);
    }
    Ok(())
}

/// An edit that carries ids for the nodes it creates must not take an id that is still live:
/// [`IdMap::put`] would move that id off the node that holds it and leave the node unaddressable.
/// The ids of removed nodes are no longer live, which is how a restoration hands them back.
fn check_minted(ids: &IdMap, minted: &[BlockId]) -> Result<(), EditError> {
    let mut seen = HashSet::with_capacity(minted.len());
    for id in minted {
        if !seen.insert(*id) || ids.path(*id).is_some() {
            return Err(EditError::Mismatch);
        }
    }
    Ok(())
}

/// The ids the row at `index` already has, in the order [`row_paths`] walks them.
fn row_ids(ids: &IdMap, story: StoryRef, table_path: &[u32], index: usize, row: &Row) -> Result<Vec<BlockId>, EditError> {
    let at = u32::try_from(index).map_err(|_| EditError::BadOffset)?;
    let mut out = Vec::new();
    for relative in row_paths(row) {
        let mut node = table_path.to_vec();
        node.push(at);
        node.extend(relative);
        out.push(ids.id_for_story(story, node.as_slice()).ok_or(EditError::Unsupported)?);
    }
    Ok(out)
}

/// The cell of `row` that covers grid column `grid`, if one does.
fn row_cell_at_grid(row: &Row, grid: usize) -> Option<usize> {
    let mut at = row.first_grid();
    for (index, cell) in row.cells.iter().enumerate() {
        let next = at.saturating_add(cell.span());
        if grid >= at && grid < next {
            return Some(index);
        }
        at = next;
    }
    None
}

/// How many tables deep the row nests, below the table it is inserted into: 0 when it carries no
/// table, and one unit per table level, the way [`Path::depth`] and `Document::insert_block` count.
fn row_table_height(row: &Row) -> usize {
    let mut most = 0;
    let mut stack: Vec<(&Block, usize)> = row.cells.iter().flat_map(|cell| cell.blocks.iter().map(|block| (block.as_ref(), 1))).collect();
    while let Some((block, depth)) = stack.pop() {
        if let Block::Table(table) = block {
            most = most.max(depth);
            let next = depth.saturating_add(1);
            for r in &table.rows {
                for cell in &r.cells {
                    stack.extend(cell.blocks.iter().map(|block| (block.as_ref(), next)));
                }
            }
        }
    }
    most
}

/// How many tables deep `table` goes, itself included — the rule `Document::insert_block` applies
/// before it lets a table into a cell.
fn table_height(table: &Table) -> usize {
    let mut most = 1;
    let mut stack: Vec<(&Block, usize)> =
        table.rows.iter().flat_map(|row| row.cells.iter()).flat_map(|cell| cell.blocks.iter()).map(|block| (block.as_ref(), 1)).collect();
    while let Some((block, depth)) = stack.pop() {
        if let Block::Table(inner) = block {
            let next = depth.saturating_add(1);
            most = most.max(next);
            stack.extend(inner.rows.iter().flat_map(|row| row.cells.iter()).flat_map(|cell| cell.blocks.iter()).map(|block| (block.as_ref(), next)));
        }
    }
    most
}

/// The relative paths of the nodes a cell introduces (the cell, then its blocks). Kept next to
/// [`row_paths`] so a caller that builds an [`Edit::InsertRow`] uses the same walk the adapter
/// records ids by.
pub fn cell_node_paths(index: usize, cell: &wordcraft_doc::Cell) -> Vec<Vec<u32>> {
    let mut paths = Vec::new();
    cell_paths(index, cell, &mut paths, 0);
    paths
}

/// The relative paths of every node a story's block list holds, in the order [`block_node_paths`]
/// walks each block. A part's blocks are addressed like the body's, one story deep.
pub fn story_node_paths(blocks: &Blocks) -> Vec<Vec<u32>> {
    let mut out = Vec::new();
    for (index, block) in blocks.iter().enumerate() {
        let Ok(index) = u32::try_from(index) else { continue };
        for relative in block_node_paths(block) {
            let mut path = Vec::with_capacity(relative.len() + 1);
            path.push(index);
            path.extend(relative);
            out.push(path);
        }
    }
    out
}

/// The ids the nodes of a story's blocks already have, in the order [`story_node_paths`] walks
/// them.
fn story_ids(ids: &IdMap, story: StoryRef, blocks: &Blocks) -> Result<Vec<BlockId>, EditError> {
    story_node_paths(blocks).into_iter().map(|path| ids.id_for_story(story, &path).ok_or(EditError::Unsupported)).collect()
}

/// Append `revision` to the document's revisions and return the index the markers refer to.
///
/// Every replica applies the same edits in the same order, so the index is the same on all of
/// them without carrying it on the wire. Revisions are never removed (a marker would then point at
/// another entry), so an undo clears the marker instead.
fn register_revision(doc: &mut Document, revision: &Revision) -> Result<u32, EditError> {
    let index = u32::try_from(doc.revisions.len()).map_err(|_| EditError::Exhausted)?;
    doc.revisions.push(revision.clone());
    Ok(index)
}

fn track_insert(doc: &mut Document, ids: &mut IdMap, block: BlockId, at: usize, text: &str, revision: &Revision) -> Result<Effect, EditError> {
    if text.is_empty() || revision.kind != RevisionKind::Insert {
        return Err(EditError::Unsupported);
    }
    let (story, path) = resolve(ids, block)?;
    let para = paragraph(doc, story, &path)?;
    check_offset(para, at)?;
    let index = register_revision(doc, revision)?;
    let props = CharProps { ins: Some(index), ..CharProps::default() };
    let end = doc.insert_text(&Pos::new(story, Path(path), at), text, &props).map_err(|_| EditError::BadOffset)?.off;
    Ok(Effect { inverse: Edit::DeleteRange { block, from: at, to: end }, touched: vec![block] })
}

fn track_delete(doc: &mut Document, ids: &mut IdMap, block: BlockId, from: usize, to: usize, revision: &Revision) -> Result<Effect, EditError> {
    if revision.kind != RevisionKind::Delete {
        return Err(EditError::Unsupported);
    }
    let (story, path) = resolve(ids, block)?;
    let previous = {
        let para = paragraph(doc, story, &path)?;
        if from > to {
            return Err(EditError::BadOffset);
        }
        check_offset(para, from)?;
        check_offset(para, to)?;
        if from == to {
            return Err(EditError::Unsupported);
        }
        marks_in(para, from, to)
    };
    let index = register_revision(doc, revision)?;
    let para = doc.para_mut(story, &Path(path)).map_err(|_| EditError::Unsupported)?;
    para.format(from, to, &|props| props.del = Some(index)).map_err(|_| EditError::BadOffset)?;
    Ok(Effect { inverse: Edit::SetRevisionMarks { block, marks: previous }, touched: vec![block] })
}

fn set_revision_marks(
    doc: &mut Document,
    ids: &mut IdMap,
    block: BlockId,
    marks: &[(usize, usize, Option<u32>, Option<u32>)],
) -> Result<Effect, EditError> {
    let (story, path) = resolve(ids, block)?;
    let (text_len, previous) = {
        let para = paragraph(doc, story, &path)?;
        let mut previous = Vec::new();
        let mut end = 0usize;
        for (from, to, _, _) in marks {
            if from >= to || *from < end {
                return Err(EditError::Mismatch);
            }
            check_offset(para, *from)?;
            check_offset(para, *to)?;
            end = *to;
            previous.extend(marks_in(para, *from, *to));
        }
        (para.text.len(), previous)
    };
    let _ = text_len;
    let para = doc.para_mut(story, &Path(path)).map_err(|_| EditError::Unsupported)?;
    for (from, to, ins, del) in marks {
        para.format(*from, *to, &|props| {
            props.ins = *ins;
            props.del = *del;
        })
        .map_err(|_| EditError::BadOffset)?;
    }
    Ok(Effect { inverse: Edit::SetRevisionMarks { block, marks: previous }, touched: vec![block] })
}

/// The tracked marks of `from..to`, in run order, clipped to the span: what
/// [`Edit::SetRevisionMarks`] has to put back.
fn marks_in(para: &Paragraph, from: usize, to: usize) -> Vec<(usize, usize, Option<u32>, Option<u32>)> {
    let mut out = Vec::new();
    for (range, props) in para.run_ranges() {
        let a = range.start.max(from);
        let b = range.end.min(to);
        if a < b {
            out.push((a, b, props.ins, props.del));
        }
    }
    out
}

/// Accept or reject the tracked text of `revision` in one paragraph (see
/// [`Edit::ResolveRevision`]).
///
/// A revision this adapter recorded marks either one insertion or one deletion, so the ranges it
/// touches are read from the paragraph's runs. Accept removes the text a deletion marked and
/// clears an insertion's mark; reject removes the text an insertion marked and clears a deletion's
/// mark. The text is captured as fragments and the previous markers as `marks` before anything
/// changes, so the inverse restores both exactly.
fn resolve_revision(doc: &mut Document, ids: &mut IdMap, block: BlockId, revision: u32, accept: bool) -> Result<Effect, EditError> {
    let (story, path) = resolve(ids, block)?;
    let para = paragraph(doc, story, &path)?;
    let mut affected = Vec::new();
    for (range, props) in para.run_ranges() {
        if props.fmt_change.as_ref().is_some_and(|change| change.rev == revision) {
            // A tracked formatting change is not text; resolving it needs the properties it set,
            // which this increment does not carry. Refuse rather than half-resolve it.
            return Err(EditError::Unsupported);
        }
        if props.ins == Some(revision) || props.del == Some(revision) {
            affected.push((range.start, range.end, props.ins, props.del));
        }
    }
    if affected.is_empty() {
        return Err(EditError::Stale);
    }
    // The text an accepted deletion or a rejected insertion drops, and the markers to put back.
    let mut fragments = Vec::new();
    let mut marks = Vec::new();
    let mut removed = Vec::new();
    for (from, to, ins, del) in &affected {
        let removes_text = if accept { *del == Some(revision) } else { *ins == Some(revision) };
        if removes_text {
            fragments.push((*from, text_fragment(para, *from, *to)?));
            removed.push((*from, *to));
        }
        marks.extend(marks_in(para, *from, *to));
    }
    marks.sort_by_key(|(from, _, _, _)| *from);
    // The resolution deletes the removed runs below; a content control whose partner it keeps would
    // be left one-sided. Every removal of this batch is checked together, before the paragraph
    // changes, so a pair covered by two removed runs is still accepted.
    refuse_half_controls_removed(para, &removed)?;
    let para = doc.para_mut(story, &Path(path)).map_err(|_| EditError::Unsupported)?;
    // Clear the marker on every span that stays, before deleting: formatting keeps the text's
    // offsets, so the spans still name what they named when `affected` was read.
    for (from, to, ins, del) in &affected {
        let removes_text = if accept { *del == Some(revision) } else { *ins == Some(revision) };
        if removes_text {
            continue;
        }
        para.format(*from, *to, &|props| {
            if accept {
                props.ins = None;
            } else {
                props.del = None;
            }
        })
        .map_err(|_| EditError::BadOffset)?;
    }
    // Delete from the highest offset down, so the lower spans keep their offsets.
    for (from, to) in removed.iter().rev() {
        para.delete(*from, *to).map_err(|_| EditError::BadOffset)?;
    }
    para.touch();
    Ok(Effect { inverse: Edit::RestoreRevision { block, revision, accept, marks, fragments }, touched: vec![block] })
}

/// Undo or redo [`Edit::ResolveRevision`]: splice the dropped fragments back at their stored
/// offsets and set the cleared markers again (see [`Edit::RestoreRevision`]).
fn restore_revision(
    doc: &mut Document,
    ids: &mut IdMap,
    block: BlockId,
    revision: u32,
    accept: bool,
    marks: &[(usize, usize, Option<u32>, Option<u32>)],
    fragments: &[(usize, TextFragment)],
) -> Result<Effect, EditError> {
    let (story, path) = resolve(ids, block)?;
    // The whole restore is built on a copy of the paragraph and published in one assignment: a
    // later fragment that the carried offsets do not reach, or a mark over a span that is not
    // there, leaves the room's paragraph exactly as it was instead of half restored.
    let mut restored = paragraph(doc, story, &path)?.clone();
    // Fragments are stored ascending by their original offset. Splicing them in that order is
    // what makes the stored offsets valid: every fragment before one puts its own span back, so
    // the prefix is already the original text when the next offset is used.
    let mut end = 0usize;
    for (at, fragment) in fragments {
        if *at < end {
            return Err(EditError::Mismatch);
        }
        check_fragment(fragment)?;
        end = at.checked_add(fragment.text.len()).ok_or(EditError::Mismatch)?;
        splice_fragment(&mut restored, *at, fragment)?;
    }
    // The markers were captured in the paragraph's pre-resolution coordinates; the fragments just
    // restored that text, so the same offsets are valid again.
    let mut end = 0usize;
    for (from, to, _, _) in marks {
        if from >= to || *from < end {
            return Err(EditError::Mismatch);
        }
        check_offset(&restored, *from)?;
        check_offset(&restored, *to)?;
        end = *to;
    }
    for (from, to, ins, del) in marks {
        restored
            .format(*from, *to, &|props| {
                props.ins = *ins;
                props.del = *del;
            })
            .map_err(|_| EditError::BadOffset)?;
    }
    let para = doc.para_mut(story, &Path(path)).map_err(|_| EditError::Unsupported)?;
    *para = restored;
    Ok(Effect { inverse: Edit::ResolveRevision { block, revision, accept }, touched: vec![block] })
}

/// The paths of a comment story's blocks and the ids they must receive agree, and none of the ids
/// is in use.
fn validate_comment_story(ids: &IdMap, blocks: &Blocks, minted: &[BlockId]) -> Result<(), EditError> {
    if story_node_paths(blocks).len() != minted.len() {
        return Err(EditError::Mismatch);
    }
    check_minted(ids, minted)
}

/// The two markers of a comment: exactly one start and one end, each at a paragraph offset, the
/// start not after the end.
fn validate_markers(doc: &Document, ids: &IdMap, anchors: &[CommentAnchor]) -> Result<(), EditError> {
    let mut starts = 0usize;
    let mut ends = 0usize;
    for anchor in anchors {
        let (story, path) = resolve(ids, anchor.block)?;
        let para = paragraph(doc, story, &path)?;
        check_offset(para, anchor.at)?;
        if anchor.end { ends += 1 } else { starts += 1 }
    }
    if starts != 1 || ends != 1 {
        return Err(EditError::Mismatch);
    }
    let start = anchors.iter().find(|anchor| !anchor.end).ok_or(EditError::Mismatch)?;
    let end = anchors.iter().find(|anchor| anchor.end).ok_or(EditError::Mismatch)?;
    // Within one story the comparison is document order, not the byte offset alone: a comment may
    // start late in one paragraph and end early in the next. A pair split across stories is
    // accepted here because a removal must be able to take out a comment an imported document
    // already holds; creating such a pair is refused by [`validate_creation_markers`].
    let (start_story, start_path) = resolve(ids, start.block)?;
    let (end_story, end_path) = resolve(ids, end.block)?;
    if start_story == end_story {
        let start_key = (start_path, start.at);
        let end_key = (end_path, end.at);
        if start_key > end_key {
            return Err(EditError::BadOffset);
        }
    }
    Ok(())
}

/// The markers of a comment being created must stay inside one story: the quote reader scans a
/// single story, so a range from the body into a footnote would run past its end marker.
fn validate_creation_markers(doc: &Document, ids: &IdMap, anchors: &[CommentAnchor]) -> Result<(), EditError> {
    validate_markers(doc, ids, anchors)?;
    let start = anchors.iter().find(|anchor| !anchor.end).ok_or(EditError::Mismatch)?;
    let end = anchors.iter().find(|anchor| anchor.end).ok_or(EditError::Mismatch)?;
    if resolve(ids, start.block)?.0 != resolve(ids, end.block)?.0 {
        return Err(EditError::BadOffset);
    }
    Ok(())
}

/// Insert a comment's entry and text story with the ids its nodes were given. The entry and part
/// are assumed free; the paths and ids were validated first.
fn insert_comment_story(doc: &mut Document, ids: &mut IdMap, id: u32, comment: &Comment, blocks: &Blocks, minted: &[BlockId]) {
    doc.parts.insert(comment.part, Part { kind: PartKind::Comment, blocks: blocks.clone(), body: Default::default() });
    doc.comments.insert(id, comment.clone());
    for (path, node) in story_node_paths(blocks).into_iter().zip(minted) {
        ids.put_in(StoryRef::Part(comment.part), path, *node);
    }
}

/// Insert a comment's two markers. The anchors were validated first.
fn insert_markers(doc: &mut Document, ids: &IdMap, id: u32, anchors: &[CommentAnchor]) -> Result<(), EditError> {
    // The end goes in first, then the start: inserting the start at or before it moves the end's
    // stored offset by one placeholder, which is exactly the frame the anchors are read in. Two
    // markers at one offset leave the start first in object order (the order a comment is read in).
    for anchor in anchors.iter().filter(|anchor| anchor.end).chain(anchors.iter().filter(|anchor| !anchor.end)) {
        let (story, path) = resolve(ids, anchor.block)?;
        let object = if anchor.end { InlineObject::CommentEnd { id } } else { InlineObject::CommentStart { id } };
        doc.insert_object(&Pos::new(story, Path(path), anchor.at), object, &CharProps::default()).map_err(|_| EditError::BadOffset)?;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn insert_comment(
    doc: &mut Document,
    ids: &mut IdMap,
    id: u32,
    comment: &Comment,
    blocks: &Blocks,
    minted: &[BlockId],
    anchors: &[CommentAnchor],
    restore: bool,
) -> Result<Effect, EditError> {
    if comment.part == 0 || doc.comments.contains_key(&id) || doc.parts.contains_key(&comment.part) || blocks.is_empty() {
        return Err(EditError::Unsupported);
    }
    validate_comment_story(ids, blocks, minted)?;
    // A restore puts back a range an imported document or an earlier removal already carried,
    // including a pair split across stories; a fresh creation must stay inside one story.
    if restore {
        validate_markers(doc, ids, anchors)?;
    } else {
        validate_creation_markers(doc, ids, anchors)?;
    }
    insert_comment_story(doc, ids, id, comment, blocks, minted);
    insert_markers(doc, ids, id, anchors)?;
    // The anchors the edit carried describe the frame before this comment's markers went in, which
    // is exactly the frame `RemoveComment` validates them in. Rescanning the document for the
    // markers would also miss a paragraph below the document's own walk depth.
    Ok(Effect { inverse: Edit::RemoveComment { id, anchors: anchors.to_vec() }, touched: Vec::new() })
}

/// Insert a reply: a comment entry under `comment.parent` with its text story, but no markers (a
/// reply shares the root's anchor). See [`Edit::InsertReply`].
fn insert_reply(doc: &mut Document, ids: &mut IdMap, id: u32, comment: &Comment, blocks: &Blocks, minted: &[BlockId]) -> Result<Effect, EditError> {
    let parent = comment.parent.ok_or(EditError::Unsupported)?;
    if parent == id
        || !doc.comments.contains_key(&parent)
        || comment.part == 0
        || doc.comments.contains_key(&id)
        || doc.parts.contains_key(&comment.part)
        || blocks.is_empty()
    {
        return Err(EditError::Unsupported);
    }
    validate_comment_story(ids, blocks, minted)?;
    insert_comment_story(doc, ids, id, comment, blocks, minted);
    Ok(Effect { inverse: Edit::RemoveComment { id, anchors: Vec::new() }, touched: Vec::new() })
}

/// Remove a comment thread: the root `id`, every reply below it, and the root's markers. See
/// [`Edit::RemoveCommentThread`].
fn remove_comment_thread(doc: &mut Document, ids: &mut IdMap, id: u32, anchors: &[CommentAnchor]) -> Result<Effect, EditError> {
    if !doc.comments.contains_key(&id) {
        return Err(EditError::Gone);
    }
    // The thread is the root and every comment whose parent chain reaches it, root first.
    let mut order = vec![id];
    let mut index = 0usize;
    while index < order.len() {
        let parent = order[index];
        for (other, comment) in &doc.comments {
            if comment.parent == Some(parent) && !order.contains(other) {
                order.push(*other);
            }
        }
        index += 1;
    }
    // The markers must still be where the anchors say; the root is the only thread member with
    // them. Resolve them before a story is dropped: a missing start marker refuses the edit with
    // the thread untouched, never after half the thread has left the document.
    validate_markers(doc, ids, anchors)?;
    let positions = marker_positions(doc, ids, id, anchors)?;
    // Gather every entry first: a failure here leaves the room exactly as it was, and no story is
    // dropped before its marker positions have been used.
    let mut entries = Vec::with_capacity(order.len());
    for comment_id in order.iter().rev() {
        let comment = doc.comments.get(comment_id).cloned().ok_or(EditError::Gone)?;
        let blocks = doc.parts.get(&comment.part).map(|part| part.blocks.clone()).ok_or(EditError::Unsupported)?;
        let part_ids = story_ids(ids, StoryRef::Part(comment.part), &blocks)?;
        entries.push(CommentEntry { id: *comment_id, comment, blocks, ids: part_ids });
    }
    // Delete the markers before their stories: an imported thread may hold an end marker inside a
    // reply's story, and dropping that story first would make the deletion fail on a half-removed
    // document.
    delete_markers_at(doc, &positions)?;
    for entry in &entries {
        doc.parts.remove(&entry.comment.part);
        doc.comments.remove(&entry.id);
        ids.forget_subtree_in(StoryRef::Part(entry.comment.part), &[]);
    }
    // The entries were gathered replies-first; the inverse lists the root first.
    entries.reverse();
    Ok(Effect {
        inverse: Edit::RestoreComment { edit: Box::new(Edit::InsertCommentThread { root: id, entries, anchors: anchors.to_vec() }) },
        touched: Vec::new(),
    })
}

/// Restore a comment thread removed by [`Edit::RemoveCommentThread`]: every entry with its text
/// story, root first, then the root's markers.
#[allow(clippy::too_many_arguments)]
fn insert_comment_thread(
    doc: &mut Document,
    ids: &mut IdMap,
    root: u32,
    entries: &[CommentEntry],
    anchors: &[CommentAnchor],
    restore: bool,
) -> Result<Effect, EditError> {
    if entries.is_empty() || entries[0].id != root || entries[0].comment.parent.is_some() {
        return Err(EditError::Mismatch);
    }
    // Validate every entry before the first one lands, so a bad thread changes nothing. Two
    // entries with one comment id or one part id would make the second overwrite the first, and a
    // reply must point at a comment the batch has already put back (the inverse lists the root
    // first); both are refused here rather than discovered by a later removal.
    let mut seen_comments = HashSet::with_capacity(entries.len());
    let mut seen_parts = HashSet::with_capacity(entries.len());
    let mut seen_nodes: HashSet<BlockId> = HashSet::with_capacity(entries.iter().map(|entry| entry.ids.len()).sum());
    for entry in entries {
        if entry.comment.part == 0 || doc.comments.contains_key(&entry.id) || doc.parts.contains_key(&entry.comment.part) || entry.blocks.is_empty() {
            return Err(EditError::Unsupported);
        }
        if !seen_comments.insert(entry.id) || !seen_parts.insert(entry.comment.part) {
            return Err(EditError::Mismatch);
        }
        if let Some(parent) = entry.comment.parent
            && !seen_comments.contains(&parent)
        {
            return Err(EditError::Mismatch);
        }
        validate_comment_story(ids, &entry.blocks, &entry.ids)?;
        for id in &entry.ids {
            if !seen_nodes.insert(*id) {
                return Err(EditError::Mismatch);
            }
        }
    }
    // A fresh thread must stay inside one story; a restore puts back a range an imported document
    // may already have split across stories.
    if restore {
        validate_markers(doc, ids, anchors)?;
    } else {
        validate_creation_markers(doc, ids, anchors)?;
    }
    for entry in entries {
        insert_comment_story(doc, ids, entry.id, &entry.comment, &entry.blocks, &entry.ids);
    }
    insert_markers(doc, ids, root, anchors)?;
    Ok(Effect { inverse: Edit::RemoveCommentThread { id: root, anchors: anchors.to_vec() }, touched: Vec::new() })
}

/// Where the two markers of comment `id` sit, after checking they are at the anchors and still
/// hold that comment's objects. Nothing changes: a caller that removes a thread preflights with
/// this before it drops any story, so a missing marker leaves the thread whole.
fn marker_positions(doc: &Document, ids: &IdMap, id: u32, anchors: &[CommentAnchor]) -> Result<Vec<(StoryRef, Vec<u32>, usize)>, EditError> {
    let start = anchors.iter().find(|anchor| !anchor.end).ok_or(EditError::Mismatch)?;
    let end = anchors.iter().find(|anchor| anchor.end).ok_or(EditError::Mismatch)?;
    // The markers must still be where the anchors say: a marker another edit moved or a deletion
    // took is stale, never removed at an offset that now holds a different object. The end's
    // stored offset is one placeholder past its anchor when the start precedes it in that
    // paragraph.
    let mut resolved = Vec::with_capacity(2);
    for (anchor, extra) in [(start, 0usize), (end, usize::from(start.block == end.block && start.at <= end.at) * OBJ.len_utf8())] {
        let (story, path) = resolve(ids, anchor.block)?;
        let para = paragraph(doc, story, &path)?;
        let stored = anchor.at.checked_add(extra).ok_or(EditError::BadOffset)?;
        check_offset(para, stored)?;
        let want = if anchor.end { InlineObject::CommentEnd { id } } else { InlineObject::CommentStart { id } };
        if para.object_at(stored) != Some(&want) {
            return Err(EditError::Stale);
        }
        resolved.push((story, path, stored));
    }
    Ok(resolved)
}

/// Remove the markers [`marker_positions`] resolved, highest offset first so an earlier offset in
/// the same paragraph stays valid.
fn delete_markers_at(doc: &mut Document, positions: &[(StoryRef, Vec<u32>, usize)]) -> Result<(), EditError> {
    let mut resolved = positions.to_vec();
    resolved.sort_by_key(|(_, _, at)| std::cmp::Reverse(*at));
    for (story, path, at) in resolved {
        let para = doc.para_mut(story, &Path(path)).map_err(|_| EditError::Unsupported)?;
        para.delete(at, at.saturating_add(OBJ.len_utf8())).map_err(|_| EditError::BadOffset)?;
    }
    Ok(())
}

/// Remove the two markers of comment `id` after checking they are at the anchors. The root of a
/// thread uses this; a single comment uses it through [`remove_comment`].
fn remove_markers(doc: &mut Document, ids: &IdMap, id: u32, anchors: &[CommentAnchor]) -> Result<(), EditError> {
    let positions = marker_positions(doc, ids, id, anchors)?;
    delete_markers_at(doc, &positions)
}

fn remove_comment(doc: &mut Document, ids: &mut IdMap, id: u32, anchors: &[CommentAnchor]) -> Result<Effect, EditError> {
    let comment = doc.comments.get(&id).cloned().ok_or(EditError::Gone)?;
    let blocks = doc.parts.get(&comment.part).map(|part| part.blocks.clone()).ok_or(EditError::Unsupported)?;
    let part_ids = story_ids(ids, StoryRef::Part(comment.part), &blocks)?;
    // A reply whose children still point at it would be left with a missing parent: the check runs
    // before the empty-anchor branch, which is the one a reply takes.
    if doc.comments.values().any(|other| other.parent == Some(id)) {
        return Err(EditError::Unsupported);
    }
    if anchors.is_empty() {
        // A reply has no markers of its own; removing it is its entry and text story alone.
        if comment.parent.is_none() {
            return Err(EditError::Unsupported);
        }
        doc.parts.remove(&comment.part);
        doc.comments.remove(&id);
        ids.forget_subtree_in(StoryRef::Part(comment.part), &[]);
        return Ok(Effect {
            inverse: Edit::RestoreComment {
                edit: Box::new(Edit::InsertReply { id, comment: Box::new(comment), blocks: Box::new(blocks), ids: part_ids }),
            },
            touched: Vec::new(),
        });
    }
    validate_markers(doc, ids, anchors)?;
    remove_markers(doc, ids, id, anchors)?;
    doc.parts.remove(&comment.part);
    doc.comments.remove(&id);
    // The comment story's nodes are gone with it; a restoration registers the same ids again.
    ids.forget_subtree_in(StoryRef::Part(comment.part), &[]);
    Ok(Effect {
        inverse: Edit::RestoreComment {
            edit: Box::new(Edit::InsertComment {
                id,
                comment: Box::new(comment),
                blocks: Box::new(blocks),
                ids: part_ids,
                anchors: anchors.to_vec(),
            }),
        },
        touched: Vec::new(),
    })
}

fn set_comment_resolved(doc: &mut Document, id: u32, resolved: bool) -> Result<Effect, EditError> {
    let previous = doc.comments.get(&id).ok_or(EditError::Gone)?.resolved;
    if let Some(comment) = doc.comments.get_mut(&id) {
        comment.resolved = resolved;
    }
    Ok(Effect { inverse: Edit::SetCommentResolved { id, resolved: previous }, touched: Vec::new() })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ids::{GENERATED_BASE, IDS_PER_REPLICA};
    use wordcraft_doc::props::CharProps;
    use wordcraft_doc::{InlineObject, Paragraph, Table};

    fn document(texts: &[&str]) -> Document {
        let mut doc = Document::new();
        doc.body.clear();
        for text in texts {
            doc.body.push(std::sync::Arc::new(Block::Para(Paragraph::with_text(text, CharProps::default()))));
        }
        doc
    }

    fn table_only(rows: usize, cols: usize) -> Document {
        let mut doc = Document::new();
        doc.body.clear();
        doc.body.push(std::sync::Arc::new(Block::Table(Table::new(rows, cols, 200.0))));
        doc
    }

    /// A table nested `depth` times, one cell wide, with an empty paragraph at the bottom.
    fn nested_table(depth: usize) -> Table {
        let mut table = Table::new(1, 1, 200.0);
        for _ in 1..depth {
            let mut outer = Table::new(1, 1, 200.0);
            outer.rows[0].cells[0].blocks = vec![std::sync::Arc::new(Block::Table(table))];
            table = outer;
        }
        table
    }

    fn body_text(doc: &Document) -> Vec<String> {
        doc.body.iter().map(|block| block.as_para().map(Paragraph::plain_text).unwrap_or_default()).collect::<Vec<_>>()
    }

    #[test]
    fn typing_reaches_the_paragraph_and_reports_its_inverse() {
        let mut doc = document(&["Hello"]);
        let mut ids = IdMap::bind(&doc, 1);
        let block = ids.id_at(0).expect("an id");
        let effect = apply(&mut doc, &mut ids, &Edit::InsertText { block, at: 5, text: " there".into() }).expect("it lands");
        assert_eq!(body_text(&doc), ["Hello there"]);
        assert_eq!(effect.inverse, Edit::DeleteRange { block, from: 5, to: 11 });
        apply(&mut doc, &mut ids, &effect.inverse).expect("the inverse lands");
        assert_eq!(body_text(&doc), ["Hello"]);
    }

    #[test]
    fn a_removed_paragraph_comes_back_with_its_formatting_and_objects() {
        let mut doc = document(&["one", "two", "three"]);
        let mut ids = IdMap::bind(&doc, 1);
        let two = ids.id_at(1).expect("an id");
        {
            let para = doc.para_mut(StoryRef::Body, &Path::top(1)).expect("the paragraph");
            para.runs =
                vec![Run { len: 1, props: CharProps { italic: Some(true), ..CharProps::default() } }, Run { len: 2, props: CharProps::default() }];
            para.mark = CharProps { bold: Some(true), ..CharProps::default() };
            para.props.align = Some(wordcraft_doc::props::Align::Center);
            para.insert_object(1, InlineObject::Opaque { format: "docx".into(), xml: "<x/>".into(), text: String::new() }, &CharProps::default())
                .expect("the object lands");
        }
        let before = doc.para(StoryRef::Body, &Path::top(1)).expect("the paragraph").clone();
        let effect = apply(&mut doc, &mut ids, &Edit::RemoveParagraph { block: two }).expect("it lands");
        assert_eq!(body_text(&doc), ["one", "three"]);
        assert_eq!(ids.index(two), None);
        assert!(matches!(effect.inverse, Edit::InsertBlock { .. }), "the inverse carries the block whole");
        apply(&mut doc, &mut ids, &effect.inverse).expect("the inverse lands");
        assert_eq!(body_text(&doc), ["one", "two", "three"]);
        assert_eq!(ids.index(two), Some(1));
        assert_eq!(doc.para(StoryRef::Body, &Path::top(1)), Some(&before), "runs, mark, props and the object came back");
    }

    #[test]
    fn an_edit_inside_a_character_or_past_the_end_changes_nothing() {
        let mut doc = document(&["привет"]);
        let mut ids = IdMap::bind(&doc, 1);
        let block = ids.id_at(0).expect("an id");
        assert_eq!(apply(&mut doc, &mut ids, &Edit::InsertText { block, at: 1, text: "x".into() }), Err(EditError::BadOffset));
        assert_eq!(apply(&mut doc, &mut ids, &Edit::InsertText { block, at: 7, text: "x".into() }), Err(EditError::BadOffset));
        assert_eq!(body_text(&doc), ["привет"]);
    }

    #[test]
    fn the_last_paragraph_is_kept() {
        let mut doc = document(&["only"]);
        let mut ids = IdMap::bind(&doc, 1);
        let block = ids.id_at(0).expect("an id");
        assert_eq!(apply(&mut doc, &mut ids, &Edit::RemoveParagraph { block }), Err(EditError::LastParagraph));
        assert_eq!(body_text(&doc), ["only"]);
    }

    #[test]
    fn a_gone_block_is_refused_before_anything_moves() {
        let mut doc = document(&["one", "two"]);
        let mut ids = IdMap::bind(&doc, 1);
        let one = ids.id_at(0).expect("an id");
        apply(&mut doc, &mut ids, &Edit::RemoveParagraph { block: one }).expect("it lands");
        assert_eq!(apply(&mut doc, &mut ids, &Edit::InsertText { block: one, at: 0, text: "x".into() }), Err(EditError::Gone));
        assert_eq!(body_text(&doc), ["two"]);
    }

    #[test]
    fn formatting_replaces_the_runs_and_its_inverse_restores_them() {
        let mut doc = document(&["Hello world"]);
        let mut ids = IdMap::bind(&doc, 1);
        let block = ids.id_at(0).expect("an id");
        let bold = Run { len: 5, props: CharProps { bold: Some(true), ..CharProps::default() } };
        let rest = Run { len: 6, props: CharProps::default() };
        let effect = apply(
            &mut doc,
            &mut ids,
            &Edit::SetFormat { block, patch: Box::new(FormatPatch { runs: Some(vec![bold, rest]), ..FormatPatch::default() }) },
        )
        .expect("it lands");
        let para = doc.para(StoryRef::Body, &Path::top(0)).expect("the paragraph");
        assert_eq!(para.runs.first().and_then(|run| run.props.bold), Some(true));
        apply(&mut doc, &mut ids, &effect.inverse).expect("the inverse lands");
        let para = doc.para(StoryRef::Body, &Path::top(0)).expect("the paragraph");
        assert_eq!(para.runs.len(), 1, "the inverse restores the one run the paragraph had");
        assert_eq!(para.runs[0].len, 11);
        assert_eq!(para.runs[0].props.bold, None, "the inverse removes the bold the forward edit added");
        assert_eq!(body_text(&doc), ["Hello world"]);
    }

    #[test]
    fn a_run_list_that_does_not_cover_the_text_is_refused() {
        let mut doc = document(&["Hello"]);
        let mut ids = IdMap::bind(&doc, 1);
        let block = ids.id_at(0).expect("an id");
        let short = vec![Run { len: 4, props: CharProps::default() }];
        let edit = Edit::SetFormat { block, patch: Box::new(FormatPatch { runs: Some(short), ..FormatPatch::default() }) };
        assert_eq!(apply(&mut doc, &mut ids, &edit), Err(EditError::Mismatch));
        let split = vec![Run { len: 2, props: CharProps::default() }, Run { len: 3, props: CharProps::default() }];
        let edit = Edit::SetFormat { block, patch: Box::new(FormatPatch { runs: Some(split), ..FormatPatch::default() }) };
        assert!(apply(&mut doc, &mut ids, &edit).is_ok());
    }

    #[test]
    fn a_row_insert_and_remove_keep_the_ids_of_the_other_rows() {
        let mut doc = Document::new();
        doc.body.clear();
        doc.body.push(std::sync::Arc::new(Block::Table(Table::new(2, 2, 200.0))));
        let mut ids = IdMap::bind(&doc, 1);
        let table = ids.id_at(0).expect("the table id");
        let second_row = ids.id_for(&[0, 1]).expect("row 1");
        let cell = ids.id_for(&[0, 0, 1, 0]).expect("a cell paragraph");
        let mut inserted = Table::new(1, 2, 200.0);
        inserted.rows[0].cells[0] = wordcraft_doc::Cell::with_text("new");
        let row = inserted.rows.remove(0);
        let minted = ids.allocate_many(row_paths(&row).len()).expect("room");
        apply(&mut doc, &mut ids, &Edit::InsertRow { table, index: 1, row, ids: minted }).expect("the row lands");
        assert_eq!(ids.path(second_row), Some(&[0, 2][..]), "the row below moved down");
        assert_eq!(ids.path(cell), Some(&[0, 0, 1, 0][..]), "a cell above the insertion stayed");
        let effect = apply(&mut doc, &mut ids, &Edit::RemoveRow { table, index: 1 }).expect("the row goes");
        assert_eq!(ids.path(second_row), Some(&[0, 1][..]), "the row below moved back");
        apply(&mut doc, &mut ids, &effect.inverse).expect("the inverse restores the row and its text");
        assert_eq!(ids.path(second_row), Some(&[0, 2][..]));
        let restored = doc.table(StoryRef::Body, &Path::top(0)).expect("the table");
        let text = restored
            .rows
            .get(1)
            .and_then(|row| row.cells.first())
            .and_then(|cell| cell.blocks.first())
            .and_then(|block| block.as_para())
            .map(Paragraph::plain_text);
        assert_eq!(text.as_deref(), Some("new"), "the removed row came back with its content");
    }

    #[test]
    fn an_inserted_column_and_its_removal_are_exact_inverses() {
        let mut doc = Document::new();
        doc.body.clear();
        doc.body.push(std::sync::Arc::new(Block::Table(Table::new(2, 2, 200.0))));
        let mut ids = IdMap::bind(&doc, 1);
        let table = ids.id_at(0).expect("the table id");
        let right_cell = ids.id_for(&[0, 0, 1, 0]).expect("a cell paragraph");
        let minted = ids.allocate_many(4).expect("two rows gain a cell");
        let effect = apply(&mut doc, &mut ids, &Edit::InsertColumn { table, index: 1, ids: minted }).expect("the column lands");
        assert_eq!(ids.path(right_cell), Some(&[0, 0, 2, 0][..]), "the cell right of the new one moved");
        assert_eq!(doc.table(StoryRef::Body, &Path::top(0)).expect("the table").grid.len(), 3);
        apply(&mut doc, &mut ids, &effect.inverse).expect("the inverse lands");
        assert_eq!(doc.table(StoryRef::Body, &Path::top(0)).expect("the table").grid.len(), 2);
        assert_eq!(ids.path(right_cell), Some(&[0, 0, 1, 0][..]));
    }

    #[test]
    fn a_typed_placeholder_does_not_widen_the_inverse() {
        let mut doc = document(&["abcde"]);
        let mut ids = IdMap::bind(&doc, 1);
        let block = ids.id_at(0).expect("an id");
        // The paragraph drops U+FFFC from typed text; the inverse must delete what landed.
        let effect = apply(&mut doc, &mut ids, &Edit::InsertText { block, at: 0, text: format!("X{OBJ}") }).expect("it lands");
        assert_eq!(body_text(&doc), ["Xabcde"]);
        assert_eq!(effect.inverse, Edit::DeleteRange { block, from: 0, to: 1 });
        apply(&mut doc, &mut ids, &effect.inverse).expect("the inverse lands");
        assert_eq!(body_text(&doc), ["abcde"]);
    }

    #[test]
    fn a_deleted_object_and_its_runs_come_back_with_the_fragment_inverse() {
        let mut doc = document(&["abcdef"]);
        let mut ids = IdMap::bind(&doc, 1);
        let block = ids.id_at(0).expect("an id");
        let object = InlineObject::Opaque { format: "docx".into(), xml: "<keep/>".into(), text: String::new() };
        doc.para_mut(StoryRef::Body, &Path::top(0))
            .expect("the paragraph")
            .insert_object(2, object.clone(), &CharProps { bold: Some(true), ..CharProps::default() })
            .expect("the object lands");
        let before = doc.para(StoryRef::Body, &Path::top(0)).expect("the paragraph").clone();
        // Stored text is `ab<obj>cdef`: the placeholder is one character, three bytes. The range
        // 1..7 takes `b`, the object and `cd` with it, across two runs.
        assert_eq!(body_text(&doc), ["abcdef"], "the placeholder adds no plain text");
        let effect = apply(&mut doc, &mut ids, &Edit::DeleteRange { block, from: 1, to: 7 }).expect("the span lands");
        assert_eq!(body_text(&doc), ["aef"]);
        assert!(matches!(effect.inverse, Edit::InsertFragment { .. }), "the inverse carries the removed fragment");
        assert_eq!(doc.para(StoryRef::Body, &Path::top(0)).expect("the paragraph").objects, Vec::new(), "the object went with the span");
        apply(&mut doc, &mut ids, &effect.inverse).expect("the inverse lands");
        let after = doc.para(StoryRef::Body, &Path::top(0)).expect("the paragraph");
        assert_eq!(after, &before, "text, runs and the object come back exactly");
        assert_eq!(after.objects, vec![object]);
        assert!(after.run_ranges().any(|(range, props)| range.start <= 2 && props.bold == Some(true)), "the object kept its bold run");
        assert!(
            apply(&mut doc, &mut ids, &Edit::InsertText { block, at: 9, text: "!".into() }).is_ok(),
            "the stored end of the paragraph is a valid offset"
        );
    }

    #[test]
    fn the_paragraph_after_a_trailing_table_is_not_removed() {
        let mut doc = Document::new();
        doc.body.clear();
        doc.body.push(std::sync::Arc::new(Block::Table(Table::new(1, 1, 200.0))));
        doc.body.push(std::sync::Arc::new(Block::Para(Paragraph::with_text("after", CharProps::default()))));
        let mut ids = IdMap::bind(&doc, 1);
        let block = ids.id_at(1).expect("an id");
        // Removing it makes the document append a fresh, unnumbered paragraph; the inverse would
        // leave that paragraph behind.
        assert_eq!(apply(&mut doc, &mut ids, &Edit::RemoveParagraph { block }), Err(EditError::Unsupported));
        assert_eq!(doc.body.len(), 2);
        assert_eq!(ids.index(block), Some(1));
    }

    #[test]
    fn a_row_that_would_nest_tables_past_the_limit_is_refused() {
        let mut doc = table_only(2, 1);
        let mut ids = IdMap::bind(&doc, 1);
        let table = ids.id_at(0).expect("the table id");
        let row_with = |depth: usize| {
            let mut host = Table::new(1, 1, 200.0);
            host.rows[0].cells[0].blocks = vec![std::sync::Arc::new(Block::Table(nested_table(depth)))];
            host.rows.remove(0)
        };
        let refused = row_with(MAX_TABLE_DEPTH + 1);
        let minted = ids.allocate_many(row_paths(&refused).len()).expect("room");
        assert_eq!(apply(&mut doc, &mut ids, &Edit::InsertRow { table, index: 0, row: refused, ids: minted }), Err(EditError::Unsupported));
        assert_eq!(doc.table(StoryRef::Body, &Path::top(0)).expect("the table").rows.len(), 2, "nothing was inserted");

        let accepted = row_with(MAX_TABLE_DEPTH);
        let minted = ids.allocate_many(row_paths(&accepted).len()).expect("room");
        apply(&mut doc, &mut ids, &Edit::InsertRow { table, index: 0, row: accepted, ids: minted })
            .expect("a row reaching the depth limit still lands");
    }

    #[test]
    fn a_restored_row_that_would_nest_tables_past_the_limit_is_refused() {
        let mut doc = table_only(2, 1);
        let mut ids = IdMap::bind(&doc, 1);
        let table = ids.id_at(0).expect("the table id");
        let mut host = Table::new(1, 1, 200.0);
        host.rows[0].cells[0].blocks = vec![std::sync::Arc::new(Block::Table(nested_table(MAX_TABLE_DEPTH + 1)))];
        let refused = host.rows.remove(0);
        assert_eq!(
            apply(&mut doc, &mut ids, &Edit::RestoreRow { table, index: 1, row: refused, ids: Vec::new(), merges: Vec::new() }),
            Err(EditError::Unsupported)
        );
        assert_eq!(doc.table(StoryRef::Body, &Path::top(0)).expect("the table").rows.len(), 2, "nothing was inserted");
    }

    #[test]
    fn an_inserted_row_cannot_take_an_id_that_is_live() {
        let mut doc = table_only(2, 2);
        let mut ids = IdMap::bind(&doc, 1);
        let table = ids.id_at(0).expect("the table id");
        let live = ids.id_for(&[0, 0, 0, 0]).expect("a cell paragraph");
        let row = Table::new(1, 2, 200.0).rows.remove(0);
        let mut minted = ids.allocate_many(row_paths(&row).len()).expect("room");
        minted[0] = live;
        assert_eq!(apply(&mut doc, &mut ids, &Edit::InsertRow { table, index: 0, row, ids: minted }), Err(EditError::Mismatch));
        assert_eq!(doc.table(StoryRef::Body, &Path::top(0)).expect("the table").rows.len(), 2, "nothing was inserted");
        assert_eq!(ids.path(live), Some(&[0, 0, 0, 0][..]), "the live node still holds its id");

        let row = Table::new(1, 2, 200.0).rows.remove(0);
        let dup = ids.allocate_many(1).expect("room").remove(0);
        let minted = vec![dup; row_paths(&row).len()];
        assert_eq!(apply(&mut doc, &mut ids, &Edit::InsertRow { table, index: 0, row, ids: minted }), Err(EditError::Mismatch));
    }

    #[test]
    fn the_last_row_is_not_removed() {
        let mut doc = table_only(1, 2);
        let mut ids = IdMap::bind(&doc, 1);
        let table = ids.id_at(0).expect("the table id");
        assert_eq!(apply(&mut doc, &mut ids, &Edit::RemoveRow { table, index: 0 }), Err(EditError::Unsupported));
        assert_eq!(doc.table(StoryRef::Body, &Path::top(0)).expect("the table").rows.len(), 1);
    }

    #[test]
    fn replaying_a_removal_spends_no_ids() {
        let mut doc = table_only(2, 2);
        let mut ids = IdMap::bind(&doc, 1);
        let table = ids.id_at(0).expect("the table id");
        // Spend the replica's whole slice: the next allocation is refused, and a removal still
        // lands because its inverse hands the removed nodes' own ids back.
        let last = BlockId(GENERATED_BASE.saturating_add(IDS_PER_REPLICA.saturating_mul(2)).saturating_sub(1));
        ids.put_index(9, last);
        assert!(ids.allocate().is_err(), "the slice is spent");
        let effect = apply(&mut doc, &mut ids, &Edit::RemoveRow { table, index: 1 }).expect("replay does not allocate");
        let restored = match &effect.inverse {
            Edit::InsertRow { ids, .. } => ids.clone(),
            _ => Vec::new(),
        };
        assert!(!restored.is_empty(), "the inverse carries the removed nodes' ids");
        apply(&mut doc, &mut ids, &effect.inverse).expect("the inverse hands the ids back");
        assert_eq!(doc.table(StoryRef::Body, &Path::top(0)).expect("the table").rows.len(), 2);
        assert!(restored.iter().all(|id| ids.path(*id).is_some()), "the restored nodes kept their ids");
    }

    #[test]
    fn removing_the_first_row_of_a_vertical_merge_repairs_it_and_the_inverse_restores_the_flags() {
        let mut doc = table_only(3, 1);
        {
            let table = doc.table_mut(StoryRef::Body, &Path::top(0)).expect("the table");
            table.rows[0].cells[0].props.vmerge = wordcraft_doc::props::VMerge::Restart;
            table.rows[1].cells[0].props.vmerge = wordcraft_doc::props::VMerge::Continue;
            table.rows[2].cells[0].props.vmerge = wordcraft_doc::props::VMerge::Continue;
        }
        let mut ids = IdMap::bind(&doc, 1);
        let table = ids.id_at(0).expect("the table id");
        let effect = apply(&mut doc, &mut ids, &Edit::RemoveRow { table, index: 0 }).expect("the row goes");
        let after = doc.table(StoryRef::Body, &Path::top(0)).expect("the table");
        assert_eq!(after.rows.len(), 2);
        assert_eq!(after.rows[0].cells[0].props.vmerge, wordcraft_doc::props::VMerge::Restart, "the merge starts in the new first row");
        assert!(
            matches!(&effect.inverse, Edit::RestoreRow { merges, .. }
                if merges.len() == 1
                    && merges[0].1 == wordcraft_doc::props::VMerge::Restart
                    && merges[0].2 == wordcraft_doc::props::VMerge::Continue),
            "the inverse carries the repaired cell id, its current flag and the previous one"
        );
        apply(&mut doc, &mut ids, &effect.inverse).expect("the inverse lands");
        let restored = doc.table(StoryRef::Body, &Path::top(0)).expect("the table");
        assert_eq!(restored.rows.len(), 3);
        assert_eq!(restored.rows[0].cells[0].props.vmerge, wordcraft_doc::props::VMerge::Restart);
        assert_eq!(restored.rows[1].cells[0].props.vmerge, wordcraft_doc::props::VMerge::Continue, "the restored row keeps its Continue flag");
    }

    #[test]
    fn a_restore_is_refused_after_a_column_moved_the_repaired_cell() {
        let mut doc = table_only(3, 1);
        {
            let table = doc.table_mut(StoryRef::Body, &Path::top(0)).expect("the table");
            table.rows[0].cells[0].props.vmerge = wordcraft_doc::props::VMerge::Restart;
            table.rows[1].cells[0].props.vmerge = wordcraft_doc::props::VMerge::Continue;
            table.rows[2].cells[0].props.vmerge = wordcraft_doc::props::VMerge::Continue;
        }
        let mut ids = IdMap::bind(&doc, 1);
        let table = ids.id_at(0).expect("the table id");
        let effect = apply(&mut doc, &mut ids, &Edit::RemoveRow { table, index: 0 }).expect("the row goes");
        // A peer inserts a column: the repaired cell keeps its id and flag but moves to grid
        // column 1, so the saved one-cell row no longer supplies a merge cell there.
        let minted = ids.allocate_many(4).expect("two rows gain a cell and a paragraph");
        apply(&mut doc, &mut ids, &Edit::InsertColumn { table, index: 0, ids: minted }).expect("the column lands");
        let before = doc.table(StoryRef::Body, &Path::top(0)).expect("the table").clone();
        assert_eq!(apply(&mut doc, &mut ids, &effect.inverse), Err(EditError::Unsupported), "the columns do not line up");
        assert_eq!(doc.table(StoryRef::Body, &Path::top(0)), Some(&before), "nothing changed");
    }

    #[test]
    fn a_column_cannot_be_inserted_into_an_empty_grid() {
        let mut doc = table_only(1, 1);
        doc.table_mut(StoryRef::Body, &Path::top(0)).expect("the table").grid.clear();
        let mut ids = IdMap::bind(&doc, 1);
        let table = ids.id_at(0).expect("the table id");
        assert_eq!(apply(&mut doc, &mut ids, &Edit::InsertColumn { table, index: 0, ids: Vec::new() }), Err(EditError::Unsupported));
        assert!(doc.table(StoryRef::Body, &Path::top(0)).expect("the table").grid.is_empty(), "nothing changed");
    }

    #[test]
    fn undoing_a_list_keeps_an_abstract_definition_that_existed_before_the_edit() {
        let mut doc = document(&["one"]);
        Arc::make_mut(&mut doc.numbering).abstracts.push(AbstractNum { id: 7, levels: levels_for(ListKind::Bullet), ..AbstractNum::default() });
        let mut ids = IdMap::bind(&doc, 1);
        let block = ids.id_at(0).expect("an id");
        let effect = apply(&mut doc, &mut ids, &Edit::ApplyList { blocks: vec![block], level: 0, kind: ListKind::Bullet, num: 4, abstract_id: 7 })
            .expect("the list lands");
        assert!(doc.numbering.num(4).is_some(), "the list was created");
        apply(&mut doc, &mut ids, &effect.inverse).expect("the inverse lands");
        assert!(doc.numbering.num(4).is_none(), "the list this edit created is gone");
        assert!(doc.numbering.abstracts.iter().any(|entry| entry.id == 7), "the abstract definition that existed before the edit stays");
    }

    #[test]
    fn a_cell_paragraph_restored_by_an_inverse_can_be_removed_again() {
        let mut doc = table_with_text(1, 1, &["A"]);
        let mut ids = IdMap::bind(&doc, 1);
        let first = ids.id_for(&[0, 0, 0, 0]).expect("cell A's paragraph");
        let minted = ids.allocate().expect("room");
        apply(&mut doc, &mut ids, &Edit::InsertParagraph { story: StoryRef::Body, after: Some(first), id: minted, text: "second".into() })
            .expect("a second paragraph lands inside the cell");
        let effect = apply(&mut doc, &mut ids, &Edit::RemoveParagraph { block: first }).expect("the first paragraph goes");
        let restore = apply(&mut doc, &mut ids, &effect.inverse).expect("the inverse puts it back at the top of the cell");
        assert_eq!(ids.path(first), Some(&[0, 0, 0, 0][..]));
        apply(&mut doc, &mut ids, &restore.inverse).expect("the redo removes the restored nested paragraph");
        assert_eq!(ids.path(first), None);
        assert_eq!(cell_text_one(&doc, 0), "second", "the paragraph the edit did not name is untouched");
    }

    #[test]
    fn removing_a_paragraph_that_would_leave_a_table_last_is_refused() {
        // A cell may hold `[paragraph, table]` after an insertion. Removing the paragraph makes the
        // table last, and `Document::remove_block` appends a blank paragraph without an id: the
        // inverse could not take that paragraph away, so the removal is refused before the change.
        let mut doc = table_with_text(1, 1, &["A"]);
        {
            let table = doc.table_mut(StoryRef::Body, &Path::top(0)).expect("the table");
            table.rows[0].cells[0].blocks.push(Arc::new(Block::Table(Table::new(1, 1, 100.0))));
        }
        let mut ids = IdMap::bind(&doc, 1);
        let first = ids.id_for(&[0, 0, 0, 0]).expect("cell A's paragraph");
        assert_eq!(apply(&mut doc, &mut ids, &Edit::RemoveParagraph { block: first }), Err(EditError::Unsupported));
        let cell = &doc.table(StoryRef::Body, &Path::top(0)).expect("the table").rows[0].cells[0];
        assert_eq!(cell.blocks.len(), 2, "nothing was removed");
        assert_eq!(cell_text_one(&doc, 0), "A", "the paragraph stayed");
        assert_eq!(ids.path(first), Some(&[0, 0, 0, 0][..]), "its id is still live");
    }

    #[test]
    fn inserting_into_a_container_that_ends_with_a_table_is_refused() {
        // The inverse of any insertion here would be refused by the guard above, so the forward
        // insertion is refused before it changes the container instead of leaving an un-undoable
        // block behind.
        let mut doc = table_with_text(1, 1, &["A"]);
        {
            let table = doc.table_mut(StoryRef::Body, &Path::top(0)).expect("the table");
            table.rows[0].cells[0].blocks.push(Arc::new(Block::Table(Table::new(1, 1, 100.0))));
        }
        let mut ids = IdMap::bind(&doc, 1);
        let first = ids.id_for(&[0, 0, 0, 0]).expect("cell A's paragraph");
        let minted = ids.allocate().expect("room for the paragraph");
        let edit = Edit::InsertParagraph { story: StoryRef::Body, after: Some(first), id: minted, text: "second".into() };
        assert_eq!(apply(&mut doc, &mut ids, &edit), Err(EditError::Unsupported));
        assert_eq!(doc.table(StoryRef::Body, &Path::top(0)).expect("the table").rows[0].cells[0].blocks.len(), 2, "nothing was inserted");
        assert_eq!(ids.path(minted), None, "the minted id was not registered");
    }

    #[test]
    fn resolving_a_tracked_deletion_that_would_orphan_a_control_marker_is_refused() {
        let mut doc = document(&["abc"]);
        let mut ids = IdMap::bind(&doc, 1);
        let block = ids.id_at(0).expect("an id");
        {
            let para = doc.para_mut(StoryRef::Body, &Path::top(0)).expect("the paragraph");
            para.insert_object(0, InlineObject::ControlStart { control: Box::default() }, &CharProps::default()).expect("the start lands");
            para.insert_object(4, InlineObject::ControlEnd, &CharProps::default()).expect("the end lands");
        }
        // Mark only the start marker for deletion: resolving it would drop the start and keep the
        // end, which an ordinary deletion refuses too.
        let revision = Revision::new(RevisionKind::Delete, "alice", "2026-12-08T00:00:00Z");
        apply(&mut doc, &mut ids, &Edit::TrackDelete { block, from: 0, to: OBJ.len_utf8(), revision: Box::new(revision) })
            .expect("the mark lands on the start marker");
        let index = doc.revisions.len().saturating_sub(1) as u32;
        let before = doc.para(StoryRef::Body, &Path::top(0)).expect("the paragraph").clone();
        assert_eq!(
            apply(&mut doc, &mut ids, &Edit::ResolveRevision { block, revision: index, accept: true }),
            Err(EditError::Unsupported),
            "one side of a control pair is not deleted"
        );
        assert_eq!(doc.para(StoryRef::Body, &Path::top(0)), Some(&before), "nothing changed");
    }

    #[test]
    fn a_comment_may_start_late_in_one_paragraph_and_end_early_in_the_next() {
        let doc = document(&["abcdef", "ghij"]);
        let ids = IdMap::bind(&doc, 1);
        let first = ids.id_at(0).expect("the first paragraph");
        let second = ids.id_at(1).expect("the second paragraph");
        let anchors = vec![CommentAnchor { block: first, at: 5, end: false }, CommentAnchor { block: second, at: 1, end: true }];
        validate_markers(&doc, &ids, &anchors).expect("document order, not the byte offset, orders the range");

        let backwards = vec![CommentAnchor { block: second, at: 1, end: false }, CommentAnchor { block: first, at: 5, end: true }];
        assert_eq!(validate_markers(&doc, &ids, &backwards), Err(EditError::BadOffset), "an end before its start is refused");
    }

    #[test]
    fn a_comment_range_that_crosses_stories_is_refused() {
        let mut doc = document(&["abcdef"]);
        let part = doc.add_part(PartKind::Footnote, vec![Arc::new(Block::Para(Paragraph::with_text("ghij", CharProps::default())))]);
        let ids = IdMap::bind(&doc, 1);
        let first = ids.id_at(0).expect("the body paragraph");
        let note = ids.id_for_story(StoryRef::Part(part), &[0]).expect("the footnote paragraph");
        // The old story rank let a body start and a footnote end through. The quote reader scans one
        // story, so a range that leaves it must be refused before anything is inserted.
        let across = vec![CommentAnchor { block: first, at: 5, end: false }, CommentAnchor { block: note, at: 1, end: true }];
        assert_eq!(validate_creation_markers(&doc, &ids, &across), Err(EditError::BadOffset), "a new range cannot span stories");
        validate_markers(&doc, &ids, &across).expect("removal still accepts an imported pair split across stories");
        let within = vec![CommentAnchor { block: note, at: 1, end: false }, CommentAnchor { block: note, at: 3, end: true }];
        validate_creation_markers(&doc, &ids, &within).expect("a range inside one story still validates");
    }

    #[test]
    fn a_thread_whose_end_marker_sits_in_a_reply_story_is_removed_whole() {
        let mut doc = document(&["hello"]);
        let root_part = doc.add_part(PartKind::Comment, vec![std::sync::Arc::new(Block::Para(Paragraph::with_text("why?", CharProps::default())))]);
        let reply_part = doc.add_part(PartKind::Comment, vec![std::sync::Arc::new(Block::Para(Paragraph::with_text("yes", CharProps::default())))]);
        doc.comments.insert(0, Comment { part: root_part, author: "alice".into(), date: "2026-12-13T00:00:00Z".into(), ..Comment::default() });
        doc.comments.insert(
            1,
            Comment { part: reply_part, parent: Some(0), author: "bob".into(), date: "2026-12-13T00:01:00Z".into(), ..Comment::default() },
        );
        doc.para_mut(StoryRef::Body, &Path::top(0))
            .expect("the body paragraph")
            .insert_object(5, InlineObject::CommentStart { id: 0 }, &CharProps::default())
            .expect("the start lands");
        doc.para_mut(StoryRef::Part(reply_part), &Path::top(0))
            .expect("the reply paragraph")
            .insert_object(1, InlineObject::CommentEnd { id: 0 }, &CharProps::default())
            .expect("the end lands in the reply story");
        let ids = IdMap::bind(&doc, 1);
        let body = ids.id_at(0).expect("the body paragraph id");
        let reply = ids.id_for_story(StoryRef::Part(reply_part), &[0]).expect("the reply paragraph id");
        let anchors = vec![CommentAnchor { block: body, at: 5, end: false }, CommentAnchor { block: reply, at: 1, end: true }];
        let mut ids = ids;
        apply(&mut doc, &mut ids, &Edit::RemoveCommentThread { id: 0, anchors }).expect("the imported thread is removed whole");
        assert!(doc.comments.is_empty(), "both entries went");
        assert!(doc.parts.is_empty(), "both comment stories went");
    }

    #[test]
    fn a_column_insert_widens_a_merged_cell_and_its_removal_restores_the_merge() {
        let mut doc = table_with_text(1, 2, &["merged", ""]);
        {
            let table_mut = doc.table_mut(StoryRef::Body, &Path::top(0)).expect("the table");
            table_mut.merge(0, 0, 0, 1);
        }
        let mut ids = IdMap::bind(&doc, 1);
        let table = ids.id_at(0).expect("the table id");
        // A cell spanning the insertion point widens instead of gaining a cell, so no id is minted.
        let effect = apply(&mut doc, &mut ids, &Edit::InsertColumn { table, index: 1, ids: Vec::new() }).expect("the merged cell widens");
        let widened = doc.table(StoryRef::Body, &Path::top(0)).expect("the table");
        assert_eq!(widened.grid.len(), 3, "the grid gained the column");
        assert_eq!(widened.rows[0].cells[0].span(), 3, "the spanning cell widened over it");
        let removal = apply(&mut doc, &mut ids, &effect.inverse).expect("the column goes");
        let restored = doc.table(StoryRef::Body, &Path::top(0)).expect("the table");
        assert_eq!(restored.rows[0].cells[0].span(), 2, "the cell shrank back to the merge");
        assert!(matches!(removal.inverse, Edit::ReplaceTable { .. }), "the inverse is the exact previous table");
    }

    #[test]
    fn a_column_of_another_width_is_restored_with_its_width() {
        let mut doc = table_only(1, 2);
        let mut ids = IdMap::bind(&doc, 1);
        let table = ids.id_at(0).expect("the table id");
        {
            let table_mut = doc.table_mut(StoryRef::Body, &Path::top(0)).expect("the table");
            table_mut.grid = vec![60.0, 120.0];
        }
        let effect = apply(&mut doc, &mut ids, &Edit::RemoveColumn { table, index: 0 }).expect("the column goes");
        assert_eq!(doc.table(StoryRef::Body, &Path::top(0)).expect("the table").grid, vec![120.0]);
        apply(&mut doc, &mut ids, &effect.inverse).expect("the inverse lands");
        assert_eq!(doc.table(StoryRef::Body, &Path::top(0)).expect("the table").grid, vec![60.0, 120.0], "the width came back");
    }

    #[test]
    fn a_column_insert_and_its_removal_keep_widths_cells_and_ids() {
        let mut doc = table_only(1, 2);
        let mut ids = IdMap::bind(&doc, 1);
        let table = ids.id_at(0).expect("the table id");
        let widths = doc.table(StoryRef::Body, &Path::top(0)).expect("the table").grid.clone();
        let right_cell = ids.id_for(&[0, 0, 1]).expect("the cell right of the insertion");
        let minted = ids.allocate_many(2).expect("one row gains one cell");
        let effect = apply(&mut doc, &mut ids, &Edit::InsertColumn { table, index: 1, ids: minted.clone() }).expect("the column lands");
        let removal = apply(&mut doc, &mut ids, &effect.inverse).expect("the column goes");
        assert!(matches!(removal.inverse, Edit::ReplaceTable { .. }), "the inverse is the exact table that held the column");
        let table_now = doc.table(StoryRef::Body, &Path::top(0)).expect("the table");
        assert_eq!(table_now.grid, widths, "the removed column's width came back");
        assert_eq!(table_now.rows[0].cells.len(), 2);
        assert_eq!(ids.path(minted[0]), None, "the removed cell's id is gone");
        assert_eq!(ids.id_for(&[0, 0, 1]), Some(right_cell), "the cell it displaced moved back");
        apply(&mut doc, &mut ids, &removal.inverse).expect("the column comes back with its ids");
        assert_eq!(ids.id_for(&[0, 0, 1]), Some(minted[0]));
        assert_eq!(ids.id_for(&[0, 0, 1, 0]), Some(minted[1]));
        assert_eq!(ids.path(right_cell), Some(&[0, 0, 2][..]), "the displaced cell moved right again");
        assert_eq!(doc.table(StoryRef::Body, &Path::top(0)).expect("the table").grid, vec![100.0, 100.0, 100.0]);
    }

    #[test]
    fn applying_a_list_creates_the_definition_and_its_inverse_drops_it() {
        let mut doc = document(&["one", "two"]);
        let mut ids = IdMap::bind(&doc, 1);
        let first = ids.id_at(0).expect("an id");
        let second = ids.id_at(1).expect("an id");
        let blocks = vec![first, second];
        let effect = apply(&mut doc, &mut ids, &Edit::ApplyList { blocks: blocks.clone(), level: 0, kind: ListKind::Bullet, num: 1, abstract_id: 1 })
            .expect("the list lands");
        assert_eq!(doc.numbering.nums.len(), 1, "the first use creates one list definition");
        assert_eq!(doc.numbering.abstracts.len(), 1);
        assert_eq!(doc.para(StoryRef::Body, &Path::top(0)).and_then(|para| para.props.numbering), Some(NumRef { num: 1, level: 0 }));
        assert_eq!(doc.para(StoryRef::Body, &Path::top(1)).and_then(|para| para.props.numbering), Some(NumRef { num: 1, level: 0 }));

        apply(&mut doc, &mut ids, &effect.inverse).expect("the inverse lands");
        assert!(doc.numbering.nums.is_empty(), "the inverse drops the list it created");
        assert!(doc.numbering.abstracts.is_empty());
        assert_eq!(doc.para(StoryRef::Body, &Path::top(0)).and_then(|para| para.props.numbering), None);
        assert_eq!(doc.para(StoryRef::Body, &Path::top(1)).and_then(|para| para.props.numbering), None);
    }

    #[test]
    fn a_list_id_taken_by_another_kind_is_stale_not_overwritten() {
        let mut doc = document(&["one", "two"]);
        let mut ids = IdMap::bind(&doc, 1);
        let first = ids.id_at(0).expect("an id");
        let second = ids.id_at(1).expect("an id");
        apply(&mut doc, &mut ids, &Edit::ApplyList { blocks: vec![first], level: 0, kind: ListKind::Bullet, num: 1, abstract_id: 1 })
            .expect("the bullet list lands");
        let refused =
            apply(&mut doc, &mut ids, &Edit::ApplyList { blocks: vec![second], level: 0, kind: ListKind::Numbered, num: 1, abstract_id: 1 });
        assert_eq!(refused, Err(EditError::Stale), "the id belongs to another kind");
        assert_eq!(doc.para(StoryRef::Body, &Path::top(1)).and_then(|para| para.props.numbering), None, "nothing changed");
    }

    #[test]
    fn a_restored_list_definition_is_reusable_by_a_redo() {
        let mut doc = document(&["one", "two"]);
        let mut ids = IdMap::bind(&doc, 1);
        let first = ids.id_at(0).expect("an id");
        let second = ids.id_at(1).expect("an id");
        let effect =
            apply(&mut doc, &mut ids, &Edit::ApplyList { blocks: vec![first, second], level: 1, kind: ListKind::Numbered, num: 3, abstract_id: 3 })
                .expect("the list lands");
        let undone = apply(&mut doc, &mut ids, &effect.inverse).expect("the inverse lands");
        assert!(doc.numbering.nums.is_empty(), "the definition went with the undo");
        apply(&mut doc, &mut ids, &undone.inverse).expect("the redo lands");
        assert!(doc.numbering.num(3).is_some(), "the redo recreates the same list id");
        assert_eq!(doc.para(StoryRef::Body, &Path::top(0)).and_then(|para| para.props.numbering), Some(NumRef { num: 3, level: 1 }));
    }

    fn table_with_text(rows: usize, cols: usize, texts: &[&str]) -> Document {
        let mut doc = Document::new();
        doc.body.clear();
        let mut table = Table::new(rows, cols, 200.0);
        for (index, text) in texts.iter().enumerate() {
            let (r, c) = (index / cols, index % cols);
            if let Some(cell) = table.rows.get_mut(r).and_then(|row| row.cells.get_mut(c)) {
                *cell = wordcraft_doc::Cell::with_text(text);
            }
        }
        doc.body.push(std::sync::Arc::new(Block::Table(table)));
        doc
    }

    #[test]
    fn a_paragraph_inside_a_cell_is_inserted_and_removed_with_its_id() {
        let mut doc = table_with_text(1, 1, &["A"]);
        let mut ids = IdMap::bind(&doc, 1);
        let cell_paragraph = ids.id_for(&[0, 0, 0, 0]).expect("cell A");
        let minted = ids.allocate().expect("room");
        apply(&mut doc, &mut ids, &Edit::InsertParagraph { story: StoryRef::Body, after: Some(cell_paragraph), id: minted, text: "second".into() })
            .expect("the paragraph lands inside the cell");
        assert_eq!(ids.path(minted), Some(&[0, 0, 0, 1][..]), "the new paragraph took the next cell slot");
        let cell = &doc.table(StoryRef::Body, &Path::top(0)).expect("the table").rows[0].cells[0];
        assert_eq!(cell.blocks.len(), 2);
        assert_eq!(cell.blocks[1].as_para().map(Paragraph::plain_text).as_deref(), Some("second"));

        let effect = apply(&mut doc, &mut ids, &Edit::RemoveParagraph { block: cell_paragraph }).expect("the first paragraph goes");
        assert_eq!(ids.path(cell_paragraph), None);
        assert_eq!(ids.path(minted), Some(&[0, 0, 0, 0][..]), "the second paragraph moved up");
        apply(&mut doc, &mut ids, &effect.inverse).expect("the inverse puts the first paragraph back at the top of the cell");
        assert_eq!(ids.path(cell_paragraph), Some(&[0, 0, 0, 0][..]));
        assert_eq!(cell_text_one(&doc, 0), "A\nsecond", "the restored paragraph is the first in the cell and the other keeps its order");
        assert_eq!(ids.id_for(&[0, 0, 0, 1]), Some(minted), "the second paragraph kept its id");
    }

    fn cell_text_one(doc: &Document, row: usize) -> String {
        doc.table(StoryRef::Body, &Path::top(0))
            .and_then(|table| table.rows.get(row))
            .and_then(|row| row.cells.first())
            .map(|cell| cell.blocks.iter().filter_map(|block| block.as_para()).map(Paragraph::plain_text).collect::<Vec<_>>().join("\n"))
            .unwrap_or_default()
    }

    #[test]
    fn a_content_carrying_column_removal_restores_the_cells_it_dropped() {
        let mut doc = table_with_text(2, 2, &["A", "B", "C", "D"]);
        let mut ids = IdMap::bind(&doc, 1);
        let table = ids.id_at(0).expect("the table id");
        let a = ids.id_for(&[0, 0, 0, 0]).expect("cell A's paragraph");
        let c = ids.id_for(&[0, 1, 0, 0]).expect("cell C's paragraph");
        let effect = apply(&mut doc, &mut ids, &Edit::RemoveColumn { table, index: 0 }).expect("the column goes with its text");
        assert_eq!(doc.table(StoryRef::Body, &Path::top(0)).expect("the table").grid.len(), 1);
        assert_eq!(ids.path(a), None, "the removed cell's paragraph is gone");
        assert_eq!(ids.path(c), None);
        assert_eq!(cell_text_one(&doc, 0), "B", "the right column moved left");
        assert!(matches!(effect.inverse, Edit::ReplaceTable { .. }), "the inverse is the exact previous table");
        apply(&mut doc, &mut ids, &effect.inverse).expect("the inverse lands");
        assert_eq!(doc.table(StoryRef::Body, &Path::top(0)).expect("the table").grid.len(), 2);
        assert_eq!(cell_text_one(&doc, 0), "A");
        assert_eq!(ids.path(a), Some(&[0, 0, 0, 0][..]), "the old id is back on its node");
        assert_eq!(ids.path(c), Some(&[0, 1, 0, 0][..]));
    }

    #[test]
    fn removing_a_column_of_merged_cells_restores_the_merge_exactly() {
        let mut doc = table_with_text(2, 2, &["A", "B", "C", "D"]);
        {
            let table = doc.table_mut(StoryRef::Body, &Path::top(0)).expect("the table");
            table.merge(0, 0, 0, 1);
        }
        let mut ids = IdMap::bind(&doc, 1);
        let table = ids.id_at(0).expect("the table id");
        let merged = ids.id_for(&[0, 0, 0]).expect("the merged cell");
        let effect = apply(&mut doc, &mut ids, &Edit::RemoveColumn { table, index: 1 }).expect("the spanning cell shrinks");
        let after = doc.table(StoryRef::Body, &Path::top(0)).expect("the table");
        assert_eq!(after.rows[0].cells[0].span(), 1, "the merged cell became one grid column");
        assert_eq!(ids.path(merged), Some(&[0, 0, 0][..]), "the spanning cell kept its id");
        apply(&mut doc, &mut ids, &effect.inverse).expect("the inverse lands");
        let restored = doc.table(StoryRef::Body, &Path::top(0)).expect("the table");
        assert_eq!(restored.rows[0].cells[0].span(), 2, "the merge is back");
        assert_eq!(restored.rows[1].cells[1].blocks[0].as_para().map(Paragraph::plain_text).as_deref(), Some("D"), "the dropped cell came back");
    }

    #[test]
    fn a_table_replacement_keeps_the_table_id_and_restores_the_old_ids() {
        let mut doc = table_with_text(1, 2, &["A", "B"]);
        let mut ids = IdMap::bind(&doc, 1);
        let table = ids.id_at(0).expect("the table id");
        let old_b = ids.id_for(&[0, 0, 1, 0]).expect("cell B's paragraph");
        let mut after = doc.table(StoryRef::Body, &Path::top(0)).expect("the table").clone();
        after.rows[0].cells[1] = wordcraft_doc::Cell::with_text("replaced");
        let mut minted = ids.allocate_many(block_node_paths(&Block::Table(after.clone())).len()).expect("room");
        minted[0] = table;
        let effect = apply(&mut doc, &mut ids, &Edit::ReplaceTable { table, content: Box::new(after), ids: minted }).expect("the replacement lands");
        assert_eq!(ids.id_at(0), Some(table), "the table kept its id");
        assert_eq!(ids.path(old_b), None, "the old cell content is not addressed any more");
        apply(&mut doc, &mut ids, &effect.inverse).expect("the inverse lands");
        assert_eq!(ids.path(old_b), Some(&[0, 0, 1, 0][..]), "the inverse restores the old identity");
        assert_eq!(cell_text_one(&doc, 0), "A", "and its content");
    }
}

#[cfg(test)]
mod increment5_tests {
    use super::*;
    use crate::ids::IdMap;
    use std::sync::Arc;
    use wordcraft_doc::props::CharProps;
    use wordcraft_doc::{Block, Comment, Paragraph, PartKind, Revision, RevisionKind};

    fn document(texts: &[&str]) -> Document {
        let mut doc = Document::new();
        doc.body.clear();
        for text in texts {
            doc.body.push(Arc::new(Block::Para(Paragraph::with_text(text, CharProps::default()))));
        }
        doc
    }

    fn note_document(text: &str) -> (Document, u32) {
        let mut doc = document(&["body"]);
        let part = doc.add_part(PartKind::Footnote, vec![Arc::new(Block::Para(Paragraph::with_text(text, CharProps::default())))]);
        (doc, part)
    }

    #[test]
    fn a_footnote_paragraph_is_addressed_like_a_body_one() {
        let (mut doc, part) = note_document("note");
        let mut ids = IdMap::bind(&doc, 1);
        let note = ids.id_for_story(StoryRef::Part(part), &[0]).expect("the footnote paragraph has an id");
        assert_eq!(ids.story(note), Some(StoryRef::Part(part)));
        let effect = apply(&mut doc, &mut ids, &Edit::InsertText { block: note, at: 4, text: " added".into() }).expect("typing in the note lands");
        assert_eq!(doc.para(StoryRef::Part(part), &Path::top(0)).expect("the note").plain_text(), "note added");
        apply(&mut doc, &mut ids, &effect.inverse).expect("the inverse lands");
        assert_eq!(doc.para(StoryRef::Part(part), &Path::top(0)).expect("the note").plain_text(), "note");
    }

    #[test]
    fn a_paragraph_is_inserted_at_the_start_of_a_part_and_removed_again() {
        let (mut doc, part) = note_document("second");
        let mut ids = IdMap::bind(&doc, 1);
        let second = ids.id_for_story(StoryRef::Part(part), &[0]).expect("the note paragraph");
        let minted = ids.allocate().expect("room");
        let effect = apply(&mut doc, &mut ids, &Edit::InsertParagraph { story: StoryRef::Part(part), after: None, id: minted, text: "first".into() })
            .expect("the paragraph lands at the start of the note");
        let blocks = &doc.parts.get(&part).expect("the part").blocks;
        assert_eq!(blocks.len(), 2);
        assert_eq!(blocks[0].as_para().map(Paragraph::plain_text).as_deref(), Some("first"));
        assert_eq!(ids.id_for_story(StoryRef::Part(part), &[0]), Some(minted));
        assert_eq!(ids.id_for_story(StoryRef::Part(part), &[1]), Some(second), "the old paragraph moved down and kept its id");
        apply(&mut doc, &mut ids, &effect.inverse).expect("the inverse lands");
        assert_eq!(ids.id_for_story(StoryRef::Part(part), &[0]), Some(second), "the old id is back on its node");
    }

    #[test]
    fn a_comment_is_created_edited_and_restored_exactly() {
        let mut doc = document(&["hello world"]);
        let mut ids = IdMap::bind(&doc, 1);
        let block = ids.id_at(0).expect("the paragraph");
        let part = wordcraft_doc::free_id(doc.parts.keys().next_back().copied(), doc.parts.keys().copied(), 1).expect("a free part id");
        let comment = Comment { author: "alice".into(), initials: "A".into(), date: "2026-12-08T00:00:00Z".into(), part, ..Comment::default() };
        let blocks = vec![Arc::new(Block::Para(Paragraph::with_text("why?", CharProps::default())))];
        let minted = ids.allocate_many(1).expect("room for the comment paragraph");
        let anchors = vec![CommentAnchor { block, at: 0, end: false }, CommentAnchor { block, at: 5, end: true }];
        let created = apply(
            &mut doc,
            &mut ids,
            &Edit::InsertComment {
                id: 9,
                comment: Box::new(comment.clone()),
                blocks: Box::new(blocks),
                ids: minted.clone(),
                anchors: anchors.clone(),
            },
        )
        .expect("the comment lands");
        assert!(doc.comments.contains_key(&9));
        assert_eq!(ids.id_for_story(StoryRef::Part(part), &[0]), Some(minted[0]), "the comment paragraph is addressed");
        let body = doc.para(StoryRef::Body, &Path::top(0)).expect("the body paragraph");
        assert!(matches!(body.object_at(0), Some(InlineObject::CommentStart { id: 9 })));
        assert!(matches!(body.object_at(8), Some(InlineObject::CommentEnd { id: 9 })), "the end sits after 'hello', one placeholder past its anchor");

        // The comment's text is an ordinary paragraph edit.
        apply(&mut doc, &mut ids, &Edit::InsertText { block: minted[0], at: 4, text: "!".into() }).expect("the comment text changes");
        assert_eq!(doc.para(StoryRef::Part(part), &Path::top(0)).expect("the comment").plain_text(), "why?!");

        let removed = apply(&mut doc, &mut ids, &created.inverse).expect("the comment is removed");
        assert!(!doc.comments.contains_key(&9));
        assert!(!doc.parts.contains_key(&part));
        assert_eq!(doc.para(StoryRef::Body, &Path::top(0)).expect("the body").objects, Vec::new(), "both markers are gone");
        apply(&mut doc, &mut ids, &removed.inverse).expect("the inverse puts the comment back");
        assert!(doc.comments.contains_key(&9));
        assert_eq!(doc.para(StoryRef::Part(part), &Path::top(0)).expect("the comment").plain_text(), "why?!", "the text came back");
        let body = doc.para(StoryRef::Body, &Path::top(0)).expect("the body paragraph");
        assert!(matches!(body.object_at(0), Some(InlineObject::CommentStart { id: 9 })));
    }

    #[test]
    fn a_comment_reply_and_its_thread_are_removed_and_restored_exactly() {
        let mut doc = document(&["hello world"]);
        let mut ids = IdMap::bind(&doc, 1);
        let block = ids.id_at(0).expect("the paragraph");
        let root_part = wordcraft_doc::free_id(doc.parts.keys().next_back().copied(), doc.parts.keys().copied(), 1).expect("a free root part id");
        let root = Comment { author: "alice".into(), date: "2026-12-08T00:00:00Z".into(), part: root_part, ..Comment::default() };
        let root_blocks = vec![Arc::new(Block::Para(Paragraph::with_text("why?", CharProps::default())))];
        let root_ids = ids.allocate_many(1).expect("room for the root paragraph");
        let anchors = vec![CommentAnchor { block, at: 0, end: false }, CommentAnchor { block, at: 5, end: true }];
        apply(
            &mut doc,
            &mut ids,
            &Edit::InsertComment { id: 9, comment: Box::new(root), blocks: Box::new(root_blocks), ids: root_ids, anchors: anchors.clone() },
        )
        .expect("the root lands");
        let reply_part = wordcraft_doc::free_id(doc.parts.keys().next_back().copied(), doc.parts.keys().copied(), 1).expect("a free reply part id");
        let reply = Comment { author: "bob".into(), date: "2026-12-08T00:01:00Z".into(), parent: Some(9), part: reply_part, ..Comment::default() };
        let reply_blocks = vec![Arc::new(Block::Para(Paragraph::with_text("because", CharProps::default())))];
        let reply_ids = ids.allocate_many(1).expect("room for the reply paragraph");
        let added =
            apply(&mut doc, &mut ids, &Edit::InsertReply { id: 10, comment: Box::new(reply), blocks: Box::new(reply_blocks), ids: reply_ids })
                .expect("the reply lands");
        assert_eq!(doc.comments.get(&10).and_then(|comment| comment.parent), Some(9));
        assert_eq!(doc.para(StoryRef::Body, &Path::top(0)).expect("the body").objects.len(), 2, "a reply adds no markers");

        // A reply is removed by itself, and its inverse puts it back.
        let removed_reply = apply(&mut doc, &mut ids, &added.inverse).expect("the reply is removed");
        assert!(!doc.comments.contains_key(&10));
        apply(&mut doc, &mut ids, &removed_reply.inverse).expect("the reply comes back");
        assert!(doc.comments.contains_key(&10));

        // The thread takes the root and its reply, markers included, and the inverse restores both.
        let removed_thread =
            apply(&mut doc, &mut ids, &Edit::RemoveCommentThread { id: 9, anchors: anchors.clone() }).expect("the thread is removed");
        assert!(!doc.comments.contains_key(&9) && !doc.comments.contains_key(&10));
        assert!(doc.para(StoryRef::Body, &Path::top(0)).expect("the body").objects.is_empty(), "both markers are gone");
        let restored = apply(&mut doc, &mut ids, &removed_thread.inverse).expect("the thread comes back");
        assert!(doc.comments.contains_key(&9) && doc.comments.contains_key(&10));
        let body = doc.para(StoryRef::Body, &Path::top(0)).expect("the body");
        assert!(matches!(body.object_at(0), Some(InlineObject::CommentStart { id: 9 })), "the root's markers are back");
        apply(&mut doc, &mut ids, &restored.inverse).expect("redo removes the thread");
        assert!(!doc.comments.contains_key(&9) && !doc.comments.contains_key(&10));
    }

    #[test]
    fn tracked_changes_mark_and_clear_through_their_inverses() {
        let mut doc = document(&["abcdef"]);
        let mut ids = IdMap::bind(&doc, 1);
        let block = ids.id_at(0).expect("the paragraph");

        let deletion = Revision::new(RevisionKind::Delete, "alice", "2026-12-08T00:00:00Z");
        let marked =
            apply(&mut doc, &mut ids, &Edit::TrackDelete { block, from: 1, to: 4, revision: Box::new(deletion) }).expect("the deletion is marked");
        let para = doc.para(StoryRef::Body, &Path::top(0)).expect("the paragraph");
        assert_eq!(para.deleted_ranges(), vec![1..4], "the span is marked, not removed");
        assert_eq!(doc.revisions.len(), 1);
        let cleared = apply(&mut doc, &mut ids, &marked.inverse).expect("the marks are cleared");
        assert!(doc.para(StoryRef::Body, &Path::top(0)).expect("the paragraph").deleted_ranges().is_empty());
        apply(&mut doc, &mut ids, &cleared.inverse).expect("the undo of the undo re-marks");
        assert_eq!(doc.para(StoryRef::Body, &Path::top(0)).expect("the paragraph").deleted_ranges(), vec![1..4]);

        let insertion = Revision::new(RevisionKind::Insert, "bob", "2026-12-08T00:01:00Z");
        let inserted = apply(&mut doc, &mut ids, &Edit::TrackInsert { block, at: 6, text: "ghi".into(), revision: Box::new(insertion) })
            .expect("the insertion is marked");
        let para = doc.para(StoryRef::Body, &Path::top(0)).expect("the paragraph");
        assert!(para.run_ranges().any(|(range, props)| range.end == 9 && props.ins.is_some()), "the typed run carries the revision");
        let undone = apply(&mut doc, &mut ids, &inserted.inverse).expect("the insertion is undoed");
        assert_eq!(doc.para(StoryRef::Body, &Path::top(0)).expect("the paragraph").plain_text(), "abcdef");
        apply(&mut doc, &mut ids, &undone.inverse).expect("the redo restores the tracked run");
        let para = doc.para(StoryRef::Body, &Path::top(0)).expect("the paragraph");
        assert!(para.run_ranges().any(|(range, props)| range.end == 9 && props.ins.is_some()));
    }

    #[test]
    fn accept_and_reject_an_insertion_keep_or_drop_its_text_exactly() {
        let insertion = Revision::new(RevisionKind::Insert, "alice", "2026-12-08T00:00:00Z");
        for accept in [true, false] {
            let mut doc = document(&["abcdef"]);
            let mut ids = IdMap::bind(&doc, 1);
            let block = ids.id_at(0).expect("the paragraph");
            apply(&mut doc, &mut ids, &Edit::TrackInsert { block, at: 2, text: "XY".into(), revision: Box::new(insertion.clone()) })
                .expect("the insertion is marked");
            let revision = doc.revisions.len() as u32 - 1;

            let resolved = apply(&mut doc, &mut ids, &Edit::ResolveRevision { block, revision, accept }).expect("the revision resolves");
            let para = doc.para(StoryRef::Body, &Path::top(0)).expect("the paragraph");
            let text = Paragraph::plain_text(para);
            if accept {
                assert_eq!(text, "abXYcdef", "accepting an insertion keeps its text");
            } else {
                assert_eq!(text, "abcdef", "rejecting an insertion drops its text");
            }
            assert!(!para.run_ranges().any(|(_, props)| props.ins == Some(revision)), "the mark is gone");

            let restored = apply(&mut doc, &mut ids, &resolved.inverse).expect("the inverse restores the tracked text");
            let para = doc.para(StoryRef::Body, &Path::top(0)).expect("the paragraph");
            assert_eq!(Paragraph::plain_text(para), "abXYcdef", "the inserted text is back");
            assert!(para.run_ranges().any(|(_, props)| props.ins == Some(revision)), "the insertion mark is back");

            apply(&mut doc, &mut ids, &restored.inverse).expect("redo resolves the same revision");
            let para = doc.para(StoryRef::Body, &Path::top(0)).expect("the paragraph");
            assert_eq!(Paragraph::plain_text(para), if accept { "abXYcdef" } else { "abcdef" }, "redo matches the first resolution");
            assert!(!para.run_ranges().any(|(_, props)| props.ins == Some(revision)));
        }
    }

    #[test]
    fn accept_and_reject_a_deletion_keep_or_drop_its_text_exactly() {
        let deletion = Revision::new(RevisionKind::Delete, "alice", "2026-12-08T00:00:00Z");
        for accept in [true, false] {
            let mut doc = document(&["abcdef"]);
            let mut ids = IdMap::bind(&doc, 1);
            let block = ids.id_at(0).expect("the paragraph");
            apply(&mut doc, &mut ids, &Edit::TrackDelete { block, from: 1, to: 4, revision: Box::new(deletion.clone()) })
                .expect("the deletion is marked");
            let revision = doc.revisions.len() as u32 - 1;

            let resolved = apply(&mut doc, &mut ids, &Edit::ResolveRevision { block, revision, accept }).expect("the revision resolves");
            let para = doc.para(StoryRef::Body, &Path::top(0)).expect("the paragraph");
            if accept {
                assert_eq!(Paragraph::plain_text(para), "aef", "accepting a deletion drops the deleted text");
            } else {
                assert_eq!(Paragraph::plain_text(para), "abcdef", "rejecting a deletion keeps the text");
            }
            assert!(para.deleted_ranges().is_empty(), "the mark is gone");

            let restored = apply(&mut doc, &mut ids, &resolved.inverse).expect("the inverse restores the deleted text");
            let para = doc.para(StoryRef::Body, &Path::top(0)).expect("the paragraph");
            assert_eq!(Paragraph::plain_text(para), "abcdef", "the deleted text is back");
            assert_eq!(para.deleted_ranges(), vec![1..4], "the deletion mark is back");

            apply(&mut doc, &mut ids, &restored.inverse).expect("redo resolves the same revision");
            let para = doc.para(StoryRef::Body, &Path::top(0)).expect("the paragraph");
            assert_eq!(Paragraph::plain_text(para), if accept { "aef" } else { "abcdef" }, "redo matches the first resolution");
            assert!(para.deleted_ranges().is_empty());
        }
    }

    #[test]
    fn resolving_a_revision_with_no_mark_here_is_stale() {
        let mut doc = document(&["abcdef"]);
        let mut ids = IdMap::bind(&doc, 1);
        let block = ids.id_at(0).expect("the paragraph");
        assert_eq!(apply(&mut doc, &mut ids, &Edit::ResolveRevision { block, revision: 0, accept: true }), Err(EditError::Stale));
    }
}

#[cfg(test)]
mod review_round_tests {
    use super::*;
    use crate::ids::IdMap;
    use std::sync::Arc;
    use wordcraft_doc::control::ContentControl;
    use wordcraft_doc::props::CharProps;
    use wordcraft_doc::{Block, Paragraph, Table};

    fn document(texts: &[&str]) -> Document {
        let mut doc = Document::new();
        doc.body.clear();
        for text in texts {
            doc.body.push(Arc::new(Block::Para(Paragraph::with_text(text, CharProps::default()))));
        }
        doc
    }

    fn fragment(text: &str) -> TextFragment {
        TextFragment { text: text.to_owned(), runs: vec![Run { len: text.len(), props: CharProps::default() }], objects: Vec::new() }
    }

    #[test]
    fn a_column_insert_into_a_row_that_ends_before_the_column_is_refused() {
        let mut doc = Document::new();
        doc.body.clear();
        let mut table = Table::new(2, 3, 200.0);
        // Row 0 has one cell in a three-column grid: inserting column 2 would append the cell
        // after it, not at the column, and removing the column again could not reach it.
        table.rows[0].cells.truncate(1);
        doc.body.push(Arc::new(Block::Table(table)));
        let mut ids = IdMap::bind(&doc, 1);
        let table = ids.id_at(0).expect("the table id");
        assert_eq!(apply(&mut doc, &mut ids, &Edit::InsertColumn { table, index: 2, ids: Vec::new() }), Err(EditError::Unsupported));
        assert_eq!(doc.table(StoryRef::Body, &Path::top(0)).expect("the table").grid.len(), 3, "nothing changed");
    }

    #[test]
    fn a_column_edit_on_a_table_whose_rows_start_at_an_offset_is_refused() {
        let mut doc = Document::new();
        doc.body.clear();
        let mut table = Table::new(1, 2, 200.0);
        table.rows[0].props.grid_before = 1;
        doc.body.push(Arc::new(Block::Table(table)));
        let mut ids = IdMap::bind(&doc, 1);
        let table = ids.id_at(0).expect("the table id");
        // The walk counts grid columns from zero; a row that starts at column one would lose the
        // cell of another column on removal.
        assert_eq!(apply(&mut doc, &mut ids, &Edit::RemoveColumn { table, index: 0 }), Err(EditError::Unsupported));
        assert_eq!(apply(&mut doc, &mut ids, &Edit::InsertColumn { table, index: 1, ids: Vec::new() }), Err(EditError::Unsupported));
    }

    #[test]
    fn a_table_replacement_past_the_depth_limit_is_refused() {
        let mut doc = Document::new();
        doc.body.clear();
        doc.body.push(Arc::new(Block::Table(Table::new(1, 1, 200.0))));
        let mut ids = IdMap::bind(&doc, 1);
        let table = ids.id_at(0).expect("the table id");
        let deep = nested_table(MAX_TABLE_DEPTH.saturating_add(1));
        let minted = ids.allocate_many(block_node_paths(&Block::Table(deep.clone())).len()).expect("room");
        let mut minted = minted;
        minted[0] = table;
        assert_eq!(apply(&mut doc, &mut ids, &Edit::ReplaceTable { table, content: Box::new(deep), ids: minted }), Err(EditError::Unsupported));
        assert_eq!(doc.table(StoryRef::Body, &Path::top(0)).expect("the table").rows.len(), 1, "nothing changed");
    }

    fn nested_table(depth: usize) -> Table {
        let mut table = Table::new(1, 1, 200.0);
        for _ in 1..depth {
            let mut outer = Table::new(1, 1, 200.0);
            outer.rows[0].cells[0].blocks = vec![Arc::new(Block::Table(table))];
            table = outer;
        }
        table
    }

    #[test]
    fn the_paragraph_after_a_trailing_table_inside_a_cell_is_not_removed() {
        let mut doc = Document::new();
        doc.body.clear();
        let mut table = Table::new(1, 1, 200.0);
        let mut cell = table.rows[0].cells[0].clone();
        cell.blocks =
            vec![Arc::new(Block::Table(Table::new(1, 1, 200.0))), Arc::new(Block::Para(Paragraph::with_text("after", CharProps::default())))];
        table.rows[0].cells[0] = cell;
        doc.body.push(Arc::new(Block::Table(table)));
        let mut ids = IdMap::bind(&doc, 1);
        // The cell's block list is [table, paragraph]; removing the paragraph makes the document
        // append a blank paragraph without an id in any container, not only at the top level.
        let para = ids.id_for(&[0, 0, 0, 1]).expect("the paragraph after the nested table");
        assert_eq!(apply(&mut doc, &mut ids, &Edit::RemoveParagraph { block: para }), Err(EditError::Unsupported));
        let cell = &doc.table(StoryRef::Body, &Path::top(0)).expect("the table").rows[0].cells[0];
        assert_eq!(cell.blocks.len(), 2, "the cell kept its blocks");
    }

    #[test]
    fn a_range_that_would_keep_half_a_control_pair_is_refused() {
        let mut doc = document(&["abcd"]);
        let mut ids = IdMap::bind(&doc, 1);
        let block = ids.id_at(0).expect("the paragraph");
        let control = Box::new(ContentControl::default());
        // A control opens after 'a' and closes after 'd'.
        doc.insert_object(&Pos::new(StoryRef::Body, Path::top(0), 3), InlineObject::ControlEnd, &CharProps::default()).expect("an end marker");
        doc.insert_object(&Pos::new(StoryRef::Body, Path::top(0), 1), InlineObject::ControlStart { control }, &CharProps::default())
            .expect("a start marker");
        let text_before = Paragraph::plain_text(doc.para(StoryRef::Body, &Path::top(0)).expect("the paragraph"));
        // The range takes the start marker but not the end: the document keeps the orphan, and the
        // inverse would insert a second one.
        assert_eq!(apply(&mut doc, &mut ids, &Edit::DeleteRange { block, from: 0, to: 6 }), Err(EditError::Unsupported));
        assert_eq!(Paragraph::plain_text(doc.para(StoryRef::Body, &Path::top(0)).expect("the paragraph")), text_before);
        // A range that takes both is ordinary deletion.
        apply(&mut doc, &mut ids, &Edit::DeleteRange { block, from: 1, to: 9 }).expect("both markers go together");
    }

    #[test]
    fn restoring_a_revision_publishes_nothing_when_a_later_fragment_does_not_fit() {
        let mut doc = document(&["abc"]);
        let mut ids = IdMap::bind(&doc, 1);
        let block = ids.id_at(0).expect("the paragraph");
        let edit =
            Edit::RestoreRevision { block, revision: 0, accept: true, marks: Vec::new(), fragments: vec![(0, fragment("X")), (99, fragment("Y"))] };
        assert_eq!(apply(&mut doc, &mut ids, &edit), Err(EditError::BadOffset));
        assert_eq!(Paragraph::plain_text(doc.para(StoryRef::Body, &Path::top(0)).expect("the paragraph")), "abc", "the room is untouched");
    }

    fn comment_setup(doc: &mut Document, ids: &mut IdMap) -> (BlockId, u32, Vec<Arc<Block>>, Vec<CommentAnchor>) {
        let block = ids.id_at(0).expect("the paragraph");
        let part = wordcraft_doc::free_id(doc.parts.keys().next_back().copied(), doc.parts.keys().copied(), 1).expect("a free part id");
        let blocks = vec![Arc::new(Block::Para(Paragraph::with_text("why?", CharProps::default())))];
        let anchors = vec![CommentAnchor { block, at: 1, end: false }, CommentAnchor { block, at: 4, end: true }];
        (block, part, blocks, anchors)
    }

    #[test]
    fn a_thread_whose_start_marker_is_gone_is_refused_with_the_thread_whole() {
        let mut doc = document(&["abcd"]);
        let mut ids = IdMap::bind(&doc, 1);
        let (block, part, blocks, anchors) = comment_setup(&mut doc, &mut ids);
        let comment = Comment { author: "alice".into(), date: "2026-12-08T00:00:00Z".into(), part, ..Comment::default() };
        let minted = ids.allocate_many(1).expect("room");
        apply(
            &mut doc,
            &mut ids,
            &Edit::InsertComment { id: 0, comment: Box::new(comment), blocks: Box::new(blocks), ids: minted, anchors: anchors.clone() },
        )
        .expect("the comment lands");
        let reply_part = wordcraft_doc::free_id(doc.parts.keys().next_back().copied(), doc.parts.keys().copied(), 1).expect("a part");
        let reply = Comment { author: "bob".into(), date: "2026-12-08T00:00:00Z".into(), part: reply_part, parent: Some(0), ..Comment::default() };
        let reply_blocks = vec![Arc::new(Block::Para(Paragraph::with_text("yes", CharProps::default())))];
        let reply_ids = ids.allocate_many(1).expect("room");
        apply(&mut doc, &mut ids, &Edit::InsertReply { id: 1, comment: Box::new(reply), blocks: Box::new(reply_blocks), ids: reply_ids })
            .expect("the reply lands");
        // Another edit takes the start marker but the recorded offsets are still boundaries, so
        // the anchor check alone would let the removal start and fail halfway through.
        let para = doc.para_mut(StoryRef::Body, &Path::top(0)).expect("the paragraph");
        para.delete(1, 1_usize.saturating_add(OBJ.len_utf8())).expect("the start marker goes");
        let _ = block;
        assert_eq!(apply(&mut doc, &mut ids, &Edit::RemoveCommentThread { id: 0, anchors }), Err(EditError::Stale));
        assert_eq!(doc.comments.len(), 2, "both comments are still there");
        assert!(doc.parts.contains_key(&part) && doc.parts.contains_key(&reply_part), "their stories too");
    }

    #[test]
    fn a_thread_restore_with_one_part_id_twice_is_refused_whole() {
        let mut doc = document(&["abcd"]);
        let mut ids = IdMap::bind(&doc, 1);
        let (_, part, blocks, anchors) = comment_setup(&mut doc, &mut ids);
        let comment = Comment { author: "alice".into(), date: "2026-12-08T00:00:00Z".into(), part, ..Comment::default() };
        let minted = ids.allocate_many(1).expect("room");
        apply(
            &mut doc,
            &mut ids,
            &Edit::InsertComment { id: 0, comment: Box::new(comment), blocks: Box::new(blocks), ids: minted, anchors: anchors.clone() },
        )
        .expect("the comment lands");
        let reply_part = wordcraft_doc::free_id(doc.parts.keys().next_back().copied(), doc.parts.keys().copied(), 1).expect("a part");
        let reply = Comment { author: "bob".into(), date: "2026-12-08T00:00:00Z".into(), part: reply_part, parent: Some(0), ..Comment::default() };
        let reply_blocks = vec![Arc::new(Block::Para(Paragraph::with_text("yes", CharProps::default())))];
        let reply_ids = ids.allocate_many(1).expect("room");
        apply(&mut doc, &mut ids, &Edit::InsertReply { id: 1, comment: Box::new(reply), blocks: Box::new(reply_blocks), ids: reply_ids })
            .expect("the reply lands");
        let removed = apply(&mut doc, &mut ids, &Edit::RemoveCommentThread { id: 0, anchors }).expect("the thread is removed");
        let Edit::RestoreComment { edit } = removed.inverse else { panic!("the inverse is a thread restore") };
        let Edit::InsertCommentThread { root, mut entries, anchors } = *edit else { panic!("the restore carries a thread insertion") };
        assert_eq!(entries.len(), 2);
        entries[1].comment.part = entries[0].comment.part;
        let damaged = Edit::RestoreComment { edit: Box::new(Edit::InsertCommentThread { root, entries, anchors }) };
        assert_eq!(apply(&mut doc, &mut ids, &damaged), Err(EditError::Mismatch));
        assert!(doc.comments.is_empty(), "nothing of the bad thread landed");
    }

    #[test]
    fn a_reply_with_children_is_not_removed_by_the_single_comment_path() {
        let mut doc = document(&["abcd"]);
        let mut ids = IdMap::bind(&doc, 1);
        let (_, part, blocks, anchors) = comment_setup(&mut doc, &mut ids);
        let comment = Comment { author: "alice".into(), date: "2026-12-08T00:00:00Z".into(), part, ..Comment::default() };
        let minted = ids.allocate_many(1).expect("room");
        apply(&mut doc, &mut ids, &Edit::InsertComment { id: 0, comment: Box::new(comment), blocks: Box::new(blocks), ids: minted, anchors })
            .expect("the comment lands");
        let mut parent = 0_u32;
        for id in 1..=2_u32 {
            let part = wordcraft_doc::free_id(doc.parts.keys().next_back().copied(), doc.parts.keys().copied(), 1).expect("a part");
            let reply = Comment { author: "bob".into(), date: "2026-12-08T00:00:00Z".into(), part, parent: Some(parent), ..Comment::default() };
            let blocks = vec![Arc::new(Block::Para(Paragraph::with_text("yes", CharProps::default())))];
            let minted = ids.allocate_many(1).expect("room");
            apply(&mut doc, &mut ids, &Edit::InsertReply { id, comment: Box::new(reply), blocks: Box::new(blocks), ids: minted })
                .expect("the reply lands");
            parent = id;
        }
        // Reply 1 has a child of its own: removing it alone would leave that child unaddressable.
        assert_eq!(apply(&mut doc, &mut ids, &Edit::RemoveComment { id: 1, anchors: Vec::new() }), Err(EditError::Unsupported));
        assert_eq!(doc.comments.len(), 3);
    }

    #[test]
    fn a_list_used_only_by_a_paragraph_below_the_documents_own_walk_depth_is_not_dropped() {
        let mut doc = Document::new();
        doc.body.clear();
        // A chain of tables deeper than `Document::para_paths` walks; the innermost paragraph uses
        // list 7. An undo of a shallower use must not take the definition away from it.
        let mut para = Paragraph::with_text("", CharProps::default());
        para.props.numbering = Some(wordcraft_doc::props::NumRef { num: 7, level: 0 });
        let mut table = Table::new(1, 1, 200.0);
        table.rows[0].cells[0].blocks = vec![Arc::new(Block::Para(para))];
        for _ in 1..=(MAX_TABLE_DEPTH.saturating_sub(1)) {
            let mut outer = Table::new(1, 1, 200.0);
            outer.rows[0].cells[0].blocks = vec![Arc::new(Block::Table(table))];
            table = outer;
        }
        doc.body.push(Arc::new(Block::Table(table)));
        assert!(references_list(&doc, 7), "the deep paragraph still references the list");
    }
}
