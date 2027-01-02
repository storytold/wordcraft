//! An in-process relay: the backend the conformance cases run against.
//!
//! This is a test double for the contract, not a server. It keeps a room the way RFC-0020's hard
//! constraints describe it: one stable document, a sequence number that outlives a peer's socket,
//! the journal a reconnecting peer replays, an authoritative role per peer and presence that is
//! latest-wins per peer and never journalled. It also holds the document the relay is authoritative
//! for, which is what lets it refuse an edit before sequencing it — a block a structural edit
//! removed is [`RefusalCode::Gone`], and the text the edit carried goes into the author's
//! recovery list instead of resurrecting the block.
//!
//! The real backend (the collaboration branch's `apps/collab-server`) is not this: it speaks a
//! socket and a wire envelope, and it implements the same [`Session`] trait without the app
//! knowing which one is in use. This module is deliberately small and lives under the same seam, so
//! the conformance cases exercise the adapter's ordering, role and recovery rules rather than
//! a transport.
//!
//! It also models the cabinet's side of a commit: [`MockCabinet`] is the file store the room posts
//! to, with its own version and etag, and the room holds a lease for one cabinet session at a time.
//! A commit builds the room's `.docx`, sends the etag the previous commit returned, and a `409`
//! comes back as [`CommitRefusal::conflict`] with the room's bytes intact as a copy.
//!
//! The CRDT journal is kept apart from the edit journal: [`Session::submit_crdt`] sequences an
//! opaque shared-layer update without a scope or a base, so it is never `Stale` and never moves the
//! edit counter, and [`Join::crdt_replay`] hands a joiner the whole journal. The bytes are never
//! decoded here — the merge belongs to the shared layer.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, MutexGuard};

use wordcraft_doc::{Blocks, Document, StoryRef};

use crate::edit::{CommentEntry, Edit, EditError, Scope, apply, replacement_scopes, story_node_paths};
use crate::ids::{BlockId, IdMap};
use crate::seam::{
    Accepted, CommitRefusal, CommitRefusalCode, Committed, CrdtDelivery, Delivery, Join, Lease, Peer, Recovered, Refusal, RefusalCode, Role, Session,
};

/// The cabinet session a plain [`MockRelay::connect`] peer belongs to: the cases that do not
/// exercise the lease run as one cabinet session, the way one person's tabs do.
const LOCAL_SESSION: &str = "local";

/// A relay two clients can join in one process.
#[derive(Clone, Debug)]
pub struct MockRelay {
    room: Arc<Mutex<Room>>,
    cabinet: MockCabinet,
}

impl MockRelay {
    /// Open a room on the document the relay is authoritative for, in front of an empty cabinet.
    pub fn new(doc: Document) -> MockRelay {
        MockRelay::with_cabinet(doc, MockCabinet::new())
    }

    /// Open a room in front of `cabinet`.
    ///
    /// The room keeps the cabinet etag the document was opened at, the way the server's snapshot
    /// does: the first commit is checked against the file the session started from, so a room that
    /// opened before another one published cannot overwrite the newer file.
    pub fn with_cabinet(doc: Document, cabinet: MockCabinet) -> MockRelay {
        let ids = IdMap::bind(&doc, 0);
        let mut room = Room::new(doc, ids);
        room.cabinet_etag = Some(cabinet.etag());
        MockRelay { room: Arc::new(Mutex::new(room)), cabinet }
    }

    /// Set how long the lease may be silent before another cabinet session may take it.
    pub fn with_lease_ttl(self, secs: u64) -> MockRelay {
        if let Ok(mut room) = lock(&self.room) {
            room.lease_ttl_secs = secs;
        }
        self
    }

    /// The cabinet the room commits to.
    pub fn cabinet(&self) -> &MockCabinet {
        &self.cabinet
    }

    /// Move the room's clock forward, for a lease that has gone silent.
    pub fn advance(&self, secs: u64) {
        if let Ok(mut room) = lock(&self.room) {
            room.clock = room.clock.saturating_add(secs);
        }
    }

    /// Attach a peer to the room. `join` on the returned handle is a separate step, so a test can
    /// model a client that is connected but has not asked for the session yet. The peer belongs to
    /// the local cabinet session; [`MockRelay::connect_in`] names another.
    pub fn connect(&self, peer: &str) -> MockClient {
        self.connect_in(peer, LOCAL_SESSION)
    }

    /// Attach a peer that belongs to cabinet session `session`.
    pub fn connect_in(&self, peer: &str, session: &str) -> MockClient {
        MockClient {
            room: Arc::clone(&self.room),
            cabinet: self.cabinet.clone(),
            peer: peer.to_owned(),
            session: session.to_owned(),
            role: Role::Viewer,
            replica: 0,
            started: false,
        }
    }

    /// The relay's copy of the document after every sequenced edit.
    pub fn document(&self) -> Option<Document> {
        room(&self.room).ok().map(|room| room.doc.clone())
    }

    /// The sequence number of the last sequenced edit.
    pub fn head(&self) -> u64 {
        room(&self.room).map(|room| room.head).unwrap_or(0)
    }

    /// How many operations the journal keeps.
    pub fn journal_len(&self) -> usize {
        room(&self.room).map(|room| room.journal.len()).unwrap_or(0)
    }

    /// The sequence number of the last sequenced CRDT update.
    pub fn crdt_head(&self) -> u64 {
        room(&self.room).map(|room| room.crdt_head).unwrap_or(0)
    }

    /// How many CRDT updates the relay's journal keeps.
    pub fn crdt_journal_len(&self) -> usize {
        room(&self.room).map(|room| room.crdt_journal.len()).unwrap_or(0)
    }

    /// The roles the room currently holds.
    pub fn roles(&self) -> BTreeMap<String, Role> {
        room(&self.room).map(|room| room.roles.clone()).unwrap_or_default()
    }
}

/// One peer's handle on a [`MockRelay`]. Cheap to drop and reconnect: the room keeps the identity.
#[derive(Debug)]
pub struct MockClient {
    room: Arc<Mutex<Room>>,
    cabinet: MockCabinet,
    peer: String,
    /// The cabinet session the peer's token names, which the lease is granted to.
    session: String,
    role: Role,
    replica: u8,
    started: bool,
}

impl MockClient {
    /// The peer this handle speaks for.
    pub fn peer(&self) -> &str {
        &self.peer
    }
}

