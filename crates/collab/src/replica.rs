//! The document ↔ Yjs mapping (WordCraft schema 1) and the per-user undo.

use std::collections::hash_map::DefaultHasher;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use serde_json::{Map as JsonMap, Value as Json, json};
use wordcraft_doc::{Block, Blocks, Comment, Document, IdSpace, Paragraph, Part, PartKind, Path, Pos, StoryRef, TextBody};
use yrs::block::ClientID;
use yrs::branch::BranchID;
use yrs::types::PathSegment;
use yrs::updates::decoder::Decode;
use yrs::updates::encoder::Encode;
use yrs::{
    Any, Array, ArrayRef, Assoc, DeepObservable, Doc, IndexedSequence, Map, MapPrelim, MapRef, Observable, OffsetKind, Options, Origin, Out, ReadTxn,
    StateVector, StickyIndex, Text, Transact, TransactionMut, UndoManager, Update, WriteTxn, Xml, XmlElementRef, XmlFragment, XmlFragmentPrelim,
    XmlFragmentRef, XmlOut, XmlTextRef,
};

use crate::json::{from_json, revisions_to_local, revisions_to_shared, to_any, to_json};
use crate::schema::{
    MAX_DEPTH, STORY_ROOTS, block_slots, byte_of_y, children_tagged, kind_name, kind_of, read_block, read_blocks, story_root, text_of, update_blocks,
    write_blocks, y_of_byte,
};
use crate::{APP, CollabError, SCHEMA};

/// Transaction origins.
const LOCAL: &str = "wordcraft/local";
const REMOTE: &str = "wordcraft/remote";
const SEED: &str = "seed";
/// Chat edits: neither the model's edits nor tracked by the undo manager.
const CHAT: &str = "wordcraft/chat";
/// Updates kept while they wait for earlier ones.
const MAX_HELD: usize = 1_000;

/// Roots besides `body` and `meta`, each with its own observer.
const MAP_ROOTS: [&str; 10] = ["headers", "footers", "notes", "textBoxes", "comments", "styles", "numbering", "settings", "media", "files"];
/// The document-wide values in `settings`.
const SETTINGS_KEYS: [&str; 10] =
    ["settings", "lastSection", "core", "sources", "customProps", "footnoteSeparators", "endnoteSeparators", "ribbon", "glossary", "fitState"];
/// Prefix of the per-revision entries in the shared `settings` map.
const REVISION_PREFIX: &str = "revision:";
/// The key of the style sheet's defaults in `styles`.
const STYLE_DEFAULTS: &str = "@defaults";

/// The document after remote changes (or an undo).
#[derive(Debug)]
pub struct Refreshed {
    pub doc: Document,
    /// Paragraphs and tables that changed (the top-level block of the body, or a story's first
    /// block), for the interface to highlight briefly.
    pub changed: Vec<(StoryRef, Path)>,
    /// More than paragraphs changed (stories, styles, the whole document).
    pub structural: bool,
    /// The chat changed (it's in `doc.chat`).
    pub chat: bool,
}

/// What remote transactions (and undos) changed since the last [`Replica::refresh`].
#[derive(Default, Debug)]
struct Changes {
    meta: bool,
    /// Blocks were inserted into or removed from the body.
    body_list: bool,
    /// Top-level body blocks whose content changed.
    body_blocks: HashSet<BranchID>,
    roots: HashSet<&'static str>,
    /// The chat (`chat`, `chatMeta`).
    chat: bool,
}

impl Changes {
    fn any(&self) -> bool {
        self.meta || self.body_list || !self.body_blocks.is_empty() || !self.roots.is_empty() || self.chat
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    match m.lock() {
        Ok(g) => g,
        Err(p) => p.into_inner(),
    }
}

fn origin_is(txn: &TransactionMut, name: &str) -> bool {
    txn.origin().is_some_and(|o| *o == Origin::from(name))
}

/// Remote updates and undos change the model; our own commits, chat edits and the seed already
/// did.
fn recorded(txn: &TransactionMut) -> bool {
    !origin_is(txn, LOCAL) && !origin_is(txn, SEED) && !origin_is(txn, CHAT)
}

fn out_str(o: Option<Out>) -> Option<Arc<str>> {
    match o? {
        Out::Any(Any::String(s)) => Some(s),
        _ => None,
    }
}

fn out_json(o: Option<Out>) -> Option<Json> {
    match o? {
        Out::Any(Any::Null | Any::Undefined) => None,
        Out::Any(a) => Some(to_json(&a)),
        _ => None,
    }
}

fn branch_id<B: AsRef<yrs::branch::Branch>>(b: &B) -> BranchID {
    b.as_ref().id()
}

fn sub_map<T: ReadTxn>(txn: &T, m: &MapRef, key: &str) -> Option<MapRef> {
    match m.get(txn, key)? {
        Out::YMap(x) => Some(x),
        _ => None,
    }
}

fn sub_fragment<T: ReadTxn>(txn: &T, m: &MapRef, key: &str) -> Option<XmlFragmentRef> {
    match m.get(txn, key)? {
        Out::YXmlFragment(x) => Some(x),
        _ => None,
    }
}

/// Refuses an update that writes another app's or schema's `meta` (it's dropped, not applied).
fn foreign_meta(update: &[u8]) -> Result<(), CollabError> {
    if !update.windows(4).any(|w| w == b"meta") {
        return Ok(());
    }
    let Ok(u) = Update::decode_v1(update) else { return Ok(()) };
    let scratch = Doc::new();
    let applied = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let mut txn = scratch.transact_mut();
        txn.apply_update(u).is_ok()
    }));
    if !matches!(applied, Ok(true)) {
        return Ok(());
    }
    let txn = scratch.transact();
    let Some(meta) = txn.get_map("meta") else { return Ok(()) };
    let app = out_str(meta.get(&txn, "app"));
    // The schema compared exactly: `1.5` is not schema 1 (`as u64` would truncate it to 1).
    let schema = match meta.get(&txn, "schema") {
        Some(Out::Any(Any::Number(n))) => n.as_f64(),
        _ => None,
    };
    match (app, schema) {
        (Some(a), s) if &*a != APP || s.is_some_and(|s| s != f64::from(SCHEMA)) => {
            Err(CollabError::Mismatch { app: a.to_string(), schema: s.map_or(0, |s| s as u64) })
        }
        (None, Some(s)) if s != f64::from(SCHEMA) => Err(CollabError::Mismatch { app: APP.into(), schema: s as u64 }),
        _ => Ok(()),
    }
}

/// A document's shared content, comparable across peers: paragraphs with their runs merged,
/// lists in id order, as JSON (convergence tests, diagnostics).
pub fn canonical(doc: &Document) -> Json {
    fn norm_blocks(bl: &Blocks) -> Vec<Json> {
        bl.iter().map(|b| norm_block(b)).collect()
    }
    fn norm_block(b: &Block) -> Json {
        match b {
            Block::Para(p) => para_json(p),
            Block::Table(t) => json!({
                "tblPr": t.props, "grid": t.grid, "controls": t.controls,
                "rows": t.rows.iter().map(|r| json!({"trPr": r.props, "controls": r.controls,
                    "cells": r.cells.iter().map(|c| json!({"tcPr": c.props, "controls": c.controls, "blocks": norm_blocks(&c.blocks)})).collect::<Vec<_>>()})).collect::<Vec<_>>(),
            }),
        }
    }
    fn para_json(p: &Paragraph) -> Json {
        let mut runs: Vec<(String, Json)> = Vec::new();
        let mut start = 0;
        for r in &p.runs {
            let text = p.text.get(start..start + r.len).unwrap_or_default().to_string();
            start += r.len;
            let props = serde_json::to_value(&r.props).unwrap_or(Json::Null);
            match runs.last_mut() {
                Some(last) if last.1 == props => last.0.push_str(&text),
                _ => runs.push((text, props)),
            }
        }
        json!({"text": p.text, "runs": runs, "props": p.props, "mark": p.mark, "objects": p.objects, "section": p.section})
    }
    let mut numbering = (*doc.numbering).clone();
    numbering.abstracts.sort_by_key(|a| a.id);
    numbering.nums.sort_by_key(|n| n.id);
    let parts: BTreeMap<String, Json> = doc
        .parts
        .iter()
        .map(|(id, p)| (id.to_string(), json!({"kind": kind_name(p.kind), "body": p.body, "blocks": norm_blocks(&p.blocks)})))
        .collect();
    json!({
        "body": norm_blocks(&doc.body),
        "parts": parts,
        "comments": doc.comments,
        "styles": doc.styles,
        "numbering": numbering,
        "settings": settings_values(doc),
        "media": doc.media.iter().map(|(k, v)| (k.clone(), v.len())).collect::<BTreeMap<_, _>>(),
        "files": doc.passthrough.iter().map(|(k, v)| (k.clone(), v.len())).collect::<BTreeMap<_, _>>(),
    })
}

/// The `settings` root's values of a document.
fn settings_values(d: &Document) -> BTreeMap<&'static str, Json> {
    let v = |x: Result<Json, serde_json::Error>| x.unwrap_or(Json::Null);
    BTreeMap::from([
        ("settings", v(serde_json::to_value(&d.settings))),
        ("lastSection", v(serde_json::to_value(&d.last_section))),
        ("core", v(serde_json::to_value(&d.core))),
        ("sources", v(serde_json::to_value(&d.sources))),
        ("customProps", v(serde_json::to_value(&d.custom_props))),
        ("footnoteSeparators", v(serde_json::to_value(&d.footnote_separators))),
        ("endnoteSeparators", v(serde_json::to_value(&d.endnote_separators))),
        ("ribbon", v(serde_json::to_value(&d.ribbon))),
        ("glossary", v(serde_json::to_value(&d.glossary))),
        ("fitState", v(serde_json::to_value(&d.fit_state))),
    ])
}

fn set_settings_value(d: &mut Document, key: &str, v: Json) {
    match key {
        "settings" => {
            if let Some(x) = from_json(v) {
                d.settings = x;
            }
        }
        "lastSection" => {
            if let Some(x) = from_json(v) {
                d.last_section = x;
            }
        }
        "core" => {
            if let Some(x) = from_json(v) {
                d.core = x;
            }
        }
        "sources" => {
            if let Some(x) = from_json(v) {
                d.sources = x;
            }
        }
        "customProps" => {
            if let Some(x) = from_json(v) {
                d.custom_props = x;
            }
        }
        "footnoteSeparators" => {
            if let Some(x) = from_json(v) {
                d.footnote_separators = x;
            }
        }
        "endnoteSeparators" => {
            if let Some(x) = from_json(v) {
                d.endnote_separators = x;
            }
        }
        "ribbon" => d.ribbon = from_json(v).unwrap_or(None),
        "glossary" => {
            if let Some(x) = from_json(v) {
                d.glossary = x;
            }
        }
        "fitState" => d.fit_state = from_json(v).unwrap_or(None),
        _ => {}
    }
}

/// The comment fields kept as their own keys (schema 1, "comment map").
fn comment_fields(c: &Comment) -> JsonMap<String, Json> {
    let mut o = JsonMap::new();
    o.insert("story".into(), json!(c.part));
    o.insert("author".into(), json!(c.author));
    o.insert("initials".into(), json!(c.initials));
    o.insert("date".into(), json!(c.date));
    o.insert("resolved".into(), json!(c.resolved));
    if let Some(p) = c.parent {
        o.insert("parent".into(), json!(p));
    }
    if let Some(d) = &c.durable_id {
        o.insert("durableId".into(), json!(d));
    }
    if let Some(d) = &c.date_utc {
        o.insert("dateUtc".into(), json!(d));
    }
    o
}

