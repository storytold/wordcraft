//! TASK.md §5.1, the acceptance run, as one headless room.
//!
//! Four peers of one room (an owner, two editors and a viewer) walk the acceptance list: a live
//! session where two clients type into one document, presence (roles and a caret per peer), a
//! viewer refused at the seam and at the backend, per-user undo that never takes another author's
//! line, a reconnect that replays exactly the missed tail, comments and tracked changes made in
//! the room, and the owner's commit. The committed `.docx` is handed to LibreOffice, headless,
//! which converts it to text and to PDF; the text LibreOffice reads is compared with the replica
//! that committed it, and the package is listed to show the comment, footnote and numbering parts.
//!
//! Env-gated on `CRAFT_ACCEPTANCE=1` (a host with `soffice` and `pdftotext`): a plain `cargo test`
//! returns at once and says it skipped.

#![allow(clippy::disallowed_methods)] // a native-only acceptance run: processes, files and env

use std::fs;
use std::path::{Path as FsPath, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

use wordcraft_collab_adapter::edit::{Edit, apply};
use wordcraft_collab_adapter::ids::{BlockId, IdMap};
use wordcraft_collab_adapter::relay::MockRelay;
use wordcraft_collab_adapter::seam::{CommitRefusalCode, Refusal, RefusalCode, Role, Session};
use wordcraft_collab_adapter::session::{CommentDraft, DocSession};
use wordcraft_doc::para::NoteKind;
use wordcraft_doc::props::CharProps;
use wordcraft_doc::{Block, Cell, Document, InlineObject, ListKind, Paragraph, PartKind, Pos, StoryRef, Table};

/// The paragraph two editors type into; an index into the fixture's body.
const SHARED: usize = 1;
/// The paragraph the comment is anchored on.
const COMMENTED: usize = 2;
/// The paragraph the tracked insertion lands in.
const REVIEWED: usize = 3;
/// The paragraph alice's long per-user history grows.
const HISTORY: usize = 6;
/// The paragraph bob owns and alice's undo must not touch.
const BOBS: usize = 7;
/// The body paragraph the fixture's list covers.
const LIST_START: usize = 9;
const LIST_LEN: usize = 3;

/// The parts the committed package must carry for LibreOffice to see the room's comments, the
/// footnote story and the list's numbering.
const DOCX_PARTS: [&str; 4] = ["word/document.xml", "word/comments.xml", "word/footnotes.xml", "word/numbering.xml"];

fn fixture_texts() -> Vec<&'static str> {
    vec![
        "Service agreement between the cabinet and the counterparty",
        "The parties agree on the delivery schedule described in this document.",
        "Delivery date: the twenty first of December, subject to confirmation.",
        "The supplier reviews the schedule before the first shipment leaves.",
        "Prices are fixed for the term of the agreement.",
        "Changes to the scope are agreed in writing.",
        "A history paragraph, one line long, that alice will type into.",
        "A paragraph bob owns; nobody else writes here.",
        "The list follows.",
        "First list item",
        "Second list item",
        "Third list item",
    ]
}

/// The file the room opens: paragraphs, a 3×3 table, a bulleted list and a footnote story.
fn room_document() -> Document {
    let mut doc = Document::new();
    doc.body.clear();
    for text in fixture_texts() {
        doc.body.push(Arc::new(Block::Para(Paragraph::with_text(text, CharProps::default()))));
    }
    let mut table = Table::new(3, 3, 360.0);
    for row in 0..3 {
        for col in 0..3 {
            table.rows[row].cells[col] = Cell::with_text(&format!("cell {row},{col}"));
        }
    }
    doc.body.push(Arc::new(Block::Table(table)));

    // The footnote's own story, referenced from the first paragraph.
    let note =
        doc.add_part(PartKind::Footnote, vec![Arc::new(Block::Para(Paragraph::with_text("A note kept in its own story.", CharProps::default())))]);
    doc.insert_object(&Pos::body(0, 0), InlineObject::NoteRef { kind: NoteKind::Footnote, id: note, custom: String::new() }, &CharProps::default())
        .expect("the note reference is inserted");

    // A real bulleted list: the numbering definition travels with the `.docx`.
    let mut ids = IdMap::bind(&doc, 0);
    let blocks: Vec<BlockId> = (LIST_START..LIST_START + LIST_LEN).filter_map(|index| ids.id_at(index)).collect();
    apply(&mut doc, &mut ids, &Edit::ApplyList { blocks, level: 0, kind: ListKind::Bullet, num: 1, abstract_id: 0 }).expect("the list applies");
    doc
}

