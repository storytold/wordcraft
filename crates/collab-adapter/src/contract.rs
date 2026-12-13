//! The shared `craft-live` session contract over a [`DocSession`].
//!
//! RFC-0020's landing order puts the live-session contract in the shared layer. That crate now
//! exists — `craft-live` — and WordCraft pins it by the ADR-0016 §3 fork rule until
//! storytold/craft-libs#8139 lands. This module is the §1 delegation the increment plan owes: a
//! thin `craft_live::Session` that hands every submission to the replica below it, while the
//! document half ([`crate::edit`], [`crate::ids`], [`crate::session`]) and every inverse stay
//! exactly as they were.
//!
//! The forms do not line up one for one, so the seam stays the internal compatibility layer and
//! the contract sits above it:
//!
//! - `craft_live::Session` is a per-document backend (`join(document, request)` returns a session
//!   id and a replica). A [`DocSession`] is a joined replica. This wrapper is therefore created
//!   *after* the replica joined; `join` reports the session the replica already has.
//! - The contract's `Body::Command` carries opaque bytes, while the adapter's payload is its own
//!   [`Edit`]. No serialised form of [`Edit`] exists on this line, so the wrapper keeps the edit in
//!   its own queue and sends a token as the body. The relay never reads the payload; a real backend
//!   would carry the same token plus the app's encoding when the app gains one.
//! - The lock-free half is not opaque any more. A `Body::Crdt` is a [`crate::texts::TextUpdate`]:
//!   the wrapper decodes it into a [`craft_live::TextOp`], merges it through its
//!   [`crate::texts::TextStore`] (a `craft_live::Texts` replica), and only then asks the replica
//!   below to sequence the same bytes. A reader, including a late joiner, decodes the relay's
//!   journal the same way; the engine's merge is idempotent and commutative, so a repeated or
//!   reordered entry leaves the state where it was.
//! - The contract has no `receive`/tail call, no author on an entry and no commit or lease; those
//!   stay on [`crate::seam::Session`] and [`DocSession`]. `join` answers an empty tail because the
//!   replica has already applied what it was handed.
//! - Presence is a separate contract trait and stays with the app's panel for now; `leave` here
//!   only drops local scope locks.
//!
//! Refusals are mapped by name so a caller can tell the cases apart:
//! [`RefusalCode::ReadOnly`] becomes [`SessionError::ReadOnly`]; a lock the session does not hold
//! is [`SessionError::LockRequired`]; the rest (`Stale`, `Gone`, `Lease`, `Unsupported`,
//! `BadRequest`, `NoReplica`, `Resync`) becomes [`SessionError::Invalid`] with the adapter's code
//! and detail in words, because the contract has no counterpart for them yet.

use std::cell::RefCell;
use std::collections::BTreeMap;

use craft_live::{
    Body, DocumentId, Join, JoinRequest, Joined, Lock, Peer as LivePeer, PeerId, RelayId, ReplicaId, Role as LiveRole, Scope as LiveScope, Sequence,
    Session as LiveSession, SessionError, SessionId, TextId, TextOp,
};

use crate::edit::Edit;
use crate::seam::{Refusal, RefusalCode, Role};
use crate::session::DocSession;
use crate::texts::{TEXT_UPDATE_KIND, TextStore, TextUpdate, decode_text_update, encode_text_update};

/// The contract scope a convenience submission holds. A caller that already holds a scope of its
/// own submits a [`Body::Command`] directly.
pub const ADAPTER_SCOPE: &str = "wordcraft:edit";

/// The lease a convenience submission takes, in the wrapper's logical milliseconds.
const ADAPTER_LOCK_TTL_MS: u64 = 60_000;

