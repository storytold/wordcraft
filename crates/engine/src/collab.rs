//! Co-editing (plugin protocol 2): the room, the `collab.*` commands, and the pump the app's main
//! loop runs between frames ([`Session::collab_poll`]).
//!
//! A room ties the open document to a transport plugin. The document is mirrored in a Yjs
//! document ([`wordcraft_collab::Replica`], WordCraft schema 1): every committed command becomes
//! one transaction sent as `collab/update` (typing as character inserts, formatting as Yjs
//! `format`); remote updates are applied between commands and mapped back into the model, only
//! the paragraphs they touched read again, and the caret stays with its text. While the
//! document is in a room, Undo and Redo are the person's own (they revert only their changes).
//! Transports only move bytes; with a room key every payload is encrypted end to end
//! (AES-256-GCM).

use std::cell::RefCell;

use serde::{Deserialize, Serialize};
use serde_json::{Value as Json, json};
use wordcraft_collab::awareness::{self, Awareness};
use wordcraft_collab::crypto::{self, Key};
use wordcraft_collab::{CollabError, Replica};
use wordcraft_doc::{Path, Pos, StoryRef};
use wordcraft_plugin::push::{Incoming, Pushed};

use crate::session::Selection;
use crate::{CmdError, CmdResult, CommandSpec, Session, p};

/// The transport of rooms joined with [`Session::collab_join_in_memory`]: messages wait in the
/// room for the caller ([`Session::collab_take_outgoing`]) instead of going to a plugin. Tests
/// connect sessions with it.
pub const IN_MEMORY: &str = "(in-memory)";

/// Longest room id (protocol 2, section 2).
const MAX_ROOM: usize = 256;
/// After this many messages that don't decrypt, the status bar asks about the key.
const WRONG_KEY_AFTER: u32 = 10;
/// Awareness at most this often (20 a second).
const AWARENESS_MS: u64 = 50;
/// A transport that exited is started again after this long.
const RESTART_MS: u64 = 3_000;
/// Others' edits kept for the interface to highlight.
const MAX_REMOTE_EDITS: usize = 2_000;

/// A person in a room.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct User {
    pub id: String,
    pub name: String,
    pub color: String,
}

impl User {
    fn parse(v: &Json) -> Option<User> {
        let s = |k: &str| v.get(k).and_then(Json::as_str).map(str::to_string);
        let u = User { id: s("id")?, name: s("name")?, color: s("color").unwrap_or_else(|| "#808080".into()) };
        u.valid().then_some(u)
    }
    fn valid(&self) -> bool {
        let len = |t: &str| (1..=128).contains(&t.chars().count());
        len(&self.id) && len(&self.name) && valid_color(&self.color)
    }
    /// One or two letters for the person's circle.
    pub fn initials(&self) -> String {
        let mut words = self.name.split_whitespace().filter_map(|w| w.chars().next());
        let first: String = words.next().map(|c| c.to_uppercase().collect()).unwrap_or_default();
        let last: String = words.next_back().map(|c| c.to_uppercase().collect()).unwrap_or_default();
        if first.is_empty() { "?".into() } else { first + &last }
    }
}

/// `#RRGGBB`.
pub fn valid_color(c: &str) -> bool {
    c.len() == 7 && c.starts_with('#') && c.get(1..).is_some_and(|h| h.chars().all(|ch| ch.is_ascii_hexdigit()))
}

/// What the transport says about the room.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum RoomState {
    Connecting,
    Online,
    Offline,
    Ended,
}

impl RoomState {
    fn parse(s: &str) -> Option<RoomState> {
        Some(match s {
            "connecting" => RoomState::Connecting,
            "online" => RoomState::Online,
            "offline" => RoomState::Offline,
            "ended" => RoomState::Ended,
            _ => return None,
        })
    }
    pub fn as_str(self) -> &'static str {
        match self {
            RoomState::Connecting => "connecting",
            RoomState::Online => "online",
            RoomState::Offline => "offline",
            RoomState::Ended => "ended",
        }
    }
}

/// Someone else in the room, as their awareness state says.
#[derive(Clone, Debug, PartialEq)]
pub struct Peer {
    pub client_id: u64,
    pub user: User,
    /// Their selection's ends in our document (the caret is `focus`), when it resolves.
    pub anchor: Option<Pos>,
    pub focus: Option<Pos>,
}

/// The shared document's live session.
#[derive(Clone, Copy, PartialEq, Eq)]
enum RedoKind {
    Local,
    Shared,
}

pub struct Room {
    pub room: String,
    pub plugin: String,
    /// The session's `document_id` when it joined: another document ends the session.
    pub document: u64,
    pub state: RoomState,
    /// Waiting for the room's document (`mode: "join"`): the document is read-only.
    pub joining: bool,
    /// `view`: the document is read-only.
    pub view_only: bool,
    pub user: User,
    /// Peers the transport listed (`collab/status`).
    pub listed: Vec<User>,
    /// The transport's or the app's message for the status bar.
    pub message: Option<String>,
    /// Another app's or schema's room: nothing syncs.
    pub refused: Option<String>,
    /// Accepted updates were already integrated when a later update refused the room: display
    /// that accepted prefix once before completing the refusal.
    refresh_on_refusal: bool,
    /// The invitation link the transport gave, for Copy Invitation.
    pub invitation: Option<String>,
    key: Option<Key>,
    replica: Replica,
    awareness: Awareness,
    decrypt_failures: u32,
    last_awareness: Option<Json>,
    last_awareness_at: u64,
    /// The transport exited at this time (it's started again after [`RESTART_MS`]).
    exited_at: Option<u64>,
    /// The session's `rev` when the document was last synced.
    synced_rev: u64,
    /// The last flush committed a shared local undo step for the command just run.
    last_shared: bool,
    /// The selection as Yjs relative positions, while remote changes are applied.
    pinned: Option<(Vec<u8>, Vec<u8>)>,
    /// Order of shared and formatting-only steps moved to redo by local Undo, newest last.
    redo_order: std::collections::VecDeque<RedoKind>,
    outbox: RefCell<Vec<Json>>,
    in_memory: bool,
    /// Status-bar messages not shown yet ([`Session::collab_take_notices`]).
    notices: Vec<String>,
    /// This person is typing in the chat (awareness `typing: true`).
    typing: bool,
    /// Whether this join may import an existing checkpoint on its first save; a fresh Share
    /// starts from the chosen document and must not merge another document's old checkpoint.
    merge_checkpoint: bool,
    /// This session restored or wrote the room's recovery checkpoint, so leaving may remove it.
    /// A different session with the same room name must not delete another's copy (#8297).
    recovery_owned: bool,
    /// The owner token stored in the checkpoint this session may remove.
    recovery_owner: u64,
    /// The stored checkpoint's current content was successfully incorporated (restored or
    /// merged and rewritten); leaving may clean it up only while this holds (#8297).
    recovery_incorporated: bool,
}

impl Room {
    pub fn client_id(&self) -> u64 {
        self.replica.client_id()
    }
    /// The room's title (`meta.title`).
    pub fn title(&self) -> Option<String> {
        self.replica.title()
    }
    pub fn encrypted(&self) -> bool {
        self.key.is_some()
    }
    /// Others present, from their awareness states.
    pub fn peers(&self) -> Vec<Peer> {
        // Bound synchronous resolution work for a room publishing many peers/selections.
        const MAX_SELECTION_RESOLUTIONS: usize = 128;
        let mut resolutions = 0usize;
        self.awareness
            .present()
            .filter_map(|(id, st)| {
                let user = User::parse(st.get("user")?)?;
                let sel = st.get("selection");
                let mut pos = |k: &str| -> Option<Pos> {
                    if resolutions >= MAX_SELECTION_RESOLUTIONS {
                        return None;
                    }
                    let text = sel?.get(k)?.as_str()?;
                    let bytes = wordcraft_collab::b64_decode(text).ok()?;
                    resolutions += 1;
                    self.replica.resolve(&bytes)
                };
                Some(Peer { client_id: id, user, anchor: pos("anchor"), focus: pos("focus") })
            })
            .collect()
    }
    /// The names of the people typing in the chat now (awareness `typing: true`), sorted.
    pub fn typing(&self) -> Vec<String> {
        let states: Vec<&Json> = self.awareness.present().map(|(_, st)| st).collect();
        wordcraft_collab::chat::typing(states)
    }
    fn info(&self) -> Json {
        let people: Vec<Json> = self.peers().iter().map(|p| json!({"clientId": p.client_id, "user": p.user})).collect();
        json!({
            "room": self.room,
            "plugin": self.plugin,
            "state": if self.joining { "joining" } else { self.state.as_str() },
            "peers": people,
            "listed": self.listed,
            "role": if self.view_only { "view" } else { "edit" },
            "encrypted": self.encrypted(),
            "clientId": self.client_id(),
            "user": self.user,
            "title": self.replica.title(),
            "invitation": self.invitation,
            "message": self.refused.clone().or_else(|| self.message.clone()),
            "canUndo": self.replica.can_undo(),
            "canRedo": self.replica.can_redo(),
        })
    }
}

/// Co-editing state of a session.
#[derive(Default)]
pub struct Collab {
    /// The document's live session, if any (a document is in at most one room).
    pub room: Option<Room>,
    /// Paragraphs others changed, for the interface to highlight briefly.
    pub remote_edits: Vec<(StoryRef, Path)>,
    /// Where room states are kept for recovery (the app's data folder); `None`: not kept.
    pub recovery_dir: Option<std::path::PathBuf>,
    /// The main loop's clock (milliseconds), as [`Session::collab_poll`] got it.
    now: u64,
    /// Transport ids the caller serves itself, in memory ([`Session::collab_serve_in_memory`]).
    in_process: Vec<String>,
    /// Answers to transports' requests and messages of rooms left, for
    /// [`Session::collab_take_outgoing`].
    answers: Vec<Json>,
    /// A command whose change could not be shared, reported after the command's rollback.
    pub(crate) flush_error: Option<String>,
}

impl Collab {
    /// Others' edits since the last call.
    pub fn take_remote_edits(&mut self) -> Vec<(StoryRef, Path)> {
        std::mem::take(&mut self.remote_edits)
    }
}

const SHARE: &str = "Title bar › Share";