fn ms(elapsed: Duration) -> f64 {
    elapsed.as_secs_f64() * 1000.0
}

fn attach(relay: &MockRelay, peer: &str, role: Role, base: &Document) -> DocSession {
    let client = relay.connect(peer);
    DocSession::attach(peer, role, base.clone(), Box::new(client)).expect("the peer joins")
}

fn body_text(doc: &Document) -> Vec<String> {
    doc.body.iter().map(|block| block.as_para().map(Paragraph::plain_text).unwrap_or_default()).collect()
}

fn paragraph_text(session: &DocSession, block: BlockId) -> String {
    let story = session.ids.story(block).expect("the block is live");
    let path = wordcraft_doc::Path(session.ids.path(block).expect("the block is live").to_vec());
    session.doc.para(story, &path).map(Paragraph::plain_text).unwrap_or_default()
}

fn note_text(doc: &Document, part: u32) -> String {
    doc.para(StoryRef::Part(part), &wordcraft_doc::Path::top(0)).map(Paragraph::plain_text).unwrap_or_default()
}

fn first_table(doc: &Document, ids: &IdMap) -> BlockId {
    let index = (0..doc.body.len()).find(|index| doc.body[*index].as_table().is_some()).expect("the fixture has a table");
    ids.id_at(index).expect("the table has an id")
}

fn table_rows(doc: &Document, path: &[u32]) -> usize {
    doc.table(StoryRef::Body, &wordcraft_doc::Path(path.to_vec())).map(|table| table.rows.len()).unwrap_or(0)
}

/// Type at the end of `block`, syncing and rebuilding the offset when somebody wrote there first.
fn type_at_end(session: &mut DocSession, block: BlockId, text: &str) -> Result<(), Refusal> {
    loop {
        let at = paragraph_text(session, block).chars().count();
        match session.submit(Edit::InsertText { block, at, text: text.to_owned() }) {
            Ok(_) => return Ok(()),
            Err(refusal) if refusal.code == RefusalCode::Stale => {
                session.sync()?;
            }
            Err(refusal) => return Err(refusal),
        }
    }
}

/// The inverse the per-user undo stack stores: apply the edit to this replica's copy and keep it.
fn inverse_of(session: &DocSession, edit: &Edit) -> Edit {
    let mut doc = session.doc.clone();
    let mut ids = session.ids.clone();
    apply(&mut doc, &mut ids, edit).expect("the probe applies").inverse
}

/// Presence: four peers with their roles, a caret per peer, latest-wins across replicas.
fn presence(owner: &mut DocSession, alice: &mut DocSession, bob: &mut DocSession, viewer: &mut DocSession) -> f64 {
    let started = Instant::now();
    alice.set_caret(Some("main.xml:shared")).expect("alice publishes a caret");
    bob.set_caret(Some("main.xml:table")).expect("bob publishes a caret");
    viewer.set_caret(Some("main.xml:intro")).expect("the viewer publishes a caret");
    owner.set_caret(Some("main.xml:title")).expect("the owner publishes a caret");
    let peers = bob.peers();
    assert_eq!(peers.len(), 4, "four peers in the room: {peers:?}");
    let caret = |id: &str| peers.iter().find(|peer| peer.id == id).and_then(|peer| peer.at.clone());
    let role = |id: &str| peers.iter().find(|peer| peer.id == id).map(|peer| peer.role);
    assert_eq!(role("dana"), Some(Role::Owner));
    assert_eq!(role("alice"), Some(Role::Editor));
    assert_eq!(role("bob"), Some(Role::Editor));
    assert_eq!(role("victor"), Some(Role::Viewer));
    assert_eq!(caret("victor").as_deref(), Some("main.xml:intro"));
    viewer.set_caret(Some("main.xml:table")).expect("a viewer may move their caret");
    let moved = alice.peers();
    assert_eq!(moved.iter().find(|peer| peer.id == "victor").and_then(|peer| peer.at.as_deref()), Some("main.xml:table"), "the caret is latest-wins");
    assert_eq!(alice.peers().iter().find(|peer| peer.id == "alice").and_then(|peer| peer.at.as_deref()), Some("main.xml:shared"));
    ms(started.elapsed())
}

