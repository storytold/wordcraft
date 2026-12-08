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
//! the five conformance cases exercise the adapter's ordering, role and recovery rules rather than
//! a transport.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard};

use wordcraft_doc::Document;

use crate::edit::{Edit, EditError, Scope, apply};
use crate::ids::{BlockId, IdMap};
use crate::seam::{Accepted, Delivery, Join, Peer, Recovered, Refusal, RefusalCode, Role, Session};

/// A relay two clients can join in one process.
#[derive(Clone, Debug)]
pub struct MockRelay {
    room: Arc<Mutex<Room>>,
}

impl MockRelay {
    /// Open a room on the document the relay is authoritative for.
    pub fn new(doc: Document) -> MockRelay {
        let ids = IdMap::bind(&doc, 0);
        MockRelay { room: Arc::new(Mutex::new(Room::new(doc, ids))) }
    }

    /// Attach a peer to the room. `join` on the returned handle is a separate step, so a test can
    /// model a client that is connected but has not asked for the session yet.
    pub fn connect(&self, peer: &str) -> MockClient {
        MockClient { room: Arc::clone(&self.room), peer: peer.to_owned(), role: Role::Viewer, replica: 0, started: false }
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

    /// The roles the room currently holds.
    pub fn roles(&self) -> BTreeMap<String, Role> {
        room(&self.room).map(|room| room.roles.clone()).unwrap_or_default()
    }
}

/// One peer's handle on a [`MockRelay`]. Cheap to drop and reconnect: the room keeps the identity.
#[derive(Debug)]
pub struct MockClient {
    room: Arc<Mutex<Room>>,
    peer: String,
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
        // number with it: a refused join would otherwise burn an identity for good.
        let replica = room.replica_of(&self.peer)?;
        room.roles.insert(self.peer.clone(), role);
        self.role = role;
        self.replica = replica;
        self.started = true;
        Ok(Join { version: room.head, replica, replay: room.journal_after(from), peers: room.peers() })
    }

    fn submit(&mut self, edit: Edit, base: u64) -> Result<Accepted, Refusal> {
        if !self.started {
            return Err(Refusal::new(RefusalCode::Resync, "the peer has not joined a session"));
        }
        let mut room = lock(&self.room)?;
        if !room.role_of(&self.peer).may_edit() {
            return Err(Refusal::new(RefusalCode::ReadOnly, "a viewer reads and does not write"));
        }
        room.submit(&self.peer, edit, base)
    }

    fn receive(&mut self, since: u64) -> Result<Vec<Delivery>, Refusal> {
        if since > lock(&self.room)?.head {
            return Err(Refusal::new(RefusalCode::Resync, "the peer is ahead of the relay"));
        }
        Ok(lock(&self.room)?.journal_after(since))
    }

    fn publish_presence(&mut self, at: Option<String>) -> Result<(), Refusal> {
        if !self.started {
            return Err(Refusal::new(RefusalCode::Resync, "the peer has not joined a session"));
        }
        lock(&self.room)?.presence.insert(self.peer.clone(), at);
        Ok(())
    }

    fn peers(&self) -> Vec<Peer> {
        lock(&self.room).map(|room| room.peers()).unwrap_or_default()
    }

    fn recovered(&mut self) -> Vec<Recovered> {
        lock(&self.room).map(|mut room| room.recovered.remove(&self.peer).unwrap_or_default()).unwrap_or_default()
    }
}

#[derive(Debug)]
struct Room {
    doc: Document,
    ids: IdMap,
    head: u64,
    journal: Vec<Delivery>,
    /// The version that last wrote each scope, for the stale rule: an edit built before it is
    /// refused rather than applied over a change it did not see. A scope is the paragraph a text,
    /// formatting or list edit names, or the table a positional row/column edit names.
    locks: BTreeMap<Scope, u64>,
    roles: BTreeMap<String, Role>,
    presence: BTreeMap<String, Option<String>>,
    replicas: BTreeMap<String, u8>,
    recovered: BTreeMap<String, Vec<Recovered>>,
}

impl Room {
    fn new(doc: Document, ids: IdMap) -> Room {
        Room {
            doc,
            ids,
            head: 0,
            journal: Vec::new(),
            locks: BTreeMap::new(),
            roles: BTreeMap::new(),
            presence: BTreeMap::new(),
            replicas: BTreeMap::new(),
            recovered: BTreeMap::new(),
        }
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

    fn peers(&self) -> Vec<Peer> {
        self.roles.iter().map(|(id, role)| Peer { id: id.clone(), role: *role, at: self.presence.get(id).cloned().flatten() }).collect()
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
        for scope in edit.scopes() {
            if let Some(version) = self.locks.get(&scope)
                && *version > base
            {
                return Err(Refusal::new(RefusalCode::Stale, format!("{scope:?} changed after version {base}")));
            }
        }
        match apply(&mut self.doc, &mut self.ids, &edit) {
            Ok(_) => {
                self.head = self.head.saturating_add(1);
                let version = self.head;
                for scope in edit.scopes() {
                    self.locks.insert(scope, version);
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
}

/// The block an edit names for its author, and the text it carried, when the edit has text.
///
/// A paragraph insertion that lost its anchor names the paragraph it meant to create: the id was
/// minted before the submission and the text is its author's, so the recovery list keeps both. An
/// insertion at the top of the body can only be refused for its id, which is not a lost block.
fn recoverable(edit: &Edit) -> Option<(BlockId, &str)> {
    match edit {
        Edit::InsertText { block, text, .. } => Some((*block, text.as_str())),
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
}
