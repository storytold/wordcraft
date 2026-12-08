# The first adapter increment: the session seam and its five cases

`crates/collab-adapter` is where a WordCraft document meets a live session. It is the first
increment of the adapter path RFC-0020 sets out: the shared layer owns the contracts, each
application owns an adapter of its own pull request, and the app's document is edited only through
its own primitives.

## Why the seam is app-side for now

RFC-0020's landing order puts the live-session contract in a crate beside `craft-cloud`, with the
in-process mock and the degrade-to-absent tests, before any backend or app adapter. That crate does
not exist yet — the storage contract (`crates/cloud`, `crates/cloud-local`) and the presence
control (`crates/ui/src/presence.rs`) are there, the session, the invites, the conversation and the
`Texts` boundary are not. The gap is written up in storytold/craft-libs#3235.

So this crate names the seam itself, in the RFC's vocabulary, and nothing else:

- it carries **no wire type**: no envelope, no message kind, no encoding, no operation id space on
  the wire. The payload the seam passes is the application's own `Edit`, and a backend may put
  anything it likes on the socket;
- it does **not** pin an unmerged revision: the branch is cut from `origin/main` and the
  `craft-libs` revision under it is unchanged;
- when the shared trait lands, it replaces `seam::Session`, a thin `impl` delegates to the backend
  below it, and the document half (`ids`, `edit`, `session`) does not change. That is why the seam
  goes first.

## What the increment holds

| module | lines | what it does |
|---|---|---|
| `seam` | 170 | the trait: join at a role and a sequence point, ordered submission against the version applied, the operations after that version, presence per peer, the text a removal orphaned. `RefusalCode` says why a submission did not land. |
| `ids` | 680 | session node ids: every node of every story — a body or part block, a table row, a cell and the paragraphs inside it — numbered alike on every replica; a peer's own ids minted in the space the relay grants it (RFC-0020 constraint 3); paths rebased by id after a structural edit; a gone id is refused, never re-pointed. |
| `edit` | 2049 | the edits — text, a fragment, a paragraph or block, formatting, table geometry, a list, a comment, a tracked change — applied through the document's own primitives; each reports the inverse a per-user undo stack stores; every refusal is decided before the document changes. |
| `relay` | 410 | the in-process backend the cases run against: one sequence number that outlives a peer's handle, the journal a reconnect replays, one authoritative role per peer, presence latest-wins, and scope locks: the last version that wrote a paragraph or a table's shape refuses an edit built before it as `Stale`, never applied out of order. |
| `session` | 447 | a replica: joins, applies what the relay sequenced in that order, submits against the version it applied, replays only the tail on reconnect, rebuilds from the document only when the journal refuses the point, refuses a viewer before a submission leaves the process, and mints the ids and part/comment/list definitions an edit carries. |

The document model is `wordcraft_doc::Document`; nothing here re-encodes a part it does not model.
The first four increments addressed the body only: part stories (footnotes, text boxes, comments)
are not re-encoded, an object that a session or an undo carries keeps the story id it had, and a
part the model does not read still round-trips byte for byte. Increment 5 addresses the parts that
are stories, so a footnote or a text box is typed into like a body paragraph.

## The first five cases (`tests/conformance.rs`)

| case | what it shows |
|---|---|
| two clients converge and a late joiner catches up | two replicas edit different paragraphs and the same one (the second submission is refused `Stale`, synced and retried); a third joins afterwards, replays the journal and agrees byte for byte with both and with the relay's copy |
| a reconnect replays the journal it missed | one peer works on while the other is away; the returning peer asks for the version it applied and receives only the tail; it does not resubmit, and the journal length is unchanged. A peer asking for a point the journal cannot serve is told `Resync` |
| a structural edit against a text edit on the same scope | the text is sequenced first, then the paragraph is removed; every replica drops it the same way, the removed text does not resurrect the paragraph, and the text the second edit carried is handed back to its author through `Recovered` |
| a viewer is refused | the adapter refuses before the submission leaves the process *and* the backend refuses a submission that bypasses it; nothing is sequenced, the document does not move. Presence is published by the viewer and read latest-wins by the editor's participant list |
| a hundred-page document round-trips through `.docx` | 3000 paragraphs paginate at 100+ pages identically on both replicas and on the relay; a custom XML part related from the main part, which the model does not read, survives the session *and* the save byte for byte; the saved file opens with the edited text and the same pagination |