impl Session for MockClient {
    fn join(&mut self, role: Role, since: Option<u64>) -> Result<Join, Refusal> {
        let mut room = lock(&self.room)?;
        let from = since.unwrap_or(0);
        if from > room.head {
            return Err(Refusal::new(RefusalCode::Resync, format!("the relay holds {} operations; the peer asked for {}", room.head, from)));
        }
        // A peer that cannot be served its version has not joined, so it must not take a replica
        // number with it: a refused join would otherwise burn an identity for good. The same holds
        // for a join the lease refuses: it is decided before any identity is spent.
        room.check_replica(&self.peer)?;
        // Both checks run before the membership changes: a refused join must leave the room exactly
        // as it was, or a replacement handle for a peer would take the identity of the session that
        // still holds the lease and disable the original handle's writes.
        room.claim(role, &self.session)?;
        let replica = room.replica_of(&self.peer)?;
        room.sessions.insert(self.peer.clone(), self.session.clone());
        room.roles.insert(self.peer.clone(), role);
        self.role = role;
        self.replica = replica;
        self.started = true;
        Ok(Join {
            version: room.head,
            replica,
            replay: room.journal_after(from),
            crdt_version: room.crdt_head,
            crdt_replay: room.crdt_journal.clone(),
            peers: room.peers(),
        })
    }

    fn submit(&mut self, edit: Edit, base: u64) -> Result<Accepted, Refusal> {
        if !self.started {
            return Err(Refusal::new(RefusalCode::Resync, "the peer has not joined a session"));
        }
        let mut room = lock(&self.room)?;
        if !room.role_of(&self.peer).may_edit() {
            return Err(Refusal::new(RefusalCode::ReadOnly, "a viewer reads and does not write"));
        }
        if !room.is_current_handle(&self.peer, &self.session) {
            return Err(Refusal::new(RefusalCode::Lease, "this handle's cabinet session no longer speaks for the peer"));
        }
        if !room.holds_lease(&self.peer) {
            return Err(Refusal::new(RefusalCode::Lease, "another cabinet session holds this document"));
        }
        room.touch_lease(&self.peer);
        room.submit(&self.peer, edit, base)
    }

    fn receive(&mut self, since: u64) -> Result<Vec<Delivery>, Refusal> {
        if since > lock(&self.room)?.head {
            return Err(Refusal::new(RefusalCode::Resync, "the peer is ahead of the relay"));
        }
        Ok(lock(&self.room)?.journal_after(since))
    }

    fn submit_crdt(&mut self, update: Vec<u8>) -> Result<Accepted, Refusal> {
        if !self.started {
            return Err(Refusal::new(RefusalCode::Resync, "the peer has not joined a session"));
        }
        let mut room = lock(&self.room)?;
        if !room.role_of(&self.peer).may_edit() {
            return Err(Refusal::new(RefusalCode::ReadOnly, "a viewer reads and does not write"));
        }
        if !room.is_current_handle(&self.peer, &self.session) {
            return Err(Refusal::new(RefusalCode::Lease, "this handle's cabinet session no longer speaks for the peer"));
        }
        if !room.holds_lease(&self.peer) {
            return Err(Refusal::new(RefusalCode::Lease, "another cabinet session holds this document"));
        }
        room.touch_lease(&self.peer);
        room.submit_crdt(&self.peer, update)
    }

    fn crdt_updates(&mut self, since: u64) -> Result<Vec<CrdtDelivery>, Refusal> {
        if since > lock(&self.room)?.crdt_head {
            return Err(Refusal::new(RefusalCode::Resync, "the peer is ahead of the relay's CRDT journal"));
        }
        Ok(lock(&self.room)?.crdt_after(since))
    }

    fn publish_presence(&mut self, at: Option<String>) -> Result<(), Refusal> {
        if !self.started {
            return Err(Refusal::new(RefusalCode::Resync, "the peer has not joined a session"));
        }
        let mut room = lock(&self.room)?;
        if !room.is_current_handle(&self.peer, &self.session) {
            return Err(Refusal::new(RefusalCode::Lease, "this handle's cabinet session no longer speaks for the peer"));
        }
        room.touch_lease(&self.peer);
        room.presence.insert(self.peer.clone(), at);
        Ok(())
    }

    fn peers(&self) -> Vec<Peer> {
        lock(&self.room).map(|room| room.peers()).unwrap_or_default()
    }

    fn recovered(&mut self) -> Vec<Recovered> {
        lock(&self.room).map(|mut room| room.recovered.remove(&self.peer).unwrap_or_default()).unwrap_or_default()
    }

    fn commit(&mut self, expected: Option<&str>) -> Result<Committed, CommitRefusal> {
        if !self.started {
            return Err(CommitRefusal::new(CommitRefusalCode::Refused, "the peer has not joined a session"));
        }
        let mut room = lock(&self.room).map_err(|refusal| CommitRefusal::new(CommitRefusalCode::Unavailable, refusal.detail))?;
        let role = room.role_of(&self.peer);
        if !role.may_commit() {
            let detail = if role.may_edit() { "an editor writes but does not commit" } else { "a viewer does not commit" };
            return Err(CommitRefusal::new(CommitRefusalCode::ReadOnly, detail));
        }
        if !room.is_current_handle(&self.peer, &self.session) {
            return Err(CommitRefusal::new(CommitRefusalCode::Lease, "this handle's cabinet session no longer speaks for the peer"));
        }
        if !room.holds_lease(&self.peer) {
            return Err(CommitRefusal::new(CommitRefusalCode::Lease, "another cabinet session holds this document"));
        }
        // The room builds the file; the application never does. A failure here is the room's, not
        // the cabinet's, and nothing has been sent.
        let bytes = wordcraft_docx::write(&room.doc)
            .map_err(|error| CommitRefusal::new(CommitRefusalCode::Unavailable, format!("the room could not build the file: {error}")))?;
        let expected = room.cabinet_etag.clone().or_else(|| expected.map(str::to_owned));
        let committed = self.cabinet.publish(&bytes, expected.as_deref())?;
        room.cabinet_etag = Some(committed.etag.clone());
        Ok(committed)
    }

    fn lease(&self) -> Option<Lease> {
        let room = lock(&self.room).ok()?;
        room.lease.as_ref().map(|(session, _)| Lease {
            session: session.clone(),
            // A handle rebound by a takeover still carries the peer name but no longer speaks for
            // it; it must not report the replacement's lease as its own.
            held: room.is_current_handle(&self.peer, &self.session) && room.sessions.get(&self.peer) == Some(session),
        })
    }

    fn journal_id(&self) -> Option<String> {
        lock(&self.room).ok().map(|room| room.journal_name.clone())
    }
}

