//! The adapter's client half: one document, one session seam, one sequence.
//!
//! A [`DocSession`] owns a replica. It joins a session, applies what the relay sequenced in the
//! relay's order, submits the person's edits built on the version it has applied, and keeps the
//! block ids in step with the document (`crate::ids`). The relay's copy and this one converge
//! because both apply the same edits in the same order through the same document primitives — not
//! because the client guesses what another client meant.
//!
//! Two rules the seam states, made concrete here:
//!
//! - **A viewer is refused before the submission leaves the process** and the relay refuses it
//!   again. The adapter is not the only gate (RFC-0020, roles).
//! - **A reconnect replays the journal, it does not rebuild from nothing.** The peer asks for the
//!   operations after the version it applied; a relay that cannot serve that point answers
//!   [`RefusalCode::Resync`], and only then does the replica rebuild from the document and replay
//!   the whole journal.
//!
//! A stale submission is not an error the person sees: [`DocSession::submit`] hands the refusal
//! back. The offsets the edit carried were built on the paragraph as this replica had it, so the
//! caller rebuilds the edit against the paragraph's text after syncing — resubmitting the same
//! bytes can address characters somebody else inserted.
//!
//! [`DocSession::submit_crdt`] and [`DocSession::sync_crdt`] are the lock-free half and stay out of
//! that rule: a CRDT update has no base and no scope, the adapter never applies it, and the caller
//! (the shared `Texts` layer) merges whatever the journal hands over, in any order and any number
//! of times.

use wordcraft_doc::{Block, Comment, Document, ListKind, Paragraph, Path, Revision, RevisionKind, StoryRef, Table, free_id, para_block};

use crate::edit::{CommentAnchor, Edit, apply, column_cells_created};
use crate::ids::{BlockId, IdMap, block_node_paths, row_paths};
use crate::seam::{CommitRefusal, CommitRefusalCode, Committed, CrdtDelivery, Delivery, Lease, Peer, Recovered, Refusal, RefusalCode, Role, Session};

/// Who wrote a comment: the fields RFC-0020 carries with it in a deployment (the session's own
/// identity and clock). Grouped so [`DocSession::add_comment`] keeps a readable signature.
#[derive(Clone, Copy, Debug)]
pub struct CommentDraft<'a> {
    pub author: &'a str,
    pub initials: &'a str,
    /// ISO 8601.
    pub date: &'a str,
}

/// A joined replica of the document.
pub struct DocSession {
    /// The document as this replica now has it.
    pub doc: Document,
    /// The block ids of [`DocSession::doc`].
    pub ids: IdMap,
    /// The document the relay was opened on, for a resync that has to start again from it.
    base: Document,
    peer: String,
    role: Role,
    version: u64,
    /// The etag the last accepted commit returned: the next commit sends it as the expected
    /// version. A session that has not committed, or has just resynced, has none.
    cabinet_etag: Option<String>,
    /// The CRDT journal point this replica has handed to the shared layer, and the entries the
    /// join carried that have not been taken yet. The adapter never applies them: `Texts` does.
    crdt_version: u64,
    crdt_pending: Vec<CrdtDelivery>,
    /// The journal this replica's current transport is bound to, when the backend names one. A
    /// reconnect to a different journal must replay the document from the start, not ask that
    /// journal for a tail built on another one.
    journal: Option<String>,
    /// The next comment and part ids this replica will hand out. They only move up: a removed
    /// comment's id is never given to a new one, so a peer that still shows the old comment cannot
    /// address the new one.
    comment_seq: u32,
    part_seq: u32,
    transport: Box<dyn Session>,
}

impl DocSession {
    /// Join the session on `transport` with this replica's copy of `doc`.
    ///
    /// The replica number comes from the relay, and every id this replica mints for a block it
    /// creates is drawn from that space. The document is not modified until a sequenced edit says
    /// so.
    pub fn attach(peer: &str, role: Role, doc: Document, mut transport: Box<dyn Session>) -> Result<DocSession, Refusal> {
        let join = transport.join(role, None)?;
        let ids = IdMap::bind(&doc, join.replica);
        // The base file's comment and part ids are in circulation even before the journal replays:
        // a late joiner that replays only a removal must not hand out an id the base already used.
        let (comment_seq, part_seq) = seed_counters(&doc);
        let journal = transport.journal_id();
        let base = doc.clone();
        let mut session = DocSession {
            doc,
            ids,
            base,
            peer: peer.to_owned(),
            role,
            version: 0,
            cabinet_etag: None,
            crdt_version: join.crdt_version,
            crdt_pending: join.crdt_replay,
            journal,
            comment_seq,
            part_seq,
            transport,
        };
        session.apply(&join.replay)?;
        session.ensure_current(join.version)?;
        Ok(session)
    }

