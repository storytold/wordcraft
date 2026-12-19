#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

//! The WordCraft adapter between [`wordcraft_doc::Document`] and a live session.
//!
//! RFC-0020 puts the live-session contract in the shared layer and leaves each application an
//! adapter of its own: the app's document is edited through its own primitives, and the session
//! is reached only through a trait. This crate is that adapter half. It names no wire envelope, no
//! message kind and no encoding: a [`seam::Session`] carries the app's own [`edit::Edit`] values,
//! addresses the document by session-scoped block ids ([`ids`]) and orders submissions the way
//! RFC-0020 requires — one sequence, an acknowledgment that means "sequenced", and a refusal that
//! says why. What travels between two processes stays the shared contract's business; nothing here
//! guesses at it.
//!
//! The shared contract (RFC-0020 landing order item 2, the crate beside `craft-cloud`) does not
//! exist yet, so the trait is declared here as the seam the app writes against. When the contract
//! lands, its trait supersedes this one and the adapter keeps its document half unchanged; see
//! `docs/collab/adapter-increment.md`.
//!
//! [`relay::MockRelay`] is the in-process backend the conformance cases run against: it sequences
//! submissions, keeps the journal a reconnect replays, holds one role per peer, refuses a viewer
//! and answers presence latest-wins per peer. It is a test double, not a server: the relay binary
//! on the collaboration branch stays the source of the backend, and it implements the same trait
//! without the app knowing which one is in use.
//!
//! The adapter addresses every node of the body, not only the top-level blocks: a table, its rows,
//! its cells and the paragraphs inside a cell each carry an id ([`ids`]), so typing in a cell is an
//! ordinary text edit and a table edit names the table by id. This increment edits text, character
//! and paragraph formatting, the table structure it can reverse exactly — row insert and remove,
//! column insert, the removal of a column with the content it dropped, merge and split through a
//! whole-table replacement, and a paragraph inserted or removed inside a cell — built-in lists, and
//! the fragments a deletion and a block removal put back: the removed runs and inline objects, and
//! the removed block with the ids its nodes had. [`edit::Scope`] names the parts two commands may
//! not share, and the relay refuses an edit built before the last writer as `Stale`. Part stories
//! (footnotes, text boxes, comment texts) are addressed like the body, comments and tracked changes
//! are operations of their own with exact inverses — a tracked insertion or deletion is accepted or
//! rejected as an operation that restores its text and marks through its inverse — and a part the
//! model does not read is still carried through fragments and round-trips byte for byte.
//!
//! ## The conformance cases
//!
//! `tests/conformance.rs` runs the cases `docs/collab/adapters.md` names: two clients converge and
//! a late joiner catches up; a client reconnects and replays the journal it missed; a structural
//! removal and a text edit on the same scope have one outcome on every replica and the typed text
//! comes back to its author; a viewer is refused at the seam and at the backend; a 100-page
//! document keeps its pagination across the session and round-trips through `.docx` together with
//! a part the model does not read; two clients format one paragraph and a stale run list is
//! refused; two clients type in different table cells, a row insert lands on both, and a removed
//! row comes back with its content through its inverse.
//!
//! The cabinet's side is behind the same seam: [`Session::commit`] publishes the room's `.docx`
//! and answers `{version, etag}`, a stale etag is refused with the room's bytes as a copy, and
//! [`Session::lease`] names the cabinet session that may write and commit. [`relay::MockCabinet`]
//! is the file store the cases commit to.
//!
//! The lock-free `crdt.*` half is there too: [`Session::submit_crdt`] sequences the shared layer's
//! opaque update without a scope or a base, `Session::crdt_updates` and the join's replay hand the
//! journal to whoever merges it, and the bytes are never decoded here. The conformance case applies
//! them in order, backwards and twice, and compares the merged state.

pub mod edit;
pub mod ids;
pub mod relay;
pub mod seam;
pub mod session;

pub use edit::{CommentAnchor, CommentEntry, Edit, EditError, Effect, FormatPatch, Scope, TextFragment, apply};
pub use ids::{BlockId, IdMap};
pub use relay::{MockCabinet, MockClient, MockRelay};
pub use seam::{
    Accepted, CommitRefusal, CommitRefusalCode, Committed, CrdtDelivery, Delivery, Join, Lease, Peer, Recovered, Refusal, RefusalCode, Role, Session,
};
pub use session::DocSession;