/// The cabinet a [`MockRelay`] commits to: a file store with its own version, etag and bytes.
///
/// It is the test double for the callback contract in `docs/collab/production.md`: an accepted
/// commit returns `{version, etag}` and stores the bytes; a commit whose expected etag is not the
/// current one is `409` and stores nothing.
#[derive(Clone, Debug)]
pub struct MockCabinet {
    state: Arc<Mutex<CabinetState>>,
}

#[derive(Debug)]
struct CabinetState {
    version: u64,
    etag: String,
    bytes: Vec<u8>,
}

impl Default for MockCabinet {
    fn default() -> MockCabinet {
        MockCabinet::new()
    }
}

impl MockCabinet {
    /// A cabinet holding version 1 of a file whose etag is `"1"`.
    pub fn new() -> MockCabinet {
        MockCabinet { state: Arc::new(Mutex::new(CabinetState { version: 1, etag: "1".to_owned(), bytes: Vec::new() })) }
    }

    /// The cabinet's file version.
    pub fn version(&self) -> u64 {
        self.state.lock().map(|state| state.version).unwrap_or(0)
    }

    /// The etag the next commit is checked against.
    pub fn etag(&self) -> String {
        self.state.lock().map(|state| state.etag.clone()).unwrap_or_default()
    }

    /// The bytes of the version the cabinet stores.
    pub fn bytes(&self) -> Vec<u8> {
        self.state.lock().map(|state| state.bytes.clone()).unwrap_or_default()
    }

    /// The file was edited outside the session: a new cabinet version and etag, so the etag a
    /// session holds is now stale.
    pub fn edited_outside(&self) -> Option<Committed> {
        let mut state = self.state.lock().ok()?;
        state.version = state.version.saturating_add(1);
        state.etag = state.version.to_string();
        Some(Committed { version: state.version, etag: state.etag.clone() })
    }

    fn publish(&self, bytes: &[u8], expected: Option<&str>) -> Result<Committed, CommitRefusal> {
        let mut state = self.state.lock().map_err(|_| CommitRefusal::new(CommitRefusalCode::Unavailable, "the cabinet state was poisoned"))?;
        if let Some(expected) = expected
            && expected != state.etag
        {
            return Err(CommitRefusal::conflict(
                format!("the cabinet holds version {} (etag {}), not the expected {expected}", state.version, state.etag),
                bytes.to_vec(),
            ));
        }
        state.version = state.version.saturating_add(1);
        state.etag = state.version.to_string();
        state.bytes = bytes.to_vec();
        Ok(Committed { version: state.version, etag: state.etag.clone() })
    }
}

#[derive(Debug)]
struct Room {
    /// A name for this room's journals that no other room in the process repeats. Two relays on
    /// the same document still keep different journals; a reconnecting handle keeps this name.
    journal_name: String,
    doc: Document,
    ids: IdMap,
    head: u64,
    journal: Vec<Delivery>,
    /// The CRDT journal, sequenced apart from the edit journal: a text update is not an edit, and
    /// its ordering never gates a structural submission.
    crdt_head: u64,
    crdt_journal: Vec<CrdtDelivery>,
    /// The version that last wrote each scope, for the stale rule: an edit built before it is
    /// refused rather than applied over a change it did not see. A scope is the paragraph a text,
    /// formatting or list edit names, or the table a positional row/column edit names.
    locks: BTreeMap<Scope, u64>,
    roles: BTreeMap<String, Role>,
    presence: BTreeMap<String, Option<String>>,
    replicas: BTreeMap<String, u8>,
    recovered: BTreeMap<String, Vec<Recovered>>,
    /// The cabinet session each peer's token names.
    sessions: BTreeMap<String, String>,
    /// The last version that put each comment and part id into circulation or took it out, the
    /// base document's at version 0. A peer whose base predates that version has not replayed the
    /// id's history and must not mint it again.
    comment_ids: BTreeMap<u32, u64>,
    part_ids: BTreeMap<u32, u64>,
    /// The exact inverse a removal produced, keyed by comment id (the root for a thread). A
    /// restore may bring back only this latest inverse, content, node ids and anchors included; a
    /// fresh creation may not take the id at all.
    retired: BTreeMap<u32, Edit>,
    /// The session that holds the document's lease, and when it was last seen (the room's clock).
    lease: Option<(String, u64)>,
    /// Seconds of silence after which another cabinet session may take the lease.
    lease_ttl_secs: u64,
    /// The room's own clock, moved only by [`MockRelay::advance`], so a lease test is deterministic.
    clock: u64,
    /// The etag the last accepted commit returned, kept with the room the way the server's
    /// snapshot keeps it: a peer that reconnects without its own etag still sends the right one.
    cabinet_etag: Option<String>,
}

impl Room {
    fn new(doc: Document, ids: IdMap) -> Room {
        // The base file's ids are in circulation even before the first edit: a removed base comment
        // must not be handed out again either.
        let comment_ids = doc.comments.keys().map(|id| (*id, 0)).collect();
        let part_ids = doc.parts.keys().map(|id| (*id, 0)).collect();
        static NEXT_JOURNAL: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        Room {
            journal_name: format!("journal-{}", NEXT_JOURNAL.fetch_add(1, std::sync::atomic::Ordering::Relaxed)),
            doc,
            ids,
            comment_ids,
            part_ids,
            retired: BTreeMap::new(),
            head: 0,
            journal: Vec::new(),
            crdt_head: 0,
            crdt_journal: Vec::new(),
            locks: BTreeMap::new(),
            roles: BTreeMap::new(),
            presence: BTreeMap::new(),
            replicas: BTreeMap::new(),
            recovered: BTreeMap::new(),
            sessions: BTreeMap::new(),
            lease: None,
            lease_ttl_secs: 120,
            clock: 0,
            cabinet_etag: None,
        }
    }

    /// Whether `session` is the handle the room currently names for `peer`.
    ///
    /// A replacement owner in another cabinet session rebinds the peer name on a successful join;
    /// the previous handle keeps the same peer name but no longer speaks for it.
    fn is_current_handle(&self, peer: &str, session: &str) -> bool {
        self.sessions.get(peer).is_some_and(|current| current == session)
    }

    /// Whether the peer's cabinet session may write and commit right now.
    fn holds_lease(&self, peer: &str) -> bool {
        match &self.lease {
            Some((holder, _)) => self.sessions.get(peer).is_some_and(|session| session == holder),
            None => true,
        }
    }

    /// Refresh the lease if `peer` belongs to the session holding it.
    fn touch_lease(&mut self, peer: &str) {
        let Some((holder, _)) = &self.lease else { return };
        if self.sessions.get(peer) == Some(holder) {
            let holder = holder.clone();
            self.lease = Some((holder, self.clock));
        }
    }

