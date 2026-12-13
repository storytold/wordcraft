//! The session seam: what the adapter needs from a live session, and nothing more.
//!
//! RFC-0020 makes the shared layer's trait the only interface an application may depend on. That
//! contract (its landing order puts it beside `craft-cloud`) does not exist yet, so this module
//! declares the seam the app writes against and that a backend implements. It speaks the RFC's
//! vocabulary — a join sequence, ordered submission, an acknowledgment that means "sequenced", a
//! refusal that says why, presence latest-wins per peer — and it carries no envelope, no message
//! kind and no encoding: the payload is the application's own [`Edit`]. A backend may put anything
//! it likes on the wire; the app never sees it.
//!
//! It also carries the cabinet's side of the session: [`Session::commit`] publishes the room's
//! `.docx` and answers with the cabinet's version and etag, refusing a stale etag with the room's
//! bytes as a copy, and [`Session::lease`] names the cabinet session that may write and commit.
//! Neither is the wire: the room builds the file and holds the lease, the app asks and shows.
//!
//! [`Session::submit_crdt`] and [`Session::crdt_updates`] are the lock-free `crdt.*` half: the
//! shared layer's updates cross the seam as opaque bytes, are sequenced into a journal of their own
//! and are never refused `Stale`. The adapter neither parses nor encodes them; when `Texts` lands it
//! supplies both the payload and the merge, and this seam still names no wire type of its own.
//!
//! When the shared contract lands, its trait replaces [`Session`] and a thin `impl` delegates to
//! the backend below it. The document half ([`crate::edit`], [`crate::ids`], [`crate::session`])
//! does not change, which is the point of doing the seam first.

use crate::edit::Edit;
use crate::ids::BlockId;

/// What a peer may do in a session. The relay grants it (it comes from a token in a deployment)
/// and the adapter gates on it as well, so a viewer is refused even before a submission leaves the
/// process.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    /// Reads and shows presence, changes nothing.
    Viewer,
    /// Edits.
    Editor,
    /// Edits and owns the document; the cabinet commit is the owner's (or the cabinet's) act.
    Owner,
}

impl Role {
    /// Whether the role may submit an edit.
    pub fn may_edit(self) -> bool {
        !matches!(self, Role::Viewer)
    }

    /// Whether the role may commit the document to the cabinet. An editor writes but does not
    /// commit; the file is the owner's (or the cabinet's) act.
    pub fn may_commit(self) -> bool {
        matches!(self, Role::Owner)
    }
}

/// Somebody else in the document right now.
///
/// Ephemeral and latest-wins: the position replaces the previous one from the same peer, is never
/// journalled and never enters the document.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Peer {
    /// The session's own identifier, stable while it is connected.
    pub id: String,
    pub role: Role,
    /// Where they are working, when the session says. A word processor knows the paragraph.
    pub at: Option<String>,
}

/// Why a submission was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RefusalCode {
    /// The peer's role does not allow the edit.
    ReadOnly,
    /// Another cabinet session holds the document's lease: it may read and show presence, but a
    /// writer of a session that does not hold the lease is refused until the lease goes silent.
    Lease,
    /// The submission was built on a version behind a change of the same paragraph: retry after
    /// syncing. Nothing was sequenced.
    Stale,
    /// The block is gone: a structural edit sequenced first removed it. The text comes back to its
    /// author through [`Recovered`].
    Gone,
    /// The edit addresses something the adapter does not model.
    Unsupported,
    /// The edit is malformed for its kind (an offset inside a character, a removal of the last
    /// paragraph, an id already in use).
    BadRequest,
    /// The session has no replica number left to give the peer. Nothing was joined: a replica
    /// identity is granted, never borrowed, so a peer is refused rather than sharing a slice.
    NoReplica,
    /// A replica cannot be brought up to date from the journal it asked for; it must resync from
    /// the document.
    Resync,
}

/// A refusal with the reason in words, suitable for the panel and the log.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refusal {
    pub code: RefusalCode,
    pub detail: String,
}

impl Refusal {
    pub fn new(code: RefusalCode, detail: impl Into<String>) -> Refusal {
        Refusal { code, detail: detail.into() }
    }
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:?}: {}", self.code, self.detail)
    }
}

/// The relay's answer to an accepted submission.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Accepted {
    /// The sequence number the operation was given. It is durable once the relay has answered
    /// with it (RFC-0020, mixed editing and recovery, guarantee 2).
    pub version: u64,
}

