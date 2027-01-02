//! The five conformance cases of the first adapter increment.
//!
//! `docs/collab/adapters.md` names them for the increment that lands before the desktop and web
//! wiring move onto the seam: two clients converging, a reconnect, a structural edit against a
//! text edit on the same scope, a viewer refused, and a 100-page document's round-trip. They run
//! against the in-process relay (`MockRelay`), which is the same seam the real backend implements.

use std::sync::Arc;

use wordcraft_collab_adapter::contract::ContractSession;
use wordcraft_collab_adapter::edit::{Edit, EditError, FormatPatch, apply};
use wordcraft_collab_adapter::ids::{BlockId, IdMap, block_node_paths, row_paths};
use wordcraft_collab_adapter::relay::MockRelay;
use wordcraft_collab_adapter::seam::{CommitRefusalCode, RefusalCode, Role, Session};
use wordcraft_collab_adapter::session::{CommentDraft, DocSession};
use wordcraft_collab_adapter::{DocumentId, ElementId, ReplicaId, TextId, TextOp, TextStore};
use wordcraft_doc::props::CharProps;
use wordcraft_doc::{Block, Cell, Document, ListKind, Paragraph, Path, Run, StoryRef, Table};

fn document(texts: &[&str]) -> Document {
    let mut doc = Document::new();
    doc.body.clear();
    for text in texts {
        doc.body.push(Arc::new(Block::Para(Paragraph::with_text(text, CharProps::default()))));
    }
    doc
}

fn body_text(doc: &Document) -> Vec<String> {
    doc.body.iter().map(|block| block.as_para().map(Paragraph::plain_text).unwrap_or_default()).collect::<Vec<_>>()
}

fn attach(relay: &MockRelay, peer: &str, role: Role, base: &Document) -> DocSession {
    let client = relay.connect(peer);
    DocSession::attach(peer, role, base.clone(), Box::new(client)).expect("the peer joins")
}

fn attach_in(relay: &MockRelay, peer: &str, session: &str, role: Role, base: &Document) -> DocSession {
    let client = relay.connect_in(peer, session);
    DocSession::attach(peer, role, base.clone(), Box::new(client)).expect("the peer joins")
}

fn pages(doc: &Document) -> usize {
    wordcraft_engine::Session::new(doc.clone()).layout().pages.len()
}

/// A body with one paragraph above a 2×2 table whose cells read A, B, C, D.
fn table_document() -> Document {
    let mut doc = Document::new();
    doc.body.clear();
    doc.body.push(Arc::new(Block::Para(Paragraph::with_text("table below", CharProps::default()))));
    let mut table = Table::new(2, 2, 200.0);
    table.rows[0].cells[0] = Cell::with_text("A");
    table.rows[0].cells[1] = Cell::with_text("B");
    table.rows[1].cells[0] = Cell::with_text("C");
    table.rows[1].cells[1] = Cell::with_text("D");
    doc.body.push(Arc::new(Block::Table(table)));
    doc
}

fn table_of(doc: &Document) -> &Table {
    doc.table(StoryRef::Body, &Path(vec![1])).expect("the table")
}

fn cell_text(doc: &Document, row: usize, col: usize) -> String {
    table_of(doc)
        .rows
        .get(row)
        .and_then(|row| row.cells.get(col))
        .map(|cell| cell.blocks.iter().filter_map(|block| block.as_para()).map(Paragraph::plain_text).collect::<Vec<_>>().join("\n"))
        .unwrap_or_default()
}

/// One line of the long document: long enough that two of them fill a line of body text, which is
/// what makes 3000 of them run past a hundred pages.
fn long_line(index: usize) -> String {
    format!(
        "Paragraph {index} of a long document carries a sentence long enough that two of them fill a line of body text, the way a page of ordinary prose does."
    )
}

#[test]
fn two_clients_converge_and_a_late_joiner_catches_up() {
    let base = document(&["First", "Second", "Third", "Fourth"]);
    let ids = wordcraft_collab_adapter::ids::IdMap::bind(&base, 0);
    let (first, second) = (ids.id_at(0).expect("an id"), ids.id_at(1).expect("an id"));
    let third = ids.id_at(2).expect("an id");
    let relay = MockRelay::new(base.clone());
    let mut alice = attach(&relay, "alice", Role::Editor, &base);
    let mut bob = attach(&relay, "bob", Role::Editor, &base);

    alice.submit(Edit::InsertText { block: first, at: 0, text: "Alice: ".into() }).expect("alice types");
    assert_eq!(bob.sync().expect("bob syncs"), 1);
    bob.submit(Edit::InsertText { block: second, at: 0, text: "Bob: ".into() }).expect("bob types");
    alice.sync().expect("alice syncs");

    // Both address the same paragraph from the same version: the second submission is refused
    // as stale, syncs and lands, so the session agrees on one order.
    alice.submit(Edit::InsertText { block: third, at: 0, text: "a".into() }).expect("alice types first");
    let stale = bob.submit(Edit::InsertText { block: third, at: 0, text: "b".into() }).expect_err("bob's base is behind");
    assert_eq!(stale.code, RefusalCode::Stale);
    bob.sync().expect("bob catches up");
    bob.submit(Edit::InsertText { block: third, at: 0, text: "b".into() }).expect("the retry lands");

    // A peer that joins afterwards replays the whole journal from the base document.
    let mut carol = attach(&relay, "carol", Role::Editor, &base);
    assert_eq!(carol.sync().expect("nothing new"), 0);
    alice.sync().expect("alice syncs");
    bob.sync().expect("bob syncs");

    let text = alice.text();
    assert_eq!(text, bob.text());
    assert_eq!(text, carol.text());
    assert_eq!(body_text(&relay.document().expect("the relay document")), body_text(&alice.doc));
    assert_eq!(body_text(&alice.doc), ["Alice: First", "Bob: Second", "baThird", "Fourth"]);
    assert_eq!(relay.head(), 4, "one sequence number per accepted edit");
    assert_eq!(relay.journal_len(), 4, "the journal keeps every accepted edit");
}

#[test]
fn a_reconnect_replays_the_journal_it_missed() {
    let base = document(&["one", "two", "three"]);
    let ids = wordcraft_collab_adapter::ids::IdMap::bind(&base, 0);
    let blocks: Vec<BlockId> = (0..3).filter_map(|index| ids.id_at(index)).collect();
    let relay = MockRelay::new(base.clone());
    let mut alice = attach(&relay, "alice", Role::Editor, &base);
    let mut bob = attach(&relay, "bob", Role::Editor, &base);

    alice.submit(Edit::InsertText { block: blocks[0], at: 0, text: "A".into() }).expect("alice types");
    bob.sync().expect("bob syncs");

    // Alice's socket goes away; bob keeps working on the same document.
    bob.submit(Edit::InsertText { block: blocks[1], at: 3, text: "!".into() }).expect("bob types");
    bob.submit(Edit::InsertText { block: blocks[2], at: 0, text: "B".into() }).expect("bob types again");
    assert_eq!(bob.version(), 3);

    // She comes back with the version she had applied, and only the tail is replayed.
    alice.reconnect(Box::new(relay.connect("alice"))).expect("alice reconnects");
    assert_eq!(alice.version(), 3);
    assert_eq!(alice.text(), bob.text());
    assert_eq!(body_text(&alice.doc), ["Aone", "two!", "Bthree"]);
    assert_eq!(relay.journal_len(), 3, "the reconnect applied the tail, it did not resubmit it");

    // A peer asking for a point the journal cannot serve is told to resync, not handed a gap.
    let mut ahead = relay.connect("late");
    let refused = ahead.join(Role::Editor, Some(99)).expect_err("a version the relay never reached");
    assert_eq!(refused.code, RefusalCode::Resync);
}