/// What a participant may do, in the contract's vocabulary.
///
/// The adapter's `Owner` maps to the contract's `Edit`: owner policy (the cabinet commit) is
/// relay-side, and the contract keeps only the three roles every app shares. The contract's
/// `Comment` maps to `Editor` locally, because a commenter writes through the same document
/// primitives until a finer gate exists.
pub fn adapter_role(role: LiveRole) -> Role {
    match role {
        LiveRole::View => Role::Viewer,
        LiveRole::Comment | LiveRole::Edit => Role::Editor,
    }
}

/// The contract role for an adapter role. `Owner` and `Editor` both write; the difference stays in
/// the adapter's commit gate.
pub fn live_role(role: Role) -> LiveRole {
    match role {
        Role::Viewer => LiveRole::View,
        Role::Editor | Role::Owner => LiveRole::Edit,
    }
}

/// The contract role a request asks for, in the vocabulary [`live_role`] answers in: a `Comment`
/// writer is an `Edit` caller locally, so both name the same level.
fn requested_role(role: LiveRole) -> LiveRole {
    match role {
        LiveRole::Comment => LiveRole::Edit,
        other => other,
    }
}

struct LockRecord {
    session: SessionId,
    expires_at_ms: u64,
}

/// A [`DocSession`] presented as the shared `craft_live::Session` contract.
///
/// Every call delegates to the replica or to this wrapper's own lock table; the document, its ids
/// and the edits' inverses are untouched.
pub struct ContractSession {
    inner: RefCell<DocSession>,
    document: DocumentId,
    session: SessionId,
    relay: RelayId,
    locks: RefCell<BTreeMap<String, LockRecord>>,
    pending: RefCell<BTreeMap<u64, Edit>>,
    next_token: RefCell<u64>,
    clock_ms: RefCell<u64>,
    texts: TextStore,
    /// Journal entries [`ContractSession::sync_texts`] could not decode, in discovery order. An
    /// entry of a named journal is recorded once per journal and version — a reconnect replays the
    /// whole journal, and the same entry must not be reported again — while an unnamed transport
    /// cannot prove two deliveries are the same entry, so every failure is kept.
    text_errors: RefCell<Vec<(Option<String>, u64, String)>>,
}

impl ContractSession {
    /// Put a joined replica behind the contract for `document`.
    pub fn new(inner: DocSession, document: impl Into<DocumentId>) -> ContractSession {
        let document = document.into();
        let session = SessionId::new(inner.peer());
        let relay = RelayId::new(format!("relay:{document}"));
        let texts = TextStore::new(document.clone());
        ContractSession {
            inner: RefCell::new(inner),
            document,
            session,
            relay,
            locks: RefCell::new(BTreeMap::new()),
            pending: RefCell::new(BTreeMap::new()),
            next_token: RefCell::new(0),
            clock_ms: RefCell::new(0),
            texts,
            text_errors: RefCell::new(Vec::new()),
        }
    }

    /// The document this handle is bound to.
    pub fn document(&self) -> &DocumentId {
        &self.document
    }

    /// The session id the contract reports; it is the replica's peer name.
    pub fn session_id(&self) -> &SessionId {
        &self.session
    }

    /// Borrow the replica, for a sync or a read the contract does not express.
    pub fn with_session<R>(&self, f: impl FnOnce(&mut DocSession) -> R) -> R {
        f(&mut self.inner.borrow_mut())
    }

    /// Give the replica back, for a caller that wants the seam handle again.
    pub fn into_inner(self) -> DocSession {
        self.inner.into_inner()
    }

    /// Move the wrapper's logical clock, so a test can let a lock expire.
    pub fn advance_ms(&self, ms: u64) {
        let mut clock = self.clock_ms.borrow_mut();
        *clock = clock.saturating_add(ms);
    }