pub fn specs() -> Vec<CommandSpec> {
    vec![
        CommandSpec::new("collab.share", "Start Live Session", SHARE, share)
            .params("{plugin, room, user?, role?, key?, title?, invitation?} → the room. Shares the open document in a live session through a transport plugin (protocol 2); with no params, the interface asks")
            .pure(),
        CommandSpec::new("collab.join", "Join Live Session", SHARE, join)
            .params("{plugin, room, mode: share|join, user?: {id, name, color}, role?: edit|view, key?: base64 of 32 bytes, path?, title?, invitation?} → {room, clientId, state}. `share` starts a room from the open document (or `path`); `join` replaces the document (unless it has unsaved changes) with the room's, or merges `path` into it (a view-only join takes no `path`)")
            .pure(),
        CommandSpec::new("collab.leave", "Leave Live Session", SHARE, leave).params("{room?} → {left}. The document stays open with every edit, as an ordinary document").pure(),
        CommandSpec::new("collab.status", "Live Session", SHARE, status)
            .params("{} → {rooms: [{room, plugin, state, peers, role, encrypted, invitation, …}], transports: [{id, transport, label}], user}")
            .pure(),
        CommandSpec::new("collab.setUser", "Live Session Name and Colour", SHARE, set_user)
            .params("{name?, color?: #RRGGBB} → the user. How others see you in live sessions")
            .pure(),
    ]
}

fn bad(m: impl Into<String>) -> CmdError {
    CmdError::Params(m.into())
}

/// Who writes chat messages: the room's user in a live session, the app's own user otherwise.
pub(crate) fn chat_user(s: &mut Session) -> User {
    match &s.collab.room {
        Some(r) if r.document == s.document_id() => r.user.clone(),
        _ => user_from_prefs(s),
    }
}

/// A chat edit in a live session: applied to the room's shared document and sent. `None`: not
/// in a room (the document's own chat takes it). The messages a clear removed, and the chat.
pub(crate) fn chat_op(s: &mut Session, op: &wordcraft_collab::chat::ChatOp) -> Option<Result<(usize, wordcraft_doc::chat::Chat), CmdError>> {
    let doc_id = s.document_id();
    let r = s.collab.room.as_mut().filter(|r| r.document == doc_id)?;
    if let Some(why) = &r.refused {
        return Some(Err(CmdError::Disabled(why.clone())));
    }
    if r.view_only || r.joining {
        return Some(Err(CmdError::Disabled("this live session is read-only; chat messages can't be changed".into())));
    }
    Some(match r.replica.chat(op) {
        Ok((update, removed, chat)) => {
            if let Some(u) = update {
                send_update(r, &u);
            }
            Ok((removed, chat))
        }
        Err(CollabError::TooLarge(_)) => {
            too_large(r);
            Err(CmdError::Disabled("the live session's 16 MiB room-state limit was reached".into()))
        }
        Err(CollabError::Other(m)) => Err(CmdError::Params(m)),
        Err(e) => Err(CmdError::Failed(e.to_string())),
    })
}

fn user_from_prefs(s: &mut Session) -> User {
    if s.prefs.collab_user_id.is_empty() {
        let mut b = [0u8; 8];
        let v = if wordcraft_collab::random_bytes(&mut b).is_ok() { u64::from_le_bytes(b) } else { wordcraft_collab::new_client_id() };
        s.prefs.collab_user_id = format!("u-{v:016x}");
    }
    let palette = ["#3B7DD8", "#D8553B", "#2E9E5B", "#9B4FD0", "#D89B1F", "#1F9BB0", "#C23B7A", "#6B7F2A"];
    if !valid_color(&s.prefs.collab_color) {
        let i = s.prefs.collab_user_id.bytes().fold(0usize, |a, b| a.wrapping_mul(31).wrapping_add(b as usize)) % palette.len();
        s.prefs.collab_color = palette.get(i).copied().unwrap_or("#3B7DD8").to_string();
    }
    let name: String = s.author.trim().chars().take(128).collect();
    User {
        id: s.prefs.collab_user_id.clone(),
        name: if name.is_empty() { "WordCraft User".into() } else { name },
        color: s.prefs.collab_color.clone(),
    }
}

fn share(s: &mut Session, p: &Json) -> CmdResult {
    if p.as_object().is_none_or(|o| o.is_empty()) {
        s.ui_requests.push(json!({"open": "collabShare"}));
        return Ok(json!({}));
    }
    let mut p = p.clone();
    if let Some(o) = p.as_object_mut() {
        o.insert("mode".into(), json!("share"));
    }
    join(s, &p)
}

fn join(s: &mut Session, p: &Json) -> CmdResult {
    if p.as_object().is_none_or(|o| o.is_empty()) {
        s.ui_requests.push(json!({"open": "collabShare"}));
        return Ok(json!({}));
    }
    join_with(s, p, false)
}

fn join_with(s: &mut Session, prm: &Json, in_memory: bool) -> CmdResult {
    let plugin_id = match p::str(prm, "plugin") {
        Some(id) => id.to_string(),
        None if in_memory => IN_MEMORY.to_string(),
        None => return Err(bad("`plugin` (the transport) is required")),
    };
    let in_memory = in_memory || plugin_id == IN_MEMORY || s.collab.in_process.contains(&plugin_id);
    let room = p::req_str(prm, "room")?.to_string();
    if room.is_empty() || room.chars().count() > MAX_ROOM || room.chars().any(char::is_control) {
        return Err(bad("`room` needs 1–256 characters"));
    }
    let mode = p::str(prm, "mode").unwrap_or("join");
    if mode != "share" && mode != "join" {
        return Err(bad("`mode` is `share` or `join`"));
    }
    let view_only = match p::str(prm, "role").unwrap_or("edit") {
        "edit" => false,
        "view" => true,
        _ => return Err(bad("`role` is `edit` or `view`")),
    };
    let key = match p::str(prm, "key").filter(|k| !k.trim().is_empty()) {
        Some(k) => Some(Key::from_base64(k).map_err(|e| bad(format!("`key`: {e}")))?),
        None => None,
    };
    let mut user = user_from_prefs(s);
    if let Some(u) = prm.get("user").filter(|u| !u.is_null()) {
        user = User::parse(u).ok_or_else(|| bad("`user` needs `id` and `name` (1–128 characters) and `color` (#RRGGBB)"))?;
    }
    let title = p::str(prm, "title").map(|t| t.chars().take(256).collect::<String>());
    let path = p::str(prm, "path").filter(|x| !x.trim().is_empty()).map(str::to_string);
    let invitation = p::str(prm, "invitation").or_else(|| p::str(prm, "link")).map(|t| t.chars().take(4096).collect::<String>());
    if !in_memory {
        let plugin = wordcraft_plugin::get(&plugin_id).ok_or_else(|| CmdError::Failed(format!("no add-in `{plugin_id}` is loaded")))?;
        if !plugin.enabled() {
            return Err(CmdError::Failed(format!("add-in {plugin_id} is turned off (File › Options › Add-ins)")));
        }
        if let Some(b) = plugin.blocked_by().first() {
            return Err(CmdError::Failed(format!("add-in {plugin_id} is blocked: {}", b.message)));
        }
        if !plugin.is_transport() {
            return Err(CmdError::Failed(format!("add-in {plugin_id} isn't a co-editing transport (its manifest has no `collab`)")));
        }
    }
    if let Some(r) = &s.collab.room {
        return Err(CmdError::Failed(if r.room == room {
            format!("already in room {room}")
        } else {
            "this document is already in a live session".into()
        }));
    }
    // A view-only join never merges the local file into the room: it opens and replaces it with
    // the room's content, which would leave the room's text attached to the unmerged file's save
    // path. Refuse the combination before anything is opened.
    if mode == "join" && view_only && path.is_some() {
        return Err(bad(
            "a view-only join cannot open a local file: the room replaces the document instead of merging it; join without `path`, or join with `role`: edit to merge it",
        ));
    }
    if key.is_some() {
        // Encryption needs random nonces: refuse now rather than at the first edit.
        wordcraft_collab::random_bytes(&mut [0u8; 4]).map_err(|e| CmdError::Failed(e.to_string()))?;
    }
    // Start the transport first: blanking or opening the document before it runs would leave
    // the user without the document they had when the join fails.
    if !in_memory && let Some(plugin) = wordcraft_plugin::get(&plugin_id) {
        plugin.ensure_running().map_err(|e| CmdError::Failed(format!("can't start {plugin_id}: {e}")))?;
    }
    // The document: the open one (or `path`) to share; a new one (or `path`) to join.
    let previous_id = s.document_id();
    let (previous_doc, previous_path, previous_name, previous_dirty, previous_password) =
        (s.doc.clone(), s.path.clone(), s.file_name.clone(), s.dirty, s.password.clone());
    let previous_undo = s.undo_state();
    let previous_md_file = s.md_file.clone();
    let previous_replacement = s.replacement_state();
    let previous_settings = crate::cmd::office::document_settings(previous_id);
    match (&path, mode) {
        (Some(path), _) => {
            s.run("file.open", &json!({"path": path}))?;
        }
        (None, "join") => {
            if s.dirty {
                return Err(CmdError::Failed("the open document has unsaved changes: save it, or join from a new window".into()));
            }
            let blank = s.blank_document();
            s.set_document(blank);
            s.path = None;
            s.dirty = false;
        }
        (None, _) => {}
    }

    let client_id = wordcraft_collab::new_client_id();
    let mut replica = Replica::new(client_id);
    // `join` with `path` merges that file into the room (the file opened above stays), so it is
    // not a read-only join that replaces the document.
    let mut joining = mode == "join" && (path.is_none() || view_only);
    let mut recovery_owned = false;
    let mut recovery_owner = 0;
    let mut recovery_incorporated = false;
    if mode == "share" || (mode == "join" && path.is_some() && !view_only) {
        // The title: as given, else the file's name; an unsaved document has none.
        let title =
            title.clone().unwrap_or_else(|| s.path.as_ref().and_then(|p| p.file_name()).map(|n| n.to_string_lossy().to_string()).unwrap_or_default());
        if let Err(e) = replica.seed(&s.doc, &title) {
            // A failed join must not leave the previously open document replaced by a blank one.
            if mode == "join" {
                // Put the original document back by identity; a join with `path` may have opened
                // or activated another document, which must not inherit these fields. When the
                // original id is gone (an untouched blank replaced by `file.open`), restore the
                // replacement state into the document that took its place.
                let original_active = if path.is_some() && s.document_id() != previous_id {
                    s.switch_document(previous_id).is_ok()
                } else {
                    s.document_id() == previous_id || path.is_none()
                };
                s.doc = previous_doc;
                s.bib_style = crate::doc_state::doc_bib_style(&s.doc);
                s.path = previous_path;
                s.file_name = previous_name;
                s.dirty = previous_dirty;
                s.password = previous_password;
                s.restore_undo(previous_undo);
                if path.is_none() || !original_active {
                    s.md_file = previous_md_file;
                    s.restore_replacement_state(previous_replacement);
                    s.sel.anchor = s.doc.clamp(&s.sel.anchor);
                    s.sel.focus = s.doc.clamp(&s.sel.focus);
                    crate::cmd::office::restore_document_settings(previous_id, previous_settings);
                }
                s.touch();
                s.dirty = previous_dirty;
            }
            return Err(CmdError::Failed(e.to_string()));
        }
        s.doc.set_id_space(replica.id_space());
    } else if key.is_none()
        && path.is_none()
        && !view_only
        && let Some((state, owner)) = read_recovery(s, &plugin_id, &room, client_id)
    {
        // Our own edits from before a crash: merged with the room's when it answers.
        if replica.apply_update(&state).is_ok()
            && let Ok(Some(r)) = replica.refresh(&s.doc)
        {
            recovery_owned = true;
            recovery_owner = owner;
            recovery_incorporated = true;
            s.doc = r.doc;
            s.bib_style = crate::doc_state::doc_bib_style(&s.doc);
            s.touch();
            s.clamp_selection();
            joining = false;
        }
    }
    let encrypted = key.is_some();
    let mut r = Room {
        room: room.clone(),
        plugin: plugin_id,
        document: s.document_id(),
        state: RoomState::Connecting,
        joining,
        view_only,
        user,
        listed: vec![],
        message: None,
        refused: None,
        refresh_on_refusal: false,
        invitation,
        key,
        awareness: Awareness::new(client_id),
        replica,
        decrypt_failures: 0,
        last_awareness: None,
        last_awareness_at: 0,
        exited_at: None,
        synced_rev: s.rev(),
        last_shared: false,
        pinned: None,
        redo_order: std::collections::VecDeque::new(),
        outbox: Default::default(),
        in_memory,
        notices: vec![],
        typing: false,
        merge_checkpoint: mode == "join",
        recovery_owned,
        recovery_owner,
        recovery_incorporated,
    };
    if let Err(e) = announce(&mut r) {
        if r.recovery_owned
            && let Some(dir) = &s.collab.recovery_dir
        {
            // Release the provisional read lease so the owner's normal Leave can remove the
            // checkpoint even when nobody else ever joined.
            room_file::drop_lease(dir, &recovery_name(&r.plugin, &r.room), r.client_id());
        }
        // A failed join must not leave the previously open document replaced by a blank one.
        if mode == "join" {
            // Put the original document back by identity; a join with `path` may have opened
            // or activated another document, which must not inherit these fields.
            let original_active = if path.is_some() && s.document_id() != previous_id {
                s.switch_document(previous_id).is_ok()
            } else {
                s.document_id() == previous_id || path.is_none()
            };
            s.doc = previous_doc;
            s.bib_style = crate::doc_state::doc_bib_style(&s.doc);
            s.path = previous_path;
            s.file_name = previous_name;
            s.dirty = previous_dirty;
            s.password = previous_password;
            s.restore_undo(previous_undo);
            if path.is_none() || !original_active {
                s.md_file = previous_md_file;
                s.restore_replacement_state(previous_replacement);
                s.sel.anchor = s.doc.clamp(&s.sel.anchor);
                s.sel.focus = s.doc.clamp(&s.sel.focus);
                crate::cmd::office::restore_document_settings(previous_id, previous_settings);
            }
            s.touch();
            // `touch` marks the document changed; a failed join must not dirty the restored
            // document beyond what it was.
            s.dirty = previous_dirty;
        }
        return Err(CmdError::Failed(e));
    }
    // A room's undo is the person's own: the document's history starts here.
    s.reset_history();
    let out =
        json!({"room": room, "clientId": client_id, "mode": mode, "state": if r.joining { "joining" } else { "connecting" }, "encrypted": encrypted});
    s.collab.room = Some(r);
    send_awareness(s, true);
    Ok(out)
}