    /// What this peer is called in the session.
    pub fn peer(&self) -> &str {
        &self.peer
    }

    /// The role the relay holds for this peer.
    pub fn role(&self) -> Role {
        self.role
    }

    /// The sequence number this replica has applied.
    pub fn version(&self) -> u64 {
        self.version
    }

    /// The body's text, the plain view two replicas are compared by.
    pub fn text(&self) -> String {
        self.doc.plain_text(wordcraft_doc::StoryRef::Body)
    }

    /// Mint an id of a paragraph this replica is about to insert.
    ///
    /// Fails only when this replica has minted every id of its slice; the caller then has no
    /// identity left to create a block with and is told so instead of sharing one.
    pub fn next_block_id(&mut self) -> Result<BlockId, Refusal> {
        self.ids.allocate()
    }

    /// Submit an edit built on the version this replica has applied.
    ///
    /// On `Ok` the edit is sequenced and already applied here; other replicas see it on their next
    /// sync.
    ///
    /// A [`RefusalCode::Stale`] refusal means nothing was sequenced. The caller syncs and rebuilds
    /// the edit against the paragraph as it now reads — the offsets of the refused edit describe a
    /// text that has since moved — then submits the rebuilt one.
    ///
    /// A [`RefusalCode::Resync`] refusal is the other case: the relay answered `Ok` and only the
    /// [`DocSession::sync`] that follows failed. The edit *is* sequenced, this replica is behind,
    /// and the caller brings it up to date by syncing or reconnecting. Submitting the same edit
    /// again would be a second, non-idempotent edit, so a `Resync` is never retried as a
    /// submission.
    pub fn submit(&mut self, edit: Edit) -> Result<u64, Refusal> {
        if !self.role.may_edit() {
            return Err(Refusal::new(RefusalCode::ReadOnly, "a viewer reads and does not write"));
        }
        let accepted = self.transport.submit(edit, self.version)?;
        if let Err(refusal) = self.sync() {
            return Err(Refusal::new(
                RefusalCode::Resync,
                format!("the edit was sequenced but this replica could not apply it ({refusal}); sync or reconnect, do not resubmit"),
            ));
        }
        if self.version < accepted.version {
            return Err(Refusal::new(
                RefusalCode::Resync,
                format!("the edit was sequenced at {} but this replica applied only {}", accepted.version, self.version),
            ));
        }
        // The acknowledgment belongs to the edit this call sequenced. The sync above may also have
        // applied peers' later edits, so the replica's version can be ahead of it; reporting that
        // version would tell the caller its own edit was sequenced later than it was.
        Ok(accepted.version)
    }

    /// Submit a shared-layer CRDT update.
    ///
    /// This is the `crdt.*` passthrough: no scope, no `base`, no [`RefusalCode::Stale`]. The
    /// adapter does not apply the update — the caller's CRDT replica already has it — and does not
    /// parse the bytes; it only asks the session to sequence them. A viewer is refused before the
    /// call leaves the process, and a writer of a session without the lease is refused by the
    /// relay.
    pub fn submit_crdt(&mut self, update: Vec<u8>) -> Result<u64, Refusal> {
        if !self.role.may_edit() {
            return Err(Refusal::new(RefusalCode::ReadOnly, "a viewer reads and does not write"));
        }
        self.transport.submit_crdt(update).map(|accepted| accepted.version)
    }

    /// The CRDT journal entries this replica has not handed to the shared layer yet, oldest first.
    ///
    /// The first call after a join returns the join's replay (the whole journal) followed by
    /// anything sequenced since. Applying an entry twice or out of order is safe — the shared
    /// layer's merge is idempotent and commutative — so a reconnect replays rather than asks for a
    /// point it does not track.
    pub fn sync_crdt(&mut self) -> Result<Vec<CrdtDelivery>, Refusal> {
        // The tail is fetched first: a refused fetch leaves the join replay in place, so the next
        // call still hands over the entries this one did not return.
        let tail = self.transport.crdt_updates(self.crdt_version)?;
        let mut entries = std::mem::take(&mut self.crdt_pending);
        if let Some(last) = tail.last() {
            self.crdt_version = last.version;
        }
        entries.extend(tail);
        Ok(entries)
    }

    /// The CRDT journal point this replica has taken.
    pub fn crdt_version(&self) -> u64 {
        self.crdt_version
    }

    /// Insert a paragraph after `after` (or at the start of its story), minting its id first.
    pub fn insert_paragraph(&mut self, after: Option<BlockId>, text: &str) -> Result<BlockId, Refusal> {
        let story = after.and_then(|id| self.ids.story(id)).unwrap_or(StoryRef::Body);
        self.insert_paragraph_in(story, after, text)
    }