    /// Submit one edit through the contract, holding [`ADAPTER_SCOPE`] for the call.
    ///
    /// This is the ordinary path: the edit is queued as the opaque body's payload, the contract
    /// sequences it, and the replica below applies it. A caller that already holds a scope calls
    /// [`LiveSession::submit`] with its own [`Body::Command`].
    pub fn submit_edit(&self, edit: Edit) -> Result<Sequence, SessionError> {
        let scope = LiveScope::new(ADAPTER_SCOPE);
        self.acquire(&self.document, &self.session, &scope, ADAPTER_LOCK_TTL_MS)?;
        let body = self.queue(edit, &scope);
        LiveSession::submit(self, &self.document, &self.session, body)
    }

    /// The replica's `craft_live::Texts` boundary, for a caller that reads a text directly.
    pub fn texts(&self) -> &TextStore {
        &self.texts
    }

    /// Create `text` on this replica, if it does not exist yet, and return its state.
    pub fn create_text(&self, text: &TextId) -> craft_live::TextState {
        self.texts.ensure_text(text)
    }

    /// The reading of `text` on this replica, if it has been created.
    pub fn text(&self, text: &TextId) -> Option<String> {
        self.texts.read(text)
    }

    /// A copy of the state of `text` on this replica, if it has been created.
    pub fn text_state(&self, text: &TextId) -> Option<craft_live::TextState> {
        self.texts.snapshot(text)
    }

    /// Submit one [`TextOp`] through the contract: a lock-free `Body::Crdt` carrying the entry the
    /// relay's CRDT journal stores. The local [`TextStore`] merges it as the submission lands.
    pub fn submit_text(&self, text: &TextId, op: TextOp) -> Result<Sequence, SessionError> {
        let payload = encode_text_update(&TextUpdate { text: text.clone(), op });
        LiveSession::submit(self, &self.document, &self.session, Body::Crdt { kind: TEXT_UPDATE_KIND.to_owned(), payload })
    }

    /// Take the CRDT journal this replica has not merged yet, decode every entry into a
    /// [`TextUpdate`] and merge it. A repeated call hands over nothing new; a reconnect replays the
    /// whole journal, which is safe because the merge is idempotent and commutative.
    ///
    /// An entry that does not decode — one a peer wrote with another version of the app — is
    /// reported through [`ContractSession::text_errors`] and skipped, never fatal for the batch:
    /// the valid entries after it still merge, so a journal that holds one incompatible entry
    /// cannot hide an acknowledged text operation from every later sync.
    pub fn sync_texts(&self) -> Result<Vec<crate::seam::CrdtDelivery>, SessionError> {
        let deliveries = self.with_session(|inner| inner.sync_crdt()).map_err(map_refusal)?;
        // The journal identity, not the document, names the entry: a reconnect to the same room
        // replays the same positions, while a replacement relay starts its own journal.
        let journal = self.with_session(|inner| inner.journal_id());
        for delivery in &deliveries {
            if let Err(error) = self.texts.ingest(&delivery.update) {
                let mut errors = self.text_errors.borrow_mut();
                // A named journal identifies the entry; a reconnect to the same one must not report
                // it twice. Without a name two deliveries are indistinguishable, so both are kept.
                let seen = journal.as_ref().is_some_and(|journal| {
                    errors.iter().any(|(recorded, version, _)| recorded.as_ref() == Some(journal) && *version == delivery.version)
                });
                if !seen {
                    errors.push((journal.clone(), delivery.version, error.to_string()));
                }
            }
        }
        Ok(deliveries)
    }

    /// The journal entries [`ContractSession::sync_texts`] could not decode, oldest first: the
    /// version and why. They are skipped rather than retried, and no later entry is withheld
    /// because of them. A reconnect to the same journal replays the whole of it, but each entry is
    /// reported once.
    pub fn text_errors(&self) -> Vec<(u64, String)> {
        self.text_errors.borrow().iter().map(|(_, version, error)| (*version, error.clone())).collect()
    }

    fn queue(&self, edit: Edit, scope: &LiveScope) -> Body {
        let token = {
            let mut next = self.next_token.borrow_mut();
            let token = *next;
            *next += 1;
            token
        };
        self.pending.borrow_mut().insert(token, edit);
        Body::Command { scope: scope.clone(), payload: token.to_le_bytes().to_vec() }
    }