/// `collab/joined`, then sync step 1.
fn announce(r: &mut Room) -> Result<(), String> {
    let joined = json!({"room": r.room, "clientId": r.client_id(), "user": r.user, "app": wordcraft_collab::APP, "schema": wordcraft_collab::SCHEMA, "encrypted": r.encrypted()});
    let sync1 = json!({"room": r.room, "stateVector": wordcraft_collab::b64_encode(&r.replica.state_vector())});
    if r.in_memory {
        notify(r, "collab/joined", joined);
        notify(r, "collab/sync1", sync1);
    } else {
        let plugin = wordcraft_plugin::get(&r.plugin).ok_or("the transport was unloaded")?;
        plugin.notify_all(&[("collab/joined", joined), ("collab/sync1", sync1)])?;
    }
    Ok(())
}

fn seal(r: &Room, method: &str, bytes: &[u8]) -> Result<String, CollabError> {
    let data = match &r.key {
        Some(k) => crypto::encrypt(k, &r.room, method, bytes)?,
        None => bytes.to_vec(),
    };
    Ok(wordcraft_collab::b64_encode(&data))
}

fn unseal(r: &mut Room, method: &str, text: &str) -> Result<Vec<u8>, CollabError> {
    let data = wordcraft_collab::b64_decode(text)?;
    match &r.key {
        Some(k) => match crypto::decrypt(k, &r.room, method, &data) {
            Ok(bytes) => {
                // A run of bad messages, then the right key: the room is working again, and its
                // warning has no meaning left (an unrelated transport message stays).
                r.decrypt_failures = 0;
                if r.message.as_deref() == Some("Wrong room key?") {
                    r.message = None;
                }
                Ok(bytes)
            }
            Err(e) => {
                r.decrypt_failures += 1;
                if r.decrypt_failures >= WRONG_KEY_AFTER {
                    r.message = Some("Wrong room key?".into());
                    if r.decrypt_failures == WRONG_KEY_AFTER {
                        r.notices.push("Wrong room key?".into());
                    }
                }
                Err(e)
            }
        },
        None => Ok(data),
    }
}

fn notify(r: &Room, method: &str, params: Json) {
    if r.in_memory {
        r.outbox.borrow_mut().push(json!({"jsonrpc": "2.0", "method": method, "params": params}));
        return;
    }
    if let Some(p) = wordcraft_plugin::get(&r.plugin)
        && let Err(e) = p.notify(method, params)
    {
        log::warn!("collab {}: {method}: {e}", r.room);
    }
}

fn sync1(r: &Room) {
    notify(r, "collab/sync1", json!({"room": r.room, "stateVector": wordcraft_collab::b64_encode(&r.replica.state_vector())}));
}

fn leave(s: &mut Session, prm: &Json) -> CmdResult {
    let Some(r) = &s.collab.room else { return Err(CmdError::Failed("this document isn't in a live session".into())) };
    if let Some(room) = p::str(prm, "room")
        && room != r.room
    {
        return Err(CmdError::Failed(format!("not in room {room}")));
    }
    let room = r.room.clone();
    leave_room(s, None, true);
    Ok(json!({"left": room}))
}

/// Leaves the room: tells the transport (unless it asked), keeps the document as it is.
fn leave_room(s: &mut Session, reason: Option<&str>, tell: bool) {
    let Some(mut r) = s.collab.room.take() else { return };
    s.collab.flush_error = None;
    // Accepted remote changes still waiting for refresh must reach the document before the
    // room is discarded (for example an update followed by collab/leave in one poll).
    if s.document_id() == r.document && (r.refused.is_none() || r.refresh_on_refusal) && r.replica.has_changes() {
        let doc = s.doc.clone();
        if let Ok(Ok(Some(out))) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| r.replica.refresh(&doc))) {
            apply_refreshed(s, &mut r, out, false);
        }
    }
    // The last change goes first, unless another document replaced the room's.
    if s.document_id() == r.document {
        flush(s, &mut r, false);
    }
    if tell {
        let bye = r.awareness.set_local(None);
        if let Ok(u) = seal(&r, "collab/awareness", &bye) {
            notify(&r, "collab/awareness", json!({"room": r.room, "update": u}));
        }
        notify(&r, "collab/leave", json!({"room": r.room, "reason": reason.unwrap_or("left")}));
    }
    s.collab.answers.extend(std::mem::take(&mut *r.outbox.borrow_mut()));
    if r.recovery_owned {
        remove_recovery(s, &r.plugin, &r.room, r.recovery_owner, r.client_id(), r.recovery_incorporated && r.refused.is_none());
    }
    // The room's document is an ordinary one again: its own undo starts afresh; new ids as
    // usual. Another document that is active now keeps its history; a closed one needs nothing.
    let ordinary = |s: &mut Session| {
        s.reset_history();
        s.doc.set_id_space(wordcraft_doc::IdSpace::default());
    };
    if s.document_id() == r.document {
        ordinary(s);
    } else if s.is_open(r.document) {
        let _ = s.with_document(r.document, ordinary);
    }
    if let Some(why) = reason
        && !tell
    {
        s.status = format!("The live session ended: {why}");
        s.ui_requests.push(json!({"status": s.status}));
    }
}

fn status(s: &mut Session, _p: &Json) -> CmdResult {
    let rooms: Vec<Json> = s.collab.room.iter().map(Room::info).collect();
    let transports: Vec<Json> = wordcraft_plugin::transports()
        .iter()
        .map(|p| {
            let c = p.manifest.collab.clone().unwrap_or_default();
            json!({"id": p.manifest.id, "transport": c.transport, "label": if c.label.is_empty() { p.manifest.name.clone() } else { c.label }})
        })
        .collect();
    Ok(json!({"rooms": rooms, "transports": transports, "user": user_from_prefs(s)}))
}

fn set_user(s: &mut Session, prm: &Json) -> CmdResult {
    let name = p::str(prm, "name").map(str::trim).map(str::to_string);
    if let Some(n) = &name
        && (n.is_empty() || n.chars().count() > 128)
    {
        return Err(bad("`name` needs 1\u{2013}128 characters"));
    }
    let color = p::str(prm, "color").map(str::to_string);
    if let Some(c) = &color
        && !valid_color(c)
    {
        return Err(bad("`color` is #RRGGBB"));
    }
    // Both fields validated before either changes: a refused colour leaves the name alone too.
    if let Some(n) = name {
        // A protected document keeps its author: the name can't change behind its back (#8297).
        crate::cmd::protect::check_user_name(s)?;
        s.author = n;
    }
    if let Some(c) = color {
        s.prefs.collab_color = c.to_ascii_uppercase();
    }
    let user = user_from_prefs(s);
    if let Some(r) = s.collab.room.as_mut() {
        r.user = User { id: r.user.id.clone(), ..user.clone() };
        r.last_awareness = None;
    }
    send_awareness(s, true);
    Ok(serde_json::to_value(&user).unwrap_or(Json::Null))
}

// ---------------------------------------------------------------- the engine's side

/// Why the document can't be edited now (in a room while joining, as a viewer, or in a room for
/// another app).
pub fn read_only(s: &Session) -> Option<String> {
    let r = s.collab.room.as_ref()?;
    if r.document != s.document_id() {
        return None;
    }
    if let Some(why) = &r.refused {
        return Some(why.clone());
    }
    if r.joining {
        return Some("Joining…".into());
    }
    r.view_only.then(|| "You can view this document (live session, view only)".into())
}