    /// Insert a paragraph into `story` after `after` (or at its start), minting its id first. A
    /// footnote, text box or comment paragraph is inserted the same way a body one is.
    pub fn insert_paragraph_in(&mut self, story: StoryRef, after: Option<BlockId>, text: &str) -> Result<BlockId, Refusal> {
        let id = self.next_block_id()?;
        self.submit(Edit::InsertParagraph { story, after, id, text: text.to_owned() })?;
        Ok(id)
    }

    /// Insert a row into `table` at row `index`, copied the way the document copies a row
    /// (formatting and cell widths from row `like`, empty text), and mint the ids of everything
    /// the row holds.
    pub fn insert_row(&mut self, table: BlockId, index: usize, like: usize) -> Result<usize, Refusal> {
        let (story, path) = self.address(table)?;
        let current = self.doc.table(story, &Path(path)).ok_or_else(|| Refusal::new(RefusalCode::Unsupported, "the node is not a table"))?;
        let mut copy = current.clone();
        copy.insert_row(index, like);
        let row = copy.rows.get(index).cloned().ok_or_else(|| Refusal::new(RefusalCode::BadRequest, "the row index is past the table"))?;
        let ids = self.ids.allocate_many(row_paths(&row).len())?;
        self.submit(Edit::InsertRow { table, index, row, ids })?;
        Ok(index)
    }

    /// Insert a grid column at `index`, minting the ids of every cell it creates.
    pub fn insert_column(&mut self, table: BlockId, index: usize) -> Result<usize, Refusal> {
        let (story, path) = self.address(table)?;
        let current = self.doc.table(story, &Path(path)).ok_or_else(|| Refusal::new(RefusalCode::Unsupported, "the node is not a table"))?;
        let ids = self.ids.allocate_many(column_cells_created(current, index).saturating_mul(2))?;
        self.submit(Edit::InsertColumn { table, index, ids })?;
        Ok(index)
    }

    /// Remove grid column `index` with the content of every cell it takes away. The inverse is the
    /// exact previous table, so a merged cell or a full cell restores.
    pub fn remove_column(&mut self, table: BlockId, index: usize) -> Result<u64, Refusal> {
        self.submit(Edit::RemoveColumn { table, index })
    }

    /// Merge the rectangle rows `rows` × grid columns `cols` into one cell per row, the way the
    /// document's own merge does (content is concatenated, a vertical merge is `Restart` and
    /// `Continue`). The author computes the result and submits it as a whole-table replacement; a
    /// replica applies the content and the ids the author minted for the nodes inside.
    pub fn merge_cells(&mut self, table: BlockId, rows: (usize, usize), cols: (usize, usize)) -> Result<u64, Refusal> {
        if rows.0 > rows.1 || cols.0 > cols.1 {
            return Err(Refusal::new(RefusalCode::BadRequest, "a merge rectangle names a first row and column before its last"));
        }
        let before = self.table_copy(table)?;
        if rows.1 >= before.rows.len() || cols.1 >= before.grid.len() {
            return Err(Refusal::new(RefusalCode::BadRequest, "the merge rectangle is past the table"));
        }
        let mut after = before.clone();
        after.merge(rows.0, rows.1, cols.0, cols.1);
        if after == before {
            return Err(Refusal::new(RefusalCode::Unsupported, "the rectangle is one cell already"));
        }
        self.replace_table(table, after)
    }

    /// Split cell `col` of row `row` into `cols` × `rows` cells, the way the document's own split
    /// does (a grid finer inside the cell, the content in the first part). Refused when the split
    /// cannot be made; nothing is submitted.
    pub fn split_cell(&mut self, table: BlockId, row: usize, col: usize, cols: usize, rows: usize) -> Result<u64, Refusal> {
        let before = self.table_copy(table)?;
        let mut after = before.clone();
        if !after.split_cell_grid(row, col, cols, rows) || after == before {
            return Err(Refusal::new(RefusalCode::Unsupported, "the cell cannot be split that way"));
        }
        self.replace_table(table, after)
    }

    /// Submit a whole-table replacement, keeping the table's own id and minting an id for every
    /// node inside it. The inverse every replica records is the exact previous table and its ids,
    /// so an undo restores the cells, their text and their identities.
    pub fn replace_table(&mut self, table: BlockId, content: Table) -> Result<u64, Refusal> {
        let count = block_node_paths(&Block::Table(content.clone())).len();
        let mut ids = self.ids.allocate_many(count)?;
        // The table keeps the id the session already knows it by; the id allocated for it is not
        // needed (the counter has moved past it, which is harmless).
        if let Some(first) = ids.first_mut() {
            *first = table;
        }
        self.submit(Edit::ReplaceTable { table, content: Box::new(content), ids })
    }