/// A viewer is refused at the seam and at the backend, and nothing is sequenced.
fn viewer_is_refused(relay: &MockRelay, viewer: &mut DocSession, shared: BlockId, version_before: u64) {
    let refusal = viewer.submit(Edit::InsertText { block: shared, at: 0, text: "viewer".into() }).expect_err("the seam refuses a viewer");
    assert_eq!(refusal.code, RefusalCode::ReadOnly);
    let mut direct = relay.connect("direct-viewer");
    direct.join(Role::Viewer, None).expect("the viewer joins the room directly");
    let refusal = direct.submit(Edit::InsertText { block: shared, at: 0, text: "viewer".into() }, 0).expect_err("the backend refuses a viewer");
    assert_eq!(refusal.code, RefusalCode::ReadOnly);
    assert_eq!(viewer.version(), version_before, "a refused viewer sequenced nothing");
    let refused = viewer.commit().expect_err("a viewer does not commit");
    assert_eq!(refused.code, CommitRefusalCode::ReadOnly);
}

/// Comments and a tracked insertion made in the room: both replicas' halves converge.
fn comments_and_revisions(alice: &mut DocSession, bob: &mut DocSession, commented: BlockId, reviewed: BlockId) -> (f64, f64) {
    let who = CommentDraft { author: "alice", initials: "A", date: "2026-12-13T05:10:00Z" };
    let started = Instant::now();
    let root = alice.add_comment(commented, 0, 8, "Please confirm the delivery date.", who).expect("alice comments");
    bob.sync().expect("bob catches up");
    let reply = bob.add_reply(root, "Confirmed by the supplier.", CommentDraft { author: "bob", initials: "B", ..who }).expect("bob replies");
    alice.sync().expect("alice catches up");
    let comment_ms = ms(started.elapsed());
    assert_eq!(alice.doc.comments.len(), 2, "the root and the reply");
    assert_eq!(alice.doc.comments, bob.doc.comments);
    let reply_part = alice.doc.comments.get(&reply).expect("the reply exists").part;
    assert_eq!(note_text(&alice.doc, reply_part), "Confirmed by the supplier.");
    let started = Instant::now();
    bob.track_insert(reviewed, 0, "[bob reviewed] ", "bob", "2026-12-13T05:11:00Z").expect("bob marks an insertion");
    alice.sync().expect("alice catches up");
    assert!(!alice.doc.revisions.is_empty(), "the tracked insertion made a revision");
    assert_eq!(alice.doc.revisions, bob.doc.revisions, "the revision entry converges");
    (comment_ms, ms(started.elapsed()))
}