/// An operation the relay sequenced, in the order every replica applies it.
#[derive(Clone, Debug, PartialEq)]
pub struct Delivery {
    pub version: u64,
    /// The peer whose submission it was. The relay supplies it; a submission never names its
    /// author.
    pub author: String,
    pub edit: Edit,
}

/// A CRDT update the relay sequenced, in the order it accepted it.
///
/// The `update` bytes are the shared layer's (`Texts` in `craft-libs#345`), not this crate's: the
/// adapter carries them and never decodes them, so there is no message kind, envelope or encoding
/// of ours here. A CRDT update commutes with every other update of its document, so this journal
/// is a catch-up aid, not an ordering rule: applying its entries in another order, or twice, has
/// the same merged state (the conformance case asserts it).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CrdtDelivery {
    /// The position in the CRDT journal, independent of the edit sequence in [`Delivery`]: a
    /// text update does not move the structural counter and a structural edit does not move this.
    pub version: u64,
    /// The peer whose submission it was. The relay supplies it; a submission never names its
    /// author.
    pub author: String,
    /// The shared layer's opaque update.
    pub update: Vec<u8>,
}

/// The state a joining peer receives.
#[derive(Clone, Debug, PartialEq)]
pub struct Join {
    /// The relay's sequence state. A joiner reconciles with the persistent counter, never with a
    /// fresh zero (RFC-0020, constraint 2).
    pub version: u64,
    /// The identity space the relay granted this peer for the blocks it creates (constraint 3).
    pub replica: u8,
    /// The operations after the `since` the peer asked for, in order.
    pub replay: Vec<Delivery>,
    /// The CRDT journal's state at the join.
    pub crdt_version: u64,
    /// Every CRDT update the relay holds, oldest first. A joiner may apply them all in any order
    /// and more than once: the shared layer's merge is idempotent and commutative, and replaying
    /// the whole journal never changes a state it already has.
    pub crdt_replay: Vec<CrdtDelivery>,
    /// Who is in the document now.
    pub peers: Vec<Peer>,
}

/// Text an acknowledged structural edit orphaned, handed back to the peer that typed it.
///
/// RFC-0020's first recovery guarantee: the structural edit wins visibility, every replica drops
/// the text the same way, and the author keeps a recoverable copy — somebody's typing never just
/// disappears.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Recovered {
    pub block: BlockId,
    pub text: String,
    /// What removed the scope, in words for the panel.
    pub detail: String,
}

/// The cabinet's copy of an accepted commit.
///
/// The numbers are the cabinet's, not the room's: `version` is the file version it created and
/// `etag` is what the next commit must send as its expected version.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Committed {
    /// The cabinet's file version.
    pub version: u64,
    /// The value the next commit must send as `expected`.
    pub etag: String,
}

/// Why the cabinet did not take the room's file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CommitRefusalCode {
    /// `409`: the cabinet holds a file version this session did not see (edited outside the
    /// session). Nothing is overwritten; the room's bytes come back as the copy the owner may save.
    Conflict,
    /// The role may write but not commit (an editor), or may do neither (a viewer).
    ReadOnly,
    /// Another cabinet session holds the document's lease.
    Lease,
    /// The callback was not authenticated (`401`/`403`); retrying cannot help.
    Unauthorized,
    /// The cabinet refused the body (`413`).
    TooLarge,
    /// The cabinet or the network failed; the next commit may retry with the same expected etag.
    Unavailable,
    /// Any other answer.
    Refused,
}

/// A refused commit, with the room's file when the cabinet's answer offers it as a copy.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommitRefusal {
    pub code: CommitRefusalCode,
    pub detail: String,
    /// The room's `.docx` at the refused commit, on a `409` only: saving it writes a copy and
    /// never touches the cabinet's version.
    pub copy: Option<Vec<u8>>,
}

impl CommitRefusal {
    pub fn new(code: CommitRefusalCode, detail: impl Into<String>) -> CommitRefusal {
        CommitRefusal { code, detail: detail.into(), copy: None }
    }

    /// A `409` with the bytes the owner may save as a copy.
    pub fn conflict(detail: impl Into<String>, copy: Vec<u8>) -> CommitRefusal {
        CommitRefusal { code: CommitRefusalCode::Conflict, detail: detail.into(), copy: Some(copy) }
    }
}