    fn table_copy(&self, table: BlockId) -> Result<Table, Refusal> {
        let (story, path) = self.address(table)?;
        self.doc.table(story, &Path(path)).cloned().ok_or_else(|| Refusal::new(RefusalCode::Unsupported, "the node is not a table"))
    }

    /// The story and path the id is at, or `Gone`.
    fn address(&self, id: BlockId) -> Result<(StoryRef, Vec<u32>), Refusal> {
        self.ids.address(id).map(|(story, path)| (story, path.to_vec())).ok_or_else(|| Refusal::new(RefusalCode::Gone, "the node is gone"))
    }

    /// The list an application of `kind` should use: an existing list of that kind, or the ids of
    /// the definition this replica's next [`DocSession::apply_list`] creates.
    ///
    /// The ids are read from the document this replica has applied, so every replica at the same
    /// version computes the same ones. When another peer already took them for a different kind,
    /// the relay refuses the edit `Stale`: sync and ask again.
    pub fn list_target(&self, kind: ListKind) -> Result<(u32, u32), Refusal> {
        let numbering = &*self.doc.numbering;
        if let Some(num) = numbering.find_kind(kind) {
            let abstract_id = numbering
                .num(num)
                .map(|entry| entry.abstract_id)
                .ok_or_else(|| Refusal::new(RefusalCode::Unsupported, "the matching list has no numbering definition to attach to"))?;
            return Ok((num, abstract_id));
        }
        let abstract_id = free_id(numbering.abstracts.iter().map(|entry| entry.id).max(), numbering.abstracts.iter().map(|entry| entry.id), 0)
            .ok_or_else(|| Refusal::new(RefusalCode::BadRequest, "the document has no free abstract list id"))?;
        let num = free_id(numbering.nums.iter().map(|entry| entry.id).max(), numbering.nums.iter().map(|entry| entry.id), 1)
            .ok_or_else(|| Refusal::new(RefusalCode::BadRequest, "the document has no free list number"))?;
        Ok((num, abstract_id))
    }

    /// Make `blocks` items at `level` of a list of `kind`, creating the definition the first time
    /// this kind is used. The edit carries the list id, so every replica attaches to one list and
    /// the definition converges with the paragraphs.
    pub fn apply_list(&mut self, blocks: &[BlockId], kind: ListKind, level: u8) -> Result<u64, Refusal> {
        let (num, abstract_id) = self.list_target(kind)?;
        self.submit(Edit::ApplyList { blocks: blocks.to_vec(), level, kind, num, abstract_id })
    }

    /// A comment or part id that has never been used in this session.
    ///
    /// Above every id the document holds and above every id this replica has already handed out:
    /// a removed comment keeps its id out of circulation, so a delayed command that still names it
    /// cannot land on a new comment.
    fn next_comment_id(&mut self) -> Result<u32, Refusal> {
        let highest = self.doc.comments.keys().next_back().copied().map_or(0, |id| id.saturating_add(1));
        let id = highest.max(self.comment_seq);
        self.comment_seq = id.checked_add(1).ok_or_else(|| Refusal::new(RefusalCode::BadRequest, "the document has no free comment id"))?;
        Ok(id)
    }

    fn next_part_id(&mut self) -> Result<u32, Refusal> {
        let highest = self.doc.parts.keys().next_back().copied().map_or(1, |id| id.saturating_add(1));
        let id = highest.max(self.part_seq);
        self.part_seq = id.checked_add(1).ok_or_else(|| Refusal::new(RefusalCode::BadRequest, "no free part id"))?;
        Ok(id)
    }

    /// Add a comment on `from..to` of a paragraph, with `text` as its story.
    ///
    /// The part id, the comment id and the ids of the comment paragraph are this replica's
    /// choices, carried by the edit, so every replica creates the same comment. The text can be
    /// edited afterwards through [`DocSession::comment_paragraph`] like any other paragraph.
    pub fn add_comment(&mut self, block: BlockId, from: usize, to: usize, text: &str, who: CommentDraft<'_>) -> Result<u32, Refusal> {
        let (story, path) = self.address(block)?;
        let para =
            self.doc.para(story, &Path(path)).ok_or_else(|| Refusal::new(RefusalCode::Unsupported, "the comment anchor is not a paragraph"))?;
        if from > to || to > para.text.len() || !para.text.is_char_boundary(from) || !para.text.is_char_boundary(to) {
            return Err(Refusal::new(RefusalCode::BadRequest, "the comment range is past the paragraph or inside a character"));
        }
        let part = self.next_part_id()?;
        let id = self.next_comment_id()?;
        let ids = self.ids.allocate_many(1)?;
        let comment = Comment {
            author: who.author.to_owned(),
            initials: who.initials.to_owned(),
            date: who.date.to_owned(),
            date_utc: Some(who.date.to_owned()),
            parent: None,
            resolved: false,
            part,
            ..Comment::default()
        };
        let blocks = vec![para_block(Paragraph::with_text(text, Default::default()))];
        let anchors = vec![CommentAnchor { block, at: from, end: false }, CommentAnchor { block, at: to, end: true }];
        self.submit(Edit::InsertComment { id, comment: Box::new(comment), blocks: Box::new(blocks), ids, anchors })?;
        Ok(id)
    }