#[test]
fn a_structural_edit_against_a_text_edit_has_one_outcome_on_every_replica() {
    let base = document(&["one", "two", "three"]);
    let ids = wordcraft_collab_adapter::ids::IdMap::bind(&base, 0);
    let removed = ids.id_at(1).expect("an id");
    let relay = MockRelay::new(base.clone());
    let mut alice = attach(&relay, "alice", Role::Editor, &base);
    let mut bob = attach(&relay, "bob", Role::Editor, &base);

    // Bob types into the paragraph; the text is sequenced first.
    bob.submit(Edit::InsertText { block: removed, at: 0, text: "typed ".into() }).expect("bob types");
    alice.sync().expect("alice syncs");

    // Alice removes the paragraph the text was in: the structural edit wins visibility.
    alice.submit(Edit::RemoveParagraph { block: removed }).expect("alice removes it");
    bob.sync().expect("bob applies the removal");

    // Bob's next edit for the same scope arrives after the acknowledged removal: it is refused,
    // the block does not come back, and the text he typed is handed back to him.
    let after = bob.submit(Edit::InsertText { block: removed, at: 0, text: "still here ".into() }).expect_err("the scope is gone");
    assert_eq!(after.code, RefusalCode::Gone);
    let recovered = bob.recovered();
    assert_eq!(recovered.len(), 1, "the refused text is recoverable");
    assert_eq!(recovered[0].text, "still here ");
    assert_eq!(recovered[0].block, removed);

    assert_eq!(alice.text(), bob.text());
    assert_eq!(body_text(&alice.doc), ["one", "three"]);
    assert!(!bob.text().contains("still here"), "the removed scope never resurrects the text");
    assert!(!alice.text().contains("typed"), "the removal dropped the paragraph's text on every replica");
    assert_eq!(body_text(&relay.document().expect("the relay document")), ["one", "three"]);
    // A second attempt with the same stale id is refused again, never applied to another block.
    let again = bob.submit(Edit::DeleteRange { block: removed, from: 0, to: 1 }).expect_err("gone");
    assert_eq!(again.code, RefusalCode::Gone);
}

#[test]
fn a_viewer_is_refused_at_the_seam_and_at_the_backend() {
    let base = document(&["one"]);
    let ids = wordcraft_collab_adapter::ids::IdMap::bind(&base, 0);
    let block = ids.id_at(0).expect("an id");
    let relay = MockRelay::new(base.clone());
    let mut viewer = attach(&relay, "viewer", Role::Viewer, &base);
    let mut editor = attach(&relay, "editor", Role::Editor, &base);

    let refused = viewer.submit(Edit::InsertText { block, at: 0, text: "x".into() }).expect_err("a viewer does not write");
    assert_eq!(refused.code, RefusalCode::ReadOnly);
    assert_eq!(viewer.version(), 0);
    assert_eq!(relay.head(), 0, "nothing was sequenced for the refused edit");
    assert_eq!(viewer.text(), "one");

    // The adapter is not the only gate: a submission that bypasses it is refused by the relay.
    let mut raw = relay.connect("raw-viewer");
    raw.join(Role::Viewer, None).expect("the raw peer joins");
    let at_backend = raw.submit(Edit::InsertText { block, at: 0, text: "x".into() }, 0).expect_err("the relay refuses a viewer");
    assert_eq!(at_backend.code, RefusalCode::ReadOnly);

    // Presence is allowed without edit permission and is latest-wins per peer.
    viewer.set_caret(Some("para 1")).expect("a viewer shows a caret");
    viewer.set_caret(Some("para 1, word 3")).expect("the new position replaces the old one");
    let peers = editor.peers();
    let seen = peers.iter().find(|peer| peer.id == "viewer").expect("the viewer is in the participant list");
    assert_eq!(seen.role, Role::Viewer);
    assert_eq!(seen.at.as_deref(), Some("para 1, word 3"));
    assert!(!viewer.text().contains('x'));

    editor.submit(Edit::InsertText { block, at: 0, text: "edit ".into() }).expect("an editor writes");
    assert_eq!(editor.text(), "edit one");
}

#[test]
fn a_hundred_page_document_round_trips_through_docx_with_its_unmodelled_part() {
    // A part the model does not read: a custom XML part is related from the main part, kept
    // verbatim on open and written back unchanged. Nothing in the adapter re-encodes it.
    const PART: &str = "customXml/item1.xml";
    let probe: &[u8] = b"<?xml version=\"1.0\"?><craft:probe xmlns:craft=\"urn:craft:probe\">keep me byte for byte</craft:probe>";

    // The file the session opens: a hundred-page document and the part beside it.
    let bytes = docx_with_part(3000, PART, probe);
    let base = wordcraft_docx::read(&bytes).expect("the fixture reads");
    assert!(base.passthrough.contains_key(PART), "the reader keeps the part it does not model");
    let ids = wordcraft_collab_adapter::ids::IdMap::bind(&base, 0);
    assert_eq!(ids.len(), 3000, "every paragraph got a session id");
    let first = ids.id_at(0).expect("an id");
    let middle = ids.id_at(1500).expect("an id");
    let last = ids.id_at(2999).expect("an id");

    let relay = MockRelay::new(base.clone());
    let mut alice = attach(&relay, "alice", Role::Editor, &base);
    let mut bob = attach(&relay, "bob", Role::Editor, &base);

    alice.submit(Edit::InsertText { block: first, at: 0, text: "Alice was here. ".into() }).expect("alice types");
    bob.sync().expect("bob syncs");
    bob.submit(Edit::InsertText { block: middle, at: 0, text: "Bob was here. ".into() }).expect("bob types");
    alice.sync().expect("alice syncs");
    bob.submit(Edit::InsertText { block: last, at: 0, text: "Bob was here too. ".into() }).expect("bob types");
    alice.sync().expect("alice syncs");

    // Pagination is a property of the document, not of the session: every replica computes the
    // same page count, and it is still a hundred-page document.
    let alice_pages = pages(&alice.doc);
    assert!(alice_pages >= 100, "the document paginates {alice_pages} pages, not a hundred");
    assert_eq!(alice_pages, pages(&bob.doc), "the same pagination on both replicas");
    assert_eq!(alice_pages, pages(&relay.document().expect("the relay document")));

    // The saved file opens again with the edited text, the same pagination and the part byte for
    // byte — on both replicas, whose documents converged.
    for replica in [&alice.doc, &bob.doc] {
        let saved = wordcraft_docx::write(replica).expect("the document writes");
        let reopened = wordcraft_docx::read(&saved).expect("the document reads back");
        assert_eq!(reopened.plain_text(StoryRef::Body), replica.plain_text(StoryRef::Body));
        assert_eq!(pages(&reopened), alice_pages);
        let part = reopened.passthrough.get(PART).expect("the custom XML part survived the save");
        assert_eq!(part.as_slice(), probe);
    }
    assert_eq!(bob.text(), alice.text());
    assert!(alice.text().contains("Alice was here. "));
    assert!(alice.text().contains("Bob was here too. "));

    // An edit naming a block that never existed is refused without touching the document.
    let unknown = wordcraft_collab_adapter::edit::apply(
        &mut alice.doc,
        &mut alice.ids,
        &Edit::InsertText { block: BlockId(u32::MAX), at: 0, text: "x".into() },
    );
    assert_eq!(unknown, Err(EditError::Gone));
}

/// A `.docx` package built by hand: `paragraphs` paragraphs of [`long_line`] and one custom XML
/// part related from the main part, with the content types both need.
fn docx_with_part(paragraphs: usize, part: &str, probe: &[u8]) -> Vec<u8> {
    let mut body = String::new();
    for index in 0..paragraphs {
        body.push_str("<w:p><w:r><w:t xml:space=\"preserve\">");
        body.push_str(&long_line(index));
        body.push_str("</w:t></w:r></w:p>");
    }
    let document = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?><w:document xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\"><w:body>{body}<w:sectPr/></w:body></w:document>"
    );
    let content_types = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?><Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\"><Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/><Default Extension=\"xml\" ContentType=\"application/xml\"/><Override PartName=\"/word/document.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml\"/><Override PartName=\"/{part}\" ContentType=\"application/vnd.openxmlformats-officedocument.customXml+xml\"/></Types>"
    );
    let root = "<?xml version=\"1.0\" encoding=\"UTF-8\"?><Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\"><Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument\" Target=\"word/document.xml\"/></Relationships>";
    let document_rels = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?><Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\"><Relationship Id=\"rId2\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/customXml\" Target=\"../{part}\"/></Relationships>"
    );
    let mut zw = craft_zip::Writer::new();
    for (name, bytes) in [
        ("[Content_Types].xml", content_types.as_bytes()),
        ("_rels/.rels", root.as_bytes()),
        ("word/document.xml", document.as_bytes()),
        ("word/_rels/document.xml.rels", document_rels.as_bytes()),
        (part, probe),
    ] {
        zw.add(name, bytes, craft_zip::Compression::Deflated).expect("the fixture packs");
    }
    zw.finish().expect("the fixture closes")
}