    fn take(&self, payload: &[u8]) -> Result<Edit, SessionError> {
        let token = payload
            .try_into()
            .map(u64::from_le_bytes)
            .map_err(|_| SessionError::Invalid("the body does not carry a WordCraft edit token".to_owned()))?;
        self.pending.borrow_mut().remove(&token).ok_or_else(|| SessionError::Invalid("the body names no queued WordCraft edit".to_owned()))
    }

    fn purge_locks(&self) {
        let now = *self.clock_ms.borrow();
        self.locks.borrow_mut().retain(|_, lock| lock.expires_at_ms > now);
    }

    fn check(&self, document: &DocumentId, session: &SessionId) -> Result<(), SessionError> {
        if document != &self.document {
            return Err(SessionError::Invalid("this handle is bound to another document".to_owned()));
        }
        if session != &self.session {
            return Err(SessionError::UnknownSession);
        }
        Ok(())
    }

    fn locks(&self) -> Vec<Lock> {
        self.purge_locks();
        let now = *self.clock_ms.borrow();
        let mut locks: Vec<Lock> = self
            .locks
            .borrow()
            .iter()
            .filter(|(_, lock)| lock.session == self.session)
            .map(|(scope, lock)| Lock {
                scope: LiveScope::new(scope.clone()),
                session: lock.session.clone(),
                expires_in_ms: lock.expires_at_ms.saturating_sub(now),
            })
            .collect();
        locks.sort_by(|left, right| left.scope.cmp(&right.scope));
        locks
    }
}

fn map_refusal(refusal: Refusal) -> SessionError {
    match refusal.code {
        RefusalCode::ReadOnly => SessionError::ReadOnly,
        RefusalCode::Lease => SessionError::Invalid(format!("lease: {}", refusal.detail)),
        RefusalCode::Stale => SessionError::Invalid(format!("stale: {}", refusal.detail)),
        RefusalCode::Gone => SessionError::Invalid(format!("gone: {}", refusal.detail)),
        RefusalCode::Unsupported => SessionError::Invalid(format!("unsupported: {}", refusal.detail)),
        RefusalCode::BadRequest => SessionError::Invalid(format!("bad request: {}", refusal.detail)),
        RefusalCode::NoReplica => SessionError::Invalid(format!("no replica: {}", refusal.detail)),
        RefusalCode::Resync => SessionError::Invalid(format!("resync: {}", refusal.detail)),
    }
}

impl LiveSession for ContractSession {
    fn join(&self, document: &DocumentId, request: &JoinRequest) -> Result<Joined, SessionError> {
        self.check(document, &self.session)?;
        let role = self.with_session(|session| session.role());
        // The replica keeps the role the relay granted; the request may name the same level in the
        // contract's vocabulary. An `Owner` replica is `Edit` through the contract, so an `Edit`
        // request is exactly its level — comparing the internal `Role` instead would refuse it.
        if requested_role(request.role) != live_role(role) {
            return Err(SessionError::Invalid(format!("the replica joined as {role:?}; the contract asked for {:?}", requested_role(request.role))));
        }
        let (version, replica, display) = self.with_session(|session| (session.version(), session.ids.replica(), session.peer().to_owned()));
        let resumed = matches!(request.resume, Join::After(_) | Join::Session(_));
        Ok(Joined {
            session: self.session.clone(),
            peer: LivePeer {
                id: PeerId::new(self.session.as_str()),
                display: if request.display.is_empty() { display } else { request.display.clone() },
                role: live_role(role),
                at: None,
            },
            relay: self.relay.clone(),
            sequence: Sequence(version),
            replica: ReplicaId(u64::from(replica)),
            resumed,
            tail: Vec::new(),
            locks: self.locks(),
        })
    }