/// A shared document: the Yjs document, kept in step with the engine's model.
pub struct Replica {
    doc: Doc,
    client_id: u64,
    undo: UndoManager,
    /// The undo manager's clock: commits with the same tick are one undo step (typing).
    tick: Arc<AtomicU64>,
    changes: Arc<Mutex<Changes>>,
    outbox: Arc<Mutex<Vec<Vec<u8>>>>,
    /// The document as last synced; `None` until the room's document is there (joining).
    base: Option<Document>,
    /// The body's top-level elements → `base`'s blocks (unchanged ones are reused).
    body_ids: HashMap<BranchID, Arc<Block>>,
    /// Updates waiting for earlier ones ([`Replica::apply_update`]), and their total bytes.
    held: Vec<HeldUpdate>,
    held_bytes: usize,
    /// The hashes of remote updates already received: a duplicate delivery adds no room state.
    seen: HashSet<u64>,
    /// Bounded insertion order for `seen`, so repeated state-equivalent sync2 payloads cannot
    /// grow this bookkeeping for the room's lifetime.
    seen_order: std::collections::VecDeque<u64>,
    /// The lowest id of this person's block not made yet (ids an undo gave up aren't made again).
    floor: u32,
    /// The stable shared id of each `base.revisions` entry, in the same order (#8297).
    rev_ids: Vec<u32>,
    /// Next stable shared revision id in this client's block.
    rev_next: u32,
    /// An upper bound on the encoded room state: every update's bytes, so the room stays within
    /// the 16 MiB a joiner's `sync2` can apply (#8297).
    state_bytes: usize,
}

/// Result of checking an incoming update in a scratch document.
#[derive(Clone, PartialEq, Eq)]
enum Preflight {
    Valid,
    /// The update references a parent/block not yet present; it is deferred until the listed
    /// client clocks/blocks arrive.
    PendingParent(Vec<ClientID>),
    Invalid,
}

/// An update waiting for earlier clocks or a missing parent, with the client ids it waits for.
struct HeldUpdate {
    bytes: Vec<u8>,
    charge: bool,
    missing: Vec<ClientID>,
}

fn clients_of(u: &Update) -> HashSet<ClientID> {
    u.state_vector_lower().iter().map(|(c, _)| *c).collect()
}

impl Replica {
    /// An empty replica with Yjs client id `client_id` (below 2^53).
    pub fn new(client_id: u64) -> Replica {
        let client_id = (client_id & ((1u64 << 53) - 1)).max(1);
        // Garbage collection off: with it, yrs 0.28 can free items the undo manager and later
        // encodings still point at. Text indexes count UTF-16 code units, as Yjs everywhere.
        let mut options = Options::with_client_id(yrs::block::ClientID::new(client_id));
        options.skip_gc = true;
        options.offset_kind = OffsetKind::Utf16;
        let doc = Doc::with_options(options);
        let changes: Arc<Mutex<Changes>> = Default::default();
        let outbox: Arc<Mutex<Vec<Vec<u8>>>> = Default::default();
        let ob = outbox.clone();
        if let Err(e) = doc.observe_update_v1("wordcraft/out", move |txn, e| {
            if !origin_is(txn, REMOTE) {
                lock(&ob).push(e.update.clone());
            }
        }) {
            log::warn!("collab: can't observe updates: {e}");
        }
        let meta = doc.get_or_insert_map("meta");
        let ch = changes.clone();
        meta.observe("wordcraft/meta", move |txn, _| {
            if recorded(txn) {
                lock(&ch).meta = true;
            }
        });
        let body = doc.get_or_insert_xml_fragment("body");
        let ch = changes.clone();
        body.observe_deep("wordcraft/body", move |txn, events| {
            if !recorded(txn) {
                return;
            }
            let mut ch = lock(&ch);
            for e in events.iter() {
                match e.path().front() {
                    Some(PathSegment::Index(i)) => {
                        if let Some(f) = txn.get_xml_fragment("body")
                            && let Some(child) = f.get(txn, *i)
                        {
                            ch.body_blocks.insert(child.id());
                        } else {
                            ch.body_list = true;
                        }
                    }
                    Some(PathSegment::Key(_)) => ch.body_list = true,
                    None => ch.body_list = true,
                }
            }
        });
        let tick = Arc::new(AtomicU64::new(1));
        let t = tick.clone();
        let options = yrs::undo::Options {
            capture_timeout_millis: 1,
            tracked_origins: [Origin::from(LOCAL)].into_iter().collect(),
            capture_transaction: None,
            timestamp: Arc::new(move || t.load(Ordering::SeqCst)),
            init_undo_stack: vec![],
            init_redo_stack: vec![],
        };
        let mut undo = UndoManager::with_options(options);
        undo.expand_scope(&doc, &body);
        for name in MAP_ROOTS {
            let root = doc.get_or_insert_map(name);
            let ch = changes.clone();
            root.observe_deep(format!("wordcraft/{name}"), move |txn, _| {
                if recorded(txn) {
                    lock(&ch).roots.insert(name);
                }
            });
            undo.expand_scope(&doc, &root);
        }
        let order = doc.get_or_insert_array("styleOrder");
        let ch = changes.clone();
        order.observe("wordcraft/styleOrder", move |txn, _| {
            if recorded(txn) {
                lock(&ch).roots.insert("styles");
            }
        });
        undo.expand_scope(&doc, &order);
        // The chat: observed, never in the undo manager's scope (Undo never removes a message).
        let chat = doc.get_or_insert_array(crate::chat::ROOT);
        let ch = changes.clone();
        chat.observe_deep("wordcraft/chat", move |txn, _| {
            if recorded(txn) {
                lock(&ch).chat = true;
            }
        });
        let chat_meta = doc.get_or_insert_map(crate::chat::META);
        let ch = changes.clone();
        chat_meta.observe("wordcraft/chatMeta", move |txn, _| {
            if recorded(txn) {
                lock(&ch).chat = true;
            }
        });
        Replica {
            doc,
            client_id,
            undo,
            tick,
            changes,
            outbox,
            base: None,
            body_ids: HashMap::new(),
            held: Vec::new(),
            held_bytes: 0,
            seen: HashSet::new(),
            seen_order: std::collections::VecDeque::new(),
            floor: 0,
            rev_ids: Vec::new(),
            rev_next: 0,
            state_bytes: 0,
        }
    }

    pub fn client_id(&self) -> u64 {
        self.client_id
    }

    /// Where this replica's person makes new story, comment and list ids.
    pub fn id_space(&self) -> IdSpace {
        let start = crate::id_space(self.client_id);
        IdSpace { start, floor: self.floor.max(start) }
    }

    /// A fresh stable shared revision id from this person's id block.
    fn alloc_revision_id(&mut self) -> Result<u32, CollabError> {
        let start = crate::id_space(self.client_id);
        if self.rev_next < start {
            self.rev_next = start;
        }
        let end = start.saturating_add(IdSpace::BLOCK);
        if self.rev_next >= end {
            return Err(CollabError::Other("too many revisions in this live session".into()));
        }
        let id = self.rev_next;
        self.rev_next = self.rev_next.saturating_add(1);
        Ok(id)
    }

    /// Each revision of `cur` as a stable shared id: a record still in `base` keeps its id, a
    /// new one gets a fresh id (#8297). A revision whose metadata changed (a tracked paste
    /// naming a cut as a move's source sets its `move_name`) is still that revision: it keeps
    /// its shared id, so the shared text referencing it and its updated record stay in step.
    fn map_revisions(&mut self, base: &Document, cur: &Document) -> Result<Vec<u32>, CollabError> {
        let mut ids = Vec::with_capacity(cur.revisions.len());
        let mut at = 0usize;
        for rev in &cur.revisions {
            let same_change =
                |b: &wordcraft_doc::Revision| b.kind == rev.kind && b.author == rev.author && b.date == rev.date && b.date_utc == rev.date_utc;
            let rest = base.revisions.get(at..).unwrap_or(&[]);
            let found = rest.iter().position(|b| b == rev).or_else(|| rest.iter().position(same_change)).map(|offset| at + offset);
            match found {
                Some(i) => {
                    let id = self.rev_ids.get(i).copied().ok_or_else(|| CollabError::Other("revision mapping is out of step".into()))?;
                    ids.push(id);
                    at = i + 1;
                }
                None => ids.push(self.alloc_revision_id()?),
            }
        }
        Ok(ids)
    }

    /// Notes the ids of `d` in this person's block, so none is made twice.
    fn note_ids(&mut self, d: &Document) {
        let space = self.id_space();
        let ids = d
            .parts
            .keys()
            .chain(d.comments.keys())
            .copied()
            .chain(d.numbering.abstracts.iter().map(|a| a.id))
            .chain(d.numbering.nums.iter().map(|n| n.id))
            .chain([d.id_space.floor.saturating_sub(1), d.numbering.id_space.floor.saturating_sub(1)]);
        for id in ids {
            if space.contains(id) {
                self.floor = self.floor.max(id.saturating_add(1));
            }
        }
    }

    /// The room's document is here (always after [`Replica::seed`]; after joining, once a peer's
    /// state arrived).
    pub fn is_ready(&self) -> bool {
        self.base.is_some()
    }

    /// The document as last synced.
    pub fn base(&self) -> Option<&Document> {
        self.base.as_ref()
    }

    /// Checks `meta`: `Ok(true)` ours, `Ok(false)` not there yet, an error for another app or
    /// schema.
    pub fn check_meta(&self) -> Result<bool, CollabError> {
        let txn = self.doc.transact();
        let Some(meta) = txn.get_map("meta") else { return Ok(false) };
        let app = out_str(meta.get(&txn, "app"));
        // The same exact parse as the preflight check: `1.5` is not schema 1.
        let schema = match meta.get(&txn, "schema") {
            Some(Out::Any(Any::Number(n))) => n.as_f64(),
            _ => None,
        };
        match (app, schema) {
            (None, None) => Ok(false),
            (Some(a), Some(s)) if &*a == APP && s == f64::from(SCHEMA) => Ok(true),
            (a, s) => Err(CollabError::Mismatch {
                app: a.map(|a| a.to_string()).unwrap_or_else(|| "another app".into()),
                schema: s.map_or(0, |s| s as u64),
            }),
        }
    }

    /// The room's title (`meta.title`).
    pub fn title(&self) -> Option<String> {
        let txn = self.doc.transact();
        txn.get_map("meta").and_then(|m| out_str(m.get(&txn, "title"))).map(|s| s.to_string())
    }

    fn take_outbox(&self) -> Result<Option<Vec<u8>>, CollabError> {
        let ups: Vec<Vec<u8>> = std::mem::take(&mut *lock(&self.outbox));
        match ups.len() {
            0 => Ok(None),
            1 => Ok(ups.into_iter().next()),
            _ => yrs::merge_updates_v1(ups.iter().map(|u| u.as_slice()).collect::<Vec<_>>())
                .map(Some)
                .map_err(|e| CollabError::Other(format!("merging updates: {e}"))),
        }
    }

    /// Maps the body's top-level elements to `base`'s blocks (they correspond one to one).
    fn index_body(&mut self) {
        self.body_ids.clear();
        let Some(base) = &self.base else { return };
        let txn = self.doc.transact();
        let Some(body) = txn.get_xml_fragment("body") else { return };
        let slots = block_slots(&txn, &body);
        if slots.len() != base.body.len() {
            return;
        }
        for ((_, el), b) in slots.iter().zip(&base.body) {
            self.body_ids.insert(branch_id(el), b.clone());
        }
    }