#[test]
fn formatting_crosses_the_relay_and_a_stale_run_list_is_refused() {
    let base = document(&["Hello world"]);
    let ids = wordcraft_collab_adapter::ids::IdMap::bind(&base, 0);
    let block = ids.id_at(0).expect("an id");
    let relay = MockRelay::new(base.clone());
    let mut alice = attach(&relay, "alice", Role::Editor, &base);
    let mut bob = attach(&relay, "bob", Role::Editor, &base);

    let bold = Run { len: 5, props: CharProps { bold: Some(true), ..CharProps::default() } };
    let rest = Run { len: 6, props: CharProps::default() };
    let patch = FormatPatch { runs: Some(vec![bold, rest]), ..FormatPatch::default() };
    alice.submit(Edit::SetFormat { block, patch: Box::new(patch) }).expect("alice bolds the first word");
    bob.sync().expect("bob syncs");
    let seen = bob.doc.para(StoryRef::Body, &Path::top(0)).expect("the paragraph");
    assert_eq!(seen.runs.first().and_then(|run| run.props.bold), Some(true), "the formatting reached bob");
    assert_eq!(alice.text(), bob.text(), "formatting changes no text");

    // A run list that does not cover the text is refused before anything is sequenced, so a
    // formatting edit built on a text that has since changed cannot land on the new text.
    let before = relay.head();
    let short = vec![Run { len: 5, props: CharProps::default() }];
    let stale_patch = FormatPatch { runs: Some(short), ..FormatPatch::default() };
    let refused = bob.submit(Edit::SetFormat { block, patch: Box::new(stale_patch) }).expect_err("the runs cover half the text");
    assert_eq!(refused.code, RefusalCode::BadRequest);
    assert_eq!(relay.head(), before, "nothing was sequenced for the refused formatting");

    // Paragraph properties travel the same way.
    let mut props = wordcraft_doc::props::ParaProps::default();
    props.align = Some(wordcraft_doc::props::Align::Center);
    bob.submit(Edit::SetFormat { block, patch: Box::new(FormatPatch { props: Some(props.clone()), ..FormatPatch::default() }) })
        .expect("bob centres the paragraph");
    alice.sync().expect("alice syncs");
    let seen = alice.doc.para(StoryRef::Body, &Path::top(0)).expect("the paragraph");
    assert_eq!(seen.props.align, Some(wordcraft_doc::props::Align::Center), "the paragraph properties reached alice");
}

#[test]
fn two_clients_apply_lists_and_the_numbering_converges() {
    let base = document(&["One", "Two", "Three"]);
    let ids = wordcraft_collab_adapter::ids::IdMap::bind(&base, 0);
    let blocks: Vec<BlockId> = (0..3).filter_map(|index| ids.id_at(index)).collect();
    let relay = MockRelay::new(base.clone());
    let mut alice = attach(&relay, "alice", Role::Editor, &base);
    let mut bob = attach(&relay, "bob", Role::Editor, &base);

    // The first list is created from the same document on both sides: the ids the edit carries
    // are the ones every replica computes, so both join one definition.
    alice.apply_list(&blocks[..2], ListKind::Bullet, 0).expect("alice bullets two paragraphs");
    bob.sync().expect("bob syncs");
    assert_eq!(alice.doc.numbering.nums, bob.doc.numbering.nums, "both replicas hold the same definitions");
    assert_eq!(alice.doc.numbering.nums.len(), 1);
    assert_eq!(relay.document().expect("the relay document").numbering.nums, alice.doc.numbering.nums);

    // A different kind gets the next free id, not the bullet list's.
    bob.apply_list(&blocks[2..], ListKind::Numbered, 0).expect("bob numbers the third");
    alice.sync().expect("alice syncs");
    assert_eq!(alice.doc.numbering.nums, bob.doc.numbering.nums);
    assert_eq!(alice.doc.numbering.nums.len(), 2);
    assert_ne!(alice.doc.numbering.nums[0].id, alice.doc.numbering.nums[1].id);
    assert_eq!(alice.text(), bob.text());
    assert_eq!(body_text(&alice.doc), ["One", "Two", "Three"]);
}

#[test]
fn two_clients_type_in_different_cells_and_a_row_insert_lands_on_both() {
    let base = table_document();
    let ids = wordcraft_collab_adapter::ids::IdMap::bind(&base, 0);
    let table = ids.id_for(&[1]).expect("the table");
    let cell_a = ids.id_for(&[1, 0, 0, 0]).expect("cell A");
    let cell_d = ids.id_for(&[1, 1, 1, 0]).expect("cell D");
    let relay = MockRelay::new(base.clone());
    let mut alice = attach(&relay, "alice", Role::Editor, &base);
    let mut bob = attach(&relay, "bob", Role::Editor, &base);

    // Different paragraphs, same table: neither submission is stale.
    alice.submit(Edit::InsertText { block: cell_a, at: 1, text: "!".into() }).expect("alice types in cell A");
    bob.submit(Edit::InsertText { block: cell_d, at: 1, text: "?".into() }).expect("bob types in cell D");
    alice.sync().expect("alice syncs");
    bob.sync().expect("bob syncs");
    assert_eq!(cell_text(&alice.doc, 0, 0), "A!");
    assert_eq!(cell_text(&alice.doc, 1, 1), "D?");
    assert_eq!(alice.text(), bob.text());

    // A row lands between the two, and bob's cell keeps its id across the shift.
    alice.insert_row(table, 1, 0).expect("the row lands");
    bob.sync().expect("bob syncs");
    assert_eq!(table_of(&bob.doc).rows.len(), 3);
    bob.submit(Edit::InsertText { block: cell_d, at: 2, text: "more".into() }).expect("bob still types in cell D");
    alice.sync().expect("alice syncs");
    assert_eq!(cell_text(&alice.doc, 2, 1), "D?more", "the cell kept its id and its text");
    assert_eq!(cell_text(&alice.doc, 1, 0), "", "the inserted row was copied empty");
    assert_eq!(alice.text(), bob.text());
    assert_eq!(body_text(&relay.document().expect("the relay document")), body_text(&alice.doc));
}

#[test]
fn a_removed_row_returns_with_its_content_through_its_inverse() {
    let base = table_document();
    let ids = wordcraft_collab_adapter::ids::IdMap::bind(&base, 0);
    let table = ids.id_for(&[1]).expect("the table");
    let row = table_of(&base).rows[1].clone();
    let carried: Vec<BlockId> = wordcraft_collab_adapter::ids::row_paths(&row)
        .into_iter()
        .map(|relative| {
            let mut node = vec![1u32, 1];
            node.extend(relative);
            ids.id_for(&node).expect("every node of the row has an id")
        })
        .collect();
    let relay = MockRelay::new(base.clone());
    let mut alice = attach(&relay, "alice", Role::Editor, &base);
    let mut bob = attach(&relay, "bob", Role::Editor, &base);

    alice.submit(Edit::RemoveRow { table, index: 1 }).expect("alice removes the row");
    bob.sync().expect("bob applies the removal");
    assert_eq!(table_of(&bob.doc).rows.len(), 1, "the row is gone on both replicas");

    // The inverse the undo stack stores puts the row back with its cells and their text.
    alice.submit(Edit::InsertRow { table, index: 1, row, ids: carried }).expect("the inverse lands");
    bob.sync().expect("bob applies the restore");
    assert_eq!(table_of(&alice.doc).rows.len(), 2);
    assert_eq!(cell_text(&alice.doc, 1, 0), "C");
    assert_eq!(cell_text(&alice.doc, 1, 1), "D");
    assert_eq!(alice.text(), bob.text());
    assert_eq!(body_text(&relay.document().expect("the relay document")), body_text(&alice.doc));
}