/// `edit.undo`, `edit.undoTo` and `edit.redo` in a room: the person's own changes. `None`: not
/// in a room.
#[allow(clippy::cognitive_complexity)] // command dispatch table
pub(crate) fn intercept(s: &mut Session, id: &str, prm: &Json) -> Option<CmdResult> {
    let undo = match id {
        "edit.undo" | "edit.undoTo" => true,
        "edit.redo" => false,
        _ => return None,
    };
    // `edit.undoTo`'s own contract, checked before the room or the document changes: a refused
    // `count` undoes nothing and reaches neither peers nor the undo stack (#8297).
    let steps = if id == "edit.undoTo" {
        let params = |m: &str| Some(Err(CmdError::Params(m.to_string())));
        match prm.get("count") {
            None => return params("`count` (whole number, 1 or more) is required"),
            Some(v) => match v.as_u64() {
                Some(0) => return params("`count` must be 1 or more"),
                Some(n) => n.clamp(1, 100),
                None => return params("`count` (whole number, 1 or more) is required"),
            },
        }
    } else {
        prm.get("count").or_else(|| prm.get("steps")).and_then(Json::as_u64).unwrap_or(1).clamp(1, 100)
    };
    let mut r = s.collab.room.take()?;
    // The room belongs to the document it joined; Undo in another open document is that
    // document's own, not the room's (#8297).
    if r.document != s.document_id() {
        s.collab.room = Some(r);
        return None;
    }
    if let Some(why) = read_only_room(&r) {
        s.collab.room = Some(r);
        return Some(Err(CmdError::Disabled(format!("{id}: {why}"))));
    }
    // Formatting-only local steps (pending caret formatting changed without document content)
    // belong to the local history; undo them before shared steps and record their redo position.
    let mut local_did = 0u64;
    if undo {
        for _ in 0..steps {
            if !s.undo_formatting_only() {
                break;
            }
            r.redo_order.push_back(RedoKind::Local);
            local_did += 1;
        }
    }
    if local_did > 0 && local_did == steps {
        r.pinned = None;
        s.collab.room = Some(r);
        let mut out = crate::cmd::sel_result(s).unwrap_or(Json::Null);
        if let Some(o) = out.as_object_mut() {
            o.insert(if undo { "undone" } else { "redone" }.into(), json!(local_did));
        }
        return Some(Ok(out));
    }
    let steps = steps - local_did;
    // Anything not yet sent goes first (it becomes the step being undone); the selection is
    // kept as relative positions before the shared document changes.
    flush(s, &mut r, false);
    pin(&mut r, s);
    let mut did = local_did;
    let mut stopped_limit = false;
    let mut result = Ok(());
    for _ in 0..steps {
        if undo {
            if s.undo_formatting_only() {
                r.redo_order.push_back(RedoKind::Local);
                did += 1;
                continue;
            }
        } else {
            while let Some(kind) = r.redo_order.back().copied() {
                let valid = match kind {
                    RedoKind::Local => s.formatting_redo_available(),
                    RedoKind::Shared => r.replica.can_redo(),
                };
                if valid {
                    break;
                }
                r.redo_order.pop_back();
            }
            let local_next = match r.redo_order.back().copied() {
                Some(RedoKind::Local) => true,
                Some(RedoKind::Shared) => false,
                None => s.formatting_redo_available(),
            };
            if local_next {
                if s.redo_formatting_only() {
                    r.redo_order.pop_back();
                    if r.replica.is_ready() {
                        r.pinned = r.replica.sticky(&s.sel.anchor).zip(r.replica.sticky(&s.sel.focus));
                    }
                    did += 1;
                    continue;
                }
                r.redo_order.pop_back();
            }
        }
        let before_redo = (!undo).then(|| (s.doc.clone(), s.sel.clone()));
        let step = if undo { r.replica.undo() } else { r.replica.redo() };
        match step {
            Ok(Some(update)) => {
                let refreshed = r.replica.refresh(&s.doc).ok().flatten();
                if let Some(out) = &refreshed
                    && crate::cmd::protect::protection_lifted(&s.doc, &out.doc)
                {
                    // Shared Undo/Redo must obey the same Stop Protection guard as local edits;
                    // revert the replica step before it can be sent.
                    let reverted = if undo { r.replica.redo() } else { r.replica.undo() };
                    if let Err(e) = reverted {
                        log::warn!("collab {}: reverting a protection-lifting step failed: {e}", r.room);
                    }
                    r.pinned = None;
                    s.collab.room = Some(r);
                    if did == 0 {
                        return Some(Err(CmdError::Disabled(format!("{id}: use Stop Protection to lift the document's protection"))));
                    }
                    // Match local undo_steps: earlier accepted steps stay and are reported so a
                    // caller can retry only the remaining count.
                    let mut out = crate::cmd::sel_result(s).unwrap_or(Json::Null);
                    if let Some(o) = out.as_object_mut() {
                        o.insert("perUser".into(), json!(true));
                        o.insert(if undo { "undone" } else { "redone" }.into(), json!(did));
                        o.insert("stopped".into(), json!("protection"));
                    }
                    return Some(Ok(out));
                }
                did += 1;
                if undo {
                    r.redo_order.push_back(RedoKind::Shared);
                } else if r.redo_order.back() == Some(&RedoKind::Shared) {
                    r.redo_order.pop_back();
                }
                send_update(&r, &update);
                if let Some(out) = refreshed {
                    apply_refreshed(s, &mut r, out, false);
                    if r.replica.is_ready() {
                        r.pinned = r.replica.sticky(&s.sel.anchor).zip(r.replica.sticky(&s.sel.focus));
                    }
                    if undo {
                        s.retire_checkpoint_after_shared_undo(1);
                    } else {
                        // Restore a content checkpoint (the pre-redo document, which differs from
                        // the current one) so the next Undo reaches the shared replica instead of
                        // an older formatting-only step, even after the caret moves.
                        if let Some((doc, sel)) = &before_redo {
                            s.push_undo("Redo", doc.clone(), sel.clone());
                        }
                    }
                } else if undo {
                    s.retire_checkpoint_after_shared_undo(1);
                }
            }
            Ok(None) => {
                if !undo && r.redo_order.back() == Some(&RedoKind::Shared) {
                    r.redo_order.pop_back();
                }
                break;
            }
            Err(e) => {
                if matches!(e, CollabError::TooLarge(_)) {
                    let reverted = if undo { r.replica.redo() } else { r.replica.undo() };
                    if reverted.is_ok() {
                        // Compensation restores content but Yjs retains the encoded restoration;
                        // re-measure the real state and refuse the room if it exceeds the limit.
                        if r.replica.rebase_state_bytes() > wordcraft_collab::MAX_UPDATE {
                            too_large(&mut r);
                        }
                        if did > 0 {
                            stopped_limit = true;
                            break;
                        }
                        result = Err(e);
                        break;
                    }
                    too_large(&mut r);
                }
                result = Err(e);
                break;
            }
        }
    }
    if did > 0 {
        match r.replica.refresh(&s.doc) {
            Ok(Some(out)) => apply_refreshed(s, &mut r, out, false),
            Ok(None) => {}
            Err(e) => result = Err(e),
        }
    }
    r.pinned = None;
    s.collab.room = Some(r);
    Some(match result {
        Err(e) => Err(CmdError::Failed(e.to_string())),
        Ok(()) if did == 0 => Err(CmdError::Disabled(format!("{id}: {}", if undo { "nothing to undo" } else { "nothing to redo" }))),
        Ok(()) => {
            let mut out = crate::cmd::sel_result(s).unwrap_or(Json::Null);
            if let Some(o) = out.as_object_mut() {
                o.insert("perUser".into(), json!(true));
                o.insert(if undo { "undone" } else { "redone" }.into(), json!(did));
                if stopped_limit {
                    o.insert("stopped".into(), json!("size"));
                }
            }
            Ok(out)
        }
    })
}

fn read_only_room(r: &Room) -> Option<String> {
    if let Some(why) = &r.refused {
        return Some(why.clone());
    }
    if r.joining {
        return Some("Joining…".into());
    }
    r.view_only.then(|| "You can view this document (live session, view only)".into())
}

/// After a local rollback restored a document that is exactly the shared base, no shared change
/// is waiting: keep `synced_rev` in step so the next Undo does not commit the restored text as a
/// new room edit and then undo that instead (#8297).
pub fn after_restore(s: &mut Session) {
    let rev = s.rev();
    let doc = s.document_id();
    if let Some(r) = s.collab.room.as_mut()
        && r.document == doc
        && r.replica.base().is_some_and(|b| b == &s.doc)
    {
        r.synced_rev = rev;
    }
}

/// Whether Undo / Redo have something to do in the room. `None`: not in one.
pub fn room_undo(s: &Session, redo: bool) -> Option<bool> {
    let r = s.collab.room.as_ref()?;
    if r.document != s.document_id() {
        return None;
    }
    Some(r.replica.is_ready() && if redo { r.replica.can_redo() } else { r.replica.can_undo() })
}

fn send_update(r: &Room, update: &[u8]) {
    if update.len() > wordcraft_collab::MAX_UPDATE {
        log::warn!("collab {}: an update of {} bytes is larger than 16 MiB; peers will fetch it with a sync", r.room, update.len());
        sync1(r);
        return;
    }
    match seal(r, "collab/update", update) {
        Ok(u) => notify(r, "collab/update", json!({"room": r.room, "update": u})),
        Err(e) => log::warn!("collab {}: {e}", r.room),
    }
}

/// Sends the change since the last sync, if any. `join`: it continues the last undo step.
fn too_large(r: &mut Room) {
    let why = "The live session's document has reached the 16 MiB room-state limit; it can no longer be shared with new editors here.";
    r.refused = Some(why.into());
    r.message = Some(why.into());
    r.notices.push(why.into());
}

fn flush(s: &mut Session, r: &mut Room, join: bool) {
    r.last_shared = false;
    if !r.replica.is_ready() || r.refused.is_some() || s.rev() == r.synced_rev {
        return;
    }
    if r.view_only || r.joining {
        // A viewer's edits never leave: back to the room's state.
        if let Some(b) = r.replica.base() {
            s.doc = b.clone();
            s.touch();
            s.clamp_selection();
        }
        r.synced_rev = s.rev();
        return;
    }
    let accepted = r.replica.base().cloned();
    let committed = r.replica.commit(&s.doc, join);
    if committed.is_ok() {
        s.doc.set_id_space(r.replica.id_space());
    }
    match committed {
        Ok(Some(update)) => {
            r.last_shared = true;
            if r.message.as_deref().is_some_and(|m| m.starts_with("this change can't be shared:")) {
                r.message = None;
            }
            s.collab.flush_error = None;
            send_update(r, &update);
        }
        Ok(None) => {
            if r.message.as_deref().is_some_and(|m| m.starts_with("this change can't be shared:")) {
                r.message = None;
            }
            s.collab.flush_error = None;
        }
        Err(CollabError::TooLarge(_)) => {
            log::warn!("collab {}: the room state reached 16 MiB", r.room);
            if let Some(b) = accepted {
                s.doc = b;
                s.touch();
                s.clamp_selection();
            }
            s.collab.flush_error = Some("this change can't be shared: the room state reached 16 MiB".into());
            too_large(r);
        }
        Err(e) => {
            log::warn!("collab {}: {e}", r.room);
            // A commit that failed before changing the replica (a reserved style id, a nested
            // table, a panic while writing) left the local model ahead of the shared base: put
            // the accepted document back and report the command as failed, as for nested
            // content, so a later remote refresh cannot silently drop the unshared change (#8297).
            let unchanged = r.replica.base() == accepted.as_ref();
            let rejected = unchanged || e.to_string().contains("nested") || e.to_string().contains("reserved");
            r.message = Some(if rejected { format!("this change can't be shared: {e}") } else { e.to_string() });
            if rejected {
                if let Some(b) = accepted {
                    s.doc = b;
                    s.touch();
                    s.clamp_selection();
                }
                s.collab.flush_error = Some(format!("this change can't be shared: {e}"));
            }
        }
    }
    r.synced_rev = s.rev();
}