## What this increment does not restore

Two gaps were named here rather than fixed, because both need per-character or per-fragment data
that the first increment's payloads did not carry. The third increment (§ below) closed the first;
the second stays open:

- **An inverse restored text only.** The first increment's removal re-created the paragraph with
  default paragraph and character properties and without the non-text content the removal dropped;
  a deleted range's inverse re-inserted its characters without their formatting. Increment 3's
  fragment-carrying inverse replaced both.
- **Accepted typing that another peer's removal takes away is not in the recovery list.** The list
  holds the text of edits the relay *refused* (`Gone`): an insertion under a removed anchor, a text
  edit whose paragraph is gone. When a paragraph that already holds somebody's accepted typing is
  removed, every replica drops that typing — one visible result — and no recovery entry is made,
  because saying whose characters were dropped needs per-character authorship, which arrives with
  `Texts`.

## The second increment: formatting and table structure (2026-12-07)

The same seam, one step further into the document. `ids` addresses every node of the body, not
only the top-level blocks: a table, its rows, its cells and the paragraphs inside a cell each get an
id from the same document-order walk, so a text edit in a cell is an ordinary paragraph edit and a
table edit names the table by id. A structural edit shifts the paths of the container it happened
in and leaves every other id alone; a removed node's subtree is gone, and a late edit that names it
is `Gone`.

Four edits join the four of the first increment:

| edit | what it does | inverse |
|---|---|---|
| `SetFormat` | replaces a paragraph's runs, paragraph mark and/or paragraph properties with the values the author computed | exact: the previous runs, mark and props |
| `InsertRow` | inserts a row at a row index; the row's content and the ids of the row, its cells and their blocks travel with the edit | `RemoveRow` |
| `RemoveRow` | removes a row with its content; the removed row and freshly minted ids ride in the inverse | exact: the row comes back with its cells and text |
| `InsertColumn` | inserts a grid column; the ids of each created cell and its paragraph travel in row order | `RemoveColumn` |
| `RemoveColumn` | removes a grid column whose cells are empty, on a plain rectangular grid | exact: `InsertColumn` re-creates the same empty cells |

A run list must cover the paragraph's text exactly and end on character boundaries: a formatting
edit built on a text that has since changed is refused (`Mismatch`, relayed as `BadRequest`), and
nothing is sequenced. The relay's stale rule covers formatting too: a `SetFormat` and a text edit on
the same paragraph are ordered, and the one built on the older version is refused `Stale`.

What is deliberately not here, and why:

- **Merged cells, content-carrying column removal, merge and split.** Their restoration needs the
  fragment-carrying inverse (`collab-doc` on the collaboration branch). A half-restore that
  silently drops a cell's text is worse than a refusal, so the adapter refuses the operation
  (`Unsupported`) before the document changes.
- **Paragraph insertion and removal inside a cell.** A cell paragraph can be edited and formatted,
  but the two top-level paragraph edits still check for a top-level path. The ids and the walk are
  in place; the edit variant is a next-increment change.
- **Lists, parts, comments and tracked changes.** Lists and the fragment-carrying inverse arrive in
  increment 3; part stories, comments and tracked changes are still not edited by the adapter.

Conformance cases added (`tests/conformance.rs`): formatting crosses the relay and a run list that
does not cover the text is refused without a sequence number; two clients type in different cells,
a row insert lands on both and a cell keeps its id across the shift; a removed row comes back with
its content through its inverse on both replicas.

## The third increment: fragment-carrying inverses, lists and scope locks (2026-12-08)

The first gap of the first increment is closed and lists join the seam. The same document half,
three changes:

- **A deletion and a block removal restore everything, not only characters.** `Edit::DeleteRange`
  carries a `TextFragment` — the removed span's stored text, the runs clipped to it and the inline
  objects wholly inside it. Its inverse, `Edit::InsertFragment`, splices the fragment into the
  paragraph directly (not through a paste), so a picture, field, note reference or text-box anchor
  comes back with the formatting and the story id it had. `Edit::RemoveBlock`'s inverse is
  `Edit::InsertBlock`, carrying the removed block and the ids of every node inside it
  (`ids::block_node_paths`); a replay therefore mints no id and a restored table (or paragraph)
  keeps the identities the session knew. A deletion over an object is no longer refused.