/// Undoing a row removal that repaired a vertical merge restores the row and the flag, and does
/// not overwrite text a peer acknowledged in the row that survived.
#[test]
fn restoring_a_repaired_row_keeps_a_peer_edit_in_the_surviving_cell() {
    let mut base = Document::new();
    base.body.clear();
    let mut table = Table::new(3, 1, 200.0);
    table.rows[0].cells[0] = Cell::with_text("A");
    table.rows[1].cells[0] = Cell::with_text("B");
    table.rows[2].cells[0] = Cell::with_text("C");
    table.rows[0].cells[0].props.vmerge = wordcraft_doc::props::VMerge::Restart;
    table.rows[1].cells[0].props.vmerge = wordcraft_doc::props::VMerge::Continue;
    table.rows[2].cells[0].props.vmerge = wordcraft_doc::props::VMerge::Continue;
    base.body.push(Arc::new(Block::Table(table.clone())));
    let seed = IdMap::bind(&base, 0);
    let table_id = seed.id_for(&[0]).expect("the table");
    let removed = table.rows[0].clone();
    let removed_ids: Vec<BlockId> = row_paths(&removed)
        .into_iter()
        .map(|relative| {
            let mut path = vec![0u32, 0];
            path.extend(relative);
            seed.id_for(&path).expect("every node of the row has an id")
        })
        .collect();
    let surviving = seed.id_for(&[0, 1, 0, 0]).expect("the surviving row's paragraph");
    let repaired_cell = seed.id_for(&[0, 1, 0]).expect("the surviving row's cell");

    let relay = MockRelay::new(base.clone());
    let mut alice = attach(&relay, "alice", Role::Owner, &base);
    let mut bob = attach(&relay, "bob", Role::Editor, &base);

    alice.submit(Edit::RemoveRow { table: table_id, index: 0 }).expect("alice removes the first row");
    bob.sync().expect("bob takes the removal");
    bob.submit(Edit::InsertText { block: surviving, at: 1, text: "!".into() }).expect("bob types in the surviving cell");
    alice.sync().expect("alice takes bob's acknowledged text");

    // The inverse the removal produced: the row back, and only the repaired flag, not the table.
    let restore = Edit::RestoreRow {
        table: table_id,
        index: 0,
        row: removed,
        ids: removed_ids,
        merges: vec![(repaired_cell, wordcraft_doc::props::VMerge::Restart, wordcraft_doc::props::VMerge::Continue)],
    };
    alice.submit(restore).expect("the undo built after bob's edit lands");
    bob.sync().expect("bob takes the undo");

    let restored = bob.doc.table(StoryRef::Body, &Path(vec![0])).expect("the table");
    assert_eq!(restored.rows[1].cells[0].blocks.iter().filter_map(|block| block.as_para()).map(Paragraph::plain_text).collect::<String>(), "B!");
    assert_eq!(restored.rows[0].cells[0].props.vmerge, wordcraft_doc::props::VMerge::Restart);
    assert_eq!(restored.rows[1].cells[0].props.vmerge, wordcraft_doc::props::VMerge::Continue);
    assert_eq!(alice.text(), bob.text());
    let room = relay.document().expect("the relay document");
    let room_table = room.table(StoryRef::Body, &Path(vec![0])).cloned();
    assert_eq!(room_table.as_ref(), bob.doc.table(StoryRef::Body, &Path(vec![0])), "the relay's table matches bob's verified cells and merge flags");
}

/// The ids the nodes of `table` (at `table_path`) already have, in document order.
fn table_node_ids(ids: &IdMap, table_path: &[u32], table: &Table) -> Vec<BlockId> {
    block_node_paths(&Block::Table(table.clone()))
        .into_iter()
        .map(|relative| {
            let mut node = table_path.to_vec();
            node.extend(relative);
            ids.id_for(&node).expect("every node of a table has an id")
        })
        .collect()
}

#[test]
fn a_merge_crosses_the_relay_and_its_inverse_restores_the_cells() {
    let base = table_document();
    let ids = IdMap::bind(&base, 0);
    let table = ids.id_for(&[1]).expect("the table");
    let before = table_of(&base).clone();
    let before_ids = table_node_ids(&ids, &[1], &before);
    let relay = MockRelay::new(base.clone());
    let mut alice = attach(&relay, "alice", Role::Editor, &base);
    let mut bob = attach(&relay, "bob", Role::Editor, &base);

    alice.merge_cells(table, (0, 0), (0, 1)).expect("the merge lands");
    bob.sync().expect("bob syncs");
    assert_eq!(table_of(&bob.doc).rows[0].cells.len(), 1, "row 0 is one merged cell on bob");
    assert_eq!(cell_text(&bob.doc, 0, 0), "A\nB", "the merge put the removed cell's paragraph beside the first");
    assert_eq!(alice.text(), bob.text());

    // The inverse the undo stack stores is the table exactly as it was, with the ids it had.
    alice.submit(Edit::ReplaceTable { table, content: Box::new(before.clone()), ids: before_ids.clone() }).expect("the inverse lands");
    bob.sync().expect("bob syncs the undo");
    assert_eq!(table_of(&bob.doc).rows[0].cells.len(), 2, "the two cells came back");
    assert_eq!((cell_text(&alice.doc, 0, 0), cell_text(&alice.doc, 0, 1)), ("A".to_owned(), "B".to_owned()));
    assert_eq!(alice.text(), bob.text());
    assert_eq!(before_ids.iter().filter(|id| alice.ids.path(**id).is_some()).count(), before_ids.len(), "the old ids are live again");
    assert_eq!(body_text(&relay.document().expect("the relay document")), body_text(&alice.doc));
}

#[test]
fn a_content_carrying_column_removal_crosses_the_relay_and_restores() {
    let base = table_document();
    let ids = IdMap::bind(&base, 0);
    let table = ids.id_for(&[1]).expect("the table");
    let before = table_of(&base).clone();
    let before_ids = table_node_ids(&ids, &[1], &before);
    let relay = MockRelay::new(base.clone());
    let mut alice = attach(&relay, "alice", Role::Editor, &base);
    let mut bob = attach(&relay, "bob", Role::Editor, &base);

    alice.remove_column(table, 0).expect("the column goes with its text");
    bob.sync().expect("bob syncs");
    assert_eq!(table_of(&bob.doc).grid.len(), 1);
    assert_eq!(cell_text(&bob.doc, 0, 0), "B", "the surviving column moved left with its text");
    assert_eq!(cell_text(&bob.doc, 1, 0), "D");
    assert_eq!(alice.text(), bob.text());

    alice.submit(Edit::ReplaceTable { table, content: Box::new(before.clone()), ids: before_ids.clone() }).expect("the inverse lands");
    bob.sync().expect("bob syncs the undo");
    assert_eq!(table_of(&bob.doc).grid.len(), 2);
    assert_eq!(cell_text(&alice.doc, 0, 0), "A", "the dropped cells came back with their text");
    assert_eq!(cell_text(&alice.doc, 1, 0), "C");
    assert_eq!(alice.text(), bob.text());
    assert_eq!(body_text(&relay.document().expect("the relay document")), body_text(&alice.doc));
}

#[test]
fn a_paragraph_inside_a_cell_crosses_the_relay_and_keeps_its_id() {
    let base = table_document();
    let ids = IdMap::bind(&base, 0);
    let cell_a = ids.id_for(&[1, 0, 0, 0]).expect("cell A's paragraph");
    let relay = MockRelay::new(base.clone());
    let mut alice = attach(&relay, "alice", Role::Editor, &base);
    let mut bob = attach(&relay, "bob", Role::Editor, &base);

    let minted = alice.next_block_id().expect("room for the paragraph");
    alice
        .submit(Edit::InsertParagraph { story: StoryRef::Body, after: Some(cell_a), id: minted, text: "second".into() })
        .expect("the paragraph lands in the cell");
    bob.sync().expect("bob syncs");
    assert_eq!(cell_text(&bob.doc, 0, 0), "A\nsecond", "the cell holds both paragraphs on bob");
    assert_eq!(bob.ids.path(minted), Some(&[1, 0, 0, 1][..]), "bob addresses the new paragraph by the id alice minted");

    // Bob types into the inserted paragraph by its id; the paragraph inside the cell is an
    // ordinary text target.
    bob.submit(Edit::InsertText { block: minted, at: 6, text: "!".into() }).expect("bob types in the cell paragraph");
    alice.sync().expect("alice syncs");
    assert_eq!(cell_text(&alice.doc, 0, 0), "A\nsecond!", "the text landed inside the cell");
    assert_eq!(alice.text(), bob.text());
    assert_eq!(body_text(&relay.document().expect("the relay document")), body_text(&alice.doc));
}