    // ------------------------------------------------------------ sharing

    /// Shares `doc`: builds the shared document from it (one transaction, origin `seed`).
    /// Returns the update (the whole document).
    pub fn seed(&mut self, doc: &Document, title: &str) -> Result<Vec<u8>, CollabError> {
        reject_reserved_style_ids(doc)?;
        if !crate::schema::nesting_ok(doc) {
            return Err(CollabError::Other(format!("tables are nested deeper than the protocol's {}-level limit", crate::schema::MAX_DEPTH)));
        }
        let mut rev_ids = Vec::with_capacity(doc.revisions.len());
        for _ in &doc.revisions {
            rev_ids.push(self.alloc_revision_id()?);
        }
        let ydoc = self.doc.clone();
        let guard = revisions_to_shared(rev_ids.clone());
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let mut txn = ydoc.transact_mut_with(SEED);
            let meta = txn.get_or_insert_map("meta");
            meta.insert(&mut txn, "app", APP);
            meta.insert(&mut txn, "schema", i64::from(SCHEMA));
            meta.insert(&mut txn, "title", title);
            write_doc(&mut txn, None, doc);
            write_revisions(&mut txn, None, &[], doc, &rev_ids);
            crate::chat::seed(&mut txn, &doc.chat);
        }));
        drop(guard);
        if r.is_err() {
            return Err(CollabError::Other("the document couldn't be shared".into()));
        }
        let mut d = doc.clone();
        self.note_ids(&d);
        d.set_id_space(self.id_space());
        self.base = Some(d);
        self.rev_ids = rev_ids;
        self.index_body();
        *lock(&self.changes) = Changes::default();
        let update = self.take_outbox()?.unwrap_or_default();
        self.state_bytes = update.len();
        if self.state_bytes > crate::MAX_UPDATE {
            return Err(CollabError::TooLarge(self.state_bytes));
        }
        Ok(update)
    }

    // ------------------------------------------------------------ local edits

    /// Turns the change from the last synced document to `cur` into one transaction with the
    /// local origin. `join`: the change continues the last undo step (typing). Returns the update
    /// to send, `None` when nothing shared changed.
    pub fn commit(&mut self, cur: &Document, join: bool) -> Result<Option<Vec<u8>>, CollabError> {
        reject_reserved_style_ids(cur)?;
        if !crate::schema::nesting_ok(cur) {
            return Err(CollabError::Other(format!("tables are nested deeper than the protocol's {}-level limit", crate::schema::MAX_DEPTH)));
        }
        let Some(base) = self.base.take() else { return Err(CollabError::NotReady) };
        let cur_ids = match self.map_revisions(&base, cur) {
            Ok(ids) => ids,
            Err(e) => {
                self.base = Some(base);
                return Err(e);
            }
        };
        let base_ids = self.rev_ids.clone();
        if !join {
            self.tick.fetch_add(1, Ordering::SeqCst);
        }
        let ydoc = self.doc.clone();
        let guard = revisions_to_shared(cur_ids.clone());
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let mut txn = ydoc.transact_mut_with(LOCAL);
            write_doc(&mut txn, Some(&base), cur);
            write_revisions(&mut txn, Some(&base), &base_ids, cur, &cur_ids);
        }));
        drop(guard);
        if r.is_err() {
            // Nothing was written to the shared document: the model still matches `base`, so the
            // next commit sends the same change again instead of treating it as shared.
            self.base = Some(base);
            return Err(CollabError::Other("a change couldn't be shared".into()));
        }
        let mut next = cur.clone();
        self.note_ids(&next);
        next.set_id_space(self.id_space());
        self.base = Some(next);
        self.rev_ids = cur_ids;
        self.index_body();
        let update = self.take_outbox()?;
        if let Some(u) = &update {
            self.account(u.len())?;
        }
        Ok(update)
    }

    /// Counts an update that adds to the room and refuses one that would take it past the 16 MiB
    /// a joiner's `sync2` can apply.
    fn account(&mut self, bytes: usize) -> Result<(), CollabError> {
        let next = self.state_bytes.saturating_add(bytes);
        if next > crate::MAX_UPDATE {
            return Err(CollabError::TooLarge(next));
        }
        self.state_bytes = next;
        Ok(())
    }

    // ------------------------------------------------------------ remote changes

    /// Validates an update against the current state in a scratch document so a rejected
    /// block cannot leave earlier blocks integrated in the live Yrs document. An update whose
    /// blocks wait for a parent it doesn't carry yet is `PendingParent`: held off the live
    /// document until its prerequisite arrives or validation rejects it.
    fn preflight_update(&self, update: &[u8]) -> Preflight {
        let full = self.full_state();
        let valid = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let scratch = Doc::new();
            let Ok(base) = Update::decode_v1(&full) else { return Preflight::Invalid };
            let Ok(incoming) = Update::decode_v1(update) else { return Preflight::Invalid };
            let mut txn = scratch.transact_mut();
            if txn.apply_update(base).is_err() || txn.apply_update(incoming).is_err() {
                return Preflight::Invalid;
            }
            if crate::schema::has_unrepresentable(&txn) {
                return Preflight::Invalid;
            }
            let store = txn.store();
            if let Some(pending) = store.pending_update() {
                return Preflight::PendingParent(pending.missing.iter().map(|(c, _)| *c).collect());
            }
            if store.pending_ds().is_some() {
                return Preflight::PendingParent(Vec::new());
            }
            Preflight::Valid
        }));
        match valid {
            Ok(p) => p,
            Err(_) => Preflight::Invalid,
        }
    }

    /// Remembers a received update hash with a bounded FIFO history.
    fn remember_seen(&mut self, hash: u64) {
        const MAX_SEEN: usize = 4096;
        if self.seen.insert(hash) {
            self.seen_order.push_back(hash);
            let mut scanned = 0;
            while self.seen_order.len() > MAX_SEEN && scanned < self.seen_order.len() {
                scanned += 1;
                let Some(old) = self.seen_order.pop_front() else { break };
                let held = self.held.iter().any(|h| {
                    let mut hasher = DefaultHasher::new();
                    h.bytes.hash(&mut hasher);
                    hasher.finish() == old
                });
                if held {
                    self.seen_order.push_back(old);
                } else {
                    self.seen.remove(&old);
                }
            }
        }
    }

    /// Applies a remote update (sync step 2 or an incremental update) to the shared document.
    /// The model follows at the next [`Replica::refresh`]. An update that skips some of a peer's
    /// changes waits until the gap is filled ([`Replica::has_gaps`]).
    pub fn apply_update(&mut self, update: &[u8]) -> Result<(), CollabError> {
        self.apply_remote(update, true)
    }

    /// `charge` false: the caller measures the merged state after integration instead (sync2).
    fn apply_remote(&mut self, update: &[u8], charge: bool) -> Result<(), CollabError> {
        if update.len() > crate::MAX_UPDATE {
            return Err(CollabError::TooLarge(update.len()));
        }
        let u = std::panic::catch_unwind(|| Update::decode_v1(update))
            .map_err(|_| CollabError::Corrupt("not an update".into()))?
            .map_err(|e| CollabError::Corrupt(e.to_string()))?;
        // A re-delivery (or a full state that repeats an earlier one byte-for-byte) adds no room
        // state; discard duplicates before rebuilding the room in preflight.
        let mut hasher = DefaultHasher::new();
        update.hash(&mut hasher);
        let hash = hasher.finish();
        if self.seen.contains(&hash) {
            return Ok(());
        }
        foreign_meta(update)?;
        // Validate every unseen update against the current state in a scratch document first so a
        // rejected block cannot leave earlier blocks integrated in the live Yrs document.
        match self.preflight_update(update) {
            Preflight::Valid => {}
            Preflight::PendingParent(missing) => {
                let mut missing = missing;
                for c in self.gap_missing(&u) {
                    if !missing.contains(&c) {
                        missing.push(c);
                    }
                }
                return self.hold(update, charge, hash, missing);
            }
            Preflight::Invalid => return Err(CollabError::Corrupt("the update couldn't be applied atomically".into())),
        }
        if self.gap(&u) {
            let missing = self.gap_missing(&u);
            return self.hold(update, charge, hash, missing);
        }
        let touched = clients_of(&u);
        if charge {
            self.account(update.len())?;
        }
        self.integrate(u)?;
        self.remember_seen(hash);
        self.drain_held(&touched)?;
        Ok(())
    }

    fn gap_missing(&self, u: &Update) -> Vec<ClientID> {
        let have = self.doc.transact().state_vector();
        u.state_vector_lower().iter().filter(|(c, clock)| **clock > have.get(c)).map(|(c, _)| *c).collect()
    }

    /// Keeps an update waiting for an earlier clock or its missing parent, within the held set's
    /// count and byte bounds.
    fn hold(&mut self, update: &[u8], charge: bool, hash: u64, missing: Vec<ClientID>) -> Result<(), CollabError> {
        if self.held.len() >= MAX_HELD {
            let old = self.held.remove(0);
            self.held_bytes = self.held_bytes.saturating_sub(old.bytes.len());
            let mut old_hash = DefaultHasher::new();
            old.bytes.hash(&mut old_hash);
            let old_hash = old_hash.finish();
            self.seen.remove(&old_hash);
            if let Some(pos) = self.seen_order.iter().position(|h| *h == old_hash) {
                self.seen_order.remove(pos);
            }
        }
        if self.held_bytes.saturating_add(update.len()) > crate::MAX_UPDATE {
            return Err(CollabError::TooLarge(self.held_bytes.saturating_add(update.len())));
        }
        self.held_bytes = self.held_bytes.saturating_add(update.len());
        self.held.push(HeldUpdate { bytes: update.to_vec(), charge, missing });
        self.remember_seen(hash);
        Ok(())
    }

    /// Applies deferred updates whose dependencies have arrived and drops any that fail validation
    /// once their prerequisite is present. Only entries waiting on a client touched by the latest
    /// accepted update are revalidated.
    fn drain_held(&mut self, touched: &HashSet<ClientID>) -> Result<(), CollabError> {
        let mut touched = touched.clone();
        loop {
            let mut next: Option<(usize, bool)> = None;
            for i in 0..self.held.len() {
                let check = {
                    let entry = &self.held[i];
                    entry.missing.is_empty() || entry.missing.iter().any(|c| touched.contains(c))
                };
                if !check {
                    continue;
                }
                let mut gap_missing = None;
                let pre = {
                    let entry = &self.held[i];
                    let Ok(u) = Update::decode_v1(&entry.bytes) else {
                        next = Some((i, false));
                        break;
                    };
                    if self.gap(&u) {
                        gap_missing = Some(self.gap_missing(&u));
                        Preflight::PendingParent(Vec::new())
                    } else {
                        self.preflight_update(&entry.bytes)
                    }
                };
                if let Some(missing) = gap_missing {
                    // Wait for every client whose earlier clocks are missing too, so the entry
                    // wakes when a gap client (not only its missing parent) arrives (#8297).
                    self.held[i].missing = missing;
                    continue;
                }
                match pre {
                    Preflight::Valid => {
                        next = Some((i, true));
                        break;
                    }
                    Preflight::Invalid => {
                        next = Some((i, false));
                        break;
                    }
                    Preflight::PendingParent(missing) => {
                        self.held[i].missing = missing;
                    }
                }
            }
            let Some((i, apply)) = next else { break };
            let entry = self.held.remove(i);
            self.held_bytes = self.held_bytes.saturating_sub(entry.bytes.len());
            if !apply {
                log::warn!("collab: dropping a deferred update that failed validation once its prerequisite arrived");
                continue;
            }
            let Ok(u) = Update::decode_v1(&entry.bytes) else { continue };
            touched.extend(clients_of(&u));
            if entry.charge {
                self.account(entry.bytes.len())?;
                if let Err(e) = self.integrate(u) {
                    self.state_bytes = self.state_bytes.saturating_sub(entry.bytes.len());
                    match e {
                        CollabError::TooLarge(n) => return Err(CollabError::TooLarge(n)),
                        e => log::warn!("collab: a held update failed: {e}"),
                    }
                }
            } else {
                if let Some(size) = self.merged_state_size(&entry.bytes)
                    && size > crate::MAX_UPDATE
                {
                    return Err(CollabError::TooLarge(size));
                }
                match self.integrate(u) {
                    Ok(()) => {
                        self.state_bytes = self.merged_state_size(&entry.bytes).unwrap_or_else(|| self.full_state().len());
                        if self.state_bytes > crate::MAX_UPDATE {
                            return Err(CollabError::TooLarge(self.state_bytes));
                        }
                    }
                    Err(e @ CollabError::TooLarge(_)) => return Err(e),
                    Err(e) => log::warn!("collab: a held update failed: {e}"),
                }
            }
        }
        Ok(())
    }

    /// Applies a `sync2` answer exactly: after integrating, the counter is the encoded room state
    /// as it actually is, so state repeated from broadcasts is not counted twice (#8297).
    pub fn apply_sync2(&mut self, update: &[u8]) -> Result<(), CollabError> {
        if update.len() > crate::MAX_UPDATE {
            return Err(CollabError::TooLarge(update.len()));
        }
        // Measure the merged state in a scratch document before touching the live replica: a
        // refused sync2 must leave the accepted prefix (and any earlier held updates) untouched.
        if let Some(size) = self.merged_state_size(update)
            && size > crate::MAX_UPDATE
        {
            return Err(CollabError::TooLarge(size));
        }
        let before = self.state_bytes;
        // The reply already covers state this replica may have received by broadcast while its
        // sync1 was in flight; charge the result of the merge, not the reply's bytes.
        if let Err(e) = self.apply_remote(update, false) {
            self.state_bytes = before;
            return Err(e);
        }
        self.state_bytes = self.full_state().len();
        if self.state_bytes > crate::MAX_UPDATE {
            return Err(CollabError::TooLarge(self.state_bytes));
        }
        Ok(())
    }

    fn merged_state_size(&self, update: &[u8]) -> Option<usize> {
        let full = self.full_state();
        // Decoding an update can panic on malformed input (an overlong signed integer in debug
        // builds): catch it here as `apply_remote` does, so `apply_sync2` falls through to it
        // and reports `Corrupt` instead of unwinding (#8297).
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let scratch = Doc::new();
            let base = Update::decode_v1(&full).ok()?;
            let incoming = Update::decode_v1(update).ok()?;
            let mut txn = scratch.transact_mut();
            txn.apply_update(base).ok()?;
            txn.apply_update(incoming).ok()?;
            Some(txn.encode_state_as_update_v1(&StateVector::default()).len())
        }))
        .ok()
        .flatten()
    }

    /// Whether `u` starts past what we have of one of its clients.
    fn gap(&self, u: &Update) -> bool {
        let have = self.doc.transact().state_vector();
        u.state_vector_lower().iter().any(|(c, clock)| *clock > have.get(c))
    }

    fn integrate(&mut self, u: Update) -> Result<(), CollabError> {
        let doc = self.doc.clone();
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let mut txn = doc.transact_mut_with(REMOTE);
            txn.apply_update(u).map_err(|e| CollabError::Corrupt(e.to_string()))
        }));
        match r {
            Ok(r) => r,
            Err(_) => Err(CollabError::Corrupt("the update couldn't be applied".into())),
        }
    }

    /// Some updates wait for others that haven't arrived: ask the peers for them (sync step 1).
    pub fn has_gaps(&self) -> bool {
        let txn = self.doc.transact();
        let store = txn.store();
        !self.held.is_empty() || store.pending_ds().is_some() || store.pending_update().is_some()
    }

    /// Whether remote changes (or an undo) are waiting for [`Replica::refresh`].
    pub fn has_changes(&self) -> bool {
        lock(&self.changes).any() || self.base.is_none()
    }

    /// Brings remote changes into the model. `cur` is the engine's document, already committed
    /// (so it equals the last synced one). While joining, this builds the first document once
    /// the room's arrived (keeping `cur`'s styles and settings where the room has none). `None`:
    /// nothing to do.
    pub fn refresh(&mut self, cur: &Document) -> Result<Option<Refreshed>, CollabError> {
        if self.base.is_none() {
            if !self.check_meta()? {
                return Ok(None);
            }
            *lock(&self.changes) = Changes::default();
            let (doc, rev_ids) = {
                let txn = self.doc.transact();
                let shared = shared_revisions(&txn);
                let mut revisions = Vec::with_capacity(shared.len());
                let mut ids = Vec::with_capacity(shared.len());
                let mut to_local = HashMap::with_capacity(shared.len());
                for (local, (id, rev)) in shared.into_iter().enumerate() {
                    to_local.insert(id, local as u32);
                    ids.push(id);
                    revisions.push(rev);
                }
                let _guard = revisions_to_local(to_local);
                let mut d = cur.clone();
                d.body = Vec::new();
                d.revisions = revisions;
                read_roots(&txn, &mut d, None, &MAP_ROOTS);
                d.body = read_body(&txn, None, &HashMap::new(), &HashSet::new()).0;
                // Joining brings the room's chat in.
                d.chat = Arc::new(crate::chat::read(&txn));
                d.ensure_nonempty();
                (d, ids)
            };
            let mut doc = doc;
            self.rev_ids = rev_ids;
            self.note_ids(&doc);
            doc.set_id_space(self.id_space());
            self.base = Some(doc.clone());
            self.index_body();
            return Ok(Some(Refreshed { doc, changed: vec![], structural: true, chat: true }));
        }
        let ch = std::mem::take(&mut *lock(&self.changes));
        if !ch.any() {
            return Ok(None);
        }
        if ch.meta {
            self.check_meta()?;
        }
        let Some(base) = self.base.clone() else { return Ok(None) };
        let mut doc = base.clone();
        let mut changed = Vec::new();
        let structural = !ch.roots.is_empty();
        let (rev_ids, _) = {
            let txn = self.doc.transact();
            let (rev_ids, to_local) = if ch.roots.contains("settings") {
                let shared = shared_revisions(&txn);
                let mut ids = Vec::new();
                let mut revisions = Vec::new();
                let mut seen = HashSet::new();
                // Keep this peer's local revision order (and base blocks' indexes) stable; a
                // revision this peer had keeps its slot even if another peer dropped its unused
                // record, and newly seen shared revisions append in id order (#8297).
                for (i, rev) in base.revisions.iter().enumerate() {
                    if let Some(id) = self.rev_ids.get(i).copied() {
                        let current = shared.iter().find(|(sid, _)| *sid == id).map(|(_, r)| r.clone()).unwrap_or_else(|| rev.clone());
                        ids.push(id);
                        revisions.push(current);
                        seen.insert(id);
                    }
                }
                for (id, rev) in shared {
                    if !seen.contains(&id) {
                        ids.push(id);
                        revisions.push(rev);
                    }
                }
                doc.revisions = revisions;
                let map = ids.iter().enumerate().map(|(i, id)| (*id, i as u32)).collect();
                (ids, map)
            } else {
                let map = self.rev_ids.iter().enumerate().map(|(i, id)| (*id, i as u32)).collect();
                (self.rev_ids.clone(), map)
            };
            let _guard = revisions_to_local(to_local);
            if ch.chat {
                doc.chat = Arc::new(crate::chat::read(&txn));
            }
            if ch.body_list || !ch.body_blocks.is_empty() {
                let (body, fresh) = read_body(&txn, Some(&base.body), &self.body_ids, &ch.body_blocks);
                doc.body = body;
                changed.extend(fresh.into_iter().map(|i| (StoryRef::Body, Path::top(i))));
            }
            if structural {
                let mut roots: Vec<&str> = ch.roots.iter().copied().collect();
                // Stories and comments share ids: read them together, so a story id freed in one
                // and taken in another (updates arriving out of order) never hides either.
                if roots.iter().any(|r| STORY_ROOTS.contains(r) || *r == "comments") {
                    for r in STORY_ROOTS.into_iter().chain(["comments"]) {
                        if !roots.contains(&r) {
                            roots.push(r);
                        }
                    }
                }
                read_roots(&txn, &mut doc, Some(&base), &roots);
                for (id, p) in &doc.parts {
                    if base.parts.get(id) != Some(p) {
                        changed.push((StoryRef::Part(*id), Path::top(0)));
                    }
                }
            }
            (rev_ids, ())
        };
        self.rev_ids = rev_ids;
        doc.ensure_nonempty();
        self.note_ids(&doc);
        doc.set_id_space(self.id_space());
        self.base = Some(doc.clone());
        self.index_body();
        Ok(Some(Refreshed { doc, changed, structural, chat: ch.chat }))
    }

    // ------------------------------------------------------------ undo

    /// Undoes this person's last change (only theirs). Returns the update to send; the model
    /// follows at [`Replica::refresh`]. `None`: nothing to undo.
    pub fn undo(&mut self) -> Result<Option<Vec<u8>>, CollabError> {
        self.pop(true)
    }

    /// Redoes the last undone change.
    pub fn redo(&mut self) -> Result<Option<Vec<u8>>, CollabError> {
        self.pop(false)
    }

    fn pop(&mut self, undo: bool) -> Result<Option<Vec<u8>>, CollabError> {
        if self.base.is_none() {
            return Err(CollabError::NotReady);
        }
        let can = if undo { self.undo.can_undo() } else { self.undo.can_redo() };
        if !can {
            return Ok(None);
        }
        // The next commit starts a new step.
        self.tick.fetch_add(1, Ordering::SeqCst);
        let um = &mut self.undo;
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| if undo { um.undo_blocking() } else { um.redo_blocking() }));
        if r.is_err() {
            return Err(CollabError::Other("undo failed".into()));
        }
        let update = self.take_outbox()?;
        if let Some(u) = &update {
            self.account(u.len())?;
        }
        Ok(update)
    }

    pub fn can_undo(&self) -> bool {
        self.undo.can_undo()
    }

    pub fn can_redo(&self) -> bool {
        self.undo.can_redo()
    }

    /// Discards the redo stack, so a rolled-back change cannot be redone.
    pub fn clear_redo(&mut self) {
        self.undo.clear_redo();
    }

    // ------------------------------------------------------------ sync

    /// Sync step 1: our state vector.
    pub fn state_vector(&self) -> Vec<u8> {
        self.doc.transact().state_vector().encode_v1()
    }

    /// Whether a peer's state vector shows changes this document lacks.
    pub fn lacks(&self, sv: &[u8]) -> bool {
        let Ok(theirs) = StateVector::decode_v1(sv) else { return false };
        let ours = self.doc.transact().state_vector();
        theirs.iter().any(|(c, clock)| *clock > ours.get(c))
    }

    /// Sync step 2: what a peer with state vector `sv` lacks.
    pub fn diff_for(&self, sv: &[u8]) -> Result<Vec<u8>, CollabError> {
        let sv = StateVector::decode_v1(sv).map_err(|e| CollabError::Corrupt(e.to_string()))?;
        Ok(self.doc.transact().encode_state_as_update_v1(&sv))
    }

    // ------------------------------------------------------------ chat

    /// The room's chat as it is now.
    pub fn chat_now(&self) -> wordcraft_doc::chat::Chat {
        crate::chat::read(&self.doc.transact())
    }

    /// Applies a chat edit to the shared document (one transaction, outside undo). Returns the
    /// update to send (`None`: nothing changed), the messages a clear removed, and the chat
    /// after it, which the last synced document now holds too. Refused edits change nothing.
    pub fn chat(&mut self, op: &crate::chat::ChatOp) -> Result<(Option<Vec<u8>>, usize, wordcraft_doc::chat::Chat), CollabError> {
        let ydoc = self.doc.clone();
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let mut txn = ydoc.transact_mut_with(CHAT);
            crate::chat::apply(&mut txn, op)
        }));
        let removed = match r {
            Ok(Ok(n)) => n,
            Ok(Err(e)) => {
                // A refused edit wrote nothing; drop an empty transaction's update, if any.
                let _ = self.take_outbox();
                return Err(CollabError::Other(e));
            }
            Err(_) => return Err(CollabError::Other("the chat couldn't be changed".into())),
        };
        let chat = self.chat_now();
        if let Some(b) = self.base.as_mut() {
            b.chat = Arc::new(chat.clone());
        }
        let update = self.take_outbox()?;
        if let Some(u) = &update {
            self.account(u.len())?;
        }
        Ok((update, removed, chat))
    }

    /// The whole document as one update (snapshots, recovery).
    pub fn full_state(&self) -> Vec<u8> {
        self.doc.transact().encode_state_as_update_v1(&StateVector::default())
    }

    /// An upper bound on the encoded room state, used to keep every `sync2` within
    /// [`crate::MAX_UPDATE`].
    /// Re-bases the accounted size on the current full state after merging a checkpoint that is
    /// already contained in this replica.
    pub fn reset_state_bytes(&mut self) {
        self.state_bytes = self.full_state().len();
    }

    pub fn state_bytes(&self) -> usize {
        self.state_bytes
    }

    /// Re-measures the retained encoded state after a compensating undo/redo and returns its size.
    pub fn rebase_state_bytes(&mut self) -> usize {
        self.state_bytes = self.full_state().len();
        self.state_bytes
    }

    // ------------------------------------------------------------ positions

    /// `pos` (in the synced document) as a Yjs relative position, encoded: it stays with its
    /// character while others edit. `None` when the position isn't in a shared paragraph.
    pub fn sticky(&self, pos: &Pos) -> Option<Vec<u8>> {
        let base = self.base.as_ref()?;
        let p = base.para_at(pos)?;
        let txn = self.doc.transact();
        let text = text_at(&txn, pos.story, &pos.path)?;
        let y = y_of_byte(p, pos.off);
        let len = text.len(&txn);
        let s = if y >= len && len > 0 { text.sticky_index(&txn, len, Assoc::Before) } else { text.sticky_index(&txn, y.min(len), Assoc::After) };
        s.or_else(|| StickyIndex::at(&txn, yrs::branch::BranchPtr::from(AsRef::<yrs::branch::Branch>::as_ref(&text)), 0, Assoc::Before))
            .map(|s| s.encode_v1())
    }

    /// Where an encoded relative position is now, in the synced document (after
    /// [`Replica::refresh`]). `None` when its paragraph is gone.
    pub fn resolve(&self, sticky: &[u8]) -> Option<Pos> {
        let base = self.base.as_ref()?;
        let s = std::panic::catch_unwind(|| StickyIndex::decode_v1(sticky)).ok()?.ok()?;
        let txn = self.doc.transact();
        let off = s.get_offset(&txn)?;
        let text = XmlTextRef::from(off.branch);
        let (story, path) = path_of(&txn, &text)?;
        let p = base.para(story, &path)?;
        Some(Pos { story, path, off: byte_of_y(p, off.index) })
    }
}