/// After every top-level command: the document's change becomes one update. `join`: the
/// command continued typing (one undo step).
pub(crate) fn after_command(s: &mut Session, join: bool) {
    let Some(mut r) = s.collab.room.take() else { return };
    if s.document_id() != r.document {
        // Another document was opened: the session ends (the old one isn't open any more).
        s.collab.room = Some(r);
        leave_room(s, Some("the document was closed"), true);
        return;
    }
    flush(s, &mut r, join);
    s.collab.room = Some(r);
}

/// A deferred save failed after the command's change was already shared: undo that shared
/// step on the replica and send the reverted update to peers, dropping it from the redo stack
/// so neither Undo nor Redo can bring the rejected batch back (#8297).
pub(crate) fn rollback_failed_save(s: &mut Session) {
    let Some(mut r) = s.collab.room.take() else { return };
    if s.document_id() == r.document && r.replica.is_ready() && r.last_shared {
        // The compensation restores the pre-command content, whose dirty flag `Session::run`
        // already put back: refreshing must not mark that clean document dirty again (#8297).
        let dirty = s.dirty;
        match r.replica.undo() {
            Ok(Some(update)) => {
                r.replica.clear_redo();
                if let Ok(Some(out)) = r.replica.refresh(&s.doc) {
                    apply_refreshed(s, &mut r, out, false);
                    s.dirty = dirty;
                }
                send_update(&r, &update);
                r.synced_rev = s.rev();
            }
            Ok(None) => {}
            Err(CollabError::TooLarge(_)) => {
                // `Replica::pop` applied the undo locally before rejecting its update: peers
                // still hold the rejected change, so this replica can no longer keep sharing.
                // Refuse the room and bring the local model to the replica's undone state so the
                // two agree before the room is reused for anything local (#8297).
                r.replica.clear_redo();
                too_large(&mut r);
                if let Ok(Some(out)) = r.replica.refresh(&s.doc) {
                    apply_refreshed(s, &mut r, out, false);
                    s.dirty = dirty;
                }
            }
            Err(e) => log::warn!("collab {}: rolling back a failed deferred save failed: {e}", r.room),
        }
        r.last_shared = false;
    }
    s.collab.room = Some(r);
}

/// The selection as relative positions, so it stays with its text while remote changes come in.
fn pin(r: &mut Room, s: &Session) {
    if !r.replica.is_ready() || r.pinned.is_some() {
        return;
    }
    r.pinned = r.replica.sticky(&s.sel.anchor).zip(r.replica.sticky(&s.sel.focus));
}

/// Puts a refreshed document (remote changes, an undo) in place, the selection where its text
/// went.
fn apply_refreshed(s: &mut Session, r: &mut Room, out: wordcraft_collab::Refreshed, remote: bool) {
    s.doc = out.doc;
    s.note_body_replaced();
    s.bib_style = crate::doc_state::doc_bib_style(&s.doc);
    // Others' changes (and an undo) aren't in the saved file yet.
    s.touch();
    match r.pinned.take() {
        Some((a, f)) => match (r.replica.resolve(&a), r.replica.resolve(&f)) {
            (Some(anchor), Some(focus)) => s.sel = Selection { anchor, focus },
            _ => s.clamp_selection(),
        },
        None => s.clamp_selection(),
    }
    s.clamp_selection();
    r.synced_rev = s.rev();
    if remote {
        for c in out.changed {
            if s.collab.remote_edits.len() >= MAX_REMOTE_EDITS {
                s.collab.remote_edits.remove(0);
            }
            s.collab.remote_edits.push(c);
        }
    }
}

impl Room {
    /// Whether this room carries an end-to-end encryption key.
    pub fn is_encrypted(&self) -> bool {
        self.key.is_some()
    }

    /// Whether the healthy, joined room has retained the document revision `rev`.
    pub fn retains_rev(&self, rev: u64) -> bool {
        self.replica.is_ready() && self.refused.is_none() && !self.joining && self.synced_rev == rev
    }
}

impl Session {
    /// Runs co-editing between frames: takes what transports pushed, applies remote changes,
    /// answers snapshots and sends this person's selection. `now`: the caller's clock in
    /// milliseconds (the engine reads no clock: it would trap in the browser). Returns whether
    /// anything changed that the interface should show.
    pub fn collab_poll(&mut self, now: u64) -> bool {
        let pushed = wordcraft_plugin::push::take();
        self.collab_poll_pushed(now, pushed)
    }

    /// [`Session::collab_poll`] with the messages given (several sessions in one process share
    /// the plugins' queue: the caller splits it; [`IN_MEMORY`] rooms get theirs this way).
    pub fn collab_poll_pushed(&mut self, now: u64, pushed: Vec<Pushed>) -> bool {
        // The room is its document's: with another one active (a front end drawing another
        // window), the room's is made active for the poll, so its changes never reach the other
        // one. A room whose document closed ends, as `after_command` ends it.
        let home = self.document_id();
        match self.collab.room.as_ref().map(|r| r.document).filter(|&d| d != home) {
            None => self.poll_room(now, pushed),
            Some(doc) if self.is_open(doc) => match self.with_document(doc, |s| s.poll_room(now, pushed)) {
                Ok(changed) => changed,
                Err(_) => {
                    leave_room(self, Some("the document was closed"), true);
                    true
                }
            },
            Some(_) => {
                leave_room(self, Some("the document was closed"), true);
                true
            }
        }
    }