fn note_text(doc: &Document, part: u32) -> String {
    doc.para(StoryRef::Part(part), &Path::top(0)).map(Paragraph::plain_text).unwrap_or_default()
}

/// A paragraph a cell gained after another peer built a replacement: the replacement is refused,
/// and the same edit rebuilt on the synced content lands.
#[test]
fn a_table_replacement_built_before_a_paragraph_appeared_in_a_cell_is_stale() {
    let base = table_document();
    let ids = IdMap::bind(&base, 0);
    let table = ids.id_for(&[1]).expect("the table");
    let cell_a = ids.id_for(&[1, 0, 0, 0]).expect("cell A's paragraph");
    let before = table_of(&base).clone();
    let before_ids = table_node_ids(&ids, &[1], &before);
    let relay = MockRelay::new(base.clone());
    let mut alice = attach(&relay, "alice", Role::Editor, &base);
    let mut bob = attach(&relay, "bob", Role::Editor, &base);

    let minted = bob.next_block_id().expect("room for the paragraph");
    bob.submit(Edit::InsertParagraph { story: StoryRef::Body, after: Some(cell_a), id: minted, text: "new".into() })
        .expect("bob's paragraph lands in the cell");
    let refused = alice
        .submit(Edit::ReplaceTable { table, content: Box::new(before), ids: before_ids })
        .expect_err("the cell gained a paragraph after alice's base");
    assert_eq!(refused.code, RefusalCode::Stale);
    assert_eq!(relay.head(), 1, "nothing was sequenced from the older snapshot");

    alice.sync().expect("alice takes bob's edit");
    assert_eq!(cell_text(&alice.doc, 0, 0), "A\nnew", "alice now holds the paragraph her snapshot would have erased");
    let current = table_of(&alice.doc).clone();
    let current_ids = table_node_ids(&alice.ids, &[1], &current);
    alice.submit(Edit::ReplaceTable { table, content: Box::new(current), ids: current_ids }).expect("the rebuilt replacement lands");
    bob.sync().expect("bob syncs");
    assert_eq!(cell_text(&bob.doc, 0, 0), "A\nnew", "the acknowledged paragraph survives the replacement");
}

#[test]
fn a_comment_crosses_the_relay_and_its_text_is_editable() {
    let base = document(&["hello world"]);
    let seed = IdMap::bind(&base, 0);
    let block = seed.id_at(0).expect("the paragraph");
    let relay = MockRelay::new(base.clone());
    let mut alice = attach(&relay, "alice", Role::Editor, &base);
    let mut bob = attach(&relay, "bob", Role::Editor, &base);

    let id = alice
        .add_comment(
            block,
            0,
            5,
            "why?",
            wordcraft_collab_adapter::session::CommentDraft { author: "alice", initials: "A", date: "2026-12-08T00:00:00Z" },
        )
        .expect("the comment is added");
    assert_eq!(bob.sync().expect("bob syncs"), 1);
    assert_eq!(bob.doc.comments.get(&id), alice.doc.comments.get(&id), "the comment metadata agrees");
    let part = alice.doc.comments.get(&id).expect("the comment").part;
    assert_eq!(note_text(&bob.doc, part), "why?", "the comment text travels in its own story");

    // The comment's paragraph is an ordinary text target on every replica.
    let paragraph = bob.comment_paragraph(id).expect("the comment paragraph has an id");
    bob.submit(Edit::InsertText { block: paragraph, at: 4, text: "!".into() }).expect("bob edits the comment");
    alice.sync().expect("alice syncs");
    assert_eq!(note_text(&alice.doc, part), "why?!");
    assert_eq!(note_text(&relay.document().expect("the relay document"), part), "why?!");

    bob.set_comment_resolved(id, true).expect("bob resolves the comment");
    alice.sync().expect("alice syncs");
    assert!(alice.doc.comments.get(&id).is_some_and(|comment| comment.resolved));

    alice.remove_comment(id).expect("alice removes the comment");
    bob.sync().expect("bob syncs");
    assert!(!alice.doc.comments.contains_key(&id));
    assert!(!bob.doc.comments.contains_key(&id));
    assert_eq!(body_text(&alice.doc), ["hello world"], "both markers went with the comment");
    assert_eq!(body_text(&bob.doc), body_text(&alice.doc));
    assert_eq!(relay.document().expect("the relay document").comments.len(), 0);
}

#[test]
fn a_footnote_story_is_typed_into_across_the_relay() {
    let mut base = document(&["body"]);
    let part = base.add_part(wordcraft_doc::PartKind::Footnote, vec![Arc::new(Block::Para(Paragraph::with_text("note", CharProps::default())))]);
    let ids = IdMap::bind(&base, 0);
    let note = ids.id_for_story(StoryRef::Part(part), &[0]).expect("the footnote paragraph has an id");
    let relay = MockRelay::new(base.clone());
    let mut alice = attach(&relay, "alice", Role::Editor, &base);
    let mut bob = attach(&relay, "bob", Role::Editor, &base);

    alice.submit(Edit::InsertText { block: note, at: 4, text: " added".into() }).expect("alice types in the note");
    bob.sync().expect("bob syncs");
    assert_eq!(note_text(&bob.doc, part), "note added");
    assert_eq!(note_text(&relay.document().expect("the relay document"), part), "note added");

    bob.submit(Edit::InsertText { block: note, at: 0, text: "a ".into() }).expect("bob types at the note's start");
    alice.sync().expect("alice syncs");
    assert_eq!(note_text(&alice.doc, part), "a note added");
    assert_eq!(note_text(&alice.doc, part), note_text(&bob.doc, part));
}

#[test]
fn tracked_changes_cross_the_relay_with_their_revisions() {
    let base = document(&["hello"]);
    let ids = IdMap::bind(&base, 0);
    let block = ids.id_at(0).expect("the paragraph");
    let relay = MockRelay::new(base.clone());
    let mut alice = attach(&relay, "alice", Role::Editor, &base);
    let mut bob = attach(&relay, "bob", Role::Editor, &base);

    alice.track_insert(block, 0, "> ", "alice", "2026-12-08T00:00:00Z").expect("alice types a tracked insertion");
    bob.sync().expect("bob syncs");
    assert_eq!(alice.doc.revisions.len(), 1, "the insertion made one revision");
    assert_eq!(bob.doc.revisions, alice.doc.revisions, "the revision entry converges");
    let para = bob.doc.para(StoryRef::Body, &Path::top(0)).expect("the paragraph");
    assert!(para.run_ranges().any(|(range, props)| range.start == 0 && props.ins.is_some()), "the typed run is marked inserted");

    alice.track_delete(block, 2, 5, "alice", "2026-12-08T00:01:00Z").expect("alice marks a tracked deletion");
    bob.sync().expect("bob syncs");
    assert_eq!(bob.doc.revisions.len(), 2);
    assert_eq!(bob.doc.revisions, alice.doc.revisions);
    let para = bob.doc.para(StoryRef::Body, &Path::top(0)).expect("the paragraph");
    assert_eq!(para.deleted_ranges(), vec![2..5], "the deleted span is marked, not removed");
    assert_eq!(Paragraph::plain_text(para), "> hello", "the stored text keeps the deletion for review");
}