- **Lists are document-level definitions, so the edit names one.** `Edit::ApplyList` carries the
  list id and abstract id it attaches to; `DocSession::list_target` reuses a list of the same
  `ListKind` (`Numbering::find_kind`) or computes the next free ids from the document at the
  caller's version. `ensure_list` creates the definition when it is absent and refuses `Stale` when
  another kind already took the id, so two peers never join different lists under one number. The
  inverse `Edit::RestoreList` puts every paragraph's previous numbering back and drops the
  definition it created when nothing else references it; its own inverse is the same `ApplyList`,
  so undo of an undo recreates the same list id. Lists on paragraphs that are gone are refused
  `Gone`, never re-pointed.
- **Scope locks formalise the ordering.** `Edit::scopes` names the paragraph a text, formatting,
  fragment or list edit depends on, and the table a positional row/column edit depends on. The
  relay keeps one map from scope to the last version that wrote it and refuses an edit built before
  that version as `Stale`; a block removed by an acknowledged structural edit is still checked
  first and answered `Gone`, so its text reaches the author's recovery list. The room lock is held
  for the whole submission, so the version guard is a logical lock: no interleaving inside an
  edit, and no half-applied command.

Parts are carried, not edited: an object restored by a fragment keeps its part id, a text box's
story is not re-adopted, and the hundred-page case still round-trips a custom XML part byte for
byte. Editing text inside a part story, merged cells and content-carrying column removal remain
below.