    /// [`Session::collab_poll_pushed`] with the room's document active.
    fn poll_room(&mut self, now: u64, pushed: Vec<Pushed>) -> bool {
        self.collab.now = now;
        let mut changed = false;
        if let Some(mut r) = self.collab.room.take() {
            flush(self, &mut r, false);
            if !r.replica.has_changes() {
                pin(&mut r, self);
            }
            self.collab.room = Some(r);
        }
        for p in pushed {
            changed |= handle(self, p);
        }
        if let Some(mut r) = self.collab.room.take() {
            if (r.refused.is_none() || r.refresh_on_refusal) && r.replica.has_changes() {
                let doc = self.doc.clone();
                let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| r.replica.refresh(&doc)));
                match res {
                    Ok(Ok(Some(out))) => {
                        let was_joining = r.joining;
                        r.joining = false;
                        apply_refreshed(self, &mut r, out, !was_joining);
                        if was_joining {
                            self.dirty = false;
                            self.sel = Selection::caret(self.doc.start_of(StoryRef::Body));
                            if let Some(t) = r.replica.title().filter(|t| !t.trim().is_empty()) {
                                self.file_name = Some(t);
                            }
                            r.last_awareness = None;
                        }
                        changed = true;
                    }
                    Ok(Ok(None)) => {}
                    Ok(Err(e @ CollabError::Mismatch { .. })) => {
                        r.notices.push(e.to_string());
                        r.refused = Some(e.to_string());
                        changed = true;
                    }
                    Ok(Err(e)) => {
                        r.message = Some(e.to_string());
                        changed = true;
                    }
                    Err(_) => {
                        r.message = Some("A change from the room couldn't be applied".into());
                        changed = true;
                    }
                }
            }
            r.refresh_on_refusal = false;
            r.pinned = None;
            if r.replica.has_gaps() && r.state == RoomState::Online {
                sync1(&r);
            }
            // A transport that exited: started again, then the room rejoins.
            if let Some(at) = r.exited_at
                && now.saturating_sub(at) >= RESTART_MS
            {
                r.exited_at = None;
                if let Some(plugin) = wordcraft_plugin::get(&r.plugin) {
                    match plugin.ensure_running() {
                        Ok(()) => {
                            r.state = RoomState::Connecting;
                            r.message = None;
                            if let Err(e) = announce(&mut r) {
                                r.message = Some(e);
                                r.exited_at = Some(now);
                            }
                        }
                        Err(e) => {
                            r.message = Some(format!("{}: {e}", r.plugin));
                            if !e.starts_with("stopped after") {
                                r.exited_at = Some(now);
                            }
                        }
                    }
                }
                changed = true;
            }
            changed |= r.awareness.prune(now);
            self.collab.room = Some(r);
        }
        send_awareness(self, false);
        changed
    }

    /// Serves transport `id` in memory: rooms joined through it (`collab.join` with `plugin: id`)
    /// work like [`Session::collab_join_in_memory`]'s. A conformance replayer stands in for a
    /// transport this way.
    pub fn collab_serve_in_memory(&mut self, id: &str) {
        if !self.collab.in_process.iter().any(|x| x == id) {
            self.collab.in_process.push(id.to_string());
        }
    }

    /// Joins a room whose transport is the caller ([`IN_MEMORY`]): `collab.join`'s params
    /// without `plugin`. Its messages are taken with [`Session::collab_take_outgoing`]; what
    /// arrives is handed to [`Session::collab_poll_pushed`] as coming from [`IN_MEMORY`].
    pub fn collab_join_in_memory(&mut self, params: Json) -> CmdResult {
        join_with(self, &params, true)
    }

    /// Messages for the status bar since the last call ("This room is for gridcraft 1",
    /// "Wrong room key?").
    pub fn collab_take_notices(&mut self) -> Vec<String> {
        self.collab.room.as_mut().map(|r| std::mem::take(&mut r.notices)).unwrap_or_default()
    }

    /// Messages [`IN_MEMORY`] rooms sent, oldest first (JSON-RPC notifications and answers).
    pub fn collab_take_outgoing(&mut self) -> Vec<Json> {
        let mut out: Vec<Json> = std::mem::take(&mut self.collab.answers);
        if let Some(r) = &self.collab.room {
            out.extend(std::mem::take(&mut *r.outbox.borrow_mut()));
        }
        out
    }

    /// Whether this person is typing in the chat: others see "Name is typing…" (awareness
    /// `typing: true`). The chat panel calls it as the draft changes; sending ends it.
    pub fn chat_typing(&mut self, on: bool) {
        let doc = self.document_id();
        let Some(r) = self.collab.room.as_mut().filter(|r| r.document == doc) else { return };
        if r.typing == on {
            return;
        }
        r.typing = on;
        send_awareness(self, true);
    }

    /// Sends this person's awareness now, even when it has not changed: a peer asked for it
    /// (`QueryAwareness`).
    pub fn collab_awareness_now(&mut self) {
        send_awareness(self, true);
    }

    /// The people typing in the chat now (none outside a live session).
    pub fn chat_typing_names(&self) -> Vec<String> {
        self.collab.room.as_ref().filter(|r| r.document == self.document_id()).map(Room::typing).unwrap_or_default()
    }

    /// The chat's own user id: the room's user in a live session, the app's own user otherwise
    /// (`None` before one was made).
    pub fn chat_user_id(&self) -> Option<String> {
        match &self.collab.room {
            Some(r) if r.document == self.document_id() => Some(r.user.id.clone()),
            _ => Some(self.prefs.collab_user_id.clone()).filter(|id| !id.is_empty()),
        }
    }

    /// The document's live session.
    pub fn active_room(&self) -> Option<&Room> {
        self.collab.room.as_ref()
    }

    /// The room's whole state, for recovery: `(room, plugin, update)`.
    pub fn collab_recovery(&self) -> Option<(String, String, Vec<u8>)> {
        let r = self.collab.room.as_ref().filter(|r| r.replica.is_ready())?;
        Some((r.room.clone(), r.plugin.clone(), r.replica.full_state()))
    }

    /// Writes [`Session::collab_recovery`] into the recovery folder (the app does this with its
    /// recovery timer).
    pub fn save_collab_recovery(&mut self) {
        let Some(dir) = self.collab.recovery_dir.clone() else { return };
        // An encrypted room's full state is not written in the clear: recovery would make a
        // readable copy of the document the user protected (#8297).
        if self.collab.room.as_ref().is_some_and(|r| r.key.is_some() || r.refused.is_some() || r.view_only) {
            // An encrypted room is never written in the clear; a refused room's local-only,
            // size-rejected state must not seed recovery either (#8297). The stored checkpoint
            // has not been merged into this state, so leaving must keep it.
            if let Some(r) = self.collab.room.as_mut() {
                r.recovery_incorporated = false;
            }
            return;
        }
        let Some((room, plugin, mut state)) = self.collab_recovery() else { return };
        let mut merged = false;
        // Merge another disconnected session's checkpoint under the same lock as the write, so
        // its offline edits are neither displaced nor torn.
        let lease = self.collab.room.as_ref().map(Room::client_id).unwrap_or(0);
        let mut bytes = [0u8; 8];
        let owner = if wordcraft_collab::random_bytes(&mut bytes).is_ok() {
            u64::from_le_bytes(bytes)
        } else {
            self.collab.room.as_ref().map(Room::client_id).unwrap_or(0)
        };
        let merge_existing = self.collab.room.as_ref().is_some_and(|r| !r.view_only && (r.recovery_owned || r.merge_checkpoint));
        let mut pinned = self
            .collab
            .room
            .as_ref()
            .filter(|r| r.document == self.document_id() && r.replica.is_ready())
            .and_then(|r| r.replica.sticky(&self.sel.anchor).zip(r.replica.sticky(&self.sel.focus)));
        let result = room_file::update(&dir, &recovery_name(&plugin, &room), |old| {
            let name = recovery_name(&plugin, &room);
            let _ = room_file::renew_lease_locked(&dir, &name, lease, 120_000);
            if let Some(text) = old.filter(|_| merge_existing)
                && let Ok(v) = serde_json::from_str::<Json>(&text)
                && v.get("room").and_then(Json::as_str) == Some(room.as_str())
                && v.get("plugin").and_then(Json::as_str) == Some(plugin.as_str())
                && let Some(update) = v.get("update").and_then(Json::as_str).and_then(|u| wordcraft_collab::b64_decode(u).ok())
            {
                let Some(r) = self.collab.room.as_mut() else { return Err("the room is gone".into()) };
                if r.replica.apply_update(&update).is_err() {
                    return Err("can't merge the stored checkpoint".into());
                }
                if let Some(selection) = pinned.take() {
                    r.pinned = Some(selection);
                }
                state = r.replica.full_state();
                r.replica.reset_state_bytes();
                merged = true;
            }
            let body = json!({"room": room, "plugin": plugin, "owner": owner, "update": wordcraft_collab::b64_encode(&state)});
            Ok(body.to_string())
        });
        if let Err(e) = result {
            log::warn!("collab: can't keep the room's state for recovery: {e}");
            // A failed merge or write leaves the stored checkpoint unincorporated: keep it on
            // departure rather than deleting a later writer's rollback state (#8297).
            if let Some(r) = self.collab.room.as_mut().filter(|r| r.room == room) {
                r.recovery_incorporated = false;
            }
        } else if let Some(r) = self.collab.room.as_mut().filter(|r| r.room == room) {
            r.recovery_owned = true;
            r.recovery_owner = owner;
            r.recovery_incorporated = true;
        }
        if merged {
            // Importing the checkpoint updated the shared replica even if the write failed;
            // notify peers and refresh the displayed model before a command uses stale offsets.
            if let Some(r) = self.collab.room.as_mut().filter(|r| r.room == room) {
                sync1(r);
            }
            let now = self.collab.now;
            let _ = self.collab_poll(now);
        }
    }

    /// The document's text shared in the room (diagnostics, tests): see
    /// [`wordcraft_collab::canonical`].
    pub fn collab_fingerprint(&self) -> Json {
        wordcraft_collab::canonical(&self.doc)
    }
}

/// Recovery files: the desktop's folder; the browser keeps none.
#[cfg(not(target_arch = "wasm32"))]
use crate::io::rooms as room_file;

#[cfg(target_arch = "wasm32")]
mod room_file {
    use std::path::Path;
    pub fn write(_: &Path, _: &str, _: &str) -> Result<(), String> {
        Err("the browser keeps no recovery files".into())
    }
    pub fn update(_: &Path, _: &str, _: impl FnOnce(Option<String>) -> Result<String, String>) -> Result<(), String> {
        Err("the browser keeps no recovery files".into())
    }
    pub fn read(_: &Path, _: &str) -> Option<String> {
        None
    }
    pub fn read_leased(_: &Path, _: &str, _: u64, _: u64) -> Option<String> {
        None
    }
    pub fn remove(_: &Path, _: &str) {}
    pub fn remove_if(_: &Path, _: &str, _: impl FnOnce(&str) -> bool) {}
    pub fn drop_lease_and_remove_if(_: &Path, _: &str, _: u64, _: impl FnOnce(&str, bool) -> bool) -> bool {
        false
    }
    pub fn renew_lease(_: &Path, _: &str, _: u64, _: u64) -> Result<(), String> {
        Ok(())
    }
    pub fn renew_lease_locked(_: &Path, _: &str, _: u64, _: u64) -> Result<(), String> {
        Ok(())
    }
    pub fn drop_lease(_: &Path, _: &str, _: u64) -> bool {
        true
    }
}

/// A file name for a room's recovery state (two FNV-1a hashes of the room id).
fn recovery_name(plugin: &str, room: &str) -> String {
    let h = |text: &str, seed: u64| text.bytes().fold(seed, |a, b| (a ^ u64::from(b)).wrapping_mul(0x100_0000_01b3));
    format!(
        "room-{:016x}{:08x}-{:016x}.json",
        h(room, 0xcbf2_9ce4_8422_2325),
        h(room, 0x6c62_272e_07bb_0142) as u32,
        h(plugin, 0x9e37_79b9_7f4a_7c15)
    )
}

fn read_recovery(s: &Session, plugin: &str, room: &str, lease: u64) -> Option<(Vec<u8>, u64)> {
    let dir = s.collab.recovery_dir.as_ref()?;
    let name = recovery_name(plugin, room);
    let text = room_file::read_leased(dir, &name, lease, 120_000)?;
    let parsed = (|| -> Option<(Vec<u8>, u64)> {
        let v: Json = serde_json::from_str(&text).ok()?;
        if v.get("room").and_then(Json::as_str) != Some(room) || v.get("plugin").and_then(Json::as_str) != Some(plugin) {
            return None;
        }
        let state = wordcraft_collab::b64_decode(v.get("update")?.as_str()?).ok()?;
        let owner = v.get("owner").and_then(Json::as_u64).unwrap_or(0);
        Some((state, owner))
    })();
    if parsed.is_none() {
        // We never adopt this checkpoint, so release the provisional read lease immediately.
        room_file::drop_lease(dir, &name, lease);
    }
    // Restoring a checkpoint is a live claim on it: renew a lease so a departing writer does
    // not delete the file before this session finishes restoring.
    parsed
}

fn remove_recovery(s: &Session, plugin: &str, room: &str, owner: u64, lease: u64, incorporated: bool) {
    let Some(dir) = &s.collab.recovery_dir else { return };
    let name = recovery_name(plugin, room);
    // The lease check, owner check and removal happen under the same checkpoint lock used by
    // restoration, so a restorer cannot renew between the check and the removal (#8297).
    // Only a checkpoint this session incorporated (same owner token) may be cleaned up, even
    // on the last lease: a newer checkpoint by another disconnected writer must stay (#8297).
    room_file::drop_lease_and_remove_if(dir, &name, lease, |text, _last_lease| {
        incorporated && serde_json::from_str::<Json>(text).ok().and_then(|v| v.get("owner").and_then(Json::as_u64)) == Some(owner)
    });
}

/// The story as awareness names it.
fn story_name(s: StoryRef) -> String {
    match s {
        StoryRef::Body => "body".into(),
        StoryRef::Part(id) => id.to_string(),
    }
}

/// This person's selection to the room (at most 20 a second, renewed every 15 s).
fn send_awareness(s: &mut Session, force: bool) {
    let now = s.collab.now;
    let doc = s.document_id();
    let Some(r) = s.collab.room.as_mut().filter(|r| r.document == doc) else { return };
    if !r.replica.is_ready() || r.refused.is_some() || r.replica.has_changes() {
        return;
    }
    let mut state = json!({"user": r.user});
    if r.typing {
        state["typing"] = json!(true);
    }
    if let (Some(a), Some(f)) = (r.replica.sticky(&s.sel.anchor), r.replica.sticky(&s.sel.focus)) {
        state["selection"] = json!({
            "story": story_name(s.sel.focus.story),
            "anchor": wordcraft_collab::b64_encode(&a),
            "focus": wordcraft_collab::b64_encode(&f),
        });
    }
    let same = r.last_awareness.as_ref() == Some(&state);
    let due = now.saturating_sub(r.last_awareness_at) >= awareness::RENEW_MS;
    let allowed = force || now.saturating_sub(r.last_awareness_at) >= AWARENESS_MS || now < r.last_awareness_at;
    if !force && ((same && !due) || !allowed) {
        return;
    }
    let update = r.awareness.set_local(Some(state.clone()));
    r.last_awareness = Some(state);
    r.last_awareness_at = now;
    if let Ok(u) = seal(r, "collab/awareness", &update) {
        notify(r, "collab/awareness", json!({"room": r.room, "update": u}));
    }
}