    /// Decide whether a join may take or keep the lease. An owner of another cabinet session takes
    /// the document; any other writer of another session waits until the lease has been silent for
    /// its TTL. A viewer joins and leaves the lease where it is.
    fn claim(&mut self, role: Role, session: &str) -> Result<(), Refusal> {
        if !role.may_edit() {
            return Ok(());
        }
        if let Some((holder, seen)) = &self.lease
            && holder != session
        {
            let silent = self.clock.saturating_sub(*seen) >= self.lease_ttl_secs;
            if !silent && role != Role::Owner {
                return Err(Refusal::new(RefusalCode::Lease, "another cabinet session holds this document"));
            }
        }
        self.lease = Some((session.to_owned(), self.clock));
        Ok(())
    }

    /// A replica number is available for `peer`, without taking one.
    fn check_replica(&self, peer: &str) -> Result<(), Refusal> {
        if self.replicas.contains_key(peer) || self.replicas.len() <= usize::from(u8::MAX) {
            return Ok(());
        }
        Err(Refusal::new(RefusalCode::NoReplica, format!("the session has granted all {} replica numbers", u32::from(u8::MAX).saturating_add(1))))
    }

    fn replica_of(&mut self, peer: &str) -> Result<u8, Refusal> {
        if let Some(replica) = self.replicas.get(peer) {
            return Ok(*replica);
        }
        let Some(replica) = u8::try_from(self.replicas.len()).ok() else {
            return Err(Refusal::new(
                RefusalCode::NoReplica,
                format!("the session has granted all {} replica numbers", u32::from(u8::MAX).saturating_add(1)),
            ));
        };
        self.replicas.insert(peer.to_owned(), replica);
        Ok(replica)
    }

    fn role_of(&self, peer: &str) -> Role {
        self.roles.get(peer).copied().unwrap_or(Role::Viewer)
    }

    fn journal_after(&self, since: u64) -> Vec<Delivery> {
        self.journal.iter().filter(|delivery| delivery.version > since).cloned().collect()
    }

    fn crdt_after(&self, since: u64) -> Vec<CrdtDelivery> {
        self.crdt_journal.iter().filter(|delivery| delivery.version > since).cloned().collect()
    }

    fn peers(&self) -> Vec<Peer> {
        self.roles.iter().map(|(id, role)| Peer { id: id.clone(), role: *role, at: self.presence.get(id).cloned().flatten() }).collect()
    }

    /// The exact insertion inverse a removal produces, read from the room's document before the
    /// edit lands: content, node ids and anchors, keyed by comment id (the root for a thread).
    fn retired_edits(&self, edit: &Edit) -> Vec<(u32, Edit)> {
        let part_ids = |part: u32, blocks: &Blocks| -> Option<Vec<BlockId>> {
            story_node_paths(blocks).into_iter().map(|path| self.ids.id_for_story(StoryRef::Part(part), &path)).collect()
        };
        match edit {
            Edit::RemoveComment { id, anchors } => {
                let Some(comment) = self.doc.comments.get(id) else { return Vec::new() };
                let Some(blocks) = self.doc.parts.get(&comment.part).map(|part| part.blocks.clone()) else { return Vec::new() };
                let Some(ids) = part_ids(comment.part, &blocks) else { return Vec::new() };
                let inverse = if comment.parent.is_some() && anchors.is_empty() {
                    Edit::InsertReply { id: *id, comment: Box::new(comment.clone()), blocks: Box::new(blocks), ids }
                } else {
                    Edit::InsertComment { id: *id, comment: Box::new(comment.clone()), blocks: Box::new(blocks), ids, anchors: anchors.clone() }
                };
                vec![(*id, inverse)]
            }
            Edit::RemoveCommentThread { id, anchors } => {
                // Root first, then each reply once, the order the thread's own inverse lists.
                let mut order = vec![*id];
                let mut index = 0usize;
                let mut seen = BTreeSet::new();
                while index < order.len() {
                    let parent = order[index];
                    if seen.insert(parent) {
                        for (other, comment) in &self.doc.comments {
                            if comment.parent == Some(parent) && !order.contains(other) {
                                order.push(*other);
                            }
                        }
                    }
                    index += 1;
                }
                let mut entries = Vec::with_capacity(order.len());
                for comment_id in order {
                    let Some(comment) = self.doc.comments.get(&comment_id) else { return Vec::new() };
                    let Some(blocks) = self.doc.parts.get(&comment.part).map(|part| part.blocks.clone()) else { return Vec::new() };
                    let Some(ids) = part_ids(comment.part, &blocks) else { return Vec::new() };
                    entries.push(CommentEntry { id: comment_id, comment: comment.clone(), blocks, ids });
                }
                vec![(*id, Edit::InsertCommentThread { root: *id, entries, anchors: anchors.clone() })]
            }
            _ => Vec::new(),
        }
    }