Tests: 38 unit (five new: block paths, a deleted object and its runs returning, a list's creation
and its inverse dropping it, a taken list id of another kind being `Stale`, and a redo recreating
the definition) and 9 conformance (the new one: two clients apply different list kinds and both
numbering tables converge, the relay's copy included).

## The fourth increment: merged cells, merge/split and paragraphs in a cell (2026-12-08)

The table shape that increment 2 refused is now modelled, and the column and paragraph edits reach
into it. Four changes, all through the document's own primitives:

- **A column removal carries its content.** `Edit::RemoveColumn` no longer asks for a plain grid of
  empty cells: a spanning cell shrinks instead of disappearing, a cell taken away loses its text,
  runs, inline objects and any nested table, and a row the removal empties is dropped. The inverse
  is the new `Edit::ReplaceTable`, carrying the table exactly as it was and the ids its nodes had,
  so merged cells, uneven widths and full cells restore without a half-state.
- **Merge and split are whole-table replacements.** `DocSession::merge_cells` and
  `DocSession::split_cell` compute the result with `Table::merge` / `Table::split_cell_grid` and
  submit it as `Edit::ReplaceTable`: the table keeps its own id, the author mints an id for every
  node inside the new content, and the inverse is the exact previous table with the previous ids.
  A merge or split therefore re-numbers the nodes inside the changed table (not the table), and a
  concurrent edit addressed to one of the old ids is refused `Gone` and its text handed back; the
  inverse puts every old id back. This is the cheap, exact end of the trade-off: no half-applied
  merge, no guessing which moved block kept which identity.
- **A column insert works on a merged grid.** `InsertColumn` dropped its plain-rectangle check: a
  cell spanning the insertion point widens (no id minted), a row that really gains a cell carries
  the two ids the edit names, and the same batch shift moves the cells after it.
- **A paragraph can live, be inserted and be removed inside a cell.** `InsertParagraph` and
  `RemoveParagraph` take any block path, not only a top-level one: the anchor's container is the
  innermost block list, the ids of the blocks after the insertion shift, and an inverse that has to
  insert at the start of a cell names the cell id as its anchor (a cell path reads as "index 0 of
  this cell"). A cell keeps at least one block and the body keeps its last paragraph, so removing
  the last one is refused `LastParagraph` rather than leaving an unaddressable blank behind.

`Edit::ReplaceTable` is the shared structural inverse: applying it forgets the table's old subtree
and records the table it replaced, so undo and redo are symmetric. A carried id that is still live
outside the table is a collision and the edit is refused before the document changes.

Tests: 42 unit (four new: a paragraph inserted and removed inside a cell keeping its id, a
content-carrying column removal restoring what it dropped, a merged cell unchanged by a column
removal and restored by the inverse, and a whole-table replacement restoring the old ids) and 12
conformance (three new: a merge crossing the relay and its inverse restoring the cells; a
content-carrying column removal crossing the relay and restoring; a paragraph inserted in a cell,
typed into by the other peer by its id and converging).

## The fifth increment: part stories, comments and tracked changes (2026-12-08)

A document has more than one story, and the session now reaches them all. The id map is keyed by a
`(StoryRef, path)` pair, so a body block and a part block with the same path never collide; `bind`
numbers the body first and then every part in part-id order (`BTreeMap`), and `put_in`/`shift_in`/
`remove_in`/`forget_subtree_in` keep a part's nodes in the same identity space. Three changes ride
on that:

- **Part stories are ordinary text targets.** Footnotes, endnotes, text boxes and comment texts are
  `Document::parts` with their own block list, and a paragraph in one is addressed by the same id
  as a body paragraph. A text, fragment, formatting or paragraph edit names the block id and the
  adapter reads the story from the map; `InsertParagraph` and `InsertBlock` carry the story they
  insert into, so a paragraph is inserted at the start of a note or a text box as well as in the
  body. A table inside a part keeps its geometry edits: the story travels with the table id.
- **Comments are operations.** `Edit::InsertComment` carries the comment id, its `Comment` entry,
  its text story and that story's node ids, plus the two anchors. `Edit::RemoveComment` carries the
  anchors it removes, so the relay orders it against text edits of the same paragraph by the same
  scope lock and its inverse restores the markers and the story exactly;
  `Edit::SetCommentResolved` flips the flag with its own inverse. A comment anchor is carried in
  the stable frame "the paragraph without this comment's own two markers", so insertion and
  removal are inverses of each other even after other edits; `apply` adds or takes out the start
  placeholder when it reads or writes the stored text. The comment's text is addressed like any
  other story paragraph, so `DocSession::comment_paragraph` is all a caller needs to edit it. A
  comment with replies is refused until thread removal is modelled, and a reply is removed before
  its parent.
- **Tracked changes are operations.** `Edit::TrackInsert` inserts text whose run carries
  `ins = Some(revision)`; `Edit::TrackDelete` marks a span `del = Some(revision)` without removing
  it. The revision is appended to `Document::revisions` on every replica in the same order, so the
  marker's index converges without travelling on the wire. The inverse of a tracked deletion is the
  new `Edit::SetRevisionMarks`, which puts back the exact `ins`/`del` values of each run segment
  (and whose own inverse is the marks it found), so undo and redo are exact; a tracked insertion's
  inverse is the ordinary `DeleteRange`, whose fragment inverse brings the tracked run back. Accept
  and reject themselves remain the app's review commands: this increment records and reverses the
  change, it does not decide it.

Tests: 46 unit (four new: a footnote paragraph addressed and typed into, a paragraph inserted at
the start of a part and removed, a comment created/edited/removed/restored, tracked marks set,
cleared and re-set) and 15 conformance (three new: a comment crosses the relay, its text is edited
by the other peer and it is removed leaving no marker; a footnote story is typed into from both
sides; a tracked insertion and deletion converge with their revisions).

## The sixth increment: accept/reject and comment threads (2026-12-08)

**Resolving a revision is an operation.** `Edit::ResolveRevision { block, revision, accept }` reads
the paragraph's run ranges where `ins` or `del` is `Some(revision)`: accept drops the text a
deletion marked and clears an insertion's mark; reject drops the text an insertion marked and keeps
a deletion. Before anything changes it captures the dropped spans as `TextFragment`s and the markers
it clears, and returns `Edit::RestoreRevision`, whose own inverse resolves the same revision again —
so undo and redo are exact and a replay mints no id. A formatting-only revision is refused
`Unsupported` (tracked formatting is not carried yet), and a revision with no mark in the block is
`Stale`. The edit is scoped to the paragraph, so the relay orders it against typing.
`DocSession::resolve_revision` is the app-side call; the revision index is the position in
`Document::revisions`, the append order every replica shares.

**Replies and threads are operations.** `Edit::InsertReply` adds a comment entry with a `parent`
and its own text story but no markers (a reply shares the root's anchor); its inverse is
`Edit::RemoveComment` with empty anchors. `Edit::RemoveCommentThread` removes the root, every
descendant and the root's markers; its inverse `Edit::InsertCommentThread` restores every entry and
the markers. A single `RemoveComment` on a root with replies is still refused, so the wrong half of
a thread cannot be left behind. `DocSession::add_reply`, `remove_comment` (now reply-aware) and
`remove_comment_thread` are the session-level calls.

Tests: **50 unit** (four new: accept and reject an insertion and a deletion with undo/redo, a stale
revision, a reply and its thread removed and restored) and **17 conformance** (two new: accept/reject
of a tracked insertion and deletion across the relay; a reply and a thread removal converging).

### The shared contract is still absent (measured 2026-12-08)

The §2 half is done; §1 is not, and the reason is measured rather than chosen. `storytold/craft-libs`
`main` at `44c99a2f` has no live-session crate and no `trait Session`: `crates/collab` exists only in
PR #3897, and that crate is the wire contract (base64, crypto, awareness), not the session trait. The
tracking issue is #3235, still open. `seam::Session` therefore stays as it is; when the trait lands it
supersedes the seam, a thin `impl` delegates to the backend, and the document half does not change.

## The seventh increment: the cabinet commit surface and the lease (2026-12-08)

The seam now carries the cabinet's side of a session, so the desktop and web wiring can ask the
session to save instead of reaching into a transport. Three additions, all behind `Session`:

- **A commit is an operation.** `Session::commit(expected)` publishes the room's document and
  answers [`seam::Committed`] `{version, etag}` — the cabinet's file version, not the room's, and
  the etag the next commit is checked against. The room builds the `.docx`; the application never
  sees a serializer, a base64 body or a token. `DocSession::commit` sends the etag the last
  accepted commit returned and keeps the new one; `cabinet_etag()` exposes it for the panel.
- **A stale etag is refused, and the room's file comes back as a copy.** A cabinet that holds a
  version the session did not see answers `409`; `CommitRefusal { code: Conflict, copy: Some(bytes) }`
  carries the room's `.docx` as it stands, so the owner saves a copy and the cabinet's version is
  never overwritten (TASK.md §6, `docs/collab/production.md`). Other answers map to
  `Unauthorized`, `TooLarge`, `Unavailable` and `Refused`; an editor or viewer is refused
  `ReadOnly` before anything is built, by the adapter and again by the room.
- **The lease is part of the seam.** `Session::lease()` names the cabinet session that may write
  and commit and whether this peer belongs to it. A writer of another session is refused
  `RefusalCode::Lease` at join and at submission; an owner of another session takes the document,
  and any other writer waits until the holder has been silent for the lease's TTL (ADR WC-0008).
  `DocSession::lease()` is what the participants panel shows instead of guessing why writing is
  paused.

`MockCabinet` is the test double for the callback: it holds a version, an etag and the bytes it
accepted, and `edited_outside()` simulates a file changed outside the session. `MockRelay` gains
`connect_in(peer, cabinet_session)`, `with_lease_ttl` and `advance(secs)` so the lease is
deterministic in a test. Conformance adds four cases: a commit stores the room's bytes and returns
the cabinet's version and etag (a second commit sends the first etag); a stale etag is `409` with
the room's bytes as a copy and the cabinet untouched; only the owner commits and a viewer is
refused at the seam and at the room; a session that lost the lease can neither write nor commit.
Unit tests add the lease rules (a foreign writer waits for the TTL; an owner of another session
takes the document and the old writer stops).

What is deliberately not here: the web and desktop *wiring* itself — this branch is the adapter,
not the app — and the socket side of the callback, which is the collaboration branch's
`apps/collab-server/src/cabinet.rs`. The UI's participants panel and remote carets have no kittest
test yet; the panel's rows are plain labels and the carets are painted decoration, so the test
belongs with the UI branch and is recorded as an open item rather than claimed here.

## The eighth increment: the lock-free `crdt.*` passthrough (2026-12-08)

The seam now carries RFC-0020's other submission kind, without waiting for `Texts`: the passthrough
is contract-shaped, and only the merge stays the shared layer's.

- **Two methods, no wire type.** `Session::submit_crdt(update: Vec<u8>)` and
  `Session::crdt_updates(since)` carry the shared layer's bytes opaquely. The adapter defines no
  message kind, envelope or encoding; when `Texts` lands it supplies the payload and the merge, and
  the trait is replaced by the shared contract in one `impl`. A viewer is refused `ReadOnly` and a
  writer without the lease `Lease`, the same gates as `submit`.
- **A journal of its own.** CRDT updates are sequenced apart from the edit journal: a text update
  moves `crdt_head`, never `head`, and takes no scope lock, so it is never refused `Stale` and can
  never gate a structural submission. `Join` carries `crdt_version` and `crdt_replay` (the whole
  journal), because idempotence makes replaying everything safe for a reconnect.
- **Client half.** `DocSession::submit_crdt` delegates without applying anything; `DocSession::sync_crdt`
  hands the pending join replay plus the journal tail to the caller and advances `crdt_version`.
  The adapter still owns no CRDT state — that is the point of the seam.
- **Data the test writes.** `MockRelay` exposes `crdt_head`/`crdt_journal_len`. The conformance case
  uses a grow-only set as the shared CRDT: it submits two members after a paragraph's scope lock,
  submits one twice, applies the journal in order, backwards and twice on separate replicas, and
  checks a late joiner's replay and a viewer's refusal produce the same set. 52 unit and 22
  conformance tests pass; clippy `-D warnings`, `fmt --check` and `xtask layers` (19 crates) are
  green on the local fallback.

Deliberately not here: applying updates to the document. That is `Texts` (craft-libs #345/#3235),
and the adapter must not grow a second CRDT to fill the wait.

## The review round: what the first fresh review found (2026-12-08)

The first CodeRabbit round on the head that carries all eleven increments returned eighteen
findings; each was checked against the code, fixed where it held, and covered by a test. The
shapes worth remembering:

- **A whole-table replacement is not one scope.** It carried only `Scope::Shape(table)`, so a
  merge built before a peer's acknowledged typing in one of its cells overwrote that text, and a
  nested table kept its id while its rows changed under an older positional edit. The relay now
  widens the replacement's scopes to every paragraph and every nested table it overwrites and
  records, so the later submission is `Stale` and is rebuilt instead (`replacement_scopes`).
- **The grid walk counted from zero.** A row with `w:gridBefore`, or one that ended before the
  inserted column, put the new cell somewhere other than the column, and the removal could not
  reach it. Column insert and removal now refuse such a table before it changes; a column removal
  also batches its cell and row removals into one `remove_many_in` pass instead of two scans per
  cell under the room lock.
- **Half-restored things.** A revision restore applied its fragments one by one and could fail
  after the first; it now builds the paragraph on a copy and publishes it whole. A thread whose
  start marker was gone removed the stories before discovering it; markers are resolved first.
  A range that would keep one half of a content control is refused rather than duplicated.
- **Identities.** Thread restore validates comment, part and node ids across the whole batch; a
  new comment no longer takes a removed comment's id; `TrackInsert` refused `Gone` hands its text
  back like `InsertText`; a refused CRDT tail keeps the join replay for the next call; the first
  cabinet commit is checked against the etag the room opened at.
- **Depth.** List references, comment anchors and the replacement scopes use the adapter's own
  paragraph walk to `MAX_TABLE_DEPTH`, not `Document::para_paths` (which stops at 16).

Tests: 67 unit and 23 conformance pass; clippy `-D warnings`, `fmt --check` and `xtask layers`
(19 crates) are green on the local fallback.

## What the next increment owes

1. The shared contract supersedes `seam::Session` once craft-libs #3235 lands (measured above); the
   adapter delegates instead of declaring.
2. (delivered in increment 8) The `crdt.*` passthrough; what remains is the merge itself — `Texts`
   supplies the payload and applies the journal, and the seam method bodies become delegation.
3. (delivered in increment 7) The cabinet commit surface and the lease behind the seam. What
   remains is the web/desktop call sites: `DocSession::commit()` on the Commit button and
   `DocSession::lease()` in the panel, plus a kittest test of the participants panel and the
   remote carets on the UI branch.