#[test]
fn accept_and_reject_of_a_revision_cross_the_relay_with_their_inverse() {
    let base = document(&["abcdef"]);
    let ids = IdMap::bind(&base, 0);
    let block = ids.id_at(0).expect("the paragraph");
    let relay = MockRelay::new(base.clone());
    let mut alice = attach(&relay, "alice", Role::Editor, &base);
    let mut bob = attach(&relay, "bob", Role::Editor, &base);

    // Accepting a tracked insertion: the text stays, the mark goes, both replicas agree, and the
    // inverse (submitted as a new operation) brings the mark back.
    let revision = alice.doc.revisions.len() as u32;
    alice.track_insert(block, 2, "XY", "alice", "2026-12-08T00:00:00Z").expect("alice types a tracked insertion");
    alice.resolve_revision(block, revision, true).expect("alice accepts the insertion");
    bob.sync().expect("bob syncs");
    assert_eq!(bob.text(), "abXYcdef");
    assert_eq!(bob.doc.revisions, alice.doc.revisions, "the revision entry converges");
    assert!(!bob.doc.para(StoryRef::Body, &Path::top(0)).expect("the paragraph").run_ranges().any(|(_, p)| p.ins == Some(revision)));

    let restart = alice.doc.revisions.len() as u32;
    alice.track_delete(block, 0, 2, "alice", "2026-12-08T00:01:00Z").expect("alice marks a deletion");
    alice.resolve_revision(block, restart, true).expect("alice accepts the deletion");
    bob.sync().expect("bob syncs");
    assert_eq!(bob.text(), "XYcdef", "the accepted deletion dropped the text on both");
    assert_eq!(alice.text(), "XYcdef");

    // A rejection takes the inserted text away instead; its inverse, generated on the state the
    // resolve is applied to and submitted as a normal operation, must reach the other replica.
    let rejection = alice.doc.revisions.len() as u32;
    alice.track_insert(block, 0, "zz", "alice", "2026-12-08T00:02:00Z").expect("alice types another tracked insertion");
    bob.sync().expect("bob syncs the insertion");
    assert_eq!(bob.text(), "zzXYcdef");
    let mut scratch_doc = bob.doc.clone();
    let mut scratch_ids = bob.ids.clone();
    let effect = apply(&mut scratch_doc, &mut scratch_ids, &Edit::ResolveRevision { block, revision: rejection, accept: false })
        .expect("the rejection applies to a copy of the receiving state");
    alice.resolve_revision(block, rejection, false).expect("alice rejects the insertion");
    bob.sync().expect("bob syncs the rejection");
    assert_eq!(alice.text(), "XYcdef", "the rejected insertion is gone");
    assert_eq!(bob.text(), "XYcdef");

    alice.submit(effect.inverse).expect("the generated inverse is sequenced through the session");
    bob.sync().expect("bob syncs the inverse");
    assert_eq!(alice.text(), "zzXYcdef", "the author's text came back");
    assert_eq!(bob.text(), "zzXYcdef", "and the receiving peer restored it too");
    let para = bob.doc.para(StoryRef::Body, &Path::top(0)).expect("the paragraph");
    assert!(
        para.run_ranges().any(|(range, props)| range.start == 0 && props.ins == Some(rejection)),
        "the restored run carries the revision mark again"
    );
}

#[test]
fn a_comment_reply_and_thread_removal_cross_the_relay() {
    let base = document(&["hello world"]);
    let ids = IdMap::bind(&base, 0);
    let block = ids.id_at(0).expect("the paragraph");
    let relay = MockRelay::new(base.clone());
    let mut alice = attach(&relay, "alice", Role::Editor, &base);
    let mut bob = attach(&relay, "bob", Role::Editor, &base);
    let who = CommentDraft { author: "alice", initials: "A", date: "2026-12-08T00:00:00Z" };

    let root = alice.add_comment(block, 0, 5, "why?", who).expect("alice comments");
    bob.sync().expect("bob syncs");
    let reply = alice.add_reply(root, "because", who).expect("alice replies");
    bob.sync().expect("bob syncs");
    assert_eq!(bob.doc.comments.len(), 2, "the reply converges");
    assert_eq!(bob.doc.comments.get(&reply).and_then(|comment| comment.parent), Some(root));
    assert_eq!(alice.doc.comments, bob.doc.comments);
    assert_eq!(bob.doc.para(StoryRef::Body, &Path::top(0)).expect("the body").objects.len(), 2, "the reply adds no markers");

    alice.remove_comment_thread(root).expect("alice removes the thread");
    bob.sync().expect("bob syncs");
    assert!(bob.doc.comments.is_empty(), "the root and the reply are gone");
    assert!(alice.doc.comments.is_empty());
    assert!(bob.doc.para(StoryRef::Body, &Path::top(0)).expect("the body").objects.is_empty(), "the root's markers are gone");
}

#[test]
fn a_commit_publishes_the_rooms_file_and_answers_with_the_cabinets_version_and_etag() {
    let base = document(&["one"]);
    let ids = IdMap::bind(&base, 0);
    let one = ids.id_at(0).expect("the paragraph");
    let relay = MockRelay::new(base.clone());
    let mut alice = attach(&relay, "alice", Role::Owner, &base);
    alice.submit(Edit::InsertText { block: one, at: 0, text: "The room's ".into() }).expect("alice types");

    let lease = alice.lease().expect("a writer holds the lease");
    assert!(lease.held, "the leader is the session that writes");
    let first = alice.commit().expect("the cabinet takes the first commit");
    assert_eq!(first.version, 2, "the cabinet's own file version, not the room's");
    assert_eq!(first.etag, "2", "the next commit is checked against this etag");
    assert_eq!(alice.cabinet_etag(), Some("2"), "the replica keeps the etag for the next commit");
    assert_eq!(relay.head(), 1, "a commit does not sequence an edit");

    let committed = wordcraft_docx::read(&relay.cabinet().bytes()).expect("the committed file is a .docx");
    assert!(committed.plain_text(StoryRef::Body).starts_with("The room's "), "the cabinet stores the room's bytes, not a digest");

    alice.submit(Edit::InsertText { block: one, at: 11, text: "file. ".into() }).expect("alice types again");
    let second = alice.commit().expect("the next commit sends the etag it was given");
    assert_eq!(second.version, 3);
    assert_ne!(second.etag, first.etag);
    let committed = wordcraft_docx::read(&relay.cabinet().bytes()).expect("the second file is a .docx");
    assert!(committed.plain_text(StoryRef::Body).contains("The room's file. "));
}

#[test]
fn a_stale_etag_is_refused_and_offers_the_rooms_bytes_as_a_copy() {
    let base = document(&["one"]);
    let ids = IdMap::bind(&base, 0);
    let one = ids.id_at(0).expect("the paragraph");
    let relay = MockRelay::new(base.clone());
    let mut alice = attach(&relay, "alice", Role::Owner, &base);
    alice.submit(Edit::InsertText { block: one, at: 0, text: "first ".into() }).expect("alice types");
    let published = alice.commit().expect("the first commit lands");
    assert_eq!(published.version, 2);

    // The cabinet's file moved outside the session: its etag is no longer the one the room holds.
    let outside = relay.cabinet().edited_outside().expect("the cabinet is writable");
    let stored = relay.cabinet().bytes();

    alice.submit(Edit::InsertText { block: one, at: 6, text: "second ".into() }).expect("alice types on");
    let refused = alice.commit().expect_err("the cabinet did not take the stale etag");
    assert_eq!(refused.code, CommitRefusalCode::Conflict);
    assert!(refused.detail.contains(&outside.etag), "the refusal names the version the cabinet holds: {}", refused.detail);
    let copy = refused.copy.expect("a 409 offers the room's file as a copy");
    let copy = wordcraft_docx::read(&copy).expect("the copy is a .docx");
    assert_eq!(copy.plain_text(StoryRef::Body), "first second one", "the copy is the room as it stands, not the cabinet's file");
    assert_eq!(relay.cabinet().etag(), outside.etag, "the cabinet was not overwritten");
    assert_eq!(relay.cabinet().bytes(), stored, "the cabinet still holds its own version");
    assert_eq!(alice.cabinet_etag(), Some("2"), "a refused commit leaves the etag the room has");
}

#[test]
fn only_the_owner_commits_and_the_backend_refuses_a_viewer_too() {
    let base = document(&["one"]);
    let relay = MockRelay::new(base.clone());
    let mut alice = attach(&relay, "alice", Role::Owner, &base);
    let mut viewer = attach(&relay, "viewer", Role::Viewer, &base);

    let refused = viewer.commit().expect_err("a viewer does not commit");
    assert_eq!(refused.code, CommitRefusalCode::ReadOnly);
    assert!(refused.copy.is_none());

    // Even a viewer that bypasses the adapter is refused by the room, and nothing is built.
    let mut direct = relay.connect("direct-viewer");
    direct.join(Role::Viewer, None).expect("the viewer joins");
    let refused = direct.commit(None).expect_err("the backend refuses the viewer");
    assert_eq!(refused.code, CommitRefusalCode::ReadOnly);
    assert_eq!(relay.cabinet().version(), 1, "no cabinet version was created");
    assert!(relay.cabinet().bytes().is_empty(), "the room did not build a file");

    alice.commit().expect("the owner commits");
    assert_eq!(relay.cabinet().version(), 2);
}