    fn acquire(&self, document: &DocumentId, session: &SessionId, scope: &LiveScope, ttl_ms: u64) -> Result<Lock, SessionError> {
        self.check(document, session)?;
        self.purge_locks();
        let now = *self.clock_ms.borrow();
        let mut locks = self.locks.borrow_mut();
        if let Some(lock) = locks.get(scope.as_str())
            && lock.session != *session
        {
            return Err(SessionError::Locked { scope: scope.clone(), holder: PeerId::new(lock.session.as_str()) });
        }
        locks.insert(scope.as_str().to_owned(), LockRecord { session: session.clone(), expires_at_ms: now.saturating_add(ttl_ms) });
        Ok(Lock { scope: scope.clone(), session: session.clone(), expires_in_ms: ttl_ms })
    }

    fn refresh(&self, document: &DocumentId, session: &SessionId, scope: &LiveScope, ttl_ms: u64) -> Result<Lock, SessionError> {
        self.check(document, session)?;
        self.purge_locks();
        let now = *self.clock_ms.borrow();
        let mut locks = self.locks.borrow_mut();
        match locks.get(scope.as_str()) {
            Some(lock) if lock.session == *session => {}
            Some(lock) => return Err(SessionError::Locked { scope: scope.clone(), holder: PeerId::new(lock.session.as_str()) }),
            None => return Err(SessionError::LockRequired(scope.clone())),
        }
        locks.insert(scope.as_str().to_owned(), LockRecord { session: session.clone(), expires_at_ms: now.saturating_add(ttl_ms) });
        Ok(Lock { scope: scope.clone(), session: session.clone(), expires_in_ms: ttl_ms })
    }

    fn release(&self, document: &DocumentId, session: &SessionId, scope: &LiveScope) -> Result<(), SessionError> {
        self.check(document, session)?;
        self.purge_locks();
        let mut locks = self.locks.borrow_mut();
        if let Some(lock) = locks.get(scope.as_str())
            && lock.session != *session
        {
            return Err(SessionError::Locked { scope: scope.clone(), holder: PeerId::new(lock.session.as_str()) });
        }
        locks.remove(scope.as_str());
        Ok(())
    }

    fn submit(&self, document: &DocumentId, session: &SessionId, body: Body) -> Result<Sequence, SessionError> {
        self.check(document, session)?;
        let role = self.with_session(|inner| inner.role());
        if !role.may_edit() {
            return Err(SessionError::ReadOnly);
        }
        match body {
            Body::Command { scope, payload } => {
                self.purge_locks();
                let held = self.locks.borrow().get(scope.as_str()).map(|lock| lock.session.clone());
                match held {
                    Some(holder) if holder == *session => {}
                    Some(holder) => return Err(SessionError::Locked { scope: scope.clone(), holder: PeerId::new(holder.as_str()) }),
                    None => return Err(SessionError::LockRequired(scope)),
                }
                let edit = self.take(&payload)?;
                let version = self.with_session(|inner| inner.submit(edit)).map_err(map_refusal)?;
                Ok(Sequence(version))
            }
            Body::Crdt { payload, .. } => {
                // The payload is an app entry, not opaque bytes: decode it before sequencing so a
                // malformed body is refused without a journal position, then merge the same entry
                // the relay will hand every other replica.
                let update = decode_text_update(&payload)
                    .map_err(|error| SessionError::Invalid(format!("the crdt body does not decode into a text op: {error}")))?;
                let version = self.with_session(|inner| inner.submit_crdt(payload)).map_err(map_refusal)?;
                self.texts.merge(&update);
                Ok(Sequence(version))
            }
            Body::Frame(_) => Err(SessionError::Invalid("the adapter carries no opaque frames".to_owned())),
        }
    }