    fn submit(&mut self, peer: &str, edit: Edit, base: u64) -> Result<Accepted, Refusal> {
        // A block that a structural edit removed is gone, not stale: the text the edit carried
        // comes back to its author through `Recovered`, and the block is never resurrected under
        // the id that used to name it. This check goes before the scope locks so a removal always
        // wins over an older text or formatting edit.
        let gone = edit.text_block().filter(|block| self.ids.path(*block).is_none()).or_else(|| {
            edit.scopes().into_iter().find_map(|scope| match scope {
                Scope::Paragraph(block) if self.ids.path(block).is_none() => Some(block),
                _ => None,
            })
        });
        if let Some(block) = gone {
            if let Some((block, text)) = recoverable(&edit) {
                self.recovered.entry(peer.to_owned()).or_default().push(Recovered {
                    block,
                    text: text.to_owned(),
                    detail: "the block this edit addressed was removed before it was sequenced".to_owned(),
                });
            }
            return Err(Refusal::new(RefusalCode::Gone, format!("the block {block} was removed by an acknowledged edit")));
        }
        // A scope lock is the last version that wrote the scope. An edit built before it saw a
        // state the edit's offsets or positions no longer describe, so it is refused rather than
        // applied over the change; the author syncs and rebuilds it.
        //
        // A paragraph inserted into or removed from a cell changes that cell's block list; the
        // cell's id is stamped as a scope so a whole-table replacement, which overwrites that list,
        // is ordered against it.
        //
        // A whole-table replacement overwrites more than its own shape: text inside the cells and
        // the shape of every nested table. Its scopes are widened here, where the room's document
        // is at hand, so a replacement built before an acknowledged edit inside that table is
        // refused instead of copying the old cell contents over it.
        let mut scopes = edit.scopes();
        if let Some(scope) = crate::edit::block_list_scope(&self.ids, &edit) {
            scopes.push(scope);
        }
        if let Edit::ReplaceTable { table, content, ids: minted } = &edit {
            scopes.extend(replacement_scopes(&self.ids, &self.doc, *table, content, minted));
        }
        scopes.sort_unstable();
        scopes.dedup();
        for scope in &scopes {
            if let Some(version) = self.locks.get(scope)
                && *version > base
            {
                return Err(Refusal::new(RefusalCode::Stale, format!("{scope:?} changed after version {base}")));
            }
        }
        // A fresh creation never takes an id or part the room has already sequenced, even one the
        // live document no longer holds; a restore may bring back only the exact entry the room
        // retired on removal. This is decided on the edit, not on the author's base, so a peer
        // that has not replayed the removal cannot mint another comment's identity either.
        let minted_comments = edit.minted_comment_ids();
        if let Edit::RestoreComment { edit: inner } = &edit {
            // A restore must carry the exact latest inverse of the removal it undoes: the same
            // entry, text blocks, node ids and anchors. An older inverse is refused.
            let (key, exact) = match inner.as_ref() {
                Edit::InsertComment { id, .. } | Edit::InsertReply { id, .. } => (*id, Some(inner.as_ref())),
                Edit::InsertCommentThread { root, .. } => (*root, Some(inner.as_ref())),
                _ => (0, None),
            };
            if exact.is_none() || self.retired.get(&key) != exact {
                return Err(Refusal::new(RefusalCode::BadRequest, format!("comment {key} is not the retired inverse this restore may bring back")));
            }
        } else {
            for (comment_id, comment) in &minted_comments {
                if self.comment_ids.contains_key(comment_id) || self.part_ids.contains_key(&comment.part) {
                    return Err(Refusal::new(
                        RefusalCode::BadRequest,
                        format!("comment {comment_id} or part {} was already used and cannot be handed out again", comment.part),
                    ));
                }
            }
        }
        let retired = self.retired_edits(&edit);
        match apply(&mut self.doc, &mut self.ids, &edit) {
            Ok(_) => {
                self.head = self.head.saturating_add(1);
                let version = self.head;
                for scope in scopes {
                    self.locks.insert(scope, version);
                }
                for (comment_id, comment) in minted_comments {
                    self.comment_ids.insert(comment_id, version);
                    self.part_ids.insert(comment.part, version);
                }
                for (key, inverse) in retired {
                    for (comment_id, comment) in inverse.minted_comment_ids() {
                        self.comment_ids.insert(comment_id, version);
                        self.part_ids.insert(comment.part, version);
                    }
                    self.retired.insert(key, inverse);
                }
                self.journal.push(Delivery { version, author: peer.to_owned(), edit });
                Ok(Accepted { version })
            }
            Err(EditError::Gone) => {
                if let Some((block, text)) = recoverable(&edit) {
                    self.recovered.entry(peer.to_owned()).or_default().push(Recovered {
                        block,
                        text: text.to_owned(),
                        detail: "the block this edit addressed was removed before it was sequenced".to_owned(),
                    });
                }
                Err(Refusal::new(RefusalCode::Gone, "the block was removed by an acknowledged edit"))
            }
            Err(EditError::Unsupported) => Err(Refusal::new(RefusalCode::Unsupported, "the adapter does not model this block or edit")),
            Err(EditError::Stale) => Err(Refusal::new(RefusalCode::Stale, "the edit was built on a document state that has since changed")),
            Err(error @ (EditError::BadOffset | EditError::LastParagraph | EditError::Mismatch | EditError::Exhausted)) => {
                Err(Refusal::new(RefusalCode::BadRequest, error.to_string()))
            }
        }
    }

    /// Sequence a CRDT update. No scope lock, no base, no document: the shared layer merges it,
    /// this journal only keeps it for catch-up. Nothing here decodes the bytes, so a duplicate
    /// submission is simply another journal entry — applying both is the same state, which is the
    /// idempotence the shared layer promises.
    fn submit_crdt(&mut self, peer: &str, update: Vec<u8>) -> Result<Accepted, Refusal> {
        self.crdt_head = self.crdt_head.saturating_add(1);
        let version = self.crdt_head;
        self.crdt_journal.push(CrdtDelivery { version, author: peer.to_owned(), update });
        Ok(Accepted { version })
    }
}

/// The block an edit names for its author, and the text it carried, when the edit has text.
///
/// A paragraph insertion that lost its anchor names the paragraph it meant to create: the id was
/// minted before the submission and the text is its author's, so the recovery list keeps both. An
/// insertion at the top of the body can only be refused for its id, which is not a lost block.
fn recoverable(edit: &Edit) -> Option<(BlockId, &str)> {
    match edit {
        Edit::InsertText { block, text, .. } | Edit::TrackInsert { block, text, .. } => Some((*block, text.as_str())),
        Edit::InsertParagraph { id, text, after: Some(_), .. } => Some((*id, text.as_str())),
        _ => None,
    }
}

fn room(room: &Arc<Mutex<Room>>) -> Result<MutexGuard<'_, Room>, Refusal> {
    lock(room)
}