    /// The id of the paragraph that holds comment `id`'s text, for a text or formatting edit.
    pub fn comment_paragraph(&self, id: u32) -> Option<BlockId> {
        let part = self.doc.comments.get(&id)?.part;
        self.ids.id_for_story(StoryRef::Part(part), &[0])
    }

    /// Reply to comment `root`: a comment entry under it with its own text story and no markers
    /// (a reply shares the root's anchor). Returns the reply's id.
    pub fn add_reply(&mut self, root: u32, text: &str, who: CommentDraft<'_>) -> Result<u32, Refusal> {
        if !self.doc.comments.contains_key(&root) {
            return Err(Refusal::new(RefusalCode::Gone, "the comment being replied to is gone"));
        }
        let part = self.next_part_id()?;
        let id = self.next_comment_id()?;
        let ids = self.ids.allocate_many(1)?;
        let comment = Comment {
            author: who.author.to_owned(),
            initials: who.initials.to_owned(),
            date: who.date.to_owned(),
            date_utc: Some(who.date.to_owned()),
            parent: Some(root),
            resolved: false,
            part,
            ..Comment::default()
        };
        let blocks = vec![para_block(Paragraph::with_text(text, Default::default()))];
        self.submit(Edit::InsertReply { id, comment: Box::new(comment), blocks: Box::new(blocks), ids })?;
        Ok(id)
    }

    /// Remove comment `id`, with its anchors and its text story. A reply (a comment with a parent)
    /// has no markers of its own and is removed by itself. A root with replies is removed with
    /// [`DocSession::remove_comment_thread`].
    pub fn remove_comment(&mut self, id: u32) -> Result<u64, Refusal> {
        let comment = self.doc.comments.get(&id).ok_or_else(|| Refusal::new(RefusalCode::Gone, "the comment is gone"))?;
        if comment.parent.is_some() {
            return self.submit(Edit::RemoveComment { id, anchors: Vec::new() });
        }
        if self.doc.comments.values().any(|comment| comment.parent == Some(id)) {
            return Err(Refusal::new(RefusalCode::Unsupported, "the comment has replies; use remove_comment_thread"));
        }
        let anchors = self.comment_anchors(id)?;
        self.submit(Edit::RemoveComment { id, anchors })
    }

    /// Remove comment `id` and every reply below it, with the root's markers and every text story.
    /// The inverse restores the whole thread, markers included.
    pub fn remove_comment_thread(&mut self, id: u32) -> Result<u64, Refusal> {
        let comment = self.doc.comments.get(&id).ok_or_else(|| Refusal::new(RefusalCode::Gone, "the comment is gone"))?;
        if comment.parent.is_some() {
            return self.remove_comment(id);
        }
        let anchors = self.comment_anchors(id)?;
        self.submit(Edit::RemoveCommentThread { id, anchors })
    }

    /// Mark comment `id` resolved or unresolved.
    pub fn set_comment_resolved(&mut self, id: u32, resolved: bool) -> Result<u64, Refusal> {
        self.submit(Edit::SetCommentResolved { id, resolved })
    }