    fn leave(&self, document: &DocumentId, session: &SessionId) -> Result<(), SessionError> {
        self.check(document, session)?;
        self.locks.borrow_mut().retain(|_, lock| lock.session != *session);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{ContractSession, adapter_role, live_role};
    use crate::edit::Edit;
    use crate::relay::MockRelay;
    use crate::seam::{Role, Session as _};
    use crate::session::DocSession;
    use craft_live::{
        Body, DocumentId, ElementId, Join, JoinRequest, ReplicaId, Role as LiveRole, Scope as LiveScope, Session as LiveSession, SessionError,
        TextId, TextOp,
    };
    use wordcraft_doc::props::CharProps;
    use wordcraft_doc::{Block, Document, Paragraph};

    fn document(text: &str) -> Document {
        let mut doc = Document::new();
        doc.body.clear();
        doc.body.push(std::sync::Arc::new(Block::Para(Paragraph::with_text(text, CharProps::default()))));
        doc
    }

    fn replica(peer: &str, role: Role) -> DocSession {
        let base = document("hello");
        let relay = MockRelay::new(base.clone());
        let client = relay.connect(peer);
        DocSession::attach(peer, role, base, Box::new(client)).expect("the replica joins")
    }

    #[test]
    fn roles_map_both_ways() {
        assert_eq!(adapter_role(LiveRole::View), Role::Viewer);
        assert_eq!(adapter_role(LiveRole::Comment), Role::Editor);
        assert_eq!(adapter_role(LiveRole::Edit), Role::Editor);
        assert_eq!(live_role(Role::Viewer), LiveRole::View);
        assert_eq!(live_role(Role::Editor), LiveRole::Edit);
        assert_eq!(live_role(Role::Owner), LiveRole::Edit);
    }

    #[test]
    fn join_reports_the_replica_it_wraps() {
        let contract = ContractSession::new(replica("ann", Role::Editor), "doc");
        let joined = contract
            .join(&DocumentId::new("doc"), &JoinRequest { display: "ann".into(), role: LiveRole::Edit, resume: Join::After(craft_live::Sequence(0)) })
            .expect("the replica joined");
        assert_eq!(joined.session, *contract.session_id());
        assert_eq!(joined.peer.role, LiveRole::Edit);
        assert!(joined.resumed, "an after-join asks for the tail");
        assert!(joined.tail.is_empty(), "the replica already applied what it was handed");
        assert_eq!(joined.replica, craft_live::ReplicaId(0));
    }

    #[test]
    fn a_command_without_its_scope_is_refused() {
        let contract = ContractSession::new(replica("ann", Role::Editor), "doc");
        let refused = contract
            .submit(
                &DocumentId::new("doc"),
                contract.session_id(),
                Body::Command { scope: LiveScope::new("wordcraft:edit"), payload: 0u64.to_le_bytes().to_vec() },
            )
            .expect_err("the scope is not held");
        assert_eq!(refused, SessionError::LockRequired(LiveScope::new("wordcraft:edit")));
    }

    #[test]
    fn a_viewer_is_read_only_through_the_contract() {
        let contract = ContractSession::new(replica("vic", Role::Viewer), "doc");
        let scope = LiveScope::new("wordcraft:edit");
        contract.acquire(&DocumentId::new("doc"), contract.session_id(), &scope, 1000).expect("a viewer may hold a scope");
        let refused = contract
            .submit(&DocumentId::new("doc"), contract.session_id(), Body::Command { scope, payload: 0u64.to_le_bytes().to_vec() })
            .expect_err("a viewer does not write");
        assert_eq!(refused, SessionError::ReadOnly);
    }

    #[test]
    fn a_queued_edit_reaches_the_document_through_the_contract() {
        let contract = ContractSession::new(replica("ann", Role::Editor), "doc");
        let block = contract.with_session(|session| session.ids.id_at(0)).expect("the paragraph");
        contract.submit_edit(Edit::InsertText { block, at: 5, text: " world".into() }).expect("the contract sequences the edit");
        assert_eq!(contract.with_session(|session| session.text()), "hello world");
        assert_eq!(contract.with_session(|session| session.version()), 1);
    }

    #[test]
    fn a_crdt_body_reaches_the_replica_journal_without_touching_the_edit_head() {
        let contract = ContractSession::new(replica("ann", Role::Editor), "doc");
        let document = DocumentId::new("doc");
        let text = TextId::new("body:0");
        let op = TextOp::Insert { id: ElementId { replica: ReplicaId(1), counter: 0 }, after: None, text: 'a' };
        let payload = crate::texts::encode_text_update(&crate::texts::TextUpdate { text: text.clone(), op });
        let sequence = contract
            .submit(&document, contract.session_id(), Body::Crdt { kind: crate::texts::TEXT_UPDATE_KIND.into(), payload })
            .expect("the contract carries the shared layer's text entry");
        assert_eq!(sequence, craft_live::Sequence(1));
        assert_eq!(contract.with_session(|session| session.version()), 0, "a crdt update does not move the edit head");
        assert_eq!(contract.text(&text).as_deref(), Some("a"), "the adapter merged the entry into its Texts replica");
    }

    #[test]
    fn a_malformed_crdt_body_is_refused_before_it_is_journalled() {
        let contract = ContractSession::new(replica("ann", Role::Editor), "doc");
        let refused = contract
            .submit(&DocumentId::new("doc"), contract.session_id(), Body::Crdt { kind: "wordcraft:text-op".into(), payload: vec![1, 2, 3] })
            .expect_err("the bytes are not a text entry");
        assert!(matches!(refused, SessionError::Invalid(_)));
        assert_eq!(contract.with_session(|session| session.crdt_version()), 0, "nothing reached the journal");
    }

    #[test]
    fn a_viewer_cannot_submit_a_crdt_body() {
        let contract = ContractSession::new(replica("vic", Role::Viewer), "doc");
        let text = TextId::new("body:0");
        let op = TextOp::Insert { id: ElementId { replica: ReplicaId(1), counter: 0 }, after: None, text: 'a' };
        let payload = crate::texts::encode_text_update(&crate::texts::TextUpdate { text, op });
        let refused = contract
            .submit(&DocumentId::new("doc"), contract.session_id(), Body::Crdt { kind: crate::texts::TEXT_UPDATE_KIND.into(), payload })
            .expect_err("a viewer does not write");
        assert_eq!(refused, SessionError::ReadOnly);
    }

    #[test]
    fn advancing_the_clock_lets_a_lock_expire() {
        let contract = ContractSession::new(replica("ann", Role::Editor), "doc");
        let document = DocumentId::new("doc");
        let scope = LiveScope::new("wordcraft:edit");
        contract.acquire(&document, contract.session_id(), &scope, 1000).expect("ann takes the scope");
        assert_eq!(contract.locks().len(), 1, "the lock is held before the clock moves");
        contract.advance_ms(1001);
        assert!(contract.locks().is_empty(), "the clock advanced instead of panicking, and the lock expired");
    }

    #[test]
    fn an_owner_replica_joins_through_the_contract_as_edit() {
        let contract = ContractSession::new(replica("own", Role::Owner), "doc");
        let request = |role| JoinRequest { display: "own".into(), role, resume: Join::After(craft_live::Sequence(0)) };
        let joined = contract.join(&DocumentId::new("doc"), &request(LiveRole::Edit)).expect("an owner replica is a writer");
        assert_eq!(joined.peer.role, LiveRole::Edit, "the contract sees the owner as an editor");
        contract.join(&DocumentId::new("doc"), &request(LiveRole::Comment)).expect("a commenter writes through the same gate locally");

        let viewer = ContractSession::new(replica("vic", Role::Viewer), "doc");
        assert!(
            viewer.join(&DocumentId::new("doc"), &request(LiveRole::Edit)).is_err(),
            "a viewer replica is not an editor, whatever the request says"
        );
    }

    #[test]
    fn an_incompatible_journal_entry_does_not_hide_the_text_after_it() {
        let base = document("hello");
        let relay = MockRelay::new(base.clone());
        let attach = |peer: &str| {
            let client = relay.connect(peer);
            ContractSession::new(DocSession::attach(peer, Role::Editor, base.clone(), Box::new(client)).expect("the replica joins"), "doc")
        };
        let ann = attach("ann");
        let bob = attach("bob");
        // An entry a peer wrote with another version of the app: four bytes that declare seven
        // text-id bytes and carry none.
        ann.with_session(|session| session.submit_crdt(vec![7, 0, 0, 0])).expect("the opaque entry is sequenced");
        let text = TextId::new("body:0");
        ann.submit_text(&text, TextOp::Insert { id: ElementId { replica: ReplicaId(1), counter: 0 }, after: None, text: 'a' })
            .expect("the valid insert is sequenced after it");

        bob.create_text(&text);
        let delivered = bob.sync_texts().expect("the journal is taken, the batch is not fatal");
        assert_eq!(delivered.len(), 2);
        assert_eq!(bob.text(&text).as_deref(), Some("a"), "the valid insert after the incompatible entry still merges");
        let errors = bob.text_errors();
        assert_eq!(errors.len(), 1, "the skipped entry is reported");
        assert_eq!(errors[0].0, 1, "and named by its version");
        assert!(bob.text_errors().len() == 1, "a second read does not duplicate the report");
    }

    #[test]
    fn a_replayed_incompatible_entry_is_reported_once_across_reconnects() {
        let base = document("hello");
        let relay = MockRelay::new(base.clone());
        let attach = |peer: &str| {
            let client = relay.connect(peer);
            ContractSession::new(DocSession::attach(peer, Role::Editor, base.clone(), Box::new(client)).expect("the replica joins"), "doc")
        };
        let ann = attach("ann");
        let bob = attach("bob");
        ann.with_session(|session| session.submit_crdt(vec![7, 0, 0, 0])).expect("the incompatible entry is sequenced");
        let text = TextId::new("body:0");
        bob.create_text(&text);
        bob.sync_texts().expect("the journal is taken");
        assert_eq!(bob.text_errors().len(), 1, "the skipped entry is reported");

        bob.with_session(|session| session.reconnect(Box::new(relay.connect("bob"))).expect("the replica rejoins"));
        let replay = bob.sync_texts().expect("the reconnect replays the whole journal");
        assert!(!replay.is_empty(), "the reconnect did replay the entry");
        assert_eq!(bob.text_errors().len(), 1, "the same journal entry is not reported a second time");
    }

    #[test]
    fn a_replacement_journal_reports_its_own_entry_at_the_same_version() {
        let base = document("hello");
        let first = MockRelay::new(base.clone());
        let bob = ContractSession::new(
            DocSession::attach("bob", Role::Editor, base.clone(), Box::new(first.connect("bob"))).expect("the replica joins"),
            "doc",
        );
        let text = TextId::new("body:0");
        bob.create_text(&text);
        bob.with_session(|session| session.submit_crdt(vec![7, 0, 0, 0])).expect("the first journal holds an incompatible entry");
        bob.sync_texts().expect("the first journal is taken");
        assert_eq!(bob.text_errors().len(), 1, "the first journal's entry is reported");

        // A replacement relay starts a journal of its own at version 1.
        let second = MockRelay::new(base.clone());
        let mut writer = second.connect("ann");
        writer.join(Role::Editor, None).expect("the writer joins the replacement");
        writer.submit_crdt(vec![9, 0, 0, 0]).expect("the replacement journal holds its own entry");
        bob.with_session(|session| session.reconnect(Box::new(second.connect("bob"))).expect("the replica rejoins the replacement"));
        let delivered = bob.sync_texts().expect("the replacement journal is taken");
        assert!(!delivered.is_empty(), "the replacement journal was replayed");
        assert_eq!(bob.text_errors().len(), 2, "the replacement journal's own version 1 is reported too");
    }
}