// ---------------------------------------------------------------- positions in the shared document

/// The XmlText of the paragraph at `path` in `story`.
fn text_at<T: ReadTxn>(txn: &T, story: StoryRef, path: &Path) -> Option<XmlTextRef> {
    let f = story_fragment(txn, story)?;
    let (first, rest) = path.0.split_first()?;
    let mut el = block_slots(txn, &f).get(*first as usize)?.1.clone();
    let mut rest = rest;
    while let [r, c, b, more @ ..] = rest {
        let tr = children_tagged(txn, &el, "tr").get(*r as usize)?.1.clone();
        let tc = children_tagged(txn, &tr, "tc").get(*c as usize)?.1.clone();
        el = block_slots(txn, &tc).get(*b as usize)?.1.clone();
        rest = more;
    }
    if !rest.is_empty() || el.try_tag().map(|t| t.as_ref()) != Some("p") {
        return None;
    }
    text_of(txn, &el)
}

/// A story's fragment.
fn story_fragment<T: ReadTxn>(txn: &T, story: StoryRef) -> Option<XmlFragmentRef> {
    match story {
        StoryRef::Body => txn.get_xml_fragment("body"),
        StoryRef::Part(id) => {
            let key = id.to_string();
            for root in STORY_ROOTS {
                if let Some(m) = txn.get_map(root).and_then(|r| sub_map(txn, &r, &key)) {
                    return sub_fragment(txn, &m, "content");
                }
            }
            let comments = txn.get_map("comments")?;
            for (_, v) in comments.iter(txn) {
                if let Out::YMap(m) = v
                    && out_json(m.get(txn, "story")).and_then(|s| s.as_u64()) == Some(u64::from(id))
                {
                    return sub_fragment(txn, &m, "content");
                }
            }
            None
        }
    }
}