/// A transport's process exited, flooded the app or sent an overlong message. Returns whether the
/// interface should repaint.
fn handle_transport(s: &mut Session, plugin: &str, incoming: Incoming, generation: u64) -> bool {
    if let Some(running) = wordcraft_plugin::get(plugin)
        && !running.is_current(generation)
        && !(running.recently_exited(generation) && !running.is_running())
    {
        return false;
    }
    match incoming {
        Incoming::Message(_) => false,
        Incoming::Exited(why) => {
            let now = s.collab.now;
            let mut any = false;
            if let Some(r) = s.collab.room.as_mut().filter(|r| r.plugin == plugin) {
                r.state = RoomState::Offline;
                r.message = Some(format!("Offline: {why}"));
                r.exited_at = Some(now);
                any = true;
            }
            if let Some(running) = wordcraft_plugin::get(plugin) {
                running.exited(generation);
                if any && !running.failure_counted(generation) {
                    running.count_failure(&why);
                }
            }
            any
        }
        Incoming::SyncLost => {
            if let Some(running) = wordcraft_plugin::get(plugin) {
                running.exited(generation);
            }
            if let Some(r) = s.collab.room.as_mut().filter(|r| r.plugin == plugin) {
                r.state = RoomState::Offline;
                r.message = Some(format!("{plugin} dropped queued changes: reconnecting"));
                r.exited_at = Some(s.collab.now);
            }
            true
        }
        Incoming::Overlong => {
            if let Some(running) = wordcraft_plugin::get(plugin) {
                running.count_failure_from(generation, "a message larger than 64 MiB was dropped");
            }
            false
        }
        Incoming::Flood => {
            if let Some(running) = wordcraft_plugin::get(plugin) {
                running.fail_from(generation, "stopped: it sent more than 1,000 messages a second");
            }
            if let Some(r) = s.collab.room.as_mut().filter(|r| r.plugin == plugin) {
                r.state = RoomState::Offline;
                r.message = Some(format!("{plugin} was stopped: it flooded the app"));
            }
            true
        }
    }
}

/// Answers a transport's request (`host/log`, `collab/snapshot`; the rest aren't available here).
fn answer_request(s: &mut Session, plugin: &str, id: Json, method: &str, params: &Json) {
    let answer = match method {
        "host/log" => {
            let text: String = params.get("text").and_then(Json::as_str).unwrap_or("").chars().take(4000).collect();
            log::info!("plugin {}: {text}", plugin);
            Ok(json!({}))
        }
        "collab/snapshot" => snapshot(s, plugin, params),
        // Protocol 2.2's invalidation is for formula functions, which WordCraft doesn't have:
        // unknown here as everywhere (not "not now").
        "host/functions/invalidate" => Err(wordcraft_plugin::HostError::unknown()),
        m if m.starts_with("host/") => Err(wordcraft_plugin::HostError {
            code: -32000,
            message: format!("{m} is only available while the add-in runs a command"),
            data: json!({"code": "NotNow"}),
        }),
        _ => Err(wordcraft_plugin::HostError::unknown()),
    };
    if plugin == IN_MEMORY || s.collab.in_process.iter().any(|x| x == plugin) {
        let msg = match answer {
            Ok(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
            Err(e) => json!({"jsonrpc": "2.0", "id": id, "error": {"code": e.code, "message": e.message, "data": e.data}}),
        };
        s.collab.answers.push(msg);
    } else if let Some(running) = wordcraft_plugin::get(plugin)
        && let Err(e) = running.respond(&id, answer)
    {
        log::warn!("plugin {plugin}: answering {method}: {e}");
    }
}

/// Handles one pushed message. Returns whether the interface should repaint.
fn handle(s: &mut Session, p: Pushed) -> bool {
    let msg = match p.incoming {
        Incoming::Message(m) => m,
        other => return handle_transport(s, &p.plugin, other, p.generation),
    };
    // A retired transport generation must not answer requests, snapshot the current room or
    // deliver queued updates to a successor transport/room reusing the same names.
    let served_in_memory = p.plugin == IN_MEMORY || s.collab.in_process.iter().any(|x| x == &p.plugin);
    if !served_in_memory
        && let Some(running) = wordcraft_plugin::get(&p.plugin)
        && !running.is_current(p.generation)
    {
        log::debug!("plugin {}: dropped a message from a retired transport generation {}", p.plugin, p.generation);
        return false;
    }
    let method = msg.get("method").and_then(Json::as_str).unwrap_or("").to_string();
    let params = msg.get("params").cloned().unwrap_or(Json::Null);
    // Requests: answered now, in any order.
    if let Some(id) = msg.get("id").cloned() {
        answer_request(s, &p.plugin, id, &method, &params);
        return false;
    }
    let Some(room) = params.get("room").and_then(Json::as_str).map(str::to_string) else {
        if !method.is_empty() && !method.starts_with("host/") {
            log::debug!("plugin {}: ignored notification {method}", p.plugin);
        }
        return false;
    };
    let now = s.collab.now;
    let Some(r) = s.collab.room.as_mut().filter(|r| r.room == room) else {
        log::debug!("plugin {}: {method} for a room we're not in", p.plugin);
        return false;
    };
    if r.plugin != p.plugin {
        log::warn!("plugin {}: {method} for room {room}, which belongs to {}", p.plugin, r.plugin);
        return false;
    }
    match method.as_str() {
        "collab/sync1" => {
            let Some(sv) = params.get("stateVector").and_then(Json::as_str).and_then(|t| wordcraft_collab::b64_decode(t).ok()) else {
                return false;
            };
            if r.refused.is_some() {
                return false;
            }
            match r.replica.diff_for(&sv) {
                Ok(diff) if diff.len() > wordcraft_collab::MAX_UPDATE => {
                    log::warn!("collab {room}: the room state is larger than the 16 MiB sync limit");
                    too_large(r);
                    return false;
                }
                Ok(diff) => match seal(r, "collab/sync2", &diff) {
                    Ok(u) => {
                        let mut out = json!({"room": r.room, "update": u});
                        if let Some(to) = params.get("from").or_else(|| params.get("clientId")).filter(|c| c.is_u64()) {
                            out["to"] = to.clone();
                        }
                        notify(r, "collab/sync2", out);
                        // The asker has changes we lack: ask back.
                        if r.replica.lacks(&sv) {
                            sync1(r);
                        }
                    }
                    Err(e) => log::warn!("collab {room}: {e}"),
                },
                Err(e) => log::warn!("collab {room}: sync1: {e}"),
            }
            false
        }
        "collab/sync2" | "collab/update" => {
            if let Some(to) = params.get("to").and_then(Json::as_u64)
                && to != r.client_id()
            {
                return false;
            }
            if r.refused.is_some() {
                return false;
            }
            let Some(text) = params.get("update").and_then(Json::as_str) else { return false };
            // A stored snapshot (the room's whole state) is sealed as `collab/snapshot`.
            let sealed_as = if method == "collab/sync2" && params.get("snapshot").and_then(Json::as_bool) == Some(true) {
                "collab/snapshot"
            } else {
                method.as_str()
            };
            let sync2 = method == "collab/sync2";
            let had_changes = r.replica.has_changes();
            match unseal(r, sealed_as, text).and_then(|u| if sync2 { r.replica.apply_sync2(&u) } else { r.replica.apply_update(&u) }) {
                Ok(()) => true,
                Err(e) => {
                    log::warn!("collab {room}: {method}: {e}");
                    match e {
                        CollabError::Decrypt => {}
                        CollabError::Mismatch { .. } => {
                            r.message = Some(e.to_string());
                            r.notices.push(e.to_string());
                        }
                        CollabError::TooLarge(_) => {
                            too_large(r);
                            if !sync2 || had_changes {
                                r.refresh_on_refusal = true;
                            }
                        }
                        e => r.message = Some(e.to_string()),
                    }
                    true
                }
            }
        }
        "collab/awareness" => {
            let Some(text) = params.get("update").and_then(Json::as_str) else { return false };
            match unseal(r, "collab/awareness", text).and_then(|u| r.awareness.apply(&u, now)) {
                Ok(changed) => changed,
                Err(e) => {
                    log::debug!("collab {room}: awareness: {e}");
                    false
                }
            }
        }
        "collab/status" => {
            if let Some(st) = params.get("state").and_then(Json::as_str).and_then(RoomState::parse) {
                let back_online = st == RoomState::Online && r.state != RoomState::Online;
                r.state = st;
                if back_online {
                    sync1(r);
                    r.last_awareness = None;
                    r.last_awareness_at = 0;
                }
            }
            if let Some(peers) = params.get("peers").and_then(Json::as_array) {
                r.listed = peers.iter().take(1000).filter_map(|p| p.get("user").and_then(User::parse)).collect();
            }
            r.message = params.get("message").and_then(Json::as_str).map(|m| m.chars().take(300).collect());
            if r.state == RoomState::Ended {
                let why = r.message.clone().unwrap_or_else(|| "the room was closed".into());
                leave_room(s, Some(&why), false);
            }
            true
        }
        "collab/leave" => {
            // A leave queued for an earlier membership must not close the room we joined since.
            if let Some(room) = params.get("room").and_then(Json::as_str)
                && s.collab.room.as_ref().is_some_and(|r| r.room != room)
            {
                return false;
            }
            let why = params.get("reason").and_then(Json::as_str).unwrap_or("the transport closed the room").to_string();
            leave_room(s, Some(&why), false);
            true
        }
        _ => {
            log::debug!("plugin {}: ignored {method}", p.plugin);
            false
        }
    }
}

/// The formats `collab/snapshot {file: true, format}` writes: Word's packages, ODT and RTF.
pub const SNAPSHOT_FORMATS: &[&str] = &["docx", "docm", "dotx", "dotm", "odt", "rtf"];

/// The format a snapshot's file is written in: `format` (an extension, with or without the dot,
/// any case) when it is one of [`SNAPSHOT_FORMATS`], else `docx`.
pub fn snapshot_format(format: Option<&str>) -> &'static str {
    let f = format.map(|f| f.trim().trim_start_matches('.').to_ascii_lowercase()).unwrap_or_default();
    SNAPSHOT_FORMATS.iter().copied().find(|x| *x == f).unwrap_or("docx")
}