    /// The anchors of comment `id` in every story, in text order.
    fn comment_anchors(&self, id: u32) -> Result<Vec<CommentAnchor>, Refusal> {
        let stories = std::iter::once(StoryRef::Body).chain(self.doc.parts.keys().map(|part| StoryRef::Part(*part)));
        let mut anchors = Vec::new();
        for story in stories {
            let Some(blocks) = self.doc.story(story) else { continue };
            for path in crate::edit::paragraph_paths(blocks) {
                let path = Path(path);
                let Some(para) = self.doc.para(story, &path) else { continue };
                let block =
                    self.ids.id_for_story(story, &path.0).ok_or_else(|| Refusal::new(RefusalCode::Unsupported, "a comment anchor has no id"))?;
                for (at, object) in para.objects_with_offsets() {
                    match object {
                        wordcraft_doc::InlineObject::CommentStart { id: found } if *found == id => {
                            anchors.push(CommentAnchor { block, at, end: false });
                        }
                        wordcraft_doc::InlineObject::CommentEnd { id: found } if *found == id => {
                            anchors.push(CommentAnchor { block, at, end: true });
                        }
                        _ => {}
                    }
                }
            }
        }
        if anchors.is_empty() {
            return Err(Refusal::new(RefusalCode::Unsupported, "the comment has no anchor the adapter can address"));
        }
        // `CommentAnchor` is read in the frame without this comment's own two markers: the end
        // loses one placeholder when the start precedes it in the same paragraph.
        let start =
            anchors.iter().find(|anchor| !anchor.end).ok_or_else(|| Refusal::new(RefusalCode::Unsupported, "the comment has no start anchor"))?;
        let end = anchors.iter().find(|anchor| anchor.end).ok_or_else(|| Refusal::new(RefusalCode::Unsupported, "the comment has no end anchor"))?;
        let mut out = vec![start.clone(), end.clone()];
        if start.block == end.block
            && start.at <= end.at
            && let Some(anchor) = out.get_mut(1)
        {
            anchor.at = anchor.at.saturating_sub(wordcraft_doc::para::OBJ.len_utf8());
        }
        Ok(out)
    }

    /// Insert `text` at `at` as a tracked insertion by `author` at `date`.
    pub fn track_insert(&mut self, block: BlockId, at: usize, text: &str, author: &str, date: &str) -> Result<u64, Refusal> {
        let revision = Revision::new(RevisionKind::Insert, author, date);
        self.submit(Edit::TrackInsert { block, at, text: text.to_owned(), revision: Box::new(revision) })
    }

    /// Mark `from..to` as a tracked deletion by `author` at `date`, keeping the text.
    pub fn track_delete(&mut self, block: BlockId, from: usize, to: usize, author: &str, date: &str) -> Result<u64, Refusal> {
        let revision = Revision::new(RevisionKind::Delete, author, date);
        self.submit(Edit::TrackDelete { block, from, to, revision: Box::new(revision) })
    }

    /// Accept or reject the tracked text of revision `revision` in `block`.
    ///
    /// `revision` is the entry's position in [`DocSession::doc`]'s `revisions` — the append order
    /// every replica shares — which the author reads before it submits a [`Edit::TrackInsert`] or
    /// [`Edit::TrackDelete`]. Accepting a deletion drops the marked text; rejecting an insertion
    /// does too. The other half keeps the text and clears its mark. The inverse restores both the
    /// text and the marks, so the caller's per-user undo can submit it back.
    pub fn resolve_revision(&mut self, block: BlockId, revision: u32, accept: bool) -> Result<u64, Refusal> {
        self.submit(Edit::ResolveRevision { block, revision, accept })
    }

    /// Apply every operation the relay sequenced after this replica's version.
    pub fn sync(&mut self) -> Result<usize, Refusal> {
        let deliveries = self.transport.receive(self.version)?;
        let count = deliveries.len();
        self.apply(&deliveries)?;
        Ok(count)
    }

    /// Rejoin through a new transport, replaying only what this replica missed.
    ///
    /// A transport that names another journal cannot serve the point this replica applied: that
    /// version numbers another room's history, so the replica starts again from the document and
    /// replays the whole new journal. An unnamed transport is treated as the same journal.
    pub fn reconnect(&mut self, mut transport: Box<dyn Session>) -> Result<(), Refusal> {
        let next_journal = transport.journal_id();
        let same_journal = match (&self.journal, &next_journal) {
            (Some(current), Some(next)) => current == next,
            _ => true,
        };
        if !same_journal {
            let join = transport.join(self.role, None)?;
            self.doc = self.base.clone();
            self.ids = IdMap::bind(&self.doc, join.replica);
            self.version = 0;
            self.apply(&join.replay)?;
            self.ensure_current(join.version)?;
            self.crdt_version = join.crdt_version;
            self.crdt_pending = join.crdt_replay;
            self.journal = next_journal;
            self.transport = transport;
            return Ok(());
        }
        match transport.join(self.role, Some(self.version)) {
            Ok(join) => {
                self.apply(&join.replay)?;
                self.ensure_current(join.version)?;
                self.crdt_version = join.crdt_version;
                self.crdt_pending = join.crdt_replay;
                self.journal = next_journal;
                self.transport = transport;
                Ok(())
            }
            Err(refusal) if refusal.code == RefusalCode::Resync => {
                // The journal cannot serve the point this replica applied: start again from the
                // document and replay the whole session.
                let join = transport.join(self.role, None)?;
                self.doc = self.base.clone();
                self.ids = IdMap::bind(&self.doc, join.replica);
                self.version = 0;
                self.apply(&join.replay)?;
                self.ensure_current(join.version)?;
                self.crdt_version = join.crdt_version;
                self.crdt_pending = join.crdt_replay;
                self.journal = next_journal;
                self.transport = transport;
                Ok(())
            }
            Err(refusal) => Err(refusal),
        }
    }