fn lock(room: &Arc<Mutex<Room>>) -> Result<MutexGuard<'_, Room>, Refusal> {
    room.lock().map_err(|_| Refusal::new(RefusalCode::Resync, "the room was poisoned by a failed holder"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ids::{IdMap, row_paths};
    use crate::seam::Role;
    use wordcraft_doc::props::CharProps;
    use wordcraft_doc::{Block, ListKind, Paragraph, StoryRef, Table};

    fn document(texts: &[&str]) -> Document {
        let mut doc = Document::new();
        doc.body.clear();
        for text in texts {
            doc.body.push(Arc::new(Block::Para(Paragraph::with_text(text, CharProps::default()))));
        }
        doc
    }

    #[test]
    fn a_paragraph_insertion_that_lost_its_anchor_hands_its_text_back() {
        let base = document(&["one", "two"]);
        let ids = IdMap::bind(&base, 0);
        let two = ids.id_at(1).expect("an id");
        let relay = MockRelay::new(base.clone());
        let mut alice = relay.connect("alice");
        alice.join(Role::Editor, None).expect("alice joins");
        let mut bob = relay.connect("bob");
        bob.join(Role::Editor, None).expect("bob joins");

        alice.submit(Edit::RemoveParagraph { block: two }, 0).expect("alice removes the anchor");
        let minted = BlockId(crate::ids::GENERATED_BASE);
        let refused = bob.submit(Edit::InsertParagraph { story: StoryRef::Body, after: Some(two), id: minted, text: "typed".into() }, 0);
        assert_eq!(refused.expect_err("the anchor is gone").code, RefusalCode::Gone);

        let recovered = bob.recovered();
        assert_eq!(recovered.len(), 1, "the text the paragraph insertion carried is kept");
        assert_eq!(recovered[0].text, "typed");
        assert_eq!(recovered[0].block, minted, "the recovery names the id the peer minted for it");
    }

    #[test]
    fn a_text_edit_to_a_removed_block_hands_its_text_back() {
        let base = document(&["one", "two", "three"]);
        let ids = IdMap::bind(&base, 0);
        let one = ids.id_at(0).expect("an id");
        let relay = MockRelay::new(base);
        let mut alice = relay.connect("alice");
        alice.join(Role::Editor, None).expect("alice joins");
        let mut bob = relay.connect("bob");
        bob.join(Role::Editor, None).expect("bob joins");

        alice.submit(Edit::InsertText { block: one, at: 0, text: "A".into() }, 0).expect("alice types in the paragraph");
        alice.submit(Edit::RemoveParagraph { block: one }, 1).expect("alice removes it");

        let refused = bob.submit(Edit::InsertText { block: one, at: 0, text: "typed".into() }, 0);
        assert_eq!(refused.expect_err("the block is gone").code, RefusalCode::Gone, "a removed block is gone, not stale");
        let recovered = bob.recovered();
        assert_eq!(recovered.len(), 1, "the text the insertion carried is kept");
        assert_eq!(recovered[0].text, "typed");
        assert_eq!(recovered[0].block, one, "the recovery names the block the edit addressed");
    }

    #[test]
    fn a_refused_version_does_not_spend_a_replica_number() {
        let relay = MockRelay::new(document(&["one"]));
        // A fresh room at version 0: every peer that asks for version 1 is refused, and the
        // refusal must not leave a replica identity behind.
        for index in 0..=u8::MAX {
            let mut peer = relay.connect(&format!("refused-{index}"));
            let refused = peer.join(Role::Viewer, Some(1)).expect_err("the relay holds no version 1");
            assert_eq!(refused.code, RefusalCode::Resync);
        }
        let mut valid = relay.connect("valid");
        let joined = valid.join(Role::Editor, None).expect("a valid join still finds a replica number");
        assert_eq!(joined.replica, 0, "refused joins take no identity, so the first real peer gets the first one");
    }

    #[test]
    fn a_peer_beyond_the_last_replica_number_is_refused() {
        let relay = MockRelay::new(document(&["one"]));
        for index in 0..=u8::MAX {
            let mut peer = relay.connect(&format!("peer-{index}"));
            peer.join(Role::Viewer, None).expect("there is a replica number for every peer");
        }
        let mut extra = relay.connect("peer-256");
        let refused = extra.join(Role::Viewer, None).expect_err("no replica number is left");
        assert_eq!(refused.code, RefusalCode::NoReplica);
    }

    #[test]
    fn a_list_edit_locks_the_paragraph_against_an_older_text_edit() {
        let base = document(&["one", "two"]);
        let ids = IdMap::bind(&base, 0);
        let one = ids.id_at(0).expect("an id");
        let relay = MockRelay::new(base);
        let mut alice = relay.connect("alice");
        alice.join(Role::Editor, None).expect("alice joins");
        let mut bob = relay.connect("bob");
        bob.join(Role::Editor, None).expect("bob joins");

        alice.submit(Edit::ApplyList { blocks: vec![one], level: 0, kind: ListKind::Bullet, num: 1, abstract_id: 1 }, 0).expect("the list lands");
        let stale = bob.submit(Edit::InsertText { block: one, at: 0, text: "b".into() }, 0).expect_err("the paragraph changed after bob's base");
        assert_eq!(stale.code, RefusalCode::Stale);
        bob.submit(Edit::InsertText { block: one, at: 0, text: "b".into() }, 1).expect("the rebuilt edit lands");
        assert_eq!(relay.head(), 2);
    }

    #[test]
    fn a_positional_row_edit_is_refused_after_the_table_changed_shape() {
        let mut base = Document::new();
        base.body.clear();
        base.body.push(Arc::new(Block::Para(Paragraph::with_text("above", CharProps::default()))));
        base.body.push(Arc::new(Block::Table(Table::new(2, 1, 200.0))));
        let ids = IdMap::bind(&base, 0);
        let table = ids.id_for(&[1]).expect("the table");
        let paragraph = ids.id_at(0).expect("the paragraph above");
        let relay = MockRelay::new(base);
        let mut alice = relay.connect("alice");
        alice.join(Role::Editor, None).expect("alice joins");
        let mut bob = relay.connect("bob");
        bob.join(Role::Editor, None).expect("bob joins");

        // Alice adds a row at the top from version 0: row index 1 now names a different row.
        let row = Table::new(2, 1, 200.0).rows.remove(0);
        let minted: Vec<BlockId> = (0..row_paths(&row).len()).map(|i| BlockId(crate::ids::GENERATED_BASE.saturating_add(100 + i as u32))).collect();
        alice.submit(Edit::InsertRow { table, index: 0, row, ids: minted }, 0).expect("alice inserts a row");

        let refused = bob.submit(Edit::RemoveRow { table, index: 1 }, 0).expect_err("bob's index names another row now");
        assert_eq!(refused.code, RefusalCode::Stale);
        assert_eq!(relay.head(), 1, "nothing was sequenced for the obsolete index");

        // A text edit that addresses its block by id stays valid across the structural change.
        bob.submit(Edit::InsertText { block: paragraph, at: 0, text: "A ".into() }, 0).expect("a text edit is not positional");

        // Once bob has the new shape, the same row edit lands.
        bob.submit(Edit::RemoveRow { table, index: 1 }, 1).expect("the index is current at version 1");
        assert_eq!(relay.head(), 3);
    }

    #[test]
    fn another_sessions_writer_waits_for_the_lease_to_go_silent() {
        let relay = MockRelay::new(document(&["one"]));
        let mut alice = relay.connect_in("alice", "cabinet-a");
        alice.join(Role::Owner, None).expect("the first owner takes the lease");

        let mut bob = relay.connect_in("bob", "cabinet-b");
        let refused = bob.join(Role::Editor, None).expect_err("another session may not write while the lease lives");
        assert_eq!(refused.code, RefusalCode::Lease);
        assert_eq!(relay.roles().len(), 1, "the refused writer did not join");

        relay.advance(120);
        bob.join(Role::Editor, None).expect("after the lease's TTL the next writer may take it");
        assert_eq!(relay.roles().len(), 2);
        let lease = bob.lease().expect("the new writer holds the lease");
        assert_eq!(lease.session, "cabinet-b");
        assert!(lease.held);
        let previous = alice.lease().expect("the lease is still named");
        assert_eq!(previous.session, "cabinet-b");
        assert!(!previous.held, "the first session no longer holds it");
    }

    #[test]
    fn an_owner_of_another_session_takes_the_lease_and_the_old_writer_stops() {
        let base = document(&["one"]);
        let ids = IdMap::bind(&base, 0);
        let one = ids.id_at(0).expect("an id");
        let relay = MockRelay::new(base);
        let mut alice = relay.connect_in("alice", "cabinet-a");
        alice.join(Role::Owner, None).expect("alice joins");
        alice.submit(Edit::InsertText { block: one, at: 0, text: "A".into() }, 0).expect("alice types");

        let mut bob = relay.connect_in("bob", "cabinet-b");
        bob.join(Role::Owner, None).expect("an owner of another session takes the document");

        let refused = alice.submit(Edit::InsertText { block: one, at: 1, text: "B".into() }, 1).expect_err("the lease moved");
        assert_eq!(refused.code, RefusalCode::Lease);
        bob.submit(Edit::InsertText { block: one, at: 1, text: "C".into() }, 1).expect("the new holder writes");
    }
}

#[cfg(test)]
mod review_round_tests {
    use super::*;
    use crate::ids::IdMap;
    use std::sync::Arc;
    use wordcraft_doc::props::CharProps;
    use wordcraft_doc::{Block, Cell, Comment, Paragraph, Revision, RevisionKind, StoryRef, Table};

    fn document(texts: &[&str]) -> Document {
        let mut doc = Document::new();
        doc.body.clear();
        for text in texts {
            doc.body.push(Arc::new(Block::Para(Paragraph::with_text(text, CharProps::default()))));
        }
        doc
    }

    fn node_ids(ids: &IdMap, table_path: &[u32], table: &Table) -> Vec<BlockId> {
        let mut out = Vec::new();
        for relative in crate::ids::block_node_paths(&Block::Table(table.clone())) {
            let mut path = table_path.to_vec();
            path.extend(relative);
            out.push(ids.id_for(&path).expect("an id for every node"));
        }
        out
    }

    #[test]
    fn a_table_replacement_built_before_a_text_edit_inside_the_table_is_stale() {
        let mut base = Document::new();
        base.body.clear();
        let mut table = Table::new(2, 1, 200.0);
        table.rows[0].cells[0] = Cell::with_text("cell");
        base.body.push(Arc::new(Block::Table(table.clone())));
        let ids = IdMap::bind(&base, 0);
        let table_id = ids.id_for(&[0]).expect("the table");
        let cell_paragraph = ids.id_for(&[0, 0, 0, 0]).expect("the cell's paragraph");
        let minted = node_ids(&ids, &[0], &table);
        let relay = MockRelay::new(base);
        let mut alice = relay.connect("alice");
        alice.join(Role::Editor, None).expect("alice joins");
        let mut bob = relay.connect("bob");
        bob.join(Role::Editor, None).expect("bob joins");

        alice.submit(Edit::InsertText { block: cell_paragraph, at: 0, text: "A".into() }, 0).expect("the text lands");
        // Bob still holds the table from version 0 and submits it whole: the old cell text would
        // overwrite what Alice typed, so the replacement is refused and rebuilt after a sync.
        let refused = bob
            .submit(Edit::ReplaceTable { table: table_id, content: Box::new(table), ids: minted }, 0)
            .expect_err("the cell text changed after bob's base");
        assert_eq!(refused.code, RefusalCode::Stale);
        assert_eq!(relay.head(), 1, "nothing was sequenced");
    }

    #[test]
    fn an_ancestor_replacement_makes_an_older_row_edit_on_a_nested_table_stale() {
        let mut base = Document::new();
        base.body.clear();
        let mut table = Table::new(2, 1, 200.0);
        table.rows[0].cells[0] = Cell::with_text("top");
        let mut nested_cell = Cell::empty();
        nested_cell.blocks = vec![Arc::new(Block::Table(Table::new(2, 1, 200.0)))];
        table.rows[1].cells[0] = nested_cell;
        base.body.push(Arc::new(Block::Table(table.clone())));
        let ids = IdMap::bind(&base, 0);
        let table_id = ids.id_for(&[0]).expect("the parent table");
        let nested = ids.id_for(&[0, 1, 0, 0]).expect("the nested table");
        let minted = node_ids(&ids, &[0], &table);
        let relay = MockRelay::new(base);
        let mut alice = relay.connect("alice");
        alice.join(Role::Editor, None).expect("alice joins");
        let mut bob = relay.connect("bob");
        bob.join(Role::Editor, None).expect("bob joins");

        // Replacing the parent keeps the nested table's id while its rows are rewritten.
        alice.submit(Edit::ReplaceTable { table: table_id, content: Box::new(table), ids: minted }, 0).expect("the replacement lands");
        let refused = bob.submit(Edit::RemoveRow { table: nested, index: 1 }, 0).expect_err("the nested table changed with its parent");
        assert_eq!(refused.code, RefusalCode::Stale);
        bob.submit(Edit::RemoveRow { table: nested, index: 1 }, 1).expect("the rebuilt edit lands");
    }

    #[test]
    fn a_refused_tracked_insertion_hands_its_text_back() {
        let base = document(&["one", "two"]);
        let ids = IdMap::bind(&base, 0);
        let two = ids.id_at(1).expect("the second paragraph");
        let relay = MockRelay::new(base);
        let mut alice = relay.connect("alice");
        alice.join(Role::Editor, None).expect("alice joins");
        let mut bob = relay.connect("bob");
        bob.join(Role::Editor, None).expect("bob joins");

        alice.submit(Edit::RemoveParagraph { block: two }, 0).expect("the paragraph goes");
        let revision = Revision::new(RevisionKind::Insert, "bob", "2026-12-08T00:00:00Z");
        let refused = bob
            .submit(Edit::TrackInsert { block: two, at: 0, text: "typed".into(), revision: Box::new(revision) }, 0)
            .expect_err("the block is gone");
        assert_eq!(refused.code, RefusalCode::Gone);
        let recovered = bob.recovered();
        assert!(recovered.iter().any(|entry| entry.block == two && entry.text == "typed"), "the author gets the text it typed back");
    }

    #[test]
    fn the_first_commit_is_checked_against_the_etag_the_room_opened_at() {
        let cabinet = MockCabinet::new();
        let doc = document(&["one"]);
        let first = MockRelay::with_cabinet(doc.clone(), cabinet.clone());
        let second = MockRelay::with_cabinet(doc.clone(), cabinet.clone());
        let mut early = first.connect("early");
        early.join(Role::Owner, None).expect("the first room joins");
        let mut late = second.connect("late");
        late.join(Role::Owner, None).expect("the second room joins");

        late.commit(None).expect("the second room publishes first");
        let refused = early.commit(None).expect_err("the first room opened before that commit");
        assert_eq!(refused.code, CommitRefusalCode::Conflict, "the first commit is checked, not blind");
    }

    #[test]
    fn a_refused_join_leaves_the_previous_membership_alone() {
        let base = document(&["one"]);
        let ids = IdMap::bind(&base, 0);
        let one = ids.id_at(0).expect("an id");
        let relay = MockRelay::new(base);
        let mut alice = relay.connect_in("alice", "cabinet-a");
        alice.join(Role::Editor, None).expect("alice joins the first cabinet session");

        // A replacement handle for the same peer in another cabinet session is refused the lease.
        // The membership must not move to that session, or the original handle would lose a lease it
        // still holds.
        let mut replacement = relay.connect_in("alice", "cabinet-b");
        let refused = replacement.join(Role::Editor, None).expect_err("another session holds the lease");
        assert_eq!(refused.code, RefusalCode::Lease);
        assert_eq!(relay.roles().get("alice"), Some(&Role::Editor), "the refused handle joined nothing");
        alice.submit(Edit::InsertText { block: one, at: 0, text: "A".into() }, 0).expect("the original handle still holds the lease and writes");
    }

    #[test]
    fn a_takeover_rebinds_writes_to_the_new_handle() {
        let base = document(&["one"]);
        let ids = IdMap::bind(&base, 0);
        let one = ids.id_at(0).expect("an id");
        let relay = MockRelay::new(base);
        let mut first = relay.connect_in("alice", "cabinet-a");
        first.join(Role::Owner, None).expect("the first owner takes the lease");
        // An owner of another cabinet session takes the document; the peer name now belongs to the
        // replacement handle, and the original one must not keep writing through it.
        let mut second = relay.connect_in("alice", "cabinet-b");
        second.join(Role::Owner, None).expect("the replacement owner takes the lease");
        let refused = first.submit(Edit::InsertText { block: one, at: 0, text: "A".into() }, 0).expect_err("the old handle was rebound");
        assert_eq!(refused.code, RefusalCode::Lease);
        assert!(!first.lease().expect("the lease is named").held, "the old handle no longer holds the document");
        assert!(second.lease().expect("the lease is named").held, "the replacement holds it");
        second.submit(Edit::InsertText { block: one, at: 0, text: "B".into() }, 0).expect("the replacement writes");
    }

    #[test]
    fn a_retired_comment_comes_back_only_through_a_restore() {
        let base = document(&["hello"]);
        let seed = IdMap::bind(&base, 0);
        let block = seed.id_at(0).expect("the paragraph");
        let mut mint = IdMap::bind(&base, 1);
        let node = mint.allocate_many(1).expect("room for the comment paragraph").remove(0);
        let relay = MockRelay::new(base);
        let mut alice = relay.connect("alice");
        alice.join(Role::Owner, None).expect("alice joins");

        let comment = Comment { part: 1, author: "alice".into(), initials: "A".into(), date: "2026-12-13T00:00:00Z".into(), ..Comment::default() };
        let blocks = vec![wordcraft_doc::para_block(Paragraph::with_text("why?", CharProps::default()))];
        let anchors = vec![crate::edit::CommentAnchor { block, at: 0, end: false }, crate::edit::CommentAnchor { block, at: 5, end: true }];
        let insert = Edit::InsertComment {
            id: 0,
            comment: Box::new(comment.clone()),
            blocks: Box::new(blocks.clone()),
            ids: vec![node],
            anchors: anchors.clone(),
        };
        alice.submit(insert.clone(), 0).expect("alice comments");
        alice.submit(Edit::RemoveComment { id: 0, anchors: anchors.clone() }, 1).expect("alice removes it");

        // A fresh creation at the newest base still cannot take the retired id.
        let fresh = Edit::InsertComment {
            id: 0,
            comment: Box::new(Comment { author: "bob".into(), ..comment.clone() }),
            blocks: Box::new(blocks.clone()),
            ids: vec![mint.allocate_many(1).expect("room").remove(0)],
            anchors: anchors.clone(),
        };
        assert_eq!(alice.submit(fresh, 2).expect_err("the id is retired").code, RefusalCode::BadRequest);

        // The exact retired entry comes back through the explicit restore path.
        alice.submit(Edit::RestoreComment { edit: Box::new(insert) }, 2).expect("the inverse restores the exact retired comment");
        assert!(relay.document().expect("the relay document").comments.contains_key(&0));
    }

    #[test]
    fn a_table_replacement_built_before_a_paragraph_appeared_in_a_cell_is_stale() {
        let mut base = Document::new();
        base.body.clear();
        let mut table = Table::new(1, 1, 200.0);
        table.rows[0].cells[0] = Cell::with_text("cell");
        base.body.push(Arc::new(Block::Table(table.clone())));
        let ids = IdMap::bind(&base, 0);
        let table_id = ids.id_for(&[0]).expect("the table");
        let cell_paragraph = ids.id_for(&[0, 0, 0, 0]).expect("the cell's paragraph");
        let minted = node_ids(&ids, &[0], &table);
        let relay = MockRelay::new(base);
        let mut alice = relay.connect("alice");
        alice.join(Role::Editor, None).expect("alice joins");
        let mut bob = relay.connect("bob");
        bob.join(Role::Editor, None).expect("bob joins");

        // Bob adds a paragraph to the cell from version 0: the table's content the replacement
        // would copy no longer holds everything the room has.
        let paragraph = BlockId(crate::ids::GENERATED_BASE.saturating_add(50));
        bob.submit(Edit::InsertParagraph { story: StoryRef::Body, after: Some(cell_paragraph), id: paragraph, text: "new".into() }, 0)
            .expect("bob's paragraph lands in the cell");
        let refused = alice
            .submit(Edit::ReplaceTable { table: table_id, content: Box::new(table), ids: minted }, 0)
            .expect_err("the cell gained a paragraph after alice's base");
        assert_eq!(refused.code, RefusalCode::Stale);
        assert_eq!(relay.head(), 1, "nothing was sequenced from the older snapshot");
    }
}