impl std::fmt::Display for CommitRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:?}: {}", self.code, self.detail)
    }
}

/// The document's edit lease: one cabinet session at a time may write and commit.
///
/// A session that does not hold it may read and show presence; its writers are refused
/// [`RefusalCode::Lease`] until the holder has been silent for the lease's TTL (ADR WC-0008).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Lease {
    /// The cabinet session that holds the document.
    pub session: String,
    /// Whether the peer this handle speaks for belongs to that session.
    pub held: bool,
}

/// The live session, as the adapter uses it.
///
/// Every method is synchronous: an implementation backed by a socket keeps its own queue and
/// answers from it, the way the collaboration branch's client does. The adapter never waits on a
/// network inside a layout pass.
pub trait Session {
    /// Join (or rejoin) the session at `role`, asking for the operations after `since`.
    ///
    /// `since = None` joins from the document; `Some(version)` is a reconnect that replays only
    /// what it missed. A relay that cannot serve the requested point refuses
    /// [`RefusalCode::Resync`]: the peer starts again from the document rather than from an
    /// incomplete tail.
    fn join(&mut self, role: Role, since: Option<u64>) -> Result<Join, Refusal>;

    /// Submit an edit built on `base`, the version the peer had applied.
    ///
    /// An `Ok` means the relay sequenced it against the persistent counter; it does not mean the
    /// peer has applied it yet — that is [`Session::receive`].
    fn submit(&mut self, edit: Edit, base: u64) -> Result<Accepted, Refusal>;

    /// The sequenced operations after `since`, oldest first.
    fn receive(&mut self, since: u64) -> Result<Vec<Delivery>, Refusal>;

    /// Submit a CRDT update from the shared layer.
    ///
    /// This is the lock-free half of the contract: the update names no scope, carries no `base`
    /// and is never refused [`RefusalCode::Stale`], because a CRDT update commutes with the edits
    /// and updates around it. The relay sequences it into its own journal and answers the version
    /// it was given; applying it (and every other update) is the shared layer's job.
    ///
    /// The bytes are opaque here. The adapter does not define their format; `craft-crdt` does, and
    /// until it lands the seam carries whatever its replacement hands over. A viewer is refused
    /// [`RefusalCode::ReadOnly`] and a writer of a session without the lease [`RefusalCode::Lease`],
    /// the same as [`Session::submit`].
    fn submit_crdt(&mut self, update: Vec<u8>) -> Result<Accepted, Refusal>;

    /// The CRDT updates after `since` in the relay's journal, oldest first.
    ///
    /// Order is a property of the journal, not of the merge: the shared layer may apply these in
    /// any order and may apply one twice (idempotent delivery). A peer that cannot be served the
    /// point it asked for is refused [`RefusalCode::Resync`] and joins from the document instead.
    fn crdt_updates(&mut self, since: u64) -> Result<Vec<CrdtDelivery>, Refusal>;

    /// Publish this peer's position. Allowed without edit permission, never journalled.
    fn publish_presence(&mut self, at: Option<String>) -> Result<(), Refusal>;

    /// Who is in the document, this peer included.
    fn peers(&self) -> Vec<Peer>;

    /// Take the text the session orphaned for this peer, if any.
    fn recovered(&mut self) -> Vec<Recovered>;

    /// Commit the room's document to the cabinet.
    ///
    /// `expected` is the etag the previous accepted commit returned; `None` is the first commit of
    /// the session, or one whose etag the session does not know. The room holds the etag with its
    /// own state and uses it when it has one; `expected` is the fallback for a backend that does
    /// not persist it. The room builds the `.docx`, posts it with this expected version, and
    /// answers with the cabinet's version and etag. A cabinet whose file moved answers
    /// [`CommitRefusalCode::Conflict`], and the refusal carries the room's bytes as the copy the
    /// owner may save; the cabinet is never overwritten.
    fn commit(&mut self, expected: Option<&str>) -> Result<Committed, CommitRefusal>;

    /// Which cabinet session holds the document, and whether it is this handle's. `None` before
    /// any writer has joined.
    fn lease(&self) -> Option<Lease>;

    /// A stable identity of the journal this handle is bound to, when the backend can name one.
    /// Two rooms on the same document are different journals, so a wrapper scopes its per-entry
    /// records by this instead of assuming a reconnect reaches the same journal.
    fn journal_id(&self) -> Option<String> {
        None
    }
}
