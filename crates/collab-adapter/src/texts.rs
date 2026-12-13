//! The lock-free text half over the shared `craft-live::Texts` boundary.
//!
//! RFC-0020 splits a session in two: structured commands are ordered and take a scope lock, while
//! `crdt.*` operations carry text and merge without one. The shared crate now ships that boundary
//! (`craft_live::Texts`) with a reference engine (`RgaEngine`) whose merge is commutative and
//! idempotent, so an update reaches a text in any order or more than once and the reading is the
//! same. This module is the adapter's end of it:
//!
//! - [`TextStore`] is one replica's [`Texts`] state: a map from [`TextId`] to the opaque
//!   [`TextState`] the engine builds. It never looks inside the state.
//! - [`TextUpdate`] is the app's encoding of one journal entry: the text it moves and the
//!   [`TextOp`] that moves it. [`encode_text_update`] and [`decode_text_update`] are the bytes on
//!   the wire; the relay sequences them and never parses them.
//! - A repeated or reordered entry is safe by construction. The engine already de-duplicates the
//!   reading, and [`TextStore`] also remembers which operations it merged, so replaying a journal
//!   leaves the stored state exactly where it was rather than appending a duplicate operation.
//!
//! The document half ([`crate::edit`], [`crate::ids`], [`crate::session`]) and every inverse stay
//! untouched: a `TextOp` addresses characters causally, not the document's block paths, so this
//! half is separate from the structured commands on purpose.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use craft_live::{DocumentId, ElementId, ReplicaId, TextError, TextId, TextOp, TextState, Texts};

pub use craft_live::{RgaEngine, TextEngine};

/// The `Body::Crdt` kind the adapter writes for a text operation. The relay treats it as opaque;
/// the kind is the app's, and every entry the adapter reads back is a [`TextUpdate`].
pub const TEXT_UPDATE_KIND: &str = "wordcraft:text-op";

/// One journal entry: which text moved and the operation that moved it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TextUpdate {
    pub text: TextId,
    pub op: TextOp,
}

/// Why an entry does not decode into a [`TextUpdate`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextUpdateError {
    /// The entry ends before the fields it declares.
    Truncated,
    /// The operation tag is neither insert nor delete.
    Tag(u8),
    /// The text id is not valid UTF-8.
    Text,
    /// An inserted scalar is not a Unicode scalar value.
    Scalar,
}

impl fmt::Display for TextUpdateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TextUpdateError::Truncated => f.write_str("the entry ends before its fields do"),
            TextUpdateError::Tag(tag) => write!(f, "the operation tag {tag} is neither insert nor delete"),
            TextUpdateError::Text => f.write_str("the text id is not valid UTF-8"),
            TextUpdateError::Scalar => f.write_str("the inserted value is not a Unicode scalar"),
        }
    }
}

impl std::error::Error for TextUpdateError {}

/// Encode one entry for the relay. The layout is little-endian and length-prefixed so a decoder
/// never reads past the bytes it was handed.
pub fn encode_text_update(update: &TextUpdate) -> Vec<u8> {
    let text = update.text.as_str().as_bytes();
    let mut bytes = Vec::with_capacity(text.len() + 40);
    bytes.extend_from_slice(&(text.len() as u32).to_le_bytes());
    bytes.extend_from_slice(text);
    match update.op {
        TextOp::Insert { id, after, text: scalar } => {
            bytes.push(0);
            bytes.extend_from_slice(&id.replica.0.to_le_bytes());
            bytes.extend_from_slice(&id.counter.to_le_bytes());
            match after {
                Some(after) => {
                    bytes.push(1);
                    bytes.extend_from_slice(&after.replica.0.to_le_bytes());
                    bytes.extend_from_slice(&after.counter.to_le_bytes());
                }
                None => bytes.push(0),
            }
            bytes.extend_from_slice(&(scalar as u32).to_le_bytes());
        }
        TextOp::Delete { id } => {
            bytes.push(1);
            bytes.extend_from_slice(&id.replica.0.to_le_bytes());
            bytes.extend_from_slice(&id.counter.to_le_bytes());
        }
    }
    bytes
}