/// Alice types forty pieces into her paragraph, bob writes his own line, alice undoes twenty five
/// steps. The earliest fifteen pieces stay and bob's line is untouched.
fn per_user_undo(alice: &mut DocSession, bob: &mut DocSession, history: BlockId, bobs: BlockId) -> f64 {
    let before = paragraph_text(alice, history);
    let mut stack = Vec::new();
    let mut pieces = Vec::new();
    for step in 0..40 {
        let at = paragraph_text(alice, history).chars().count();
        let piece = format!("h{step:02} ");
        let edit = Edit::InsertText { block: history, at, text: piece.clone() };
        stack.push(inverse_of(alice, &edit));
        alice.submit(edit).expect("alice types a piece");
        pieces.push(piece);
    }
    bob.sync().expect("bob applies alice's history");
    type_at_end(bob, bobs, "bob's own line. ").expect("bob types his own line");
    alice.sync().expect("alice catches up");
    let started = Instant::now();
    for inverse in stack.iter().rev().take(25) {
        alice.submit(inverse.clone()).expect("the inverse lands");
    }
    let undo_ms = ms(started.elapsed());
    bob.sync().expect("bob applies the undo");
    let expected = format!("{before}{}", pieces[..15].concat());
    assert_eq!(paragraph_text(alice, history), expected, "the fifteen earliest pieces stay, the rest are undone");
    assert_eq!(paragraph_text(bob, history), expected, "the undo converged");
    assert_eq!(paragraph_text(bob, bobs), "A paragraph bob owns; nobody else writes here.bob's own line. ");
    assert!(paragraph_text(alice, bobs).ends_with("bob's own line. "), "alice's undo did not touch bob's paragraph");
    undo_ms
}

fn convert(profile: &FsPath, filter: &str, file: &FsPath, out: &FsPath) -> Duration {
    fs::create_dir_all(out).expect("an output directory");
    let user = format!("-env:UserInstallation=file://{}", profile.display());
    let started = Instant::now();
    let status = Command::new("soffice")
        .args(["--headless", "--norestore", &user, "--convert-to", filter])
        .arg("--outdir")
        .arg(out)
        .arg(file)
        .status()
        .expect("LibreOffice runs; set CRAFT_ACCEPTANCE=1 only on a host that has it");
    assert!(status.success(), "LibreOffice converted {filter:?} in {:?}", started.elapsed());
    started.elapsed()
}