#[test]
fn a_session_that_lost_the_lease_cannot_write_or_commit() {
    let base = document(&["one"]);
    let ids = IdMap::bind(&base, 0);
    let one = ids.id_at(0).expect("the paragraph");
    let relay = MockRelay::new(base.clone());
    let mut alice = attach_in(&relay, "alice", "cabinet-a", Role::Owner, &base);
    alice.submit(Edit::InsertText { block: one, at: 0, text: "A".into() }).expect("alice types");

    // An owner of another cabinet session takes the document; the lease moves with it.
    let mut bob = attach_in(&relay, "bob", "cabinet-b", Role::Owner, &base);
    assert_eq!(bob.lease().expect("bob holds the lease").session, "cabinet-b");

    let refused = alice.commit().expect_err("the session that lost the lease does not commit");
    assert_eq!(refused.code, CommitRefusalCode::Lease);
    let refused = alice.submit(Edit::InsertText { block: one, at: 1, text: "B".into() }).expect_err("the session that lost the lease does not write");
    assert_eq!(refused.code, RefusalCode::Lease, "the seam names the lease, not a generic refusal");
    let refused = alice.submit_crdt(vec![1]).expect_err("the session that lost the lease does not publish CRDT updates");
    assert_eq!(refused.code, RefusalCode::Lease);

    let committed = bob.commit().expect("the session that holds the lease commits");
    assert_eq!(committed.version, 2);
    assert_eq!(relay.head(), 1, "the refused writer sequenced nothing");
    assert_eq!(relay.crdt_journal_len(), 0, "the refused writer journalled nothing");
}

/// A tiny grow-only set, used as the shared layer's CRDT in the passthrough case: one update adds
/// one member, merging is union, so applying the updates in any order or twice converges. It is
/// test code, not a type of the adapter.
fn apply_set(state: &mut std::collections::BTreeSet<u32>, update: &[u8]) {
    let member: [u8; 4] = update.try_into().expect("the case writes four-byte updates");
    state.insert(u32::from_le_bytes(member));
}

#[test]
fn crdt_updates_pass_through_lock_free_and_merge_in_any_order_or_twice() {
    let base = document(&["one", "two"]);
    let ids = IdMap::bind(&base, 0);
    let one = ids.id_at(0).expect("the first paragraph");
    let relay = MockRelay::new(base.clone());
    let mut alice = attach(&relay, "alice", Role::Editor, &base);
    let mut bob = attach(&relay, "bob", Role::Editor, &base);

    // A structural edit takes the paragraph's scope lock. A CRDT submission names no scope and
    // carries no base, so it is not refused `Stale` even though it was built after the lock.
    alice.submit(Edit::InsertText { block: one, at: 0, text: "A".into() }).expect("alice types");
    let head = relay.head();
    assert_eq!(alice.submit_crdt(7u32.to_le_bytes().to_vec()).expect("the update does not need a base"), 1);
    assert_eq!(bob.submit_crdt(11u32.to_le_bytes().to_vec()).expect("the other peer's update"), 2);
    assert_eq!(relay.head(), head, "a CRDT update does not advance the edit journal");

    // The same update may be submitted again: it is another journal entry, and applying both is
    // the same state (idempotence is the shared layer's, the journal does not deduplicate).
    let again = bob.submit_crdt(11u32.to_le_bytes().to_vec()).expect("a duplicate submission is accepted");
    assert_eq!(again, 3);
    assert_eq!(relay.crdt_head(), 3);
    assert_eq!(relay.crdt_journal_len(), 3);

    // A replica applies the journal in order.
    let delivered = alice.sync_crdt().expect("alice takes the journal");
    assert_eq!(delivered.iter().map(|entry| entry.version).collect::<Vec<_>>(), vec![1, 2, 3]);
    let mut in_order = std::collections::BTreeSet::new();
    for entry in &delivered {
        apply_set(&mut in_order, &entry.update);
    }
    assert_eq!(in_order, std::collections::BTreeSet::from([7, 11]));
    assert!(alice.sync_crdt().expect("the tail is empty").is_empty(), "nothing is delivered twice");

    // Another replica applies the same entries backwards and with duplicates: the state matches.
    let mut out_of_order = std::collections::BTreeSet::new();
    for entry in delivered.iter().rev().chain(delivered.iter()) {
        apply_set(&mut out_of_order, &entry.update);
    }
    assert_eq!(out_of_order, in_order, "order and repetition do not change the merge");

    // A late joiner gets the whole journal in its join and applies it to the same state.
    let mut carol = attach(&relay, "carol", Role::Viewer, &base);
    let joined = carol.sync_crdt().expect("the join carries the journal");
    assert_eq!(joined.len(), 3);
    let mut late = std::collections::BTreeSet::new();
    for entry in &joined {
        apply_set(&mut late, &entry.update);
    }
    assert_eq!(late, in_order);

    // The passthrough keeps the role gate: a viewer reads the journal and submits nothing.
    let refused = carol.submit_crdt(13u32.to_le_bytes().to_vec()).expect_err("a viewer does not write");
    assert_eq!(refused.code, RefusalCode::ReadOnly);
    assert_eq!(relay.crdt_head(), 3, "the refused submission journalled nothing");
}

/// A reconnect to another room's journal must rebuild from the document: the edit version numbers
/// the old journal, and asking the new one for a tail at that version would hide its history.
#[test]
fn a_reconnect_to_another_journal_replays_the_whole_document() {
    let base = document(&["hello"]);
    let seed = IdMap::bind(&base, 0);
    let block = seed.id_at(0).expect("the paragraph");
    let first = MockRelay::new(base.clone());
    let second = MockRelay::new(base.clone());
    let mut ann = attach(&first, "ann", Role::Editor, &base);
    let mut other = attach(&second, "other", Role::Owner, &base);

    ann.submit(Edit::InsertText { block, at: 0, text: "A".into() }).expect("the first journal changes the text");
    other.submit(Edit::InsertText { block, at: 0, text: "B".into() }).expect("the second journal changes it differently");
    assert_eq!(ann.text(), "Ahello");

    ann.reconnect(Box::new(second.connect("ann"))).expect("the replica rejoins the second journal");
    assert_eq!(ann.text(), "Bhello", "the replica rebuilt from the other journal's document");
    assert_eq!(ann.version(), 1, "it applied the other journal's one edit");
}

/// §1 delegation: the same edit, submitted through the shared `craft-live` contract, reaches the
/// document primitives and converges with a peer that speaks the internal seam.
#[test]
fn an_edit_crosses_the_shared_contract_to_the_other_replica() {
    let base = document(&["one", "two"]);
    let relay = MockRelay::new(base.clone());
    let ann = ContractSession::new(attach(&relay, "ann", Role::Editor, &base), "doc");
    let mut bob = attach(&relay, "bob", Role::Editor, &base);
    let second = bob.ids.id_at(1).expect("the second paragraph");

    ann.submit_edit(Edit::InsertText { block: second, at: 3, text: "!".into() }).expect("the contract sequences the edit");
    bob.sync().expect("the peer applies the sequenced edit");

    assert_eq!(ann.with_session(|session| body_text(&session.doc)), vec!["one".to_owned(), "two!".to_owned()]);
    assert_eq!(body_text(&bob.doc), vec!["one".to_owned(), "two!".to_owned()]);
    assert_eq!(ann.with_session(|session| session.version()), 1);
}