/// Which story a fragment is.
fn story_of<T: ReadTxn>(txn: &T, f: &XmlFragmentRef) -> Option<StoryRef> {
    let id = branch_id(f);
    if txn.get_xml_fragment("body").is_some_and(|b| branch_id(&b) == id) {
        return Some(StoryRef::Body);
    }
    for root in STORY_ROOTS {
        let Some(r) = txn.get_map(root) else { continue };
        for (k, v) in r.iter(txn) {
            if let Out::YMap(m) = v
                && sub_fragment(txn, &m, "content").is_some_and(|c| branch_id(&c) == id)
            {
                return k.parse().ok().map(StoryRef::Part);
            }
        }
    }
    let comments = txn.get_map("comments")?;
    for (_, v) in comments.iter(txn) {
        if let Out::YMap(m) = v
            && sub_fragment(txn, &m, "content").is_some_and(|c| branch_id(&c) == id)
        {
            return out_json(m.get(txn, "story")).and_then(|s| s.as_u64()).and_then(|s| u32::try_from(s).ok()).map(StoryRef::Part);
        }
    }
    None
}

fn index_in<T: ReadTxn>(list: &[(u32, XmlElementRef)], el: &XmlElementRef, _txn: &T) -> Option<u32> {
    let id = branch_id(el);
    list.iter().position(|(_, e)| branch_id(e) == id).map(|i| i as u32)
}

/// The story and block path of a paragraph's text.
fn path_of<T: ReadTxn>(txn: &T, text: &XmlTextRef) -> Option<(StoryRef, Path)> {
    let XmlOut::Element(mut el) = text.parent()? else { return None };
    let mut rev: Vec<u32> = Vec::new();
    for _ in 0..=MAX_DEPTH {
        match el.parent()? {
            XmlOut::Fragment(f) => {
                rev.push(index_in(&block_slots(txn, &f), &el, txn)?);
                rev.reverse();
                return Some((story_of(txn, &f)?, Path(rev)));
            }
            XmlOut::Element(tc) => {
                rev.push(index_in(&block_slots(txn, &tc), &el, txn)?);
                let XmlOut::Element(tr) = tc.parent()? else { return None };
                rev.push(index_in(&children_tagged(txn, &tr, "tc"), &tc, txn)?);
                let XmlOut::Element(table) = tr.parent()? else { return None };
                rev.push(index_in(&children_tagged(txn, &table, "tr"), &tr, txn)?);
                el = table;
            }
            XmlOut::Text(_) => return None,
        }
    }
    None
}

// ---------------------------------------------------------------- reading the shared document

/// The body; unchanged top-level blocks (by element, not in `dirty`) are `base`'s own. Also the
/// indexes of the blocks read afresh.
fn read_body<T: ReadTxn>(txn: &T, base: Option<&Blocks>, ids: &HashMap<BranchID, Arc<Block>>, dirty: &HashSet<BranchID>) -> (Blocks, Vec<usize>) {
    let Some(body) = txn.get_xml_fragment("body") else { return (Vec::new(), Vec::new()) };
    let mut out = Vec::new();
    let mut fresh = Vec::new();
    for (_, el) in block_slots(txn, &body) {
        let id = branch_id(&el);
        let hint = ids.get(&id);
        if let Some(b) = hint
            && !dirty.contains(&id)
        {
            out.push(b.clone());
            continue;
        }
        let hint = hint.or_else(|| base.and_then(|b| b.get(out.len())));
        if let Some(b) = read_block(txn, &el, hint, 0) {
            if !hint.is_some_and(|h| Arc::ptr_eq(h, &b)) {
                fresh.push(out.len());
            }
            out.push(b);
        }
    }
    (out, fresh)
}

/// Reads the given roots into `d` (stories, comments, styles, lists, settings, media, files).
/// A root the room doesn't have yet leaves `d`'s value.
fn read_roots<T: ReadTxn>(txn: &T, d: &mut Document, base: Option<&Document>, roots: &[&str]) {
    let hint_part = |id: u32| base.and_then(|b| b.parts.get(&id));
    for root in STORY_ROOTS {
        if !roots.contains(&root) {
            continue;
        }
        let Some(r) = txn.get_map(root) else { continue };
        d.parts.retain(|_, p| story_root(p.kind) != Some(root));
        for (k, v) in r.iter(txn) {
            let (Ok(id), Out::YMap(m)) = (k.parse::<u32>(), v) else { continue };
            let Some(kind) = out_str(m.get(txn, "kind")).and_then(|k| kind_of(&k)) else { continue };
            if story_root(kind) != Some(root) {
                continue;
            }
            let hint = hint_part(id);
            let mut blocks = sub_fragment(txn, &m, "content").map(|f| read_blocks(txn, &f, hint.map(|p| &p.blocks), 0)).unwrap_or_default();
            if blocks.is_empty() {
                blocks.push(Arc::new(Block::Para(Paragraph::new())));
            }
            let body: TextBody = out_json(m.get(txn, "body")).and_then(from_json).unwrap_or_default();
            d.parts.insert(id, Part { kind, blocks, body });
        }
    }
    if roots.contains(&"comments") {
        read_comments(txn, d, base);
    }
    if roots.contains(&"styles") {
        read_styles(txn, d);
    }
    if roots.contains(&"numbering") {
        read_numbering(txn, d);
    }
    if roots.contains(&"settings")
        && let Some(r) = txn.get_map("settings")
    {
        for key in SETTINGS_KEYS {
            if let Some(v) = out_json(r.get(txn, key)) {
                set_settings_value(d, key, v);
            } else if key == "ribbon" && r.contains_key(txn, key) {
                d.ribbon = None;
            } else if key == "glossary" && r.contains_key(txn, key) {
                d.glossary.clear();
            } else if key == "fitState" && r.contains_key(txn, key) {
                // An explicit clear (an undone Fit One Page) empties the stored fit state (#8297).
                d.fit_state = None;
            }
        }
    }
    for (root, files) in [("media", false), ("files", true)] {
        if !roots.contains(&root) {
            continue;
        }
        let Some(r) = txn.get_map(root) else { continue };
        let mut out = BTreeMap::new();
        for (k, v) in r.iter(txn) {
            if let Out::Any(Any::Buffer(b)) = v {
                out.insert(k.to_string(), Arc::new(b.to_vec()));
            }
        }
        if files {
            d.passthrough = out;
        } else {
            d.media = out;
        }
    }
}