/// `base` named for `format`: kept when it already has that extension, its document extension
/// replaced (`Report.odt` → `Report.docx`), or the extension added.
pub fn file_name_as(base: &str, format: &str) -> String {
    const DOC_EXTS: &[&str] = &["docx", "docm", "dotx", "dotm", "doc", "dot", "odt", "ott", "rtf", "txt", "md", "html", "htm", "xml", "json"];
    match base.rsplit_once('.') {
        Some((stem, ext)) if ext.eq_ignore_ascii_case(format) && !stem.is_empty() => base.to_string(),
        Some((stem, ext)) if !stem.is_empty() && DOC_EXTS.iter().any(|e| ext.eq_ignore_ascii_case(e)) => format!("{stem}.{format}"),
        _ => format!("{base}.{format}"),
    }
}

/// `collab/snapshot`: the room's whole state, and the document as a file when asked (not in an
/// encrypted room: the transport would see the content).
fn snapshot(s: &mut Session, plugin: &str, params: &Json) -> Result<Json, wordcraft_plugin::HostError> {
    let err = |m: String| wordcraft_plugin::HostError { code: -32000, message: m, data: Json::Null };
    let room = params.get("room").and_then(Json::as_str).ok_or_else(|| err("missing `room`".into()))?.to_string();
    let Some(mut r) = s.collab.room.take() else { return Err(err(format!("not in room {room}"))) };
    if r.room != room || r.plugin != plugin {
        s.collab.room = Some(r);
        return Err(err(format!("not in room {room}")));
    }
    flush(s, &mut r, false);
    let out = (|| {
        if !r.replica.is_ready() {
            return Err(err("the room's document hasn't arrived yet".into()));
        }
        if r.refused.is_some() {
            return Err(err("the room is read-only after reaching its state limit".into()));
        }
        let update = seal(&r, "collab/snapshot", &r.replica.full_state()).map_err(|e| err(e.to_string()))?;
        let mut out = json!({"update": update});
        if params.get("file").and_then(Json::as_bool) == Some(true) {
            if r.key.is_some() {
                out["fileRefused"] = json!("the room is encrypted: the document stays with the people in it");
            } else {
                let base = s.file_name.clone().or_else(|| r.replica.title()).filter(|t| !t.trim().is_empty()).unwrap_or_else(|| "Document".into());
                // The format the transport asks for (the file's own, e.g. `.odt`), when WordCraft
                // writes it; `.docx` otherwise (craft-live then saves a copy beside the file).
                let format = snapshot_format(params.get("format").and_then(Json::as_str));
                let name = file_name_as(&base, format);
                if let Ok(Some(refreshed)) = r.replica.refresh(&s.doc) {
                    apply_refreshed(s, &mut r, refreshed, false);
                }
                let bytes = crate::io::save_bytes(&name, &s.doc).map_err(err)?;
                out["file"] = json!(wordcraft_collab::b64_encode(&bytes));
                out["name"] = json!(name);
                out["format"] = json!(format);
            }
        }
        Ok(out)
    })();
    s.collab.room = Some(r);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value as Json, json};
    use std::sync::Arc;
    use wordcraft_doc::table::Table;
    use wordcraft_doc::{Block, Document, Paragraph};

    fn scratch(tag: &str) -> std::path::PathBuf {
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
        let dir = std::env::temp_dir().join(format!("wordcraft-collab-{tag}-{}-{nanos}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_failed_join_seed_restores_an_untouched_blank_replaced_by_the_file() {
        let dir = scratch("join-seed");
        let mut blocks: Vec<Arc<Block>> = vec![Arc::new(Block::Para(Paragraph::with_text("deep", Default::default())))];
        for _ in 0..17 {
            let mut t = Table::new(1, 1, 100.0);
            t.rows[0].cells[0].blocks = blocks;
            blocks = vec![Arc::new(Block::Table(t))];
        }
        let mut deep = Document::new();
        deep.body = blocks;
        let path = dir.join("deep.docx");
        std::fs::write(&path, crate::io::save_bytes("deep.docx", &deep).unwrap()).unwrap();
        let mut s = Session::new(Document::new());
        let previous_id = s.document_id();
        let r = s.collab_join_in_memory(json!({"room": "deep", "mode": "join", "path": path.to_string_lossy()}));
        assert!(r.is_err(), "the deeply nested document can't be seeded: {r:?}");
        assert_eq!(s.document_id(), previous_id, "the original blank document is restored by identity");
        assert_eq!(s.doc.plain_text(StoryRef::Body), "", "the opened file did not replace the blank document");
        assert!(s.path.is_none(), "the failed join leaves no opened path");
        assert_eq!(s.doc.body.len(), 1, "just the blank document's paragraph");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A view-only join never merges a local file into the room: it would replace the file's
    /// content with the room's while keeping its save path, so the combination is refused before
    /// anything is opened.
    #[test]
    fn a_view_only_join_with_a_path_is_refused_before_opening_it() {
        let dir = scratch("view-path");
        let path = dir.join("local.docx");
        let mut saved = Session::new(Document::from_text("Local file"));
        saved.run("file.save", &json!({"path": path.to_string_lossy()})).unwrap();
        let mut s = Session::new(Document::from_text("Open document"));
        let previous_id = s.document_id();
        let r = s.collab_join_in_memory(json!({"room": "view", "mode": "join", "role": "view", "path": path.to_string_lossy()}));
        assert!(r.is_err(), "a view-only join with a path is refused: {r:?}");
        assert_eq!(s.document_id(), previous_id, "the open document stays");
        assert_eq!(s.doc.plain_text(StoryRef::Body), "Open document");
        assert!(s.path.is_none(), "the local file was not opened");
        assert!(s.active_room().is_none(), "no room was joined");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_reserved_style_id_adoption_is_rolled_back_and_reported() {
        let mut s = Session::new(Document::from_text("Shared"));
        s.collab_join_in_memory(json!({"room": "reserved", "mode": "share", "title": "Shared"})).unwrap();
        s.collab_take_outgoing();
        s.dirty = false;
        // An adoption adds the reserved style id and also changes the text in the same step.
        let style = wordcraft_doc::Style { id: "@defaults".into(), name: "Defaults".into(), ..Default::default() };
        Arc::make_mut(&mut s.doc.styles).styles.push(style);
        s.doc.insert_text(&wordcraft_doc::Pos::body(0, 0), "Inserted ", &Default::default()).unwrap();
        s.touch();
        crate::collab::after_command(&mut s, false);
        let err = s.collab.flush_error.take().expect("the rejected adoption is reported as a failed command");
        assert!(err.contains("reserved"), "{err}");
        assert_eq!(s.doc.plain_text(StoryRef::Body), "Shared", "the unshared change is rolled back to the room's base");
        assert!(s.doc.styles.styles.iter().all(|st| st.id != "@defaults"), "the reserved style is not kept");
    }

    #[test]
    fn a_failed_deferred_save_rollback_keeps_the_restored_clean_dirty_flag() {
        let mut s = Session::new(Document::from_text("Clean"));
        s.collab_join_in_memory(json!({"room": "dirty", "mode": "share", "title": "Clean"})).unwrap();
        s.collab_take_outgoing();
        s.dirty = false;
        s.run("text.insert", &json!({"text": "Edit "})).unwrap();
        s.collab_take_outgoing();
        // Session::run restores the pre-command clean flag before the room compensation.
        s.dirty = false;
        rollback_failed_save(&mut s);
        assert_eq!(s.doc.plain_text(StoryRef::Body), "Clean", "the shared edit is undone");
        assert!(!s.dirty, "an unchanged, previously clean document stays clean");
    }

    #[test]
    fn a_failed_deferred_save_rollback_over_the_room_limit_refuses_the_room() {
        let len = wordcraft_collab::MAX_UPDATE - (1 << 20);
        let mut s = Session::new(Document::from_text(&"a".repeat(len)));
        s.collab_join_in_memory(json!({"room": "limit", "mode": "share", "title": "Big"})).unwrap();
        s.collab_take_outgoing();
        s.run("document.setText", &json!({"text": "short"})).unwrap();
        s.collab_take_outgoing();
        s.dirty = false;
        rollback_failed_save(&mut s);
        let r = s.active_room().expect("still in the room");
        assert!(r.refused.is_some(), "the room is refused instead of syncing a divergent replica");
        assert!(!r.last_shared);
        assert_eq!(s.doc.plain_text(StoryRef::Body).len(), len, "the local model follows the locally applied undo");
        assert!(s.collab_take_notices().iter().any(|n| n.contains("16 MiB")));
    }

    #[test]
    fn leaving_preserves_a_newer_recovery_checkpoint_it_never_incorporated() {
        let dir = scratch("recovery-newer");
        let mut s = Session::new(Document::from_text("Shared"));
        s.collab.recovery_dir = Some(dir.clone());
        s.collab_join_in_memory(json!({"room": "rec", "mode": "share", "title": "Shared"})).unwrap();
        s.collab_take_outgoing();
        s.save_collab_recovery();
        let path = dir.join(recovery_name(IN_MEMORY, "rec"));
        assert!(path.exists(), "the room checkpoint was written");
        // Another disconnected writer wrote a newer checkpoint after this session's last save.
        let mut v: Json = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        v["owner"] = json!(999u64);
        std::fs::write(&path, v.to_string()).unwrap();
        s.run("collab.leave", &json!({})).unwrap();
        assert!(path.exists(), "a newer checkpoint this session never incorporated is preserved");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn leaving_preserves_a_recovery_checkpoint_whose_merge_failed() {
        let dir = scratch("recovery-failed-merge");
        let mut s = Session::new(Document::from_text("Shared"));
        s.collab.recovery_dir = Some(dir.clone());
        s.collab_join_in_memory(json!({"room": "recfail", "mode": "share", "title": "Shared"})).unwrap();
        s.collab_take_outgoing();
        s.save_collab_recovery();
        let path = dir.join(recovery_name(IN_MEMORY, "recfail"));
        let mut v: Json = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        // A corrupt update makes the next merge fail without rewriting the checkpoint; its owner
        // stays ours, so only the incorporation gate preserves it.
        v["update"] = json!(wordcraft_collab::b64_encode(b"not yjs"));
        std::fs::write(&path, v.to_string()).unwrap();
        s.save_collab_recovery();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), v.to_string(), "the failed merge wrote nothing");
        s.run("collab.leave", &json!({})).unwrap();
        assert!(path.exists(), "a checkpoint whose merge failed is preserved on leave");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn leaving_removes_a_recovery_checkpoint_it_incorporated() {
        let dir = scratch("recovery-own");
        let mut s = Session::new(Document::from_text("Shared"));
        s.collab.recovery_dir = Some(dir.clone());
        s.collab_join_in_memory(json!({"room": "recown", "mode": "share", "title": "Shared"})).unwrap();
        s.collab_take_outgoing();
        s.save_collab_recovery();
        let path = dir.join(recovery_name(IN_MEMORY, "recown"));
        assert!(path.exists());
        s.run("collab.leave", &json!({})).unwrap();
        assert!(!path.exists(), "the last session leaving removes the checkpoint it wrote");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