/// Decode one entry. A malformed entry is an error, never a panic and never a guess.
pub fn decode_text_update(bytes: &[u8]) -> Result<TextUpdate, TextUpdateError> {
    let mut cursor = Cursor { bytes, at: 0 };
    let text_len = cursor.u32()? as usize;
    let text = std::str::from_utf8(cursor.take(text_len)?).map_err(|_| TextUpdateError::Text)?;
    let text = TextId::new(text.to_owned());
    let op = match cursor.u8()? {
        0 => {
            let id = cursor.element()?;
            let after = match cursor.u8()? {
                0 => None,
                1 => Some(cursor.element()?),
                tag => return Err(TextUpdateError::Tag(tag)),
            };
            let scalar = char::from_u32(cursor.u32()?).ok_or(TextUpdateError::Scalar)?;
            TextOp::Insert { id, after, text: scalar }
        }
        1 => TextOp::Delete { id: cursor.element()? },
        tag => return Err(TextUpdateError::Tag(tag)),
    };
    if cursor.at != bytes.len() {
        return Err(TextUpdateError::Truncated);
    }
    Ok(TextUpdate { text, op })
}

struct Cursor<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl Cursor<'_> {
    fn take(&mut self, len: usize) -> Result<&[u8], TextUpdateError> {
        let end = self.at.checked_add(len).ok_or(TextUpdateError::Truncated)?;
        let slice = self.bytes.get(self.at..end).ok_or(TextUpdateError::Truncated)?;
        self.at = end;
        Ok(slice)
    }

    fn u8(&mut self) -> Result<u8, TextUpdateError> {
        self.take(1)?.first().copied().ok_or(TextUpdateError::Truncated)
    }

    fn u32(&mut self) -> Result<u32, TextUpdateError> {
        let bytes: [u8; 4] = self.take(4)?.try_into().map_err(|_| TextUpdateError::Truncated)?;
        Ok(u32::from_le_bytes(bytes))
    }

    fn u64(&mut self) -> Result<u64, TextUpdateError> {
        let bytes: [u8; 8] = self.take(8)?.try_into().map_err(|_| TextUpdateError::Truncated)?;
        Ok(u64::from_le_bytes(bytes))
    }

    fn element(&mut self) -> Result<ElementId, TextUpdateError> {
        Ok(ElementId { replica: ReplicaId(self.u64()?), counter: self.u64()? })
    }
}

/// Which operation a state already merged, so a repeated journal entry is a no-op.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct OpKey {
    replica: ReplicaId,
    counter: u64,
    delete: bool,
}

fn op_key(op: &TextOp) -> OpKey {
    match *op {
        TextOp::Insert { id, .. } => OpKey { replica: id.replica, counter: id.counter, delete: false },
        TextOp::Delete { id } => OpKey { replica: id.replica, counter: id.counter, delete: true },
    }
}

/// One replica's `Texts` boundary: the shared engine behind a map from text id to its state.
///
/// The store is bound to a single document, the way a joined replica is. An update for another
/// document is refused `Unknown`, never filed under this one.
pub struct TextStore {
    engine: RgaEngine,
    document: DocumentId,
    texts: RefCell<BTreeMap<TextId, TextState>>,
    merged: RefCell<BTreeMap<TextId, BTreeSet<OpKey>>>,
}

impl TextStore {
    /// A store for `document`, with no texts yet. A caller creates a text before applying to it.
    pub fn new(document: impl Into<DocumentId>) -> TextStore {
        TextStore { engine: RgaEngine, document: document.into(), texts: RefCell::new(BTreeMap::new()), merged: RefCell::new(BTreeMap::new()) }
    }

    /// The document this replica is bound to.
    pub fn document(&self) -> &DocumentId {
        &self.document
    }

    /// Create `text` if it is absent and return its current state.
    pub fn ensure_text(&self, text: &TextId) -> TextState {
        let empty = self.engine.empty();
        self.texts.borrow_mut().entry(text.clone()).or_insert(empty).clone()
    }

    /// A copy of the state of `text`, if the replica has created it.
    pub fn snapshot(&self, text: &TextId) -> Option<TextState> {
        self.texts.borrow().get(text).cloned()
    }

    /// The reading of `text`, if the replica has created it.
    pub fn read(&self, text: &TextId) -> Option<String> {
        let state = self.snapshot(text)?;
        Some(self.engine.text(&state))
    }

    /// Merge one update and return the resulting state.
    ///
    /// A repeated or reordered update is applied at most once: the store remembers the operations
    /// it merged, so replaying a journal leaves the state byte-identical. The engine's own merge is
    /// what makes a first application commute with the others.
    pub fn merge(&self, update: &TextUpdate) -> TextState {
        let key = op_key(&update.op);
        let already = !self.merged.borrow_mut().entry(update.text.clone()).or_default().insert(key);
        let mut texts = self.texts.borrow_mut();
        let empty = self.engine.empty();
        let state = texts.entry(update.text.clone()).or_insert(empty);
        if !already {
            let engine = self.engine;
            *state = engine.apply(state, &update.op);
        }
        state.clone()
    }