/// The `comments` root into `d`: the comments and their stories.
fn read_comments<T: ReadTxn>(txn: &T, d: &mut Document, base: Option<&Document>) {
    let hint_part = |id: u32| base.and_then(|b| b.parts.get(&id));
    let Some(r) = txn.get_map("comments") else { return };
    d.parts.retain(|_, p| p.kind != PartKind::Comment);
    d.comments.clear();
    for (k, v) in r.iter(txn) {
        let (Ok(cid), Out::YMap(m)) = (k.parse::<u32>(), v) else { continue };
        let get = |key: &str| out_json(m.get(txn, key));
        let s = |key: &str| get(key).and_then(|v| v.as_str().map(str::to_string));
        let Some(story) = get("story").and_then(|v| v.as_u64()).and_then(|v| u32::try_from(v).ok()) else { continue };
        if d.parts.get(&story).is_some_and(|p| p.kind != PartKind::Comment) {
            continue;
        }
        let c = Comment {
            author: s("author").unwrap_or_default(),
            initials: s("initials").unwrap_or_default(),
            date: s("date").unwrap_or_default(),
            parent: get("parent").and_then(|v| v.as_u64()).and_then(|v| u32::try_from(v).ok()),
            resolved: get("resolved").and_then(|v| v.as_bool()).unwrap_or(false),
            part: story,
            durable_id: s("durableId"),
            date_utc: s("dateUtc"),
        };
        let hint = hint_part(story);
        let mut blocks = sub_fragment(txn, &m, "content").map(|f| read_blocks(txn, &f, hint.map(|p| &p.blocks), 0)).unwrap_or_default();
        if blocks.is_empty() {
            blocks.push(Arc::new(Block::Para(Paragraph::new())));
        }
        d.parts.insert(story, Part { kind: PartKind::Comment, blocks, body: TextBody::default() });
        d.comments.insert(cid, c);
    }
}

/// The `styles` root (with `styleOrder`) into `d`, unless it is empty.
fn read_styles<T: ReadTxn>(txn: &T, d: &mut Document) {
    let Some(r) = txn.get_map("styles") else { return };
    if r.len(txn) == 0 {
        return;
    }
    let mut sheet = (*d.styles).clone();
    if let Some(Json::Object(def)) = out_json(r.get(txn, STYLE_DEFAULTS)) {
        if let Some(v) = def.get("defaultChr") {
            sheet.default_chr = from_json(v.clone()).unwrap_or_default();
        }
        if let Some(v) = def.get("defaultPara") {
            sheet.default_para = from_json(v.clone()).unwrap_or_default();
        }
        sheet.default_para_present = def.get("defaultParaPresent").and_then(Json::as_bool).unwrap_or(false);
        sheet.latent_styles = def.get("latentStyles").and_then(|v| v.as_str().map(str::to_string));
    }
    let mut by_id: BTreeMap<String, wordcraft_doc::Style> = BTreeMap::new();
    for (k, v) in r.iter(txn) {
        if k == STYLE_DEFAULTS {
            continue;
        }
        if let Out::Any(a) = v
            && let Some(mut st) = from_json::<wordcraft_doc::Style>(to_json(&a))
        {
            st.id = k.to_string();
            by_id.insert(k.to_string(), st);
        }
    }
    let mut styles = Vec::with_capacity(by_id.len());
    if let Some(order) = txn.get_array("styleOrder") {
        for v in order.iter(txn) {
            if let Some(id) = out_str(Some(v))
                && let Some(st) = by_id.remove(&*id)
            {
                styles.push(st);
            }
        }
    }
    styles.extend(by_id.into_values());
    sheet.styles = styles;
    d.styles = Arc::new(sheet);
}

/// The `numbering` root into `d`, unless it is empty.
fn read_numbering<T: ReadTxn>(txn: &T, d: &mut Document) {
    let Some(r) = txn.get_map("numbering") else { return };
    if r.len(txn) == 0 {
        // The shared map exists and is empty: the definitions were all removed (an undone list),
        // so drop the stale ones instead of leaving references without definitions. The allocator
        // state lives outside these vectors and is retained.
        let numbering = Arc::make_mut(&mut d.numbering);
        numbering.abstracts.clear();
        numbering.nums.clear();
        return;
    }
    let mut abstracts = Vec::new();
    let mut nums = Vec::new();
    for (k, v) in r.iter(txn) {
        let Out::Any(a) = v else { continue };
        if k.starts_with('a') {
            if let Some(x) = from_json::<wordcraft_doc::numbering::AbstractNum>(to_json(&a)) {
                abstracts.push(x);
            }
        } else if k.starts_with('n')
            && let Some(x) = from_json::<wordcraft_doc::numbering::Num>(to_json(&a))
        {
            nums.push(x);
        }
    }
    abstracts.sort_by_key(|a| a.id);
    nums.sort_by_key(|n| n.id);
    let numbering = Arc::make_mut(&mut d.numbering);
    numbering.abstracts = abstracts;
    numbering.nums = nums;
}

// ---------------------------------------------------------------- writing the shared document

/// Writes `cur` into the shared document: all of it (`base` `None`, seeding), or what changed
/// since `base`.
fn write_doc(txn: &mut TransactionMut, base: Option<&Document>, cur: &Document) {
    let body = txn.get_or_insert_xml_fragment("body");
    match base {
        None => write_blocks(txn, &body, &cur.body),
        Some(b) => {
            let same = b.body.len() == cur.body.len() && b.body.iter().zip(&cur.body).all(|(x, y)| Arc::ptr_eq(x, y));
            if !same {
                update_blocks(txn, &body, &b.body, &cur.body, 0);
            }
        }
    }
    write_parts(txn, base, cur);
    write_comments(txn, base, cur);
    if base.is_none_or(|b| b.styles != cur.styles) {
        write_styles(txn, base, cur);
    }
    if base.is_none_or(|b| b.numbering != cur.numbering) {
        write_numbering(txn, base, cur);
    }
    let settings = txn.get_or_insert_map("settings");
    let unchanged = base.is_some_and(|b| same_settings(b, cur));
    let now = if unchanged { BTreeMap::new() } else { settings_values(cur) };
    let before = if unchanged { None } else { base.map(settings_values) };
    for (k, v) in now {
        if before.as_ref().is_none_or(|b| b.get(k) != Some(&v)) {
            if v.is_null() {
                // An explicit cleared value, not a deleted key: the reader can then tell the
                // room's clear from a key it was never given (which leaves the old value).
                settings.insert(txn, k, Any::Null);
            } else {
                settings.insert(txn, k, to_any(&v));
            }
        }
    }
    for (root, now, before) in [("media", &cur.media, base.map(|b| &b.media)), ("files", &cur.passthrough, base.map(|b| &b.passthrough))] {
        if before.is_some_and(|b| b == now) {
            continue;
        }
        let m = txn.get_or_insert_map(root);
        for (k, v) in now {
            if before.is_none_or(|b| b.get(k).is_none_or(|x| !Arc::ptr_eq(x, v) && x != v)) {
                m.insert(txn, k.as_str(), Any::Buffer(Arc::from(v.as_slice())));
            }
        }
        if let Some(b) = before {
            for k in b.keys() {
                if !now.contains_key(k) {
                    m.remove(txn, k);
                }
            }
        }
    }
}

fn new_story(txn: &mut TransactionMut, root: &MapRef, id: u32, part: &Part) {
    let m: MapRef = root.insert(txn, id.to_string(), MapPrelim::default());
    m.insert(txn, "kind", kind_name(part.kind));
    let content: XmlFragmentRef = m.insert(txn, "content", XmlFragmentPrelim::new::<_, ()>(Vec::new()));
    write_blocks(txn, &content, &part.blocks);
    if !part.body.is_default()
        && let Ok(v) = serde_json::to_value(part.body)
    {
        m.insert(txn, "body", to_any(&v));
    }
}

/// Whether two block lists are the same (shared blocks first: an edit copies only what it
/// touches).
fn same_blocks(a: &Blocks, b: &Blocks) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| Arc::ptr_eq(x, y) || x == y)
}

fn same_part(a: &Part, b: &Part) -> bool {
    a.kind == b.kind && a.body == b.body && same_blocks(&a.blocks, &b.blocks)
}

fn same_parts(a: &Document, b: &Document) -> bool {
    a.parts.len() == b.parts.len() && a.parts.iter().zip(&b.parts).all(|((i, x), (j, y))| i == j && same_part(x, y))
}

/// Whether the `settings` root's values are the same.
fn same_settings(a: &Document, b: &Document) -> bool {
    a.settings == b.settings
        && a.last_section == b.last_section
        && a.core == b.core
        && a.sources == b.sources
        && a.custom_props == b.custom_props
        && a.footnote_separators == b.footnote_separators
        && a.endnote_separators == b.endnote_separators
        && a.ribbon == b.ribbon
        && a.glossary == b.glossary
        && a.fit_state == b.fit_state
}

/// Reads the shared revision records (`settings["revision:<id>"]`) in stable id order.
fn shared_revisions<T: ReadTxn>(txn: &T) -> Vec<(u32, wordcraft_doc::Revision)> {
    let Some(settings) = txn.get_map("settings") else { return Vec::new() };
    let mut out: Vec<(u32, wordcraft_doc::Revision)> = Vec::new();
    for (key, value) in settings.iter(txn) {
        let Some(id) = key.strip_prefix(REVISION_PREFIX).and_then(|s| s.parse::<u32>().ok()) else { continue };
        if let Some(rev) = out_json(Some(value)).and_then(from_json::<wordcraft_doc::Revision>) {
            out.push((id, rev));
        }
    }
    out.sort_by_key(|(id, _)| *id);
    out
}

/// The key a value is serialized under, when it names a revision reference.
#[derive(Clone, Copy, PartialEq, Eq)]
enum RefKey {
    None,
    Ins,
    Del,
    Rev,
}

impl RefKey {
    fn of(key: &str) -> RefKey {
        match key {
            "ins" => RefKey::Ins,
            "del" => RefKey::Del,
            "rev" => RefKey::Rev,
            _ => RefKey::None,
        }
    }
}

/// A `Serialize` sink that records the numbers under `ins`/`del`/`rev` keys into a set: it walks
/// the model's own serialization without building a JSON tree (or any string), so checking an
/// undone revision slot's references costs no per-edit document copy.
struct RefScan<'a> {
    out: &'a mut HashSet<u32>,
    key: RefKey,
}

impl<'a> RefScan<'a> {
    fn unsigned(self, n: u64) {
        if self.key != RefKey::None
            && let Ok(n) = u32::try_from(n)
        {
            self.out.insert(n);
        }
    }