/// Whitespace-normalized text, so a paragraph that LibreOffice wrapped is still one substring.
fn squash(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn acceptance_dir() -> PathBuf {
    let dir = std::env::var_os("CRAFT_ACCEPTANCE_DIR").map(PathBuf::from).unwrap_or_else(|| std::env::temp_dir().join("wordcraft-acceptance"));
    fs::create_dir_all(&dir).expect("the acceptance directory is writable");
    dir
}

/// LibreOffice opens the committed file, reads the room's text, renders a PDF, and the package
/// carries its comments, footnote and numbering parts.
fn third_party_reads_the_commit(bytes: &[u8]) -> (f64, f64, usize) {
    let dir = acceptance_dir();
    let file = dir.join("room-commit.docx");
    fs::write(&file, bytes).expect("the committed file is written for LibreOffice");
    let out = dir.join("out");
    let profile = dir.join("profile");
    let txt_ms = ms(convert(&profile, "txt:Text", &file, &out));
    let pdf_ms = ms(convert(&profile, "pdf", &file, &out));
    let txt = fs::read_to_string(out.join("room-commit.txt")).expect("LibreOffice wrote the text");
    let squeezed = squash(&txt);
    for marker in [
        "alice was here.",
        "bob was here.",
        "A paragraph the room inserted.",
        "A paragraph while bob is away.",
        "[bob reviewed]",
        "First list item",
        "Third list item",
        "cell 0,2",
    ] {
        assert!(squeezed.contains(marker), "LibreOffice's text lost {marker:?}: {squeezed}");
    }
    assert!(!squeezed.contains("h39 "), "an undone piece reached the committed file");
    let pdf = out.join("room-commit.pdf");
    let pdf_body = Command::new("pdftotext").args(["-layout"]).arg(&pdf).arg("-").output().expect("pdftotext runs");
    assert!(pdf_body.status.success(), "pdftotext read the committed PDF");
    let pdf_text = squash(&String::from_utf8_lossy(&pdf_body.stdout));
    let pdf_pages = pdf_body.stdout.iter().filter(|byte| **byte == 0x0c).count().max(1);
    for marker in ["Service agreement", "The supplier reviews the schedule", "A note kept in its own story."] {
        assert!(pdf_text.contains(marker), "the PDF lost {marker:?}");
    }
    let listing = Command::new("unzip").arg("-l").arg(&file).output().expect("unzip lists the package");
    assert!(listing.status.success(), "the committed file is a zip package");
    let listing = String::from_utf8_lossy(&listing.stdout);
    for part in DOCX_PARTS {
        assert!(listing.contains(part), "the package lost {part}: {listing}");
    }
    (txt_ms, pdf_ms, pdf_pages)
}

#[test]
fn a_day_in_the_cabinet_passes_the_task_acceptance_list() {
    if std::env::var("CRAFT_ACCEPTANCE").ok().as_deref() != Some("1") {
        eprintln!("ACCEPTANCE skipped (set CRAFT_ACCEPTANCE=1 on a host with LibreOffice)");
        return;
    }
    // The file a person opens: the fixture writes, reads back, and the room opens on it.
    let source = room_document();
    let docx = wordcraft_docx::write(&source).expect("the fixture writes");
    let base = wordcraft_docx::read(&docx).expect("the fixture reads back");
    assert!(base.parts.values().any(|part| part.kind == PartKind::Footnote), "the footnote story survived the `.docx`");
    assert!(base.numbering.nums.iter().any(|num| num.id == 1), "the list definition survived the `.docx`");
    let source_bytes = docx.len();

    let relay = MockRelay::new(base.clone());

    // The owner opens the room and publishes the file it opened: the cabinet makes version 2.
    let mut dana = attach(&relay, "dana", Role::Owner, &base);
    assert!(dana.lease().expect("a writer holds the lease").held, "the owner's cabinet session holds the lease");
    let opened = dana.commit().expect("the cabinet takes the file the room opened");
    assert_eq!(opened.version, 2, "the cabinet's own version, not the room's");
    let stored = wordcraft_docx::read(&relay.cabinet().bytes()).expect("the cabinet stores a .docx");
    assert_eq!(body_text(&stored), body_text(&base), "the cabinet stores the room's file, not a digest");

    // Two editors and a viewer join the live session.
    let mut alice = attach(&relay, "alice", Role::Editor, &base);
    let mut bob = attach(&relay, "bob", Role::Editor, &base);
    let mut victor = attach(&relay, "victor", Role::Viewer, &base);
    let shared = alice.ids.id_at(SHARED).expect("the shared paragraph");
    let commented = alice.ids.id_at(COMMENTED).expect("the commented paragraph");
    let reviewed = alice.ids.id_at(REVIEWED).expect("the reviewed paragraph");
    let history = alice.ids.id_at(HISTORY).expect("the history paragraph");
    let bobs = alice.ids.id_at(BOBS).expect("bob's paragraph");
    let table = first_table(&alice.doc, &alice.ids);
    let caret_ms = presence(&mut dana, &mut alice, &mut bob, &mut victor);
    viewer_is_refused(&relay, &mut victor, shared, alice.version());

    // Live session: two editors type into the same paragraph and both markers converge.
    type_at_end(&mut alice, shared, "alice was here. ").expect("alice types");
    bob.sync().expect("bob catches up");
    type_at_end(&mut bob, shared, "bob was here. ").expect("bob types");
    alice.sync().expect("alice catches up");
    assert!(paragraph_text(&alice, shared).contains("alice was here. bob was here. "), "both editors' text is in the paragraph");

    let (comment_ms, revision_ms) = comments_and_revisions(&mut alice, &mut bob, commented, reviewed);

    // Structure: a paragraph from alice, a row from bob.
    alice.insert_paragraph(Some(shared), "A paragraph the room inserted.").expect("alice inserts a paragraph");
    bob.sync().expect("bob catches up");
    bob.insert_row(table, 1, 0).expect("bob inserts a row");
    alice.sync().expect("alice catches up");
    victor.sync().expect("the viewer follows the room");

    let undo_ms = per_user_undo(&mut alice, &mut bob, history, bobs);

    // Reconnect: bob drops off, the room writes, and bob replays exactly the tail he missed.
    let before_reconnect = bob.version();
    type_at_end(&mut alice, shared, "reconnect: ").expect("alice types while bob is away");
    alice.insert_paragraph(Some(shared), "A paragraph while bob is away.").expect("alice inserts while bob is away");
    let started = Instant::now();
    bob.reconnect(Box::new(relay.connect("bob"))).expect("bob reconnects");
    let reconnect_ms = ms(started.elapsed());
    let reconnect_replayed = bob.version() - before_reconnect;
    assert_eq!(reconnect_replayed, 2, "the reconnect replayed exactly the two edits bob missed");
    assert_eq!(bob.version(), relay.head());
    assert_eq!(bob.sync().expect("nothing is left"), 0);

    // The room has converged: text, table shape, comments and revisions on every replica.
    alice.sync().expect("alice catches up");
    bob.sync().expect("bob catches up");
    victor.sync().expect("the viewer catches up");
    dana.sync().expect("the owner catches up");
    for replica in [&bob.doc, &victor.doc, &dana.doc] {
        assert_eq!(body_text(replica), body_text(&alice.doc), "the rooms agree on every body paragraph");
        assert_eq!(replica.comments, alice.doc.comments, "the comments agree");
        assert_eq!(replica.revisions, alice.doc.revisions, "the revisions agree");
    }
    let table_path = alice.ids.path(table).expect("the table is live").to_vec();
    assert_eq!(table_rows(&alice.doc, &table_path), 4, "the base three rows plus bob's insertion");
    assert_eq!(table_rows(&relay.document().expect("the relay holds the room"), &table_path), 4);

    // The owner commits: the cabinet creates a new version and keeps the room's bytes.
    let started = Instant::now();
    let committed = dana.commit().expect("the cabinet takes the room's commit");
    let commit_ms = ms(started.elapsed());
    assert_eq!(committed.version, 3, "the cabinet's next version");
    assert_ne!(committed.etag, opened.etag, "a new version has a new etag");
    assert_eq!(dana.cabinet_etag(), Some(committed.etag.as_str()));
    let refused = alice.commit().expect_err("an editor writes but does not commit");
    assert_eq!(refused.code, CommitRefusalCode::ReadOnly);
    let bytes = relay.cabinet().bytes();
    let reopened = wordcraft_docx::read(&bytes).expect("the committed file is a .docx");
    assert_eq!(body_text(&reopened), body_text(&alice.doc), "the committed file carries the room's body");
    assert_eq!(reopened.comments.len(), 2, "the committed file carries both comments");
    assert!(!reopened.revisions.is_empty(), "the committed file carries the tracked insertion");
    assert!(reopened.parts.values().any(|part| part.kind == PartKind::Footnote), "the footnote story is in the file");
    assert!(reopened.numbering.nums.iter().any(|num| num.id == 1), "the list definition is in the file");

    let (txt_ms, pdf_ms, pdf_pages) = third_party_reads_the_commit(&bytes);

    println!(
        "ACCEPTANCE peers=4 owner=1 editor=2 viewer=1 viewer_refusals=2 caret_peers=4 caret_ms={caret_ms:.2} \
history_ops=40 undo_steps=25 undo_ms={undo_ms:.2} reconnect_replayed={reconnect_replayed} reconnect_ms={reconnect_ms:.2} \
comments=2 comment_ms={comment_ms:.2} revisions={} revision_ms={revision_ms:.2} room_ops={} source_bytes={source_bytes} \
commit_version={} commit_etag={} commit_bytes={} commit_ms={commit_ms:.2} soffice_txt_ms={txt_ms:.0} \
soffice_pdf_ms={pdf_ms:.0} pdf_pages={pdf_pages} dir={}",
        alice.doc.revisions.len(),
        relay.head(),
        committed.version,
        committed.etag,
        bytes.len(),
        acceptance_dir().display(),
    );
}