    /// Who is in the document now.
    pub fn peers(&self) -> Vec<Peer> {
        self.transport.peers()
    }

    /// Tell the session where this peer is. Allowed to a viewer, never journalled.
    pub fn set_caret(&mut self, at: Option<&str>) -> Result<(), Refusal> {
        self.transport.publish_presence(at.map(str::to_owned))
    }

    /// Text an acknowledged structural edit orphaned, handed back to this peer.
    pub fn recovered(&mut self) -> Vec<Recovered> {
        self.transport.recovered()
    }

    /// Commit the room's document to the cabinet.
    ///
    /// The room builds the file; this replica sends the etag the previous accepted commit returned
    /// and shows the cabinet's answer. Only the owner commits: an editor writes but the file is
    /// not theirs to publish (TASK.md §6). A [`CommitRefusalCode::Conflict`] means the file moved
    /// outside the session; its [`CommitRefusal::copy`] is the room's `.docx`, saved as a copy
    /// without touching the cabinet's version.
    pub fn commit(&mut self) -> Result<Committed, CommitRefusal> {
        if !self.role.may_commit() {
            let detail = if self.role.may_edit() { "an editor writes but does not commit" } else { "a viewer does not commit" };
            return Err(CommitRefusal::new(CommitRefusalCode::ReadOnly, detail));
        }
        let committed = self.transport.commit(self.cabinet_etag.as_deref())?;
        self.cabinet_etag = Some(committed.etag.clone());
        Ok(committed)
    }

    /// The etag the next commit is checked against, once a commit has been accepted here.
    pub fn cabinet_etag(&self) -> Option<&str> {
        self.cabinet_etag.as_deref()
    }

    /// The document's lease: which cabinet session may write and commit, and whether it is this
    /// peer's. The panel uses it to say why writing is paused instead of guessing.
    pub fn lease(&self) -> Option<Lease> {
        self.transport.lease()
    }

    /// The journal this replica's transport is bound to, when the backend can name one. Two relays
    /// on the same document are different journals.
    pub fn journal_id(&self) -> Option<String> {
        self.transport.journal_id()
    }

    fn apply(&mut self, deliveries: &[Delivery]) -> Result<(), Refusal> {
        for delivery in deliveries {
            if delivery.version <= self.version {
                continue;
            }
            if delivery.version != self.version.saturating_add(1) {
                return Err(Refusal::new(
                    RefusalCode::Resync,
                    format!("the journal skipped version {} (this replica applied {})", delivery.version, self.version),
                ));
            }
            apply(&mut self.doc, &mut self.ids, &delivery.edit)
                .map_err(|error| Refusal::new(RefusalCode::Resync, format!("version {} does not apply here: {error}", delivery.version)))?;
            self.note_remote_ids(&delivery.edit);
            self.version = delivery.version;
        }
        Ok(())
    }

    /// Keep the local id counters above the comment and part ids a replayed edit created.
    ///
    /// `next_comment_id`/`next_part_id` allocate above both the document's highest id and this
    /// replica's own counter, but a comment a peer created and then removed leaves no entry to read
    /// the id from. Counting the insertions as they replay keeps a removed id out of circulation on
    /// every replica, so a delayed `SetCommentResolved` cannot land on a new comment. The counters
    /// are never reset: a reconnect rebuilds the document but not the ids it already handed out.
    fn note_remote_ids(&mut self, edit: &Edit) {
        match edit {
            Edit::InsertComment { id, comment, .. } | Edit::InsertReply { id, comment, .. } => {
                self.comment_seq = self.comment_seq.max(id.saturating_add(1));
                self.part_seq = self.part_seq.max(comment.part.saturating_add(1));
            }
            Edit::InsertCommentThread { root, entries, .. } => {
                self.comment_seq = self.comment_seq.max(root.saturating_add(1));
                for entry in entries {
                    self.comment_seq = self.comment_seq.max(entry.id.saturating_add(1));
                    self.part_seq = self.part_seq.max(entry.comment.part.saturating_add(1));
                }
            }
            _ => {}
        }
    }

    fn ensure_current(&self, version: u64) -> Result<(), Refusal> {
        if version == self.version {
            return Ok(());
        }
        Err(Refusal::new(RefusalCode::Resync, format!("the relay is at version {version} and this replica applied {}", self.version)))
    }
}

impl std::fmt::Debug for DocSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DocSession")
            .field("peer", &self.peer)
            .field("role", &self.role)
            .field("version", &self.version)
            .field("blocks", &self.doc.body.len())
            .finish()
    }
}