    fn signed(self, n: i64) {
        if self.key != RefKey::None
            && let Ok(n) = u32::try_from(n)
        {
            self.out.insert(n);
        }
    }

    fn seq(self) -> SeqScan<'a> {
        SeqScan { out: self.out }
    }

    fn map(self) -> MapScan<'a> {
        MapScan { out: self.out, key: RefKey::None }
    }

    fn fields(self) -> StructScan<'a> {
        StructScan { out: self.out }
    }
}

/// Why a value could not be scanned: never.
#[derive(Debug)]
struct RefScanError;

impl std::fmt::Display for RefScanError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("revision scan")
    }
}

impl std::error::Error for RefScanError {}

impl serde::ser::Error for RefScanError {
    fn custom<T: std::fmt::Display>(_: T) -> Self {
        RefScanError
    }
}

impl<'a> serde::Serializer for RefScan<'a> {
    type Ok = ();
    type Error = RefScanError;
    type SerializeSeq = SeqScan<'a>;
    type SerializeTuple = SeqScan<'a>;
    type SerializeTupleStruct = SeqScan<'a>;
    type SerializeTupleVariant = SeqScan<'a>;
    type SerializeMap = MapScan<'a>;
    type SerializeStruct = StructScan<'a>;
    type SerializeStructVariant = StructScan<'a>;

    fn serialize_bool(self, _: bool) -> Result<(), RefScanError> {
        Ok(())
    }

    fn serialize_i8(self, v: i8) -> Result<(), RefScanError> {
        self.signed(i64::from(v));
        Ok(())
    }

    fn serialize_i16(self, v: i16) -> Result<(), RefScanError> {
        self.signed(i64::from(v));
        Ok(())
    }

    fn serialize_i32(self, v: i32) -> Result<(), RefScanError> {
        self.signed(i64::from(v));
        Ok(())
    }

    fn serialize_i64(self, v: i64) -> Result<(), RefScanError> {
        self.signed(v);
        Ok(())
    }

    fn serialize_u8(self, v: u8) -> Result<(), RefScanError> {
        self.unsigned(u64::from(v));
        Ok(())
    }

    fn serialize_u16(self, v: u16) -> Result<(), RefScanError> {
        self.unsigned(u64::from(v));
        Ok(())
    }

    fn serialize_u32(self, v: u32) -> Result<(), RefScanError> {
        self.unsigned(u64::from(v));
        Ok(())
    }

    fn serialize_u64(self, v: u64) -> Result<(), RefScanError> {
        self.unsigned(v);
        Ok(())
    }

    fn serialize_f32(self, _: f32) -> Result<(), RefScanError> {
        Ok(())
    }

    fn serialize_f64(self, _: f64) -> Result<(), RefScanError> {
        Ok(())
    }

    fn serialize_char(self, _: char) -> Result<(), RefScanError> {
        Ok(())
    }

    fn serialize_str(self, _: &str) -> Result<(), RefScanError> {
        Ok(())
    }

    fn serialize_bytes(self, _: &[u8]) -> Result<(), RefScanError> {
        Ok(())
    }

    fn serialize_none(self) -> Result<(), RefScanError> {
        Ok(())
    }

    fn serialize_some<T: ?Sized + serde::Serialize>(self, value: &T) -> Result<(), RefScanError> {
        value.serialize(self)
    }

    fn serialize_unit(self) -> Result<(), RefScanError> {
        Ok(())
    }

    fn serialize_unit_struct(self, _: &'static str) -> Result<(), RefScanError> {
        Ok(())
    }

    fn serialize_unit_variant(self, _: &'static str, _: u32, _: &'static str) -> Result<(), RefScanError> {
        Ok(())
    }

    fn serialize_newtype_struct<T: ?Sized + serde::Serialize>(self, _: &'static str, value: &T) -> Result<(), RefScanError> {
        value.serialize(self)
    }

    fn serialize_newtype_variant<T: ?Sized + serde::Serialize>(
        self,
        _: &'static str,
        _: u32,
        variant: &'static str,
        value: &T,
    ) -> Result<(), RefScanError> {
        value.serialize(RefScan { out: self.out, key: RefKey::of(variant) })
    }

    fn serialize_seq(self, _: Option<usize>) -> Result<SeqScan<'a>, RefScanError> {
        Ok(self.seq())
    }

    fn serialize_tuple(self, _: usize) -> Result<SeqScan<'a>, RefScanError> {
        Ok(self.seq())
    }

    fn serialize_tuple_struct(self, _: &'static str, _: usize) -> Result<SeqScan<'a>, RefScanError> {
        Ok(self.seq())
    }

    fn serialize_tuple_variant(self, _: &'static str, _: u32, _: &'static str, _: usize) -> Result<SeqScan<'a>, RefScanError> {
        Ok(self.seq())
    }

    fn serialize_map(self, _: Option<usize>) -> Result<MapScan<'a>, RefScanError> {
        Ok(self.map())
    }

    fn serialize_struct(self, _: &'static str, _: usize) -> Result<StructScan<'a>, RefScanError> {
        Ok(self.fields())
    }

    fn serialize_struct_variant(self, _: &'static str, _: u32, _: &'static str, _: usize) -> Result<StructScan<'a>, RefScanError> {
        Ok(self.fields())
    }
}

struct SeqScan<'a> {
    out: &'a mut HashSet<u32>,
}

impl SeqScan<'_> {
    fn element<T: ?Sized + serde::Serialize>(&mut self, value: &T) -> Result<(), RefScanError> {
        value.serialize(RefScan { out: self.out, key: RefKey::None })
    }
}

impl serde::ser::SerializeSeq for SeqScan<'_> {
    type Ok = ();
    type Error = RefScanError;

    fn serialize_element<T: ?Sized + serde::Serialize>(&mut self, value: &T) -> Result<(), RefScanError> {
        self.element(value)
    }

    fn end(self) -> Result<(), RefScanError> {
        Ok(())
    }
}

impl serde::ser::SerializeTuple for SeqScan<'_> {
    type Ok = ();
    type Error = RefScanError;

    fn serialize_element<T: ?Sized + serde::Serialize>(&mut self, value: &T) -> Result<(), RefScanError> {
        self.element(value)
    }

    fn end(self) -> Result<(), RefScanError> {
        Ok(())
    }
}

impl serde::ser::SerializeTupleStruct for SeqScan<'_> {
    type Ok = ();
    type Error = RefScanError;

    fn serialize_field<T: ?Sized + serde::Serialize>(&mut self, value: &T) -> Result<(), RefScanError> {
        self.element(value)
    }

    fn end(self) -> Result<(), RefScanError> {
        Ok(())
    }
}

impl serde::ser::SerializeTupleVariant for SeqScan<'_> {
    type Ok = ();
    type Error = RefScanError;

    fn serialize_field<T: ?Sized + serde::Serialize>(&mut self, value: &T) -> Result<(), RefScanError> {
        self.element(value)
    }

    fn end(self) -> Result<(), RefScanError> {
        Ok(())
    }
}

/// Captures a map key as the key for the following value.
struct KeyScan<'a> {
    key: &'a mut RefKey,
}

impl serde::Serializer for KeyScan<'_> {
    type Ok = ();
    type Error = RefScanError;
    type SerializeSeq = serde::ser::Impossible<(), RefScanError>;
    type SerializeTuple = serde::ser::Impossible<(), RefScanError>;
    type SerializeTupleStruct = serde::ser::Impossible<(), RefScanError>;
    type SerializeTupleVariant = serde::ser::Impossible<(), RefScanError>;
    type SerializeMap = serde::ser::Impossible<(), RefScanError>;
    type SerializeStruct = serde::ser::Impossible<(), RefScanError>;
    type SerializeStructVariant = serde::ser::Impossible<(), RefScanError>;

    fn serialize_bool(self, _: bool) -> Result<(), RefScanError> {
        Ok(())
    }

    fn serialize_i8(self, _: i8) -> Result<(), RefScanError> {
        Ok(())
    }

    fn serialize_i16(self, _: i16) -> Result<(), RefScanError> {
        Ok(())
    }

    fn serialize_i32(self, _: i32) -> Result<(), RefScanError> {
        Ok(())
    }

    fn serialize_i64(self, _: i64) -> Result<(), RefScanError> {
        Ok(())
    }

    fn serialize_u8(self, _: u8) -> Result<(), RefScanError> {
        Ok(())
    }

    fn serialize_u16(self, _: u16) -> Result<(), RefScanError> {
        Ok(())
    }

    fn serialize_u32(self, _: u32) -> Result<(), RefScanError> {
        Ok(())
    }

    fn serialize_u64(self, _: u64) -> Result<(), RefScanError> {
        Ok(())
    }

    fn serialize_f32(self, _: f32) -> Result<(), RefScanError> {
        Ok(())
    }

    fn serialize_f64(self, _: f64) -> Result<(), RefScanError> {
        Ok(())
    }

    fn serialize_char(self, _: char) -> Result<(), RefScanError> {
        Ok(())
    }

    fn serialize_str(self, value: &str) -> Result<(), RefScanError> {
        *self.key = RefKey::of(value);
        Ok(())
    }

    fn serialize_bytes(self, _: &[u8]) -> Result<(), RefScanError> {
        Ok(())
    }

    fn serialize_none(self) -> Result<(), RefScanError> {
        Ok(())
    }

    fn serialize_some<T: ?Sized + serde::Serialize>(self, value: &T) -> Result<(), RefScanError> {
        value.serialize(self)
    }

    fn serialize_unit(self) -> Result<(), RefScanError> {
        Ok(())
    }

    fn serialize_unit_struct(self, _: &'static str) -> Result<(), RefScanError> {
        Ok(())
    }

    fn serialize_unit_variant(self, _: &'static str, _: u32, _: &'static str) -> Result<(), RefScanError> {
        Ok(())
    }

    fn serialize_newtype_struct<T: ?Sized + serde::Serialize>(self, _: &'static str, value: &T) -> Result<(), RefScanError> {
        value.serialize(self)
    }

    fn serialize_newtype_variant<T: ?Sized + serde::Serialize>(self, _: &'static str, _: u32, _: &'static str, _: &T) -> Result<(), RefScanError> {
        Ok(())
    }

    fn serialize_seq(self, _: Option<usize>) -> Result<Self::SerializeSeq, RefScanError> {
        Err(RefScanError)
    }

    fn serialize_tuple(self, _: usize) -> Result<Self::SerializeTuple, RefScanError> {
        Err(RefScanError)
    }

    fn serialize_tuple_struct(self, _: &'static str, _: usize) -> Result<Self::SerializeTupleStruct, RefScanError> {
        Err(RefScanError)
    }

    fn serialize_tuple_variant(self, _: &'static str, _: u32, _: &'static str, _: usize) -> Result<Self::SerializeTupleVariant, RefScanError> {
        Err(RefScanError)
    }

    fn serialize_map(self, _: Option<usize>) -> Result<Self::SerializeMap, RefScanError> {
        Err(RefScanError)
    }

    fn serialize_struct(self, _: &'static str, _: usize) -> Result<Self::SerializeStruct, RefScanError> {
        Err(RefScanError)
    }

    fn serialize_struct_variant(self, _: &'static str, _: u32, _: &'static str, _: usize) -> Result<Self::SerializeStructVariant, RefScanError> {
        Err(RefScanError)
    }
}

struct MapScan<'a> {
    out: &'a mut HashSet<u32>,
    key: RefKey,
}