/// The lock-free half through the shared contract: one replica submits `TextOp`s, the other takes
/// the relay's journal, both `Texts` replicas read the same text, and replaying the entries does
/// not move the stored state.
#[test]
fn a_text_op_crosses_the_shared_contract_and_a_repeat_does_not_move_the_text() {
    let base = document(&["one", "two"]);
    let relay = MockRelay::new(base.clone());
    let ann = ContractSession::new(attach(&relay, "ann", Role::Editor, &base), "doc");
    let bob = ContractSession::new(attach(&relay, "bob", Role::Editor, &base), "doc");
    let text = TextId::new("body:0");
    ann.create_text(&text);
    bob.create_text(&text);

    let first = ElementId { replica: ReplicaId(1), counter: 0 };
    let second = ElementId { replica: ReplicaId(1), counter: 1 };
    ann.submit_text(&text, TextOp::Insert { id: first, after: None, text: 'h' }).expect("ann inserts the first character");
    ann.submit_text(&text, TextOp::Insert { id: second, after: Some(first), text: 'i' }).expect("ann inserts the next character");
    assert_eq!(ann.text(&text).as_deref(), Some("hi"), "the author merges its own entries");

    let delivered = bob.sync_texts().expect("bob takes the journal");
    assert_eq!(delivered.len(), 2);
    assert_eq!(bob.text(&text).as_deref(), Some("hi"), "the peer converges through the contract");

    // The same entries again, in reverse: the reading and the stored state stay where they were.
    let before = bob.text_state(&text).expect("bob has the text");
    for entry in delivered.iter().rev().chain(delivered.iter()) {
        bob.texts().ingest(&entry.update).expect("a repeated entry decodes");
    }
    assert_eq!(bob.text(&text).as_deref(), Some("hi"));
    assert_eq!(bob.text_state(&text).expect("bob has the text"), before, "a repeat does not move the state");

    // A fresh replica receives the second insert before its predecessor. An implementation that
    // drops a causally early operation would end up with one character less; the engine keeps it
    // and the reading is the in-order one. The reference engine's state is an append log, so the
    // arrival order shows there: the reading, not the byte order of the log, is the invariant.
    let fresh = TextStore::new(DocumentId::new("doc"));
    fresh.ensure_text(&text);
    fresh.ingest(&delivered[1].update).expect("the later entry decodes on its own");
    fresh.ingest(&delivered[0].update).expect("the earlier entry decodes after it");
    assert_eq!(fresh.read(&text).as_deref(), Some("hi"), "the out-of-order replica holds both characters");
    assert_eq!(format!("{:?}", fresh.snapshot(&text).expect("the store holds the text")), "TextState(2 operations)", "both operations are kept");
    for entry in delivered.iter().rev().chain(delivered.iter()) {
        fresh.ingest(&entry.update).expect("a duplicate decodes");
    }
    assert_eq!(fresh.read(&text).as_deref(), Some("hi"), "a replay in any order does not move the reading");

    // The author takes the same journal: the entries it already merged are a no-op.
    assert_eq!(ann.sync_texts().expect("ann takes the journal too").len(), 2);
    assert_eq!(ann.text(&text).as_deref(), Some("hi"));
}

#[test]
fn a_removed_comments_id_is_not_given_to_a_new_comment() {
    let base = document(&["hello world"]);
    let seed = IdMap::bind(&base, 0);
    let block = seed.id_at(0).expect("the paragraph");
    let relay = MockRelay::new(base.clone());
    let mut alice = attach(&relay, "alice", Role::Owner, &base);
    let draft = || wordcraft_collab_adapter::session::CommentDraft { author: "alice", initials: "A", date: "2026-12-08T00:00:00Z" };

    let first = alice.add_comment(block, 0, 5, "why?", draft()).expect("the comment is added");
    alice.remove_comment(first).expect("the comment is removed");
    // A peer that still shows the old comment must not be able to resolve the new one by its id.
    let second = alice.add_comment(block, 0, 5, "again?", draft()).expect("the next comment is added");
    assert!(second > first, "the removed comment's id was not handed out again: {first} then {second}");
    assert_eq!(alice.doc.comments.len(), 1);
}

/// A replica that replays a comment's creation and removal still counts the id it saw: a comment it
/// creates afterwards must not take the removed one's id, or a delayed resolution would land on it.
#[test]
fn a_comment_created_after_a_replay_does_not_take_a_removed_id() {
    let base = document(&["hello world"]);
    let seed = IdMap::bind(&base, 0);
    let block = seed.id_at(0).expect("the paragraph");
    let relay = MockRelay::new(base.clone());
    let mut alice = attach(&relay, "alice", Role::Owner, &base);
    let mut bob = attach(&relay, "bob", Role::Owner, &base);

    let alice_draft = CommentDraft { author: "alice", initials: "A", date: "2026-12-08T00:00:00Z" };
    let first = alice.add_comment(block, 0, 5, "why?", alice_draft).expect("alice comments");
    alice.remove_comment(first).expect("alice removes it");
    bob.sync().expect("bob replays the creation and the removal");
    assert!(bob.doc.comments.is_empty(), "the comment is gone on the replayed replica");

    let bob_draft = CommentDraft { author: "bob", initials: "B", date: "2026-12-08T00:01:00Z" };
    let second = bob.add_comment(block, 0, 5, "again?", bob_draft).expect("bob comments");
    assert!(second > first, "the replayed removed id was not handed out again: {first} then {second}");
    alice.sync().expect("alice takes bob's comment");
    assert_eq!(alice.doc.comments.len(), 1, "the room holds one comment, under a new id");
}

/// A peer whose next operation is a submission has not replayed the removal: its own document still
/// has no comment, so it must not be able to mint the id the room already sequenced and removed.
#[test]
fn a_peer_that_has_not_replayed_a_removed_comment_cannot_reuse_its_id() {
    let base = document(&["hello world", "second"]);
    let seed = IdMap::bind(&base, 0);
    let first = seed.id_at(0).expect("the first paragraph");
    let second = seed.id_at(1).expect("the second paragraph");
    let relay = MockRelay::new(base.clone());
    let mut alice = attach(&relay, "alice", Role::Owner, &base);
    let mut bob = attach(&relay, "bob", Role::Owner, &base);
    let draft = || CommentDraft { author: "alice", initials: "A", date: "2026-12-08T00:00:00Z" };

    let id = alice.add_comment(first, 0, 5, "why?", draft()).expect("alice comments");
    alice.remove_comment(id).expect("alice removes it");
    // Bob is still at version 0: his replica holds no comment and would mint the same id.
    let refused = bob.add_comment(second, 0, 3, "stale?", draft()).expect_err("the room keeps the removed id out of circulation");
    assert_eq!(refused.code, RefusalCode::BadRequest, "the stale submission names an id the room already sequenced");
    bob.sync().expect("bob catches up to the creation and the removal");
    let fresh = bob.add_comment(second, 0, 3, "fresh?", draft()).expect("a fresh id lands");
    assert!(fresh > id, "the removed comment's id was not handed out again: {id} then {fresh}");
    alice.sync().expect("alice takes bob's comment");
    assert_eq!(alice.doc.comments.len(), 1, "only bob's comment remains");
}

/// A late joiner replays only the removal of a comment the base file already held. Its counters must
/// start above the base file's ids, or it would mint the removed comment's id and part again.
#[test]
fn a_late_joiner_does_not_mint_a_base_documents_removed_comment_id() {
    let mut base = document(&["hello world"]);
    let mut seed_ids = IdMap::bind(&base, 0);
    let block = seed_ids.id_at(0).expect("the paragraph");
    let comment = wordcraft_doc::Comment {
        part: 1,
        author: "seed".into(),
        initials: "S".into(),
        date: "2026-12-07T00:00:00Z".into(),
        date_utc: Some("2026-12-07T00:00:00Z".into()),
        ..wordcraft_doc::Comment::default()
    };
    let blocks = vec![wordcraft_doc::para_block(Paragraph::with_text("base comment", CharProps::default()))];
    let minted = seed_ids.allocate_many(1).expect("room for the comment paragraph");
    let anchors = vec![
        wordcraft_collab_adapter::edit::CommentAnchor { block, at: 0, end: false },
        wordcraft_collab_adapter::edit::CommentAnchor { block, at: 5, end: true },
    ];
    apply(&mut base, &mut seed_ids, &Edit::InsertComment { id: 0, comment: Box::new(comment), blocks: Box::new(blocks), ids: minted, anchors })
        .expect("the base file holds comment 0");
    assert!(base.comments.contains_key(&0) && base.parts.contains_key(&1));

    let relay = MockRelay::new(base.clone());
    let mut alice = attach(&relay, "alice", Role::Owner, &base);
    alice.remove_comment(0).expect("alice removes the base comment");
    // Carol's base file still holds comment 0; the journal she replays holds only its removal.
    let mut carol = attach(&relay, "carol", Role::Owner, &base);
    assert!(!carol.doc.comments.contains_key(&0), "the removal replayed");
    let draft = || CommentDraft { author: "carol", initials: "C", date: "2026-12-08T00:01:00Z" };
    let fresh = carol.add_comment(block, 0, 5, "new", draft()).expect("a comment above the base id lands");
    assert!(fresh > 0, "the base document's removed comment id was not handed out again: {fresh}");
    assert!(carol.doc.comments.get(&fresh).is_some_and(|comment| comment.part > 1), "the base comment's part id is not reused");
}