/// The next comment and part ids above the ones the base document already holds.
///
/// The journals of a late joiner may only remove a base comment, never insert it, so the counters
/// must start above the base file's ids rather than at zero.
fn seed_counters(doc: &Document) -> (u32, u32) {
    let comment = doc.comments.keys().next_back().copied().map_or(0, |id| id.saturating_add(1));
    let part = doc.parts.keys().next_back().copied().map_or(1, |id| id.saturating_add(1));
    (comment, part)
}

#[cfg(test)]
mod review_round_tests {
    use super::*;
    use crate::seam::{Accepted, Committed, CrdtDelivery, Delivery, Join, Peer, Recovered};

    fn delivery(version: u64) -> CrdtDelivery {
        CrdtDelivery { version, author: "relay".to_owned(), update: vec![u8::try_from(version).unwrap_or(0)] }
    }

    /// A transport whose CRDT tail fetch fails once, the way a relay refuses a point it cannot
    /// serve; everything else is answered as an empty session.
    struct Flaky {
        fail_next: bool,
        replay: Vec<CrdtDelivery>,
        tail: Vec<CrdtDelivery>,
        deliveries: Vec<Delivery>,
    }

    impl Session for Flaky {
        fn join(&mut self, _role: Role, _since: Option<u64>) -> Result<Join, Refusal> {
            Ok(Join {
                version: 0,
                replica: 1,
                replay: Vec::new(),
                crdt_version: self.replay.last().map_or(0, |entry| entry.version),
                crdt_replay: self.replay.clone(),
                peers: Vec::new(),
            })
        }

        fn submit(&mut self, _edit: Edit, base: u64) -> Result<Accepted, Refusal> {
            Ok(Accepted { version: base.saturating_add(1) })
        }

        fn receive(&mut self, _since: u64) -> Result<Vec<Delivery>, Refusal> {
            Ok(self.deliveries.clone())
        }

        fn submit_crdt(&mut self, _update: Vec<u8>) -> Result<Accepted, Refusal> {
            Ok(Accepted { version: 1 })
        }

        fn crdt_updates(&mut self, _since: u64) -> Result<Vec<CrdtDelivery>, Refusal> {
            if self.fail_next {
                self.fail_next = false;
                return Err(Refusal::new(RefusalCode::Resync, "the tail is not served right now"));
            }
            Ok(self.tail.clone())
        }

        fn publish_presence(&mut self, _at: Option<String>) -> Result<(), Refusal> {
            Ok(())
        }

        fn peers(&self) -> Vec<Peer> {
            Vec::new()
        }

        fn recovered(&mut self) -> Vec<Recovered> {
            Vec::new()
        }

        fn commit(&mut self, _expected: Option<&str>) -> Result<Committed, CommitRefusal> {
            Err(CommitRefusal::new(CommitRefusalCode::Unavailable, "no cabinet here"))
        }

        fn lease(&self) -> Option<Lease> {
            None
        }
    }

    #[test]
    fn a_refused_crdt_tail_keeps_the_join_replay_for_the_next_call() {
        let transport = Flaky { fail_next: true, replay: vec![delivery(1), delivery(2)], tail: vec![delivery(3)], deliveries: Vec::new() };
        let mut session = DocSession::attach("peer", Role::Editor, Document::new(), Box::new(transport)).expect("the join");
        assert!(session.sync_crdt().is_err(), "the tail fetch is refused");
        let entries = session.sync_crdt().expect("the retry");
        let versions: Vec<u64> = entries.iter().map(|entry| entry.version).collect();
        assert_eq!(versions, vec![1, 2, 3], "the join replay is still handed over, then the tail");
        assert_eq!(session.crdt_version(), 3);
    }

    #[test]
    fn the_acknowledgment_names_the_submitted_edit_not_the_later_version() {
        let block = BlockId(1);
        let deliveries = vec![
            Delivery { version: 1, author: "peer".into(), edit: Edit::InsertText { block, at: 0, text: "a".into() } },
            Delivery { version: 2, author: "bob".into(), edit: Edit::InsertText { block, at: 1, text: "b".into() } },
        ];
        let transport = Flaky { fail_next: false, replay: Vec::new(), tail: Vec::new(), deliveries };
        let mut session = DocSession::attach("peer", Role::Editor, Document::new(), Box::new(transport)).expect("the join");
        let sequence = session.submit(Edit::InsertText { block, at: 0, text: "a".into() }).expect("the edit is sequenced");
        assert_eq!(sequence, 1, "the acknowledgment is the version the relay gave this edit");
        assert_eq!(session.version(), 2, "the replica also applied the peer's later edit");
        assert_eq!(session.text(), "ab");
    }
}