impl serde::ser::SerializeMap for MapScan<'_> {
    type Ok = ();
    type Error = RefScanError;

    fn serialize_key<T: ?Sized + serde::Serialize>(&mut self, key: &T) -> Result<(), RefScanError> {
        self.key = RefKey::None;
        key.serialize(KeyScan { key: &mut self.key })
    }

    fn serialize_value<T: ?Sized + serde::Serialize>(&mut self, value: &T) -> Result<(), RefScanError> {
        value.serialize(RefScan { out: self.out, key: self.key })
    }

    fn end(self) -> Result<(), RefScanError> {
        Ok(())
    }
}

struct StructScan<'a> {
    out: &'a mut HashSet<u32>,
}

impl StructScan<'_> {
    fn field<T: ?Sized + serde::Serialize>(&mut self, key: &'static str, value: &T) -> Result<(), RefScanError> {
        value.serialize(RefScan { out: self.out, key: RefKey::of(key) })
    }
}

impl serde::ser::SerializeStruct for StructScan<'_> {
    type Ok = ();
    type Error = RefScanError;

    fn serialize_field<T: ?Sized + serde::Serialize>(&mut self, key: &'static str, value: &T) -> Result<(), RefScanError> {
        self.field(key, value)
    }

    fn end(self) -> Result<(), RefScanError> {
        Ok(())
    }
}

impl serde::ser::SerializeStructVariant for StructScan<'_> {
    type Ok = ();
    type Error = RefScanError;

    fn serialize_field<T: ?Sized + serde::Serialize>(&mut self, key: &'static str, value: &T) -> Result<(), RefScanError> {
        self.field(key, value)
    }

    fn end(self) -> Result<(), RefScanError> {
        Ok(())
    }
}

/// The local revision indexes that `cur`'s shared content references through `ins`, `del` or
/// `rev` fields (on runs, paragraph marks, properties and styles), exactly as `write_doc`
/// translates them to shared ids (#8297). Walks the model's `Serialize` form into a set without
/// building a JSON copy of the document.
fn referenced_revisions(cur: &Document) -> HashSet<u32> {
    fn scan<T: ?Sized + serde::Serialize>(value: &T, out: &mut HashSet<u32>) {
        let _ = value.serialize(RefScan { out, key: RefKey::None });
    }
    let mut out = HashSet::new();
    scan(&cur.body, &mut out);
    scan(&cur.parts, &mut out);
    scan(&cur.styles, &mut out);
    scan(&cur.numbering, &mut out);
    scan(&cur.last_section, &mut out);
    scan(&cur.footnote_separators, &mut out);
    scan(&cur.endnote_separators, &mut out);
    scan(&cur.glossary, &mut out);
    out
}

/// Writes each current revision under its stable shared id and removes ids no longer present.
fn write_revisions(txn: &mut TransactionMut, base: Option<&Document>, base_ids: &[u32], cur: &Document, cur_ids: &[u32]) {
    let settings = txn.get_or_insert_map("settings");
    if settings.contains_key(txn, "revisions") {
        settings.remove(txn, "revisions");
    }
    let before: HashMap<u32, &wordcraft_doc::Revision> =
        base_ids.iter().copied().zip(base.map(|b| b.revisions.iter()).into_iter().flatten()).collect();
    // A record the model still has can be absent from the shared document: an undo reverts the
    // shared insert that wrote it while this peer's model keeps the revision slot (#8297).
    // Write a missing record again when current content references it; an unused revision
    // (an undone insertion nobody uses) stays out of the shared state.
    let mut referenced: Option<HashSet<u32>> = None;
    for (i, (id, rev)) in cur_ids.iter().copied().zip(cur.revisions.iter()).enumerate() {
        let key = format!("{REVISION_PREFIX}{id}");
        let write = if before.get(&id).is_none_or(|old| *old != rev) {
            true
        } else if !settings.contains_key(txn, key.as_str()) {
            referenced.get_or_insert_with(|| referenced_revisions(cur)).contains(&(i as u32))
        } else {
            false
        };
        if write && let Ok(v) = serde_json::to_value(rev) {
            settings.insert(txn, key.as_str(), to_any(&v));
        }
    }
    for id in base_ids {
        if !cur_ids.contains(id) {
            settings.remove(txn, format!("{REVISION_PREFIX}{id}").as_str());
        }
    }
}

fn write_parts(txn: &mut TransactionMut, base: Option<&Document>, cur: &Document) {
    if base.is_some_and(|b| same_parts(b, cur)) {
        return;
    }
    for (id, part) in &cur.parts {
        let Some(root_name) = story_root(part.kind) else { continue };
        let root = txn.get_or_insert_map(root_name);
        let old = base.and_then(|b| b.parts.get(id));
        let key = id.to_string();
        match old {
            Some(o) if same_part(o, part) => {}
            Some(o) if o.kind == part.kind && sub_map(txn, &root, &key).and_then(|m| sub_fragment(txn, &m, "content")).is_some() => {
                let Some(m) = sub_map(txn, &root, &key) else { continue };
                if !same_blocks(&o.blocks, &part.blocks)
                    && let Some(content) = sub_fragment(txn, &m, "content")
                {
                    update_blocks(txn, &content, &o.blocks, &part.blocks, 0);
                }
                if o.body != part.body {
                    if part.body.is_default() {
                        m.remove(txn, "body");
                    } else if let Ok(v) = serde_json::to_value(part.body) {
                        m.insert(txn, "body", to_any(&v));
                    }
                }
            }
            _ => {
                if let Some(o) = old
                    && let Some(old_root) = story_root(o.kind)
                    && old_root != root_name
                {
                    let r = txn.get_or_insert_map(old_root);
                    r.remove(txn, &key);
                }
                new_story(txn, &root, *id, part);
            }
        }
    }
    if let Some(b) = base {
        for (id, part) in &b.parts {
            if cur.parts.contains_key(id) {
                continue;
            }
            if let Some(root_name) = story_root(part.kind) {
                let root = txn.get_or_insert_map(root_name);
                root.remove(txn, &id.to_string());
            }
        }
    }
}

fn write_comments(txn: &mut TransactionMut, base: Option<&Document>, cur: &Document) {
    let text_of =
        |d: &Document, c: &Comment| -> Option<Blocks> { d.parts.get(&c.part).filter(|p| p.kind == PartKind::Comment).map(|p| p.blocks.clone()) };
    if base.is_some_and(|b| {
        b.comments == cur.comments
            && b.parts.iter().filter(|(_, p)| p.kind == PartKind::Comment).eq(cur.parts.iter().filter(|(_, p)| p.kind == PartKind::Comment))
    }) {
        return;
    }
    let root = txn.get_or_insert_map("comments");
    for (cid, c) in &cur.comments {
        let key = cid.to_string();
        let blocks = text_of(cur, c).unwrap_or_else(|| vec![Arc::new(Block::Para(Paragraph::new()))]);
        let old = base.and_then(|b| b.comments.get(cid).map(|oc| (oc, text_of(b, oc))));
        let existing = sub_map(txn, &root, &key);
        match (old, existing) {
            (Some((oc, ob)), Some(m)) => {
                let (before, now) = (comment_fields(oc), comment_fields(c));
                for (k, v) in &now {
                    if before.get(k) != Some(v) {
                        m.insert(txn, k.as_str(), to_any(v));
                    }
                }
                for k in before.keys() {
                    if !now.contains_key(k) {
                        m.remove(txn, k);
                    }
                }
                match (ob, sub_fragment(txn, &m, "content")) {
                    (Some(ob), Some(content)) => {
                        if !same_blocks(&ob, &blocks) {
                            update_blocks(txn, &content, &ob, &blocks, 0);
                        }
                    }
                    _ => {
                        let content: XmlFragmentRef = m.insert(txn, "content", XmlFragmentPrelim::new::<_, ()>(Vec::new()));
                        write_blocks(txn, &content, &blocks);
                    }
                }
            }
            _ => {
                let m: MapRef = root.insert(txn, key, MapPrelim::default());
                for (k, v) in comment_fields(c) {
                    m.insert(txn, k, to_any(&v));
                }
                let content: XmlFragmentRef = m.insert(txn, "content", XmlFragmentPrelim::new::<_, ()>(Vec::new()));
                write_blocks(txn, &content, &blocks);
            }
        }
    }
    if let Some(b) = base {
        for cid in b.comments.keys() {
            if !cur.comments.contains_key(cid) {
                root.remove(txn, &cid.to_string());
            }
        }
    }
}

fn reject_reserved_style_ids(doc: &Document) -> Result<(), CollabError> {
    if doc.styles.styles.iter().any(|s| s.id == STYLE_DEFAULTS) {
        return Err(CollabError::Other(format!("style id `{STYLE_DEFAULTS}` is reserved for document defaults")));
    }
    Ok(())
}

fn write_styles(txn: &mut TransactionMut, base: Option<&Document>, cur: &Document) {
    let root = txn.get_or_insert_map("styles");
    let defaults = |d: &Document| {
        json!({"defaultChr": d.styles.default_chr, "defaultPara": d.styles.default_para,
               "defaultParaPresent": d.styles.default_para_present, "latentStyles": d.styles.latent_styles})
    };
    let now = defaults(cur);
    if base.is_none_or(|b| defaults(b) != now) {
        root.insert(txn, STYLE_DEFAULTS, to_any(&now));
    }
    let before: HashMap<&str, &wordcraft_doc::Style> = base.map(|b| b.styles.styles.iter().map(|s| (s.id.as_str(), s)).collect()).unwrap_or_default();
    for st in &cur.styles.styles {
        if before.get(st.id.as_str()).is_none_or(|o| *o != st)
            && let Ok(v) = serde_json::to_value(st)
        {
            root.insert(txn, st.id.as_str(), to_any(&v));
        }
    }
    let ids: HashSet<&str> = cur.styles.styles.iter().map(|s| s.id.as_str()).collect();
    for id in before.keys() {
        if !ids.contains(id) {
            root.remove(txn, id);
        }
    }
    let order: Vec<&str> = cur.styles.styles.iter().map(|s| s.id.as_str()).collect();
    let old_order: Option<Vec<&str>> = base.map(|b| b.styles.styles.iter().map(|s| s.id.as_str()).collect());
    if old_order.as_ref() != Some(&order) {
        let arr: ArrayRef = txn.get_or_insert_array("styleOrder");
        let n = arr.len(txn);
        if n > 0 {
            arr.remove_range(txn, 0, n);
        }
        arr.insert_range(txn, 0, order.iter().map(|s| Any::String(Arc::from(*s))).collect::<Vec<_>>());
    }
}

fn write_numbering(txn: &mut TransactionMut, base: Option<&Document>, cur: &Document) {
    let root = txn.get_or_insert_map("numbering");
    let entries = |d: &Document| -> BTreeMap<String, Json> {
        let mut m = BTreeMap::new();
        for a in &d.numbering.abstracts {
            if let Ok(v) = serde_json::to_value(a) {
                m.insert(format!("a{}", a.id), v);
            }
        }
        for n in &d.numbering.nums {
            if let Ok(v) = serde_json::to_value(n) {
                m.insert(format!("n{}", n.id), v);
            }
        }
        m
    };
    let now = entries(cur);
    let before = base.map(entries).unwrap_or_default();
    for (k, v) in &now {
        if before.get(k) != Some(v) {
            root.insert(txn, k.as_str(), to_any(v));
        }
    }
    for k in before.keys() {
        if !now.contains_key(k) {
            root.remove(txn, k);
        }
    }
}