    /// Decode one journal entry and merge it, materialising its text first. This is the consumer
    /// side: a peer that joins late or reconnects hands the relay's journal here.
    pub fn ingest(&self, entry: &[u8]) -> Result<TextUpdate, TextUpdateError> {
        let update = decode_text_update(entry)?;
        self.merge(&update);
        Ok(update)
    }
}

impl Texts for TextStore {
    fn create(&self, document: &DocumentId, text: &TextId) -> Result<TextState, TextError> {
        if document != &self.document {
            return Err(TextError::Unknown);
        }
        Ok(self.ensure_text(text))
    }

    fn apply(&self, document: &DocumentId, text: &TextId, op: &TextOp) -> Result<TextState, TextError> {
        if document != &self.document || self.snapshot(text).is_none() {
            return Err(TextError::Unknown);
        }
        Ok(self.merge(&TextUpdate { text: text.clone(), op: *op }))
    }

    fn state(&self, document: &DocumentId, text: &TextId) -> Result<TextState, TextError> {
        if document != &self.document {
            return Err(TextError::Unknown);
        }
        self.snapshot(text).ok_or(TextError::Unknown)
    }

    fn text(&self, document: &DocumentId, text: &TextId) -> Result<String, TextError> {
        if document != &self.document {
            return Err(TextError::Unknown);
        }
        self.read(text).ok_or(TextError::Unknown)
    }
}

#[cfg(test)]
mod tests {
    use super::{TextStore, TextUpdate, decode_text_update, encode_text_update};
    use craft_live::{DocumentId, ElementId, ReplicaId, TextId, TextOp, Texts};

    fn op(counter: u64, text: char, after: Option<u64>) -> TextOp {
        TextOp::Insert {
            id: ElementId { replica: ReplicaId(1), counter },
            after: after.map(|counter| ElementId { replica: ReplicaId(1), counter }),
            text,
        }
    }

    #[test]
    fn an_update_round_trips_through_the_wire_bytes() {
        let update = TextUpdate { text: TextId::new("body:0"), op: op(7, 'ж', Some(3)) };
        let decoded = decode_text_update(&encode_text_update(&update)).expect("the bytes decode");
        assert_eq!(decoded, update);
    }

    #[test]
    fn a_malformed_entry_is_refused_without_panicking() {
        assert!(decode_text_update(&[]).is_err());
        let mut bytes = encode_text_update(&TextUpdate { text: TextId::new("t"), op: op(1, 'a', None) });
        bytes.pop();
        assert!(decode_text_update(&bytes).is_err(), "a chopped entry is truncated");
        let mut bytes = encode_text_update(&TextUpdate { text: TextId::new("t"), op: op(1, 'a', None) });
        bytes.push(0xff);
        assert!(decode_text_update(&bytes).is_err(), "trailing bytes are not ignored");
    }

    #[test]
    fn a_repeated_or_reordered_update_does_not_move_the_state() {
        let document = DocumentId::new("doc");
        let text = TextId::new("body:0");
        let store = TextStore::new(document.clone());
        store.create(&document, &text).expect("the text exists");
        let first = TextUpdate { text: text.clone(), op: op(0, 'a', None) };
        let second = TextUpdate { text: text.clone(), op: op(1, 'b', Some(0)) };

        let initial = store.merge(&first);
        store.merge(&second);
        let expected = store.text(&document, &text).expect("the reading");
        let after_second = store.snapshot(&text).expect("the state");
        assert_eq!(expected, "ab");
        assert_ne!(initial, after_second, "the second insert moved the state");

        // Reordering and repeating the two entries reaches the same text and the same state.
        store.merge(&second);
        store.merge(&first);
        store.merge(&first);
        assert_eq!(store.text(&document, &text).expect("the reading"), expected);
        assert_eq!(store.snapshot(&text).expect("the state"), after_second, "a repeat does not move the state");
    }

    #[test]
    fn a_store_refuses_another_document() {
        let store = TextStore::new("doc");
        let text = TextId::new("body:0");
        assert!(store.create(&DocumentId::new("other"), &text).is_err());
        store.create(&DocumentId::new("doc"), &text).expect("its own document");
        assert!(store.text(&DocumentId::new("doc"), &text).is_ok());
    }
}
