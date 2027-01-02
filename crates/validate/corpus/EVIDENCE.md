# Evidence record — wordcraft-validate

One row per (fixture × consumer). An `observed` evidence grade in the checker
traces to a row here. New consumers add rows; a result for one consumer is
never silently promoted to a claim about another.

**Consumer for the original calibration:** Word for the web (Microsoft 365 web
build; exact build/version not exposed by the product UI).
**Dates:** 2026-11-06. **Protocol:** file uploaded, opened, editing attempted
(Edit clicked when the file opened in Reading View); verdicts scored only
after the product's own error latency elapsed; no document was edited or
saved.

**Response tiers observed in this consumer:** (1) blocking "can't be opened
for editing" dialog; (2) generic full error page; (3) yellow "Document
corrupted" banner, view-only, content rendered; (4) Reading View opens, Edit
refused as corrupt; (5) opens in editing mode with content loss; (6) opens
clean. A refusal whose wording cites an unsupported *feature* (e.g. custom
XML elements) is a by-design editing limit of the web consumer, **not**
corruption — the verbatim wording is what distinguishes the two.

## Calibration batch 1 — package / XML / relationship rules

| Fixture | Outcome | Notes |
|---|---|---|
| 00-control | opens clean, editing mode | rich valid control (corrected picture construction) |
| 01-not-zip | refusal, blocking dialog | "Sorry, this document can't be opened for editing." |
| 02-dup-entry | refusal, blocking dialog | same wording |
| 03-case-collision | refusal, blocking dialog | same wording |
| 04-no-content-types | refusal, full error page | generic service error page |
| 05-no-main | refusal, full error page | generic service error page |
| 06-ct-undeclared | tier 3: corruption banner, view-only | content fully rendered |
| 07-ct-main-type | refusal, full error page | generic service error page |
| 08-xml-malformed-main | refusal, blocking dialog | as 01 |
| 09-xml-malformed-unused | opens clean, editing mode | malformed unreferenced part ignored entirely |
| 10-xml-undeclared-prefix | refusal, blocking dialog | as 01 |
| 11-rel-dup-id | tier 4: Reading View, Edit refused | "Sorry, Word can't edit this document because it appears to be corrupt." |
| 12-rel-dangling | tier 5: opens in editing mode, content loss | referenced picture shows "Unable to load: picture"; rest intact |
| 13-rel-typed | tier 4: Reading View, Edit refused | header missing in view; corrupt wording on Edit |

## Calibration batch 2 — id / reference / structure / media rules

| Fixture | Outcome | Notes |
|---|---|---|
| 14-comment-dup | tier 4: Edit refused ("can't be opened for editing") | **contradicts ECMA-376 §17.13.4.2 tolerance text**; severity restored to Error on this observation |
| 15-comment-ref | tier 3: corruption banner, view-only | comment silently absent |
| 16-docpr-dup | opens clean | both pictures render; **conflicts with desktop field reports** — shape-dependent; graded Warning with both observations on record |
| 17-bookmark-dup | opens clean | both bookmark icons shown |
| 18-revision-dup | opens clean | both insertions render as tracked changes |
| 19-note-ref | tier 5: opens, silent content loss | phantom footnote: mark renders, footnote pane shows "1 / 1" with an empty body |
| 20-header-ref | refusal, blocking dialog | "can't be opened for editing" |
| 21-style-ref | opens clean | fallback styling, no complaint |
| 22-fld-unbalanced | tier 4: Edit refused | "Sorry, there was a problem and we can't open this document. If this happens again, try opening the document in Microsoft Word." **contradicts §17.16.18 graceful-degradation text**; Error restored |
| 23-tc-no-p | opens clean | cell present in structure, nothing visible; spec basis stands, web tolerance recorded |
| 24-deltext | opens clean | text renders as a tracked deletion anyway (lenient recovery) |
| 25-move-unpaired | opens clean, semantic loss | text demoted to plain text; move semantics silently dropped |
| 26-media-magic | tier 5: opens, content loss | The drawing references a JPEG signature stub in a part declared as PNG. The picture does not render. |

## XML-DOCTYPE — isolated part probes, 2026-11-22–23

Experiment A and the per-part series for PR #5875 used original synthetic DOCX
fixtures. The per-part series added one declaration to one member of a shared
control. The fixture names below refer to those probes. The local per-part
manifest records the original series' package hashes and changed members.
Desktop outcomes describe the open attempt. Web outcomes distinguish an open
refusal, an editing refusal, and view mode with a corruption banner.

| Fixture (unused entity) | Target role | Consumer | Mode and outcome |
| --- | --- | --- | --- |
| `doctype-main-document.docx` | Main document | Word for the web | Browser open refused |
| `doctype-header.docx` | Header | Word for the web | Editing refused |
| `doctype-footer.docx` | Footer | Word for the web | Editing refused |
| `doctype-footnotes.docx` | Footnotes | Word for the web | Editing refused |
| `doctype-endnotes.docx` | Endnotes | Word for the web | Editing refused |
| `doctype-comments.docx` | Comments | Word for the web | Editing refused |
| `doctype-glossary.docx` | Glossary document | Word for the web | Editing refused |
| `doctype-settings.docx` | Settings | Word for the web | Editing refused |
| `doctype-styles.docx` | Styles | Word for the web | Editing refused |
| `doctype-numbering.docx` | Numbering | Word for Windows | Desktop open failed as corrupted |
| `doctype-numbering.docx` | Numbering | Word for the web | Opened cleanly |
| `doctype-font-table.docx` | Font table | Word for the web | Editing refused |
| `doctype-theme.docx` | Theme | Word for the web | Editing refused |
| `doctype-chart.docx` | Chart | Word for the web | View-only with corruption banner |
| `doctype-custom-xml.docx` | Custom XML item | Word for the web | View-only with corruption banner |
| `doctype-core-properties.docx` | Package core properties | Word for the web | Editing refused |

Word for Mac also prompted for recovery on the footnotes, endnotes, comments,
glossary, settings, styles, numbering, font table, theme, custom XML item and
core-properties probes. Its timeouts on the main document, header, footer and
chart are corroborating context for the web outcomes. In Experiment A, web
open was refused for `dtd-inert.docx` (unused entity), `dtd-used.docx`
(referenced entity), and `dtd-external.docx` (external-subset declaration),
each with the declaration in the main document. The web controls opened.

| Fixture | Relationships role | Consumer | Mode and outcome |
| --- | --- | --- | --- |
| `doctype-document-rels.docx` | Main document, unused entity | Word for Mac | Desktop recovery prompt |
| `doctype-document-rels.docx` | Main document, unused entity | Word for Windows | Desktop open failed as corrupted |
| `doctype-document-rels.docx` | Main document, unused entity | Word for the web | Browser open refused |
| `dtd-attlist.docx` | Main document, ATTLIST | Word for Mac | Desktop recovery prompt |
| `dtd-attlist.docx` | Main document, ATTLIST | Word for the web | Opened cleanly |
| `doctype-pkg-rels.docx` | Package, unused entity | Word for Windows | Desktop open failed |
| `doctype-pkg-rels.docx` | Package, unused entity | Word for the web | Browser open refused |
| `doctype-pkg-rels.docx` | Package, unused entity | Word for Mac | Desktop recovery prompt |
| `doctype-pkg-rels-attlist.docx` | Package, ATTLIST | Word for Windows | Desktop open failed |
| `doctype-pkg-rels-attlist.docx` | Package, ATTLIST | Word for the web | Browser open refused |
| `doctype-pkg-rels-attlist.docx` | Package, ATTLIST | Word for Mac | Desktop recovery prompt |
| `doctype-chart-rels.docx` | Chart, unused entity | Word for Windows | Desktop open failed |
| `doctype-chart-rels.docx` | Chart, unused entity | Word for the web | Browser open refused |
| `doctype-chart-rels-attlist.docx` | Chart, ATTLIST | Word for Windows | Desktop open failed |
| `doctype-chart-rels-attlist.docx` | Chart, ATTLIST | Word for the web | Browser open refused |
| `doctype-chart-rels-attlist.docx` | Chart, ATTLIST | Word for Mac | Desktop recovery prompt |
| `doctype-item-rels.docx` | Custom XML item, unused entity | Word for Windows | Desktop open failed |
| `doctype-item-rels.docx` | Custom XML item, unused entity | Word for the web | Opened in view mode |
| `doctype-item-rels.docx` | Custom XML item, unused entity | Word for Mac | Desktop recovery prompt |
| `doctype-item-rels-attlist.docx` | Custom XML item, ATTLIST | Word for Windows | Desktop open failed |
| `doctype-item-rels-attlist.docx` | Custom XML item, ATTLIST | Word for the web | Opened in view mode |
| `doctype-item-rels-attlist.docx` | Custom XML item, ATTLIST | Word for Mac | Desktop recovery prompt |
| `doctype-footnotes-rels.docx` | Footnotes, unused entity | Word for Mac | Opened cleanly, both controls clean |
| `doctype-footnotes-rels.docx` | Footnotes, unused entity | Word for Windows | Opened |
| `doctype-footnotes-rels.docx` | Footnotes, unused entity | Word for the web | Opened cleanly |
| `doctype-footnotes-rels-attlist.docx` | Footnotes, ATTLIST | Word for Mac | Opened cleanly, both controls clean |
| `doctype-footnotes-rels-attlist.docx` | Footnotes, ATTLIST | Word for Windows | Opened |
| `doctype-footnotes-rels-attlist.docx` | Footnotes, ATTLIST | Word for the web | Opened in view mode with content rendered |

The ATTLIST main-relationships probe supplies an external hyperlink's omitted
target mode. The ATTLIST footnotes probe supplies a default on an image
relationship. The footnotes observations apply to the reported open modes.
The same validator Warning can accompany a Pass for the unused entity or
Incomplete for the ATTLIST when relationship declaration coverage is lost.

## XML-DOCTYPE — closure part probes, 2026-11-24

The closure series used 15 probe/control pairs from 12 distinct files in the
49,996-file local corpus. The four diagram pairs shared a control source.
Each control was a byte-for-byte copy of its source. Each probe inserted one
DOCTYPE into one part's original prolog. All other member payloads were
unchanged. The table records the SHA-256 of each source filename from the
local manifest. The corpus documents and their contents are held locally.

Word for Mac and Word for Windows opened all matched controls. Word for the web
opened the other 14 controls cleanly. It refused to edit both the altChunk
probe and its untouched control, so that pair provides no evidence of the
declaration's effect on the web. Both desktop consumers opened that probe.

| Target part (role) | Declaration form | Word for Mac | Word for Windows | Word for the web | Corpus filename SHA-256 |
| --- | --- | --- | --- | --- | --- |
| `word/stylesWithEffects.xml` | Unused internal entity | Desktop recovery prompt | Desktop open failed | View-only | `d10b3a2380bc9a056d31725280507888b69d7e14ed029424631447aedfb73c3e` |
| `word/diagrams/data1.xml` | Unused internal entity | Desktop hang (timed out) | Desktop open failed | View-only | `0db00346e9d6efe7e1b11f25ef5ea6001e0716f396cf72fbe3df58b974dc69cb` |
| `word/diagrams/layout1.xml` | Unused internal entity | Opened cleanly | Opened | Opened cleanly | `0db00346e9d6efe7e1b11f25ef5ea6001e0716f396cf72fbe3df58b974dc69cb` |
| `word/diagrams/colors1.xml` | Unused internal entity | Opened cleanly | Opened | Opened cleanly | `0db00346e9d6efe7e1b11f25ef5ea6001e0716f396cf72fbe3df58b974dc69cb` |
| `word/diagrams/quickStyle1.xml` | Unused internal entity | Opened cleanly | Opened | Opened cleanly | `0db00346e9d6efe7e1b11f25ef5ea6001e0716f396cf72fbe3df58b974dc69cb` |
| `word/commentsExtended.xml` | Unused internal entity | Desktop recovery prompt | Desktop open failed | Browser refused | `1c13d58054583c8aa24e05db93abbf54b01d2d9a624797c9eb4317e2a5f9eb56` |
| `word/commentsIds.xml` | Unused internal entity | Opened cleanly | Opened | Browser refused | `9e8fd4c9f6bcb8cffd8ae593098268a7bb8aeedafb7ba8f5a5e9efad6b2ae574` |
| `word/people.xml` | Unused internal entity | Desktop recovery prompt | Desktop open failed | Browser refused | `3eda8a9d24ed09b53b31e8f8a1390ecd6ffff87628093f114f25d5688b64d7c3` |
| `docMetadata/LabelInfo.xml` | Unused internal entity | Desktop hang (timed out) | Desktop open failed | Opened cleanly | `3665d206e148c5b45352ae62870eb07151dfba988578a072b6c154f1cdea17ea` |
| `word/webextensions/webextension1.xml` | Unused internal entity | Desktop hang (timed out) | Desktop open failed | Browser refused | `5a250435b731686a6850116d55b84995b222947ccc5adaa14cd3ee46b569be19` |
| `word/_rels/header1.xml.rels` | Unused internal entity | Desktop recovery prompt | Desktop open failed | Browser refused | `742b205a0d7aa658f611d85a395c49244cf926033c53b1ab4cd525b27e07e340` |
| `word/_rels/footer1.xml.rels` | Unused internal entity | Desktop recovery prompt | Desktop open failed | Browser refused | `444c82ee5b46d16c7e4835324c679458019721443c7fd854670657615fee9a23` |
| `word/_rels/endnotes.xml.rels` | Unused internal entity | Desktop recovery prompt | Desktop open failed | Browser refused | `2b0d2998a24b1a4be18f0dbcdf2691804fba690482ab2805842f499e4a808dca` |
| `word/_rels/comments.xml.rels` | Unused internal entity | Desktop recovery prompt | Desktop open failed | Browser refused | `c4e7717e8763b602bd4f11c94c90bc3b767190721088b5180cc4c6c3933a7234` |
| `chunk.xhtml` | External PUBLIC, no internal subset | Opened cleanly | Opened | Not judgeable (editing refusal identical to control) | `c72659d7fc86d286be958445cc6c950c5b8dff24541670eb122d7400691631d5` |

Eleven of the closure probes had an adverse outcome on at least one consumer.
The other four were tolerated by the consumers able to judge them. Together
the original and closure series cover 40 part-role and declaration-form
combinations, 34 adverse and six tolerated.

The closure regression fixtures in `tests/it/validate.rs` are original,
repository-licensed packages generated by the shared `Doc` test builder.
Their diagram entity, diagram ATTLIST control, and XHTML altChunk external
identifier use synthetic XML derived from the observed declaration forms.

## XML-DOCTYPE — declaration-form probes, 2026-11-24

The forms series added one declaration to each matched control. All 16
controls opened cleanly on Word for Mac, Word for Windows, and Word for the
web. Windows results are from run `verdicts2-run-20261124-171011` and web
results are from the 2026-11-24 run.

| Target role | Declaration form | Word for Mac | Word for Windows | Word for the web |
| --- | --- | --- | --- | --- |
| Main document | ATTLIST | Desktop hang (timed out) | Desktop open failed | Browser refused |
| Styles | ATTLIST | Desktop recovery prompt | Desktop open failed | Browser refused |
| Styles | External SYSTEM | Desktop recovery prompt | Desktop open failed | Browser refused |
| Settings | ATTLIST | Desktop recovery prompt | Desktop open failed | Browser refused |
| Settings | External SYSTEM | Desktop recovery prompt | Desktop open failed | Browser refused |
| Styles with effects | ATTLIST | Desktop recovery prompt | Desktop open failed | View-only with corruption banner |
| Styles with effects | External SYSTEM | Desktop recovery prompt | Desktop open failed | Opened cleanly |
| Font table | ATTLIST | Desktop recovery prompt | Desktop open failed | Browser refused |
| Font table | External SYSTEM | Desktop recovery prompt | Desktop open failed | Browser refused |
| Theme | ATTLIST | Desktop recovery prompt | Desktop open failed | Browser refused |
| Theme | External SYSTEM | Desktop recovery prompt | Desktop open failed | Browser refused |
| Numbering | ATTLIST | Desktop recovery prompt | Desktop open failed | Opened cleanly |
| Numbering | External SYSTEM | Desktop recovery prompt | Desktop open failed | Opened cleanly |
| Diagram layout | ATTLIST | Opened cleanly | Opened | Opened cleanly |
| Diagram colors | ATTLIST | Opened cleanly | Opened | Opened cleanly |
| Diagram quickStyle | ATTLIST | Opened cleanly | Opened | Opened cleanly |

Thirteen probes had an adverse outcome on at least one consumer. The three
diagram ATTLIST probes were tolerated by all three. Across the three series,
56 combinations were probed, 47 adverse and 9 tolerated. The document
relationships cell in this matrix covers the internal entity form. The
historical `dtd-attlist.docx` entries above do not establish a separate
document relationships ATTLIST cell in this matrix.

All unmeasured part-role and declaration-form combinations are reported as
Warning with ByConstruction evidence as an expedient interim pending the
measurements tracked in issue #7735.

The external diagram regression fixture in `tests/it/validate.rs` is an
original, repository-licensed package generated by the shared `Doc` test
builder with synthetic XML for an unmeasured external identifier. The evidence
boundary tests in the same file use original, repository-licensed packages
generated by that builder with synthetic entity, ATTLIST and external
declarations for document and relationships roles.

## XML-DOCTYPE — issue #7735 follow-up batches, 2026-11-28

Five follow-up probe batches measured the remaining interim declaration forms
and external `PUBLIC` forms on Word for Windows and Word for the web (one-factor
probes: each probe differs from its matched control only by the DOCTYPE injected
into one part; every control opened clean on both consumers). Batches 1, 2a, and
2b probed an internal subset containing only an `ATTLIST` declaration for the
part's root and an external `SYSTEM` identifier with no internal subset; batch 3
probed one-factor external `PUBLIC` rewrites of all 24 promoted External cells;
and batch 4 probed one-factor external `PUBLIC` declarations on the seven
originally shipped adverse part roles. Under the union rule, refusal or
corruption-banner degradation on at least one tested modern consumer establishes
an adverse cell (`Error` with `Observed` evidence). Word for Mac legs for these
five batches remain owed (machine offline until 2026-11-29).

### Batch 1 — entity-probed part roles (issue #7735, comment 7243358292)

One-factor synthetic probes built on a single package carrying all nine target
parts. All 18 probes were adverse on both consumers.

| Target role | Declaration form | Word for Windows | Word for the web | Word for Mac | Record |
| --- | --- | --- | --- | --- | --- |
| Header | ATTLIST | Desktop open refused (`0x800A1401`) | Editing refused outright | Owed | #7735 comment 7243358292 |
| Header | External SYSTEM | Desktop open refused (`0x800A1401`) | Editing refused outright | Owed | #7735 comment 7243358292 |
| Footer | ATTLIST | Desktop open refused (`0x800A1401`) | Editing refused outright | Owed | #7735 comment 7243358292 |
| Footer | External SYSTEM | Desktop open refused (`0x800A1401`) | Editing refused outright | Owed | #7735 comment 7243358292 |
| Footnotes | ATTLIST | Desktop open refused (`0x800A16A0`) | Editing refused outright | Owed | #7735 comment 7243358292 |
| Footnotes | External SYSTEM | Desktop open refused (`0x800A16A0`) | Editing refused outright | Owed | #7735 comment 7243358292 |
| Endnotes | ATTLIST | Desktop open refused (`0x800A16A0`) | Editing refused outright | Owed | #7735 comment 7243358292 |
| Endnotes | External SYSTEM | Desktop open refused (`0x800A16A0`) | Editing refused outright | Owed | #7735 comment 7243358292 |
| Comments | ATTLIST | Desktop open refused (`0x800A16A0`) | Editing refused outright | Owed | #7735 comment 7243358292 |
| Comments | External SYSTEM | Desktop open refused (`0x800A16A0`) | Editing refused outright | Owed | #7735 comment 7243358292 |
| Glossary document | ATTLIST | Desktop open refused (`0x800A16A0`) | Editing refused outright | Owed | #7735 comment 7243358292 |
| Glossary document | External SYSTEM | Desktop open refused (`0x800A16A0`) | Editing refused outright | Owed | #7735 comment 7243358292 |
| Chart | ATTLIST | Desktop open refused (`0x800A1401`) | Read-only view with "Document corrupted" banner | Owed | #7735 comment 7243358292 |
| Chart | External SYSTEM | Desktop open refused (`0x800A1401`) | Read-only view with "Document corrupted" banner | Owed | #7735 comment 7243358292 |
| Custom XML item | ATTLIST | Desktop open refused (`0x800A16A0`) | Read-only view with "Document corrupted" banner | Owed | #7735 comment 7243358292 |
| Custom XML item | External SYSTEM | Desktop open refused (`0x800A16A0`) | Read-only view with "Document corrupted" banner | Owed | #7735 comment 7243358292 |
| Package core properties | ATTLIST | Desktop open refused (`0x800A16A0`) | Editing refused outright | Owed | #7735 comment 7243358292 |
| Package core properties | External SYSTEM | Desktop open refused (`0x800A16A0`) | Editing refused outright | Owed | #7735 comment 7243358292 |

### Batch 2a — closure parts, labels/web-extension, and relationships parts (issue #7735, comment 7245685323)

One-factor synthetic probes on the diagramless extension of the batch-1 base.
All 23 probes were refused for editing on Word for the web (adverse under the
union rule, including the cells Windows tolerated).

| Target role | Declaration form | Word for Windows | Word for the web | Word for Mac | Record |
| --- | --- | --- | --- | --- | --- |
| Comments extended (`commentsExtended`) | ATTLIST | Desktop open refused (`0x800A16A0`/`0x800A1401` family) | Editing refused ("appears to be corrupt" after Viewing) | Owed | #7735 comment 7245685323 |
| Comments extended (`commentsExtended`) | External SYSTEM | Desktop open refused (`0x800A16A0`/`0x800A1401` family) | Editing refused ("appears to be corrupt" after Viewing) | Owed | #7735 comment 7245685323 |
| Comments IDs (`commentsIds`) | ATTLIST | Desktop open refused (`0x800A16A0`/`0x800A1401` family) | Editing refused ("appears to be corrupt" after Viewing) | Owed | #7735 comment 7245685323 |
| Comments IDs (`commentsIds`) | External SYSTEM | Desktop open refused (`0x800A16A0`/`0x800A1401` family) | Editing refused ("appears to be corrupt" after Viewing) | Owed | #7735 comment 7245685323 |
| People (`people`) | ATTLIST | Desktop open refused (`0x800A16A0`/`0x800A1401` family) | Editing refused ("appears to be corrupt" after Viewing) | Owed | #7735 comment 7245685323 |
| People (`people`) | External SYSTEM | Desktop open refused (`0x800A16A0`/`0x800A1401` family) | Editing refused ("appears to be corrupt" after Viewing) | Owed | #7735 comment 7245685323 |
| Classification labels (`LabelInfo`) | ATTLIST | Opened (tolerated) | Read-only Viewing with "Document corrupted" banner | Owed | #7735 comment 7245685323 |
| Classification labels (`LabelInfo`) | External SYSTEM | Opened (tolerated) | Read-only Viewing with "Document corrupted" banner | Owed | #7735 comment 7245685323 |
| Web extension (`webextension`) | ATTLIST | Opened (tolerated) | Read-only Viewing with "Document corrupted" banner | Owed | #7735 comment 7245685323 |
| Web extension (`webextension`) | External SYSTEM | Opened (tolerated) | Read-only Viewing with "Document corrupted" banner | Owed | #7735 comment 7245685323 |
| Header relationships | ATTLIST | Opened (tolerated) | Editing refused ("appears to be corrupt" after Viewing) | Owed | #7735 comment 7245685323 |
| Header relationships | External SYSTEM | Opened (tolerated) | Editing refused ("appears to be corrupt" after Viewing) | Owed | #7735 comment 7245685323 |
| Footer relationships | ATTLIST | Opened (tolerated) | Editing refused ("appears to be corrupt" after Viewing) | Owed | #7735 comment 7245685323 |
| Footer relationships | External SYSTEM | Opened (tolerated) | Editing refused ("appears to be corrupt" after Viewing) | Owed | #7735 comment 7245685323 |
| Endnotes relationships | ATTLIST | Opened (tolerated) | Editing refused ("appears to be corrupt" after Viewing) | Owed | #7735 comment 7245685323 |
| Endnotes relationships | External SYSTEM | Opened (tolerated) | Editing refused ("appears to be corrupt" after Viewing) | Owed | #7735 comment 7245685323 |
| Comments relationships | ATTLIST | Opened (tolerated) | Editing refused ("appears to be corrupt" after Viewing) | Owed | #7735 comment 7245685323 |
| Comments relationships | External SYSTEM | Opened (tolerated) | Editing refused ("appears to be corrupt" after Viewing) | Owed | #7735 comment 7245685323 |
| Package relationships (`_rels/.rels`) | External SYSTEM | Desktop open refused | Opening refused outright, nothing rendered | Owed | #7735 comment 7245685323 |
| Main-document relationships | External SYSTEM | Desktop open refused | Opening refused outright, nothing rendered | Owed | #7735 comment 7245685323 |
| Custom XML item relationships | External SYSTEM | Desktop open refused | Editing refused ("appears to be corrupt" after Viewing) | Owed | #7735 comment 7245685323 |
| Chart relationships | External SYSTEM | Opened (tolerated) | Editing refused ("appears to be corrupt" after Viewing) | Owed | #7735 comment 7245685323 |
| Footnotes relationships | External SYSTEM | Opened (tolerated) | Editing refused ("appears to be corrupt" after Viewing) | Owed | #7735 comment 7245685323 |

### Batch 2b — diagram parts (issue #7735, comment 7246172147)

One-factor injections into a real corpus document with native diagram parts
(synthetic diagram controls failed as sentinel `0x800A1401`). Diagram data is
adverse in both forms; the three diagram definition parts tolerate the external
`SYSTEM` form on both tested consumers and remain `Warning`/`ByConstruction`.
Their external `PUBLIC` forms are unmeasured and likewise remain
`Warning`/`ByConstruction` under the general unmeasured rule (the same grade,
on an interim basis rather than a measurement).

| Target role | Declaration form | Word for Windows | Word for the web | Word for Mac | Record |
| --- | --- | --- | --- | --- | --- |
| Diagram data | ATTLIST | Desktop open refused (`0x800A1401`) | Read-only Viewing with "Document corrupted" banner | Owed | #7735 comment 7246172147 |
| Diagram data | External SYSTEM | Desktop open refused (`0x800A1401`) | Read-only Viewing with "Document corrupted" banner | Owed | #7735 comment 7246172147 |
| Diagram layout | External SYSTEM | Opened (tolerated) | Opened clean in Editing | Owed | #7735 comment 7246172147 |
| Diagram colors | External SYSTEM | Opened (tolerated) | Opened clean in Editing | Owed | #7735 comment 7246172147 |
| Diagram quickStyle | External SYSTEM | Opened (tolerated) | Opened clean in Editing | Owed | #7735 comment 7246172147 |

### Batch 3 — External PUBLIC forms of the promoted External cells (issue #7735, comment 7249008262)

24 one-factor rewrites of the batch 1, 2a, and 2b External SYSTEM probes (only
the DOCTYPE declaration changed, to an external `PUBLIC` identifier with no
internal subset). Both the Windows Word control and the Word for the web
control opened clean in Editing. For 22 of the 24 cells, `PUBLIC` behaves like
`SYSTEM` and is refused by at least one consumer, so those promotions stand for
both external syntaxes. Two part roles diverge: **classification labels**
(`LabelInfo`) and **web extension** (`webextension`) are adverse under external
`SYSTEM` (refused on Word for the web) but **tolerated under external `PUBLIC`
by both consumers** (Windows opened; Word for the web opened clean in Editing).
External grading for those two roles is therefore scoped to `SYSTEM` syntax,
while their `PUBLIC` form retains `Warning`/`ByConstruction`.

| Target role | Declaration form | Word for Windows | Word for the web | Word for Mac | Record |
| --- | --- | --- | --- | --- | --- |
| Header | External PUBLIC | Desktop open refused (`0x800A1401`/`0x800A16A0`) | Adverse (behaves like External SYSTEM) | Owed | #7735 batch-3 measurement (2026-11-28, comment 7249008262) |
| Footer | External PUBLIC | Desktop open refused (`0x800A1401`/`0x800A16A0`) | Adverse (behaves like External SYSTEM) | Owed | #7735 batch-3 measurement (2026-11-28, comment 7249008262) |
| Footnotes | External PUBLIC | Desktop open refused (`0x800A1401`/`0x800A16A0`) | Adverse (behaves like External SYSTEM) | Owed | #7735 batch-3 measurement (2026-11-28, comment 7249008262) |
| Endnotes | External PUBLIC | Desktop open refused (`0x800A1401`/`0x800A16A0`) | Adverse (behaves like External SYSTEM) | Owed | #7735 batch-3 measurement (2026-11-28, comment 7249008262) |
| Comments | External PUBLIC | Desktop open refused (`0x800A1401`/`0x800A16A0`) | Adverse (behaves like External SYSTEM) | Owed | #7735 batch-3 measurement (2026-11-28, comment 7249008262) |
| Glossary document | External PUBLIC | Desktop open refused (`0x800A1401`/`0x800A16A0`) | Adverse (behaves like External SYSTEM) | Owed | #7735 batch-3 measurement (2026-11-28, comment 7249008262) |
| Chart | External PUBLIC | Desktop open refused (`0x800A1401`/`0x800A16A0`) | Adverse (behaves like External SYSTEM) | Owed | #7735 batch-3 measurement (2026-11-28, comment 7249008262) |
| Custom XML item | External PUBLIC | Desktop open refused (`0x800A1401`/`0x800A16A0`) | Adverse (behaves like External SYSTEM) | Owed | #7735 batch-3 measurement (2026-11-28, comment 7249008262) |
| Package core properties | External PUBLIC | Desktop open refused (`0x800A1401`/`0x800A16A0`) | Adverse (behaves like External SYSTEM) | Owed | #7735 batch-3 measurement (2026-11-28, comment 7249008262) |
| Comments extended (`commentsExtended`) | External PUBLIC | Desktop open refused (`0x800A1401`/`0x800A16A0`) | Adverse (behaves like External SYSTEM) | Owed | #7735 batch-3 measurement (2026-11-28, comment 7249008262) |
| Comments IDs (`commentsIds`) | External PUBLIC | Desktop open refused (`0x800A1401`/`0x800A16A0`) | Adverse (behaves like External SYSTEM) | Owed | #7735 batch-3 measurement (2026-11-28, comment 7249008262) |
| People (`people`) | External PUBLIC | Desktop open refused (`0x800A1401`/`0x800A16A0`) | Adverse (behaves like External SYSTEM) | Owed | #7735 batch-3 measurement (2026-11-28, comment 7249008262) |
| Diagram data | External PUBLIC | Desktop open refused (`0x800A1401`/`0x800A16A0`) | Adverse (behaves like External SYSTEM) | Owed | #7735 batch-3 measurement (2026-11-28, comment 7249008262) |
| Classification labels (`LabelInfo`) | External PUBLIC | Opened (tolerated) | Opened clean in Editing | Owed | #7735 batch-3 measurement (2026-11-28, comment 7249008262) |
| Web extension (`webextension`) | External PUBLIC | Opened (tolerated) | Opened clean in Editing | Owed | #7735 batch-3 measurement (2026-11-28, comment 7249008262) |
| Header relationships | External PUBLIC | Opened (tolerated, as in batch 2a) | Editing refused as corrupt | Owed | #7735 batch-3 measurement (2026-11-28, comment 7249008262) |
| Footer relationships | External PUBLIC | Opened (tolerated, as in batch 2a) | Editing refused as corrupt | Owed | #7735 batch-3 measurement (2026-11-28, comment 7249008262) |
| Endnotes relationships | External PUBLIC | Opened (tolerated, as in batch 2a) | Editing refused as corrupt | Owed | #7735 batch-3 measurement (2026-11-28, comment 7249008262) |
| Comments relationships | External PUBLIC | Opened (tolerated, as in batch 2a) | Editing refused as corrupt | Owed | #7735 batch-3 measurement (2026-11-28, comment 7249008262) |
| Package relationships (`_rels/.rels`) | External PUBLIC | Behaves like External SYSTEM (refused in batch 2a) | Opening refused outright | Owed | #7735 batch-3 measurement (2026-11-28, comment 7249008262) |
| Main-document relationships | External PUBLIC | Behaves like External SYSTEM (refused in batch 2a) | Opening refused outright | Owed | #7735 batch-3 measurement (2026-11-28, comment 7249008262) |
| Custom XML item relationships | External PUBLIC | Behaves like External SYSTEM (refused in batch 2a) | Editing refused as corrupt | Owed | #7735 batch-3 measurement (2026-11-28, comment 7249008262) |
| Chart relationships | External PUBLIC | Behaves like External SYSTEM (tolerated in batch 2a) | Editing refused as corrupt | Owed | #7735 batch-3 measurement (2026-11-28, comment 7249008262) |
| Footnotes relationships | External PUBLIC | Behaves like External SYSTEM (tolerated in batch 2a) | Editing refused as corrupt | Owed | #7735 batch-3 measurement (2026-11-28, comment 7249008262) |

The seven originally shipped adverse part roles (main document, `styles`,
`stylesWithEffects`, `settings`, `fontTable`, `theme`, and `numbering`) were
probed in the earlier series with external `SYSTEM` identifiers rather than in
batch 3; their external `PUBLIC` forms were subsequently measured in batch 4
below.

### Batch 4 — External PUBLIC forms of the seven originally shipped adverse part roles (issue #7735, comment 7249197897)

Seven one-factor-audited probes adding an external `PUBLIC` DOCTYPE to exactly
one originally shipped adverse part role (main document, `styles`,
`stylesWithEffects`, `settings`, `fontTable`, `theme`, `numbering`), measured
on Word for Windows and Word for the web with valid controls on both consumers.
Windows refused all seven probes; Word for the web refused six of seven (five
outright and `stylesWithEffects` as read-only Viewing with the "Document
corrupted" banner). `numbering` opened clean in Editing on Word for the web,
but Windows refuses it (`0x800A16A0`), so it is adverse under the union rule.
All seven shipped roles are therefore adverse for external `PUBLIC` on at least
one consumer, matching the shipped grading with no code change.

| Target role | Declaration form | Word for Windows | Word for the web | Word for Mac | Record |
| --- | --- | --- | --- | --- | --- |
| Main document | External PUBLIC | Desktop open refused (`0x800A1401`) | Refused outright | Owed | #7735 batch-4 measurement (2026-11-28, comment 7249197897) |
| Styles | External PUBLIC | Desktop open refused (`0x800A16A0`) | Refused outright | Owed | #7735 batch-4 measurement (2026-11-28, comment 7249197897) |
| Styles with effects | External PUBLIC | Desktop open refused (`0x800A16A0`) | Read-only Viewing with "Document corrupted" banner | Owed | #7735 batch-4 measurement (2026-11-28, comment 7249197897) |
| Settings | External PUBLIC | Desktop open refused (`0x800A16A0`) | Refused outright | Owed | #7735 batch-4 measurement (2026-11-28, comment 7249197897) |
| Font table | External PUBLIC | Desktop open refused (`0x800A16A0`) | Refused outright | Owed | #7735 batch-4 measurement (2026-11-28, comment 7249197897) |
| Theme | External PUBLIC | Desktop open refused (`0x800A16A0`) | Refused outright | Owed | #7735 batch-4 measurement (2026-11-28, comment 7249197897) |
| Numbering | External PUBLIC | Desktop open refused (`0x800A16A0`) | Opened clean in Editing | Owed | #7735 batch-4 measurement (2026-11-28, comment 7249197897) |

Across the isolated, closure, forms, and #7735 follow-up series (batches 1–4),
133 part-role and declaration-form combinations have been probed (102 from the
earlier series and batches 1–2b, plus 24 External PUBLIC variants in batch 3
and 7 External PUBLIC variants in batch 4):
119 adverse (`Error` with `Observed` evidence) and 14 tolerated (`Warning` with
`ByConstruction` evidence: 9 from the earlier series — 8 with three judgeable
consumer tolerances and the XHTML `altChunk` external cell tolerated on Windows
and Mac with the Word for the web leg not judgeable — plus the three diagram
definition external `SYSTEM` cells from batch 2b and the two classification
labels / web extension external `PUBLIC` cells from batch 3, all tolerated on
Windows and Word for the web with Mac legs still owed).
Package, chart, and custom XML item relationships in the ATTLIST form were
already measured adverse in the 2026-11-22–23 isolated series; footnotes
relationships in the internal entity and ATTLIST forms remain tolerated from
that series. Main-document relationships in the ATTLIST form were not probed
in batch 2a and remain outside the adverse matrix. All unmeasured part-role
and declaration-form combinations (including main-document relationships in the
ATTLIST form, the three diagram definition roles in external `PUBLIC` form, the
`Other` declaration form, unprobed relationships owners, and part roles outside
the probed set) continue to report `Warning` with `ByConstruction` evidence as
an expedient interim pending issue #7735.

The #7735 grading regression fixtures in `tests/it/validate.rs` are original,
repository-licensed packages generated by the shared `Doc` test builder with
synthetic ATTLIST, external `SYSTEM`, external `PUBLIC`, and bare DOCTYPE
declarations.

## XML-DOCTYPE — issue #10832-C (`EntityThenParameterEntity`, 2026-12-29)

Six fixtures exercising a general entity with `]]>` replacement text referenced
in element content were measured as written on both desktop Word platforms with
clean session controls (`control.docx`, SHA-256
`d034de10de665f75e281c7ac9394086ee9629ecc50c6eb933bbf92429ab2d012`):

- **Word for Mac (`WO-2026-GATING-mac`):** Word for Mac `16.118.1 (26121929)`,
  2026-12-29, witnessed AX observer (`observe_gate.applescript`); refusals and
  declined repair offers repeated after fresh restarts.
- **Word for Windows (`WO-2026-10832C-win`):** Word for Windows (M365 Current
  Channel) `16.0.20625.20254`, 2026-12-29, `word-com-probe2.ps1`
  (`Documents.OpenNoRepairDialog`, byte copies SHA-256 verified against the Mac
  manifest).

| Fixture | Target part & DOCTYPE shape | Word for Mac (`WO-2026-GATING-mac`) | Word for Windows (`WO-2026-10832C-win`) | Fixture SHA-256 |
| --- | --- | --- | --- | --- |
| `10832-s1a-header.docx` | Unlinked `word/header1.xml`, `[G]` | Opens clean | Opened | `3c33dad5b35d2b101db6e9d508785463f76203823760a8c1797fbd30438db122` |
| `10832-s1a-orphan.docx` | Orphan `word/orphan.xml`, `[G]` | Opens clean | Opened | `6a279f1164db6a36073c5cb717c4c9ba89bf643f2cc4c645b8d8c1b3eded1650` |
| `10832-s1b-diagram.docx` | Linked `word/diagrams/layout1.xml`, `[G]` | Opens clean | Opened | `1b1ad37377bcd644d3a4870d4d1691f4e0dd0890156b2c99f8c872dfd912f22c` |
| `10832-s2a-customxml.docx` | Linked `customXml/item1.xml`, `[G P]` | Offers repair — declined (x2) | Failed `0x800A16A0` | `b5bacdc9f0a30f68dd19550d88b229c23612f99266c93c1880bd53a56f64a015` |
| `10832-s2b-main.docx` | `word/document.xml`, `[G P]` | Refused (error dialog, x2) | Failed `0x800A1401` | `8c702dc58d9875de91c9b26f56c3c8cb484699ad2e363d1def545452b3e7944a` |
| `10832-s3-footnotesrels.docx` | `word/_rels/footnotes.xml.rels`, `[G]` | Opens clean | Opened | `3a52498fb6fbb56b2a61e88a2e5237e2f8dcf987f6fe52de33deef164cd7c25f` |

**Matrix addition and Held status (DESIGN-v4 B3/B4).** `DOCTYPE_CELLS` adds a
fifth declaration form, `EntityThenParameterEntity` — an internal subset holding
exactly one literal general entity declaration followed by one literal internal
parameter entity declaration, only XML whitespace around them, no external
identifier, no comments or processing instructions, and no parameter reference
(including `%` inside either literal). Across all 35 roles × 5 forms (175
cells), **all 35 `EntityThenParameterEntity` cells are currently
`UnmeasuredInterim` (`Warning` / `ByConstruction`)** (matrix totals: 119
measured adverse, 14 measured tolerated, 42 unmeasured interim):

- `MainDocument` and `CustomXmlItem` are **Held** pending their independent
  per-role M1 matched-control grids (five files per role: DOCTYPE-free control
  plus `cdend`/`hello` × `ref`/`unused` variants on both Mac and Windows). The
  refusals of `10832-s2b-main.docx` and `10832-s2a-customxml.docx` above are
  retained on record as file-level observations (`WO-2026-GATING-mac` and
  `WO-2026-10832C-win`) and do not establish one-factor isolation before M1.
  Each role may become Active independently only after clearing its M1 grid and
  meeting all DESIGN-v4 B2 conditions (cell, tests, and evidence updated
  together).
- The other 33 roles are `UnmeasuredInterim` (`Warning` / `ByConstruction`)
  pending M3/M4.

**Runtime grading conditions (applied to `EntityThenParameterEntity` only,
DESIGN-v4 §2 / A1 / A6).** Once a role is Active, the refusal cell applies only
when ALL hold; otherwise the part keeps today's `XML_DOCTYPE_UNMEASURED`
`Warning` / `ByConstruction`:

1. The role is `MainDocument` or `CustomXmlItem`, and that role is Active under
   DESIGN-v4 B2 (both roles are Held today).
2. The declared general entity's own name is **not** one of the five predefined
   XML entity names (`amp`, `lt`, `gt`, `quot`, `apos`, exact case-sensitive
   match), pending M13 (so the attribute scan's five-name exemption cannot
   discard a reference to the declared entity). Ordinary predefined references
   alongside a distinctly-named declaration remain allowed.
3. Both entity literals are plain text: neither contains `<`, `&`, or `%`.
4. The whole part was read to `EOF` without error or budget exhaustion, and
   every attribute value anywhere in the part parses cleanly through
   `xml::attr_value` into an operative XML 1.0 value (rejecting named general
   entity references as well as malformed attributes and illegal numeric
   character references such as `&#0;`; the five XML 1.0 predefined entities
   alongside a distinctly-named declaration and legal numeric character
   references remain operative). Attribute-only use and mixed content+attribute
   use both remain **ungraded** pending M12 (DESIGN-v2's M12 table is not
   authority for any grade; see DESIGN-v4 A2 / §6.2).
5. **Direct-link reachability (DESIGN-v4 A6, computed once per package):**
   - Archive entry identities and central-directory duplicate coverage are
     complete (`entries_truncated`, `identity_incomplete`, and
     `directory_truncated` all clear).
   - `[Content_Types].xml` manifest coverage is complete: `[Content_Types].xml`
     is present as a unique, non-collapsed, cleanly decoded, DOCTYPE-free
     archive entry parsed in full (`!content_types.incomplete`), and the graded
     part's effective content type (when declared) is unambiguous
     (`content_types.established`), so incomplete or conflicting manifest
     coverage cannot hide a higher-priority role override and promote an entry
     into `CustomXmlItem` or `MainDocument`.
   - For `MainDocument`: `_rels/.rels` is unique, non-collapsed, read in full as
     a complete OPC relationships inventory, carries no DOCTYPE in its original
     prolog, and holds a `TargetMode::Internal` `officeDocument` relationship
     whose unique, non-collapsed canonical archive entry matches the resolved
     main document part (`pkg.main`).
   - For `CustomXmlItem`: the main part meets the condition above, the main
     part's own `.rels` is unique, non-collapsed, read in full as a complete OPC
     relationships inventory, carries no DOCTYPE in its original prolog, and
     holds a direct `TargetMode::Internal` `customXml` relationship whose
     unique, non-collapsed canonical archive entry matches the graded item
     (shared between role assignment and positive reachability for
     `EntityThenParameterEntity` only, so ordinary and percent-encoded target
     spellings agree while existing forms keep their prior lookup and
     precedence).
   - No other link source (footnotes, headers, `_rels/.rels`, another customXml
     item, or longer chains) qualifies pending M14, and incomplete archive or
     list discovery never satisfies this condition. (Once a role is Active,
     packages such as `T6`, `T6-main`, and assembled text under `[G P]` inherit
     the role's cell as predictions pending M10 / M8 group C; see DESIGN-v4 A7 /
     A9 / B5.)

The four opened files (`s1a-header`, `s1a-orphan`, `s1b`, `s3`) keep `Pass`
with their existing `XML-DOCTYPE` `Warning`. Existing matrix cells,
`discovery_incomplete`, `check_entity_value`, and `expand_into` are unchanged,
and no rule inspects `]]>`.

## Corpus probes — media mismatches

Word for the web was used to open the drawn probes and inspect the picture on 2026-11-18. The complete JPEG displayed when declared as PNG. The signature stub and the text payload both left the drawing without a picture. Desktop Word for Mac 16.114.4 opened the drawn stub and text documents cleanly at the document level.

| Probe | SHA-256 | Web picture outcome |
| --- | --- | --- |
| `probe-media-drawn-jpeg` | `bb8014c5882d68a1bd6b1e1d6fb7b858d2d9a7bb2fc2e757ab092d8c3ec01703` | Displayed |
| `probe-media-drawn-stub` | `06a372229fa0c9a902144715412936cb2cbad053c41efe236072c525f33d574a` | Missing |
| `probe-media-drawn-text` | `944c4fc7782cbc90692c72b02e56204d7d96488c772445f1332e63e926c3c03b` | Missing |

The open-only probes `probe-mediamagic-bin` and `probe-mediamagic-text` have image relationships and no consuming drawings. The measured `probe-mediamagic-bin` archive has SHA-256 `02ad532831e4850bd75b7d9e5d3594572f5cc8b4d96022974cd176ea8b4c4942`.

## Corpus probes — duplicate font names

On 2026-11-18, Word for Mac 16.114.4 opened the `Calibri`/`CALIBRI` probe cleanly. Word for the web opened it in Editing mode without a banner, accepted an edit and saved the result. The probe `probe-fontcase` has SHA-256 `21c40c8b9be1d2968a7a467e8f5fd996da49fdea4a472f6005d0ded8132dd934`. Exact-spelling duplicates were also accepted in the measured corpus sample.

## Oracle probes — extension-part content-type spellings (A/B)

**Consumer:** Word for the web (build/version not exposed). **Date:** 2026-11-06.
Two probe files, byte-identical apart from the three MS-DOCX extension-part
content-type strings:

| Probe | SHA-256 | Outcome |
|---|---|---|
| `spelling-ooxml.docx` | `c5d4450818f7f41d4c8602261cb4d85837d7409eeab4d0c73dacb78b9a9976b3` | opens for editing; `commentsExtended` resolved state honoured |
| `spelling-msword.docx` | `76ef1c909a6ac8a16a5b3211769ea70ca7d2abd8c3b980f8967364017078a48a` | edit-refused as corrupt ("Sorry, Word can't edit this document because it appears to be corrupt.") |

**Caveat:** all three content-type strings changed together, so the refusal is
observed for the set, not isolated per part. The three CT-MISMATCH extension
rows (`commentsExtended`, `commentsIds`, `people`) therefore rest on this one
combined observation; `commentsExtended` additionally has the positive
observation that its resolved state survives under the accepted spelling.

## Pre-calibration finding — picture construction

The first hand-built control was flagged "Document corrupted" (view-only)
because its `pic:pic` element lacked the required `pic:nvPicPr` and
`pic:spPr` children. With them, the control opens clean. A
missing-required-children content-model violation in a drawing earns the
view-only corruption banner in this consumer — the first data point for the
sequence/cardinality rule family.

## Stress corpus — Word outcomes

`small-valid.docx` (stress control): **edit-refused, tier 4 wording** —
"Sorry, Word can't edit this document because it appears to be corrupt." —
while this checker returns PASS. Recorded as a known gap in MANIFEST.md.

Dissection rows (same consumer, same dates):

- Scaffolding-only derivative (minimal content, all support parts present
  but empty): opens clean in editing mode.
- Fifteen derivatives each removing one feature family from small-valid:
  all still edit-refused with the corruption wording, **except** the
  glossary-removal derivative, which instead drew the unsupported-feature
  refusal: "Sorry, this document can't be opened because it contains custom
  XML elements. To edit this document, please open it in Microsoft Word."
- Seven derivatives each adding one residue feature to the scaffolding base
  (bookmarks, permission ranges, hyperlinks, block SDT, block `w:customXml`,
  rsid accumulation, pure scale to ~626 KB): all open clean **except** the
  customXml addition, which drew the unsupported-feature refusal above —
  not the corruption wording.
- Conclusion on record: no single family or residue feature explains the
  corruption refusal; dissection of the real file's bytes (body truncation
  and one-at-a-time part replacement) is in progress, and this section will
  be updated with the resolution.

## Stress corpus — dissection round 4 and resolution (same consumer, 2026-11-06)

Seventeen variants of the real `small-valid.docx`, each changing exactly one
thing: body truncations (empty body; first 1/5/13/27 of 54 children) and
one-at-a-time part replacements from the clean scaffolding file (document,
styles, settings, numbering, comments, commentsExtended, commentsIds,
footnotes, endnotes, header1, footer1) **all still edit-refused with the
corruption wording**; only the glossary-removal variant changed the wording,
to the custom-XML refusal. The trigger therefore lived outside the document
part entirely.

**Root cause (direct inspection, then oracle confirmation).** The package
manifest declared the glossary part as
`...wordprocessingml.document.main+xml`; ECMA-376 Part 1 prescribes
`...wordprocessingml.document.glossary+xml` for the part reached by the
`glossaryDocument` relationship (the relationship itself was correct). The
package in effect claimed two main documents. A variant with **only that
one content-type string corrected** lost the corruption refusal entirely —
it then drew only the custom-XML unsupported-feature refusal recorded
above, from the file's (legal) body `w:customXml` element.

The defect was in the corpus generator (all ten files) and was also a
checker blind spot: the checker's CT-MISMATCH rule did not cover the
glossary pairing, and its role discovery adopted the mistyped glossary as
a second main owner. Both are fixed: the generator emits the correct type
and audits every relationship/content-type pairing at build time; the
checker verifies the pairing (CT-MISMATCH, Error, observed — this row).
The corpus was regenerated; MANIFEST.md carries the fixed hashes.

The remaining nine stress files have not yet been shown to this consumer.

## Corpus probes — DrawingML geometry coordinate typing (#8231)

A real-world corpus document (`d60c276dc845`) containing a `wps` custom-geometry
shape (`a:custGeom`) inside `mc:AlternateContent` whose four `a:arcTo` elements
carried decimal `wR`/`hR` values was refused by Word for Windows (census) and
fell into the open-failure class on Word for Mac. Rounding only those eight
values to integers caused the full original document to open cleanly.

Follow-up probes derived from `d60c276dc845` (whose only decimals are the eight
`a:arcTo` radii) were measured in fresh instances of **Word for Mac 16.114.4
(2026-12-02)** (modal open-error alert / 0 documents opened on refusal):

| Form | Example | Word for Mac 16.114.4 |
|---|---|---|
| Plain decimal fraction | `407.666666666667` | REFUSES (original finding) |
| Integer | `407` | OPENS |
| Sign-prefixed fraction | `-407.666666666667` | REFUSES |
| Space-padded fraction | `" 407.666666666667 "` | REFUSES |
| Zero fraction | `407.0` | REFUSES |
| Strict-namespace `arcTo` (`http://purl.oclc.org/ooxml/drawingml/main`) in a Transitional package | — | REFUSES |

Context probes derived from `d60c276dc845` (one variable per probe; controls: original refuses, integer opens) were measured in **Word for Mac 16.114.4**:

| Context | Fractional radii in `custGeom` |
|---|---|
| Selected `mc:Choice` (first Supported, `Requires="wps"`; corpus document context) | REFUSES |
| Selected `mc:Choice` with no `Requires` attribute (`r1`) | REFUSES |
| Selected `mc:Choice` (first Supported, `Requires="wps"`) followed by a foreign-`Requires` `mc:Choice` and integer `mc:Fallback` (`s1`) | REFUSES (over-determined: matched integer control `s1-int` also refuses independently for the trailing foreign-`Requires` `Choice`, same confound as `q2`/`q2b`; the first `Choice`'s `Error` rests on its branch state — a definitively selected Supported `Choice` — being a measured refusal cause in isolation, and the package verdict coincides with Word's refusal either way) |
| Matched integer control for `s1` (all radii integer; `s1-int`) | REFUSES (trailing foreign-`Requires` `Choice` refuses independently) |
| Second, unselected `mc:Choice` (after a definitively selected Supported `mc:Choice` with no pending uncertainty) | OPENS |
| `mc:Fallback` after a definitively selected Supported `mc:Choice` (with no pending uncertainty) | OPENS |
| `mc:Fallback` placed before an integer Supported `mc:Choice` (`Requires="wps"`) (`s2`) | REFUSES (confounded: matched integer control `s2-int` also refuses, so refusal is not attributable to the geometry; graded `Warning` because selection is unestablished, not because Word tolerates the radii) |
| Matched integer control for `s2` (Fallback-first construction, all radii integer; `s2-int`) | REFUSES (Fallback-first construction refuses regardless of radii) |
| `mc:Fallback` placed before an integer foreign-`Requires` `mc:Choice` (`s2b`) | REFUSES (confounded by both the Fallback-first construction per `s2-int` and the trailing foreign `Choice`; graded `Warning` because selection is unestablished) |
| `mc:Fallback` behind a foreign-namespace `mc:Choice` (`q1b`) | CONFOUNDED (Word refuses the MCE construction; geometry attribution unmeasurable) |
| Strict package (`http://purl.oclc.org/ooxml/...` namespaces, `conformance="strict"`) | OPENS |
| Outside any `mc:AlternateContent` (bare `w:drawing`, Transitional; `r2`) | REFUSES |

`DML-COORDINATE` is graded `Error` with `Observed` evidence only when ALL three
conditions hold:

1. **Transitional part profile**: the part's root element namespace resolves to
   a non-Strict URI (not under `http://purl.oclc.org/ooxml/`). Strict parts and
   parts whose root namespace cannot be resolved by the scanner (for example,
   entity-obscured `xmlns`, undeclared prefix, or no namespace binding) never
   emit `Error`.
2. **Definitively selected branch**: outside every `mc:AlternateContent`, or
   inside a definitively selected branch of every enclosing
   `mc:AlternateContent`. Within one `mc:AlternateContent`, direct child
   branches are evaluated locally in document order (a later branch's
   capability is not its selection state):
   - **Supported `Choice`**: `Requires` is absent (measured `r1`), or every
     whitespace-delimited prefix resolves by exact URI equality to the closed
     allowlist of Word MCE capability URIs (`w`, anchored on `wps`, plus Word's
     shipped 2010/2012 WordprocessingML and DrawingML capability URIs).
     Encountered while no selection is established, no uncertainty is pending,
     and no leading `Fallback` preceded it, it establishes selection: its
     geometry grades as selected, and every later branch in that block is
     definitively unselected.
   - **Unresolved `Choice`**: any `Requires` prefix resolves to an unlisted URI,
     is malformed (not a valid XML 1.0 `NCName`, e.g. beginning with a digit,
     even if a lenient resolver binds it), fails to resolve (undeclared or
     entity-obscured), or `Requires` is empty or entity-obscured. Encountered
     while no selection is established, uncertainty persists forward through its
     own geometry and every later branch in that block (even when a later
     `Choice` names a supported capability, and including a trailing
     `mc:Fallback`): those branches grade `Warning` / `MsDocumented` in a
     non-Strict part with no definitively unselected enclosing branch (Strict
     parts and definitively unselected enclosing branches grade `Warning` /
     `Observed`). Uncertainty is forward-only — it never reaches back to an
     earlier definitively selected Supported `Choice` (in `s1`, where `s1-int`
     shows the trailing foreign `Choice` also refuses independently, the first
     `Choice`'s `Error` rests on its own definitively selected branch state
     being a measured refusal cause in isolation, and the package verdict
     coincides with Word's refusal either way). Encountered after selection is
     established, an Unresolved `Choice` is definitively unselected.
   - **Direct-child entity reference with unexamined replacement markup**: a
     named entity reference directly inside an open `mc:AlternateContent` block
     whose replacement markup was not examined (either an internal entity with
     unexpanded markup/references or an entity under an unresolvable DOCTYPE
     subset) could hold an `mc:Choice` or `mc:Fallback` branch. Encountered
     while no selection is established, it poisons only that immediately
     enclosing `mc:AlternateContent` block forward in the same way as an
     Unresolved `Choice` (never reaching back to an earlier definitively
     selected Supported `Choice`, and never affecting blocks for which the
     entity is not a direct child; entities whose replacement was fully
     examined and entities elsewhere in the part do not affect selection).
   - **Unsupported `Choice`**: reserved for capabilities a Word measurement
     proves Word rejects without confounding MCE rejection; currently
     unpopulated (no capability is populated by inference).
   - **`mc:Fallback`**:
     - Encountered before any `Choice` (and before any earlier `Fallback`) when
       no selection is established and no uncertainty is pending, **no
       selection is established and selection is not yet determinable at that
       position**: grading of its measured fractional radii (in a non-Strict
       part with no definitively unselected enclosing branch) is deferred until
       the `mc:AlternateContent` closes.
     - **Leading-Fallback verdict boundary**: because of this deferral rule, a
       leading `mc:Fallback`'s measured fractional geometry reaches `Error`
       **only** when its `mc:AlternateContent` block closes containing
       **exactly one resolved `mc:Fallback`, no `Choice`, no unresolved branch,
       no second resolved `mc:Fallback`, and no direct-child entity reference
       with unexamined replacement markup** — and, when nested inside another
       pending leading `mc:Fallback`, only when every enclosing pending block
       also closes satisfying that same condition (on close, an
       otherwise-selected inner block hands its deferred findings to the
       nearest pending outer block, which determines the final grade). `Error`
       requires selection proven at block close, which has three deliberate
       consequences (by design of the deferral rule, not incidents):
       1. **A leading `mc:Fallback` followed by any `Choice`** → `Warning`
          (selection unestablished; measured `s2`/`s2b`; `s2-int` proves the
          Fallback-first construction refuses with integer radii too, so the
          geometry grading is `Warning` because selection is unestablished, not
          because Word tolerates the radii). Both the leading `Fallback` and
          any trailing branch in that block grade `Warning` / `MsDocumented` in
          a non-Strict part with no definitively unselected enclosing branch
          (`Warning` / `Observed` in a Strict part or definitively unselected
          enclosing branch) and never emit `Error`.
       2. **A block with a second resolved `mc:Fallback`**, an unresolved
          branch, or a direct-child entity reference with unexamined replacement
          markup following the leading `Fallback` → the first `mc:Fallback` is
          not established as selected → `Warning` (`Warning` / `MsDocumented`
          in a non-Strict part with no definitively unselected enclosing branch;
          `Warning` / `Observed` in a Strict part or definitively unselected
          enclosing branch) and never `Error` (with package verdict
          `Incomplete` from the unexamined entity when no `Error` is emitted).
       3. **An unclosed `mc:AlternateContent` block, or a scan budget stop
          before the block closes** → selection is unproven → no `Error` from
          the deferred findings (they flush as `Warning` / `MsDocumented` in a
          non-Strict part with no definitively unselected enclosing branch;
          Strict parts and definitively unselected enclosing branches already
          graded `Warning` / `Observed` at encounter; the package verdict may
          be `Incomplete` from the budget stop itself).
     - A `Fallback` is **definitively unselected** (`Warning` / `Observed`)
       only when a Supported `Choice` precedes it with no pending uncertainty.
     - A `Fallback` after `Choice`s when no selection is established (such as
       after an Unresolved `Choice`, e.g. `q1b`) has unresolved selection and
       grades `Warning` / `MsDocumented` in a non-Strict part with no
       definitively unselected enclosing branch (Strict parts and definitively
       unselected enclosing branches grade `Warning` / `Observed`).
3. **Measured fractional geometry**: raw (undecoded, unnormalized) XML attribute
   values matching `[ ]*-?[0-9]+\.[0-9]+[ ]*` with an `i64`-representable signed
   whole part in `wR`/`hR` on `a:arcTo` in either the Transitional
   (`http://schemas.openxmlformats.org/drawingml/2006/main`) or Strict
   (`http://purl.oclc.org/ooxml/drawingml/main`) DrawingML namespace.

Every other invalid geometry finding is graded `Warning` and does not fail a
package. **Warning grade precedence** for measured fractional radii:

1. **Strict parts, definitively unselected enclosing `mc:AlternateContent`
   branches** (for example, a later `mc:Choice` or `mc:Fallback` after a
   Supported `mc:Choice` with no pending uncertainty), **and unresolved part
   profiles alone** (where selection is established or content is bare) report
   `Warning` with `Observed` evidence.
2. **Unresolved `AlternateContent` selection** (including an Unresolved
   `Choice` or direct-child entity reference with unexamined replacement markup
   before selection, any later branch in that block even when a later `Choice`
   names a supported capability, a `Fallback` after `Choice`s when no selection
   is established, a leading `Fallback` followed by any `Choice`, a second
   resolved `Fallback`, an unresolved branch, or a direct-child entity
   reference with unexamined replacement markup, an unclosed or
   scan-budget-stopped leading-`Fallback` block, or an entity-obscured
   `AlternateContent` / `xmlns` / `Requires`) is the only measured-radii case
   that reports `Warning` with `MsDocumented` evidence — and only in a
   non-Strict part with no definitively unselected enclosing branch (Strict
   parts and definitively unselected enclosing branches always take precedence
   and report `Warning` with `Observed` evidence).

Unmeasured schema-typed sibling attributes
(`ST_AdjCoordinate`, `ST_AdjAngle`, `ST_PositiveCoordinate`) and all unmeasured
invalid numeric lexical classes (`+`-prefixed fractions, non-space whitespace
padding such as `\t`/`\r`/`\n`, character-reference or entity-encoded
spellings, empty or whitespace-only values, lone signs, lone dots,
leading/trailing dots, scientific/exponent notation, integers outside their
schema type's bounds (`ST_PositiveCoordinate`: `0..=27273042316900`,
`ST_CoordinateUnqualified`: `-27273042329600..=27273042316900`, `ST_Angle`:
`-2147483648..=2147483647`), out-of-`i64`-range whole parts, and non-integer
path dimensions) are graded `Warning`
with `MsDocumented` evidence and do not fail a package. In-range integers, guide names,
and unit-qualified coordinate measures are preserved.

## Core properties `dcterms:W3CDTF` timestamp probes (#8425)

**Rule (`COREPROP-TIMESTAMP`, `Error` / `Observed`):**

- **Anchored archival provenance (`reubgr/word-oracles`):** Branch
  `archive/8425-boundary-artifacts`, commit `f6bdbf7830ea7b0eaa342f45c94ef349976625f5`, directory
  `measurements/8425-boundary-probes/` (`PROVENANCE.md` is the record of record). The surviving
  replayable archive contains 150 binary/log artifacts byte-verified 150/150 against the VM
  originals: **131 `.docx` files** (including the 8 `CONTROL.docx` sentinel copies) and **19
  `verdicts2-run*.jsonl` files** covering the 2026-12-04 boundary/top-up campaigns and the
  2026-12-08/09 `RESULTS4`–`RESULTS6` campaigns, plus 6 campaign summaries (`RESULTS.md`–`RESULTS6.md`)
  and 9 `manifest*.json` files. **Replayable artifacts vs summary evidence:** the four 2026-12-08
  logs listed in `RESULTS2.md` and `RESULTS3.md` (`verdicts2-run-20261208-005832.jsonl`,
  `verdicts2-run-20261208-010707.jsonl`, `verdicts2-run-20261208-082555.jsonl`, and
  `verdicts2-run-20261208-083345.jsonl`) and their `.docx` fixture trees are absent from the
  archive (so `[T]`, `[A]`, `RESULTS2`, and `RESULTS3` survive as campaign summaries only; the
  150/150 figure covers the surviving archived `.docx` and `.jsonl` files). Harness: stock probe
  v2, `word-com-probe2.ps1`, committed in `reubgr/word-oracles` at `windows/word-com-probe2.ps1`
  (SHA-256 `00cf21d18e8640a3bb08616227da7365e882b5bbc2a21d07c87442d9e2a541c6`). Calibration corpus
  committed in `crates/validate/corpus/calibration/`: **seven anchored defect fixtures**
  (`31-coreprop-modified-frac10-z.docx` through `37-coreprop-created-frac9.docx`, each
  byte-identical to the replayable archive and anchored in `corpus/evidence.json` with
  `build: null`) **plus one clean control fixture** (`30-coreprop-timestamp-control.docx`,
  byte-identical to `fixtures/control-canon.docx`, documented in `MANIFEST.md` and
  `ATTRIBUTION.md`, not an eighth anchor in `evidence.json`).
  **Standing provenance caveats (from `PROVENANCE.md`):** (1) most `RESULTS` files do not log an
  inline harness hash or a Word build string (`build` is recorded as `null` in `evidence.json`;
  the manifests are PARTIAL under the 2026-12-11 provenance rule); (2) the 2026-12-12 retro-audit
  found no independent review of the probe generator scripts themselves.
- **Oracle and verdict axis:** Windows Word, probe v2 (`word-com-probe2.ps1`), binary open
  verdicts (a measured REFUSE means Word fails to open the file cleanly with `0x800A16A0`; every
  refusal in the law trial was re-probed in Tranche A with zero flips, and every refusal in the
  boundary, top-up, `RESULTS2`, `RESULTS3`, `RESULTS4`, `RESULTS5`, and `RESULTS6` campaigns was
  confirmed in a second independent fresh Word session with zero flips). No Mac or
  Word-for-the-web baseline is cited here.
- **Measurement campaigns** (distinguishing replayable archived `.docx`/`.jsonl` artifacts from
  summary-only campaign records):
  - `[T]` Law trial *(summary evidence only)*: 61 fixtures on `dcterms:modified` (16 OPEN, 45 REFUSE).
  - `[A]` Tranche A finish sweep *(summary evidence only)* (43 fixtures, including `[A §6]` 14-form `dcterms:created` suite).
  - `[B]` Boundary campaign *(replayable in archive)* (fixtures B1–B39, including `[B3]`, `[B10-control]`, `[B25]`, `[B27–39]`).
  - `[T+]` Positive-offset top-up; `[N]` Negative-offset top-up; `[F]` Fraction-residual (`R1–R5`);
    `[M]` Offset-minutes batch; `[Top-up 2026-12-04]` Fraction-offset and no-timezone top-up
    *(replayable in archive; two fresh Word sessions; supersedes the earlier positive-offset summary cell)*.
  - `[G]` / `RESULTS2` generalized-cells campaign *(summary evidence only — logs `20261208-005832`
    and `20261208-010707` and fixture tree are absent from the archive)* (2026-12-08, two
    independent fresh Word sessions, 89 fixtures = `[CTRL]` canonical control + 88 cells
    `G01–G18`, `G20–G89`: 3 OPEN, 85 REFUSE, zero flips): confirmed every generalized predicate
    (`G01–G11`, `G20–G36`, `G45–G46`, `G48–G79`), measured the under-refusal and fraction-cap
    cells (`G12–G18`, `G37–G44`, `G47`, `G81`, `G88`), bracketed created/time-only opens (`G80`,
    `G87`, `G89`), and measured the over-length (300 ASCII bytes `G82`, 280 ASCII bytes `G86`) and
    nested-child (`G83–G85`) structural shapes.
  - `[H]` / `RESULTS3` round-3 boundary-settling campaign *(summary evidence only — logs
    `20261208-082555` and `20261208-083345` and fixture tree are absent from the archive)*
    (2026-12-08, two independent fresh Word sessions — all 29 cells + controls in run 1, all 25
    refusals + controls re-probed in run 2 with zero flips; run-1 opens `H12` and `H27–H29` were
    omitted from run 2 — 4 OPEN, 25 REFUSE):
    measured persistence at sampled lengths through 16 digits with no falloff at sampled lengths
    through 16 for `Z` (`H01–H05`), `+02:00` (`H06–H08`), and `-05:00` (`H09–H11`); separated the
    no-timezone fraction cliff at 10 digits (`H12` 9-digit OPEN; `H13–H14` 10 and 16 REFUSE);
    measured lowercase-`z` fractions at 1, 2, 9, 16 digits (`H15–H18`); measured time-only comma
    fractions at 1, 2, 9 digits (`H19–H21`); measured `dcterms:created` whitespace refusals
    (`H22–H26`, reproducing `G81` in `H26`); and pinned the `dcterms:created` fraction + `Z` cliff
    at exactly 9 digits (`H27–H29` 6–8 digits OPEN).
  - `RESULTS4` outer-region dot-fraction × colon-offset campaign *(replayable in archive)* (2026-12-08, two independent fresh
    Word sessions, 16 cells `F01–F16` + canonical/sentinel controls, zero flips — 1 OPEN
    clean-carrier control `.1+05:00`, 15 REFUSE): measured refusals on `dcterms:modified` at
    `+24:59` (`+1499`), `+25:00` (`+1500`) across fraction lengths 1, 2, 3, 5, 8 (joining lengths 4
    and 7 from `[A/B, G44]`), `+25:01` (`+1501`), `+25:61` (`+1561`), `+26:39` (`+1599`), `+26:40`
    (`+1600`), `+99:99` (`+6039` = `99×60+99`), and `-25:00` (`-1500`), `-25:01` (`-1501`),
    `-26:39` (`-1599`), `-99:99` (`-6039`).
  - `RESULTS5` inner contested dot-fraction × colon-offset campaign *(replayable in archive)* (2026-12-08, two independent
    fresh Word sessions, 15 cells + canonical/sentinel controls, zero flips — 1 OPEN clean-carrier
    control `.1+05:00`, 14 REFUSE including `+25:00` refusal control): measured refusals on
    `dcterms:modified` for all 13 contested 1-digit dot-fraction spellings — `+12:61` (`+781`),
    `+13:01` (`+781`), `+13:60` (`+840`), `+13:61` (`+841`), `+14:00` (`+840`), `+14:01` (`+841`),
    `+15:00` (`+900`), and `-12:61` (`-781`), `-13:00` (`-780`), `-13:61` (`-841`), `-14:00`
    (`-840`), `-14:01` (`-841`), `-15:00` (`-900`).
  - `RESULTS6` window-edge dot-fraction × colon-offset campaign *(replayable in archive)* (boundary-probes campaign record
    `RESULTS6.md`, two fresh Windows-oracle sessions `verdicts2-run1-20261209-edge.jsonl` /
    `verdicts2-run2-20261209-edge.jsonl`, manifest `manifest-edge.json`, 2026-12-08 EST /
    2026-12-09 UTC, 11 rows per session = 9 cells `H01–H09` + canonical and sentinel controls,
    zero flips — 3 OPEN, 6 REFUSE including `.1+25:00` refusal control `H09`): directly bracketed
    both edges of the `[-720, +780]` total-minutes window on the 1-digit dot-fraction branch on
    `dcterms:modified` — `.1-12:00` (`-720`, `H01`), `.1+13:00` (`+780`, `H06`), and `.1+12:60`
    (`+780`, `H07`) OPEN; `.1-12:01` (`-721`, `H02`), `.1-11:61` (`-721`, `H03`), `.1-12:59`
    (`-779`, `H04`), `.1-12:60` (`-780`, `H05`), and `.1+12:61` (`+781`, `H08`) REFUSE
    (`0x800A16A0`), with minute-overflow spellings matching canonical spellings at equal totals
    across all four tested edge pairs: `-11:61` ≡ `-12:01` at `-721` (`RESULTS6`), `+12:60` ≡
    `+13:00` at `+780` (`RESULTS6`), `-12:60` ≡ `-13:00` at `-780` (`RESULTS5`+`RESULTS6`:
    `.1-12:60` in `RESULTS6` `H05`, canonical `.1-13:00` in `RESULTS5` `G09`), and `+12:61` ≡
    `+13:01` at `+781` (`RESULTS5`+`RESULTS6`: `.1+12:61` in `RESULTS6` `H08` and `RESULTS5`
    `G01`, canonical `.1+13:01` in `RESULTS5` `G02`).
- **Part selection, scoping, and siblings (measured `[B37–39]`):** Word selects the
  core-properties part through the package-level `core-properties` relationship in `_rels/.rels`
  (`http://schemas.openxmlformats.org/package/2006/relationships/metadata/core-properties`), not
  by content type and not from part-level `.rels` files. An unlinked part declared with
  `application/vnd.openxmlformats-package.core-properties+xml` carrying `<cp:coreProperties>` and
  `garbage` is ignored both alongside a real linked core part (`[B38]`) and when it is the only
  candidate (`[B39]`). Package-level core-properties XML classification is likewise scoped to
  `_rels/.rels` only; core-properties selection is independent of ambiguous document/glossary
  owners (`roots_ambiguous`); case-colliding `_rels/.rels` or target entries resolve to
  `Ambiguous` rather than picking by ZIP order (and package-level `main_ambiguous` and
  `entry_point_profile` both aggregate across all case-colliding `_rels/.rels` entries so
  profile-gate and competing-root decisions are ZIP-order-independent); any `TargetMode` other than
  omitted, exact `TargetMode="Internal"`, or exact `TargetMode="External"` on a package
  core-properties relationship (including empty values and case variants such as `external`,
  `EXTERNAL`, or `internal`) resolves to `Unknown` (withholding the grade and marking `Incomplete`;
  omitted `TargetMode` and exact `TargetMode="Internal"` remain usable, while exact
  `TargetMode="External"` legitimately marks a non-internal edge); malformed `_rels/.rels`, incomplete package relationship inventories
  (`!inventory_complete`, such as a dropped `<Relationship>` missing `Id`), and malformed core
  XML (including `]]>` in character data, misplaced or malformed XML declarations, illegal PIs
  or comments, illegal XML characters/char refs, and malformed/duplicate/unresolved attributes)
  never claim check completion. Repeated `dcterms:modified` siblings are graded independently: a
  canonical first sibling does not clear a measured-refuse second sibling (`[B37]`).
- **Carrier and raw-text contract:** Direct `dcterms:modified` and `dcterms:created` children of
  `cp:coreProperties` carrying `xsi:type` resolved to `{http://purl.org/dc/terms/}W3CDTF`. Element
  text is read verbatim without trimming or whitespace normalisation. Out-of-scope carriers
  (`cp:lastPrinted`, untyped `dcterms:modified`, non-`W3CDTF` `xsi:type`, `w:date`, `vt:filetime`,
  `dateUtc`) are skipped silently. Unresolved general entity references anywhere inside an active
  timestamp element (in direct text or at any nested-child depth, without widening direct-text byte
  counting into children) take precedence for this rule on both carriers (no `nested-child`,
  `overlong`, or other structural Error is emitted for that timestamp; independent DOCTYPE findings
  remain separate and completion is withheld). On `dcterms:modified`, nested child elements (`[G83–85]`) and capture-truncated
  values matching one of the two measured over-length shapes (`[G82]`: 300 ASCII digits; `[G86]`:
  canonical UTC prefix + 260 trailing ASCII digits, identified from bounded streaming facts) emit
  `Observed` `nested-child` / `overlong` Errors. Any other value lost to the scanner's 256-byte
  capture cap on `dcterms:modified`, and any over-length / nested-child / unresolved-entity value
  on `dcterms:created`, abstains and marks the report `Incomplete` without claiming completion.
- **Family-Level Measured Predicate Contract — abstention by default:** Every `COREPROP-TIMESTAMP`
  Error finding is `Observed` and is licensed by a family-level lexical or structural predicate
  (not a literal string table, and with no interim gradings, no catch-all lexical fallback, and
  no library RFC 3339 / `chrono` verdict delegation) satisfying four conditions: (1) **single
  syntactic branch** — distinct grammatical branches (`Z`, bare no-timezone, `±HH:MM`, compact
  `±HHMM`, lowercase `z`; `created` vs `modified` carriers; datetime vs date-only vs time-only)
  never borrow cliffs or refusal shapes from one another without branch-specific probes; (2)
  **bracketed cliff + persistence sample** — every lexical scalar threshold in that branch is
  pinned on both sides and checked for persistence past the cliff, with every refusal-side cell
  reproduced in two fresh sessions (in `RESULTS3`, run-1 opens were omitted from run 2: `H12`
  9-digit bare fraction opened in run 1 only while refusals `H13`/`H14` were reproduced in both
  fresh sessions, and `H27–H29` opened in run 1 only); (3) **mechanism
  separation** — any sub-slice where plausible constant-complexity parser laws consistent with
  all measurements disagree — specifically the 78 bare-datetime carry-over spellings
  `+12:61..=+12:99` and `-11:61..=-11:99` where lexicographic `(hh, mm)` comparison and signed
  total-minute arithmetic disagree —
  abstains until probed; and (4) **validated-slot invariance + honest disclosure** —
  orthogonal already-validated sub-slots vary without Cartesian cross-product fixtures and are
  explicitly enumerated below alongside length-persistence extrapolations. Unresolved entity
  references take precedence before structural checks (abstaining and marking `Incomplete`, while
  keeping independent DOCTYPE findings separate). Structural checks then run before lexical
  grading: on `dcterms:modified`, nested child elements (`[G83–85]`) and the two measured
  over-length shapes (`[G82]` 300 ASCII digits and `[G86]` canonical UTC prefix + 260 trailing
  ASCII digits, identified from bounded streaming facts across the 256-byte capture cap) emit
  `Observed` `nested-child` / `overlong` Errors. Capture loss alone never creates an `Observed`
  refusal: any other value exceeding the 256-byte capture cap (such as 257 ASCII bytes or multibyte
  UTF-8 sequences) abstains with a coverage note and `Incomplete`. For complete (non-nested,
  `<=256`-byte) values, lexical grading applies only to ASCII input within its carrier's measured
  predicates; any non-ASCII lexical input or value outside those predicates abstains and emits no
  finding.
  `COREPROP-TIMESTAMP` is recorded in `checks_run` only when the relationship-selected
  core-properties part was well-formed and completely scanned (excluding namespace-budget loss
  and unevaluated external or internal DOCTYPE subsets, which retain prefix refusals while
  marking coverage incomplete).

### `dcterms:modified` — measured OPENS (48 campaign rows: 16 `[T]` + 24 post-trial + 2 `[G]`/`RESULTS2` + 1 `[H]`/`RESULTS3` + 1 `RESULTS4` + 1 `RESULTS5` + 3 `RESULTS6` [boundary-probes campaign record `RESULTS6.md`, two fresh Windows-oracle sessions]; 47 distinct literal inputs — `RESULTS5` `G14` repeats `RESULTS4` `F16` `2024-01-15T10:30:00.1+05:00`; plus canonical/sentinel controls)

| Category | Measured cells and probed support | Sources |
|---|---|---|
| Canonical & reduced precision | `2026-12-02T15:04:05Z`, `2026-12-02T15:04:05` (no timezone), `2026-12-02` (date-only), `2024-02-29` (date-only leap day), `2024-02-29T15:04:05Z`, `9999-12-31T23:59:59Z`, `2026` (year-only), `2026-12` (year-month), `15:04:05Z` (time-only) | `[T]`, `[B10-control]`, `[CTRL]` |
| Fractions with `Z` | 1, 2, 3, 4, 5, 6, 7, 8 digits (`<=8` open, separate cliff from no-timezone) | `[T]` (3, 6), `[B]` (1, 2, 4, 5, 7, 8) |
| Fractions with no timezone | 6, 7, 8, 9 digits measured open (6–9 open; cliff is one digit later than `Z`; 1–5 digits unprobed and emit no finding) | `[A]` (6), `[Top-up 2026-12-04]` (7, 8), `[H12]` (9) |
| Fractions with positive colon offset | 1, 2, 3 digits at `+02:00` (`<=3` open), plus 1 digit at `+05:00` (clean-carrier control) and at the `+780`-minute positive window edge `+13:00` and `+12:60` (minute-overflow spelling) | `[T]` (3), `[B/T+]` (1, 2), `RESULTS4` (`F16`), `RESULTS5` (`G14`), `RESULTS6` (`H06–H07`, boundary-probes campaign record `RESULTS6.md`, two fresh Windows-oracle sessions) |
| Fractions with negative colon offset | 1, 2, 3 digits at `-05:00` (`<=3` open), plus 1 digit at the `-720`-minute negative window edge `-12:00` | `[F: R1–R3]`, `[A]` (3), `RESULTS6` (`H01`, boundary-probes campaign record `RESULTS6.md`, two fresh Windows-oracle sessions) |
| Colon offsets in `[-12:00, +13:00]` | Total offset minutes in `-720..=+780` inclusive; probed support: `+00:00`, `+02:00`, `+03:00`, `+07:00`, `+10:00`, `+13:00`, `-00:00`, `-01:00`, `-05:00`, `-12:00`. Interior hours do not range-check 2-digit minutes: `+02:60`, `+02:99` open | `[T]`, `[A]`, `[T+]`, `[N]` |
| Compact offset | `+0200` only (other compact spellings are unprobed beyond `+2500` refuse) | `[T]` |
| Time-only numeric offset & dot fractions | `15:04:05+02:00` (`+02:00` only `[G87]`; other time-only offsets return `Unprobed` and abstain), `15:04:05.123Z` (`[G89]`), `15:04:05.123456789Z` (`[B30]`) open; time-only does not share the datetime fraction cliff or datetime offset window and is tabulated separately | `[B30]`, `[G87]`, `[G89]` |

### `dcterms:modified` — measured REFUSES (231 campaign rows: 45 `[T]` + 57 post-trial + 74 `[G]`/`RESULTS2` + 20 `[H]`/`RESULTS3` + 15 `RESULTS4` + 14 `RESULTS5` + 6 `RESULTS6` [boundary-probes campaign record `RESULTS6.md`, two fresh Windows-oracle sessions]; 227 distinct literal inputs — four cross-campaign exact-string duplicates: `RESULTS2` `G34` repeats `[A]` 2-space newline wrapper, `RESULTS3` `H01` repeats `[B]` 10-digit `Z`, `RESULTS3` `H02` repeats `RESULTS2` `G47` 11-digit `Z`, `RESULTS5` `G15` repeats `RESULTS4` `F05` `2024-01-15T10:30:00.1+25:00`)

The full literal input string is the unit of the distinct count, so a repeated suffix on a different
base datetime (such as `.1+25:00` across `RESULTS2` `G43`, `RESULTS4` `F05`, and `RESULTS6` `H09`,
or `.1+12:61` across `RESULTS5` `G01` and `RESULTS6` `H08`) counts as a distinct full input rather
than a duplicate.

| Reason leaf | Measured cells, probed support, and explicit extrapolations | Sources |
|---|---|---|
| `empty` | `""` (empty or self-closing element) | `[T]` |
| `whitespace` | Leading space, trailing space, all-space (`"   "` probed `[T]`; extrapolated to any non-empty ASCII-space-only string up to 256 bytes); embedded TAB after `T` (`2026-12-02T\t15:04:05Z`, `T` retained, 21 bytes, `[B31]` / `F31-tab-between.docx`), leading TAB (`[B32]` / `F32-tab-leading.docx`), trailing TAB (`[B33]` / `F33-tab-trailing.docx`); single leading newline (`"\n…"`); newline-wrapped canonical UTC with any ASCII-space indent (`0, 2, 4, 8` spaces probed `[G33–36]`; extrapolated to any non-negative space count up to 256 bytes) | `[T]`, `[A]`, `[B31–33]`, `[G33–36]` |
| `lexical` | Literal `"garbage"`, missing seconds (`T15:04Z` / `T23:59Z` `[G53]`), space separator (`[G54]`), lowercase `t` (`[G55]`), basic format (`[G56]`), no-colons time (`[G57]`), slash/dot date separators (`[G58–59]`), 10-digit epoch integer (`1764702245`, `0000000000`, `9999999999` `[G60–61]`), US format (`[G62]`), year-valid ISO week date (`[G63]`; week `1..=52/53` valid for its year), year-valid ordinal date (`[G64]`; day `1..=365/366` valid for its year), 2-digit and 5-digit years (`[G65–66]`), single-digit month/day/hour/minute fields (`[G67–69]`) | `[T]`, `[B]`, `[G53–69]` |
| `calendar` | Year `0000` (`[G10–11]`), month `00`/`13` (`[G07–09]`), day `00`/`32` (`[G04–06]`) on datetime; Feb 29 in any non-leap year under the Gregorian leap-year rule on datetime (`1900`, `2023`, `2025`, `2026`, `2100` `[B, G12–14]`) and date-only (`1900`, `2025`, `2026` `[B3, G15–16]`); Feb 30 on datetime (`[T, G02–03]`) and date-only (`[G17]`); Apr 31 on datetime (`[B, G01]`) and date-only (`[G18]`); year-month `0000-MM`, `YYYY-00`, `YYYY-13` (`[B, G50–52]`) | `[T]`, `[B]`, `[B3]`, `[G01–18]`, `[G50–52]` |
| `time-range` | Hour `24:00:00`, hour `25` (`[G20–21]`), hour `26` (`[G22]`), minute `60` (`[G23]`), second `60` (incl. leap second `23:59:60`, `[G24]`), second `61` (`[G25]`) on canonical UTC datetime; time-only `25:04:05+02:00` (`[B28]`) | `[T]`, `[B]`, `[B28]`, `[G20–25]` |
| `fraction` | **Dot + `Z`:** `>=9` digits refuse — **measured at 9, 10, 11, 12, 13, 16 digits with no falloff at sampled lengths through 16** (`[T]`, `[B]`, `[G47]`, `[H01–05]`; 14–15 and `>16` up to the 256-byte cap are explicit length-persistence extrapolations). **Dot + no timezone:** `>=10` digits refuse (separate cliff, one digit later than `Z`) — **measured at 10 and 16 digits with no falloff at sampled lengths through 16** (`[H13–14]`; 11–15 and `>16` up to the 256-byte cap are explicit length-persistence extrapolations). **Dot + in-range colon offset (`-12:00..=+13:00`):** `>=4` digits refuse — **measured at 4–11 and 16 digits for both `+02:00` and `-05:00` with no falloff at sampled lengths through 16** (`[F: R4–R5]`, `[A]`, `[Top-up 2026-12-04]`, `[G37–40]`, `[H06–11]`), plus 6 digits at `+02:60`/`+02:99` and 4 digits at `+13:00`/`-12:00` (`[G48–49]`; 12–15, `>16` up to the 256-byte cap, and in-range colon offsets `-12:00..=+13:00` across `>=4` digits are explicitly disclosed below). **Comma + `Z`:** refuses at every measured digit count on both carriers — datetime **measured at 1, 2, 3, 4, 9 digits** (`[T]`, `[G26–29]`) and time-only **measured at 1, 2, 3, 9 digits** (`[G88]`, `[H19–21]`; intermediate counts and `>9` up to the 256-byte cap are explicit length-persistence extrapolations). **Trailing dot:** `.Z` (`[T]`). | `[T]`, `[A]`, `[B]`, `[F: R4–R5]`, `[Top-up 2026-12-04]`, `[G26–29]`, `[G37–40]`, `[G47–49]`, `[G88]`, `[H01–11]`, `[H13–14]`, `[H19–21]` |
| `timezone` | Lowercase `z`, `UTC`, `GMT`, `ZZ`, `+02`, `+2:00`, `+2500`, `+02:100`, `+99:99`; separated bare-datetime out-of-range colon offsets (`+13:01..=+26:39` i.e. `(hh == 13 && mm >= 1) \|\| hh >= 14` with total `<= +1599` min, and `-25:00..=-12:01` i.e. `(hh == 12 && mm >= 1) \|\| hh >= 13` with total `>= -1500` min; probed at `+13:01`, `+13:30`, `+13:45`, `+13:59`, `+14:00`, `+14:59`, `+15:00`, `+24:00`, `+25:00`, `+25:99`, `+26:00`, `+26:30` `[G45]`, `+26:39` `[G46]`, `-12:01`, `-12:30`, `-12:59`, `-13:00`, `-13:59`, `-14:00`, `-20:00`, `-25:00`; on bare datetimes, unseparated carry-over spellings `+12:61..=+12:99` and `-11:61..=-11:99` abstain); **dot fraction + lowercase `z`:** refuses at every positive digit count — **measured at 1, 2, 3, 7, 8, 9, 16 digits with no falloff at sampled lengths through 16** (`[A/B]`, `[G41–42]`, `[H15–18]`; intermediate counts and `>16` up to the 256-byte cap are explicit length-persistence extrapolations); **dot fraction + out-of-range colon offset:** total-minutes window `[-720, +780]` (computed as `sign × (60·hh + mm)`, maximum magnitude `±6039` at `±99:99`); any colon offset outside `[-720, +780]` refuses across all positive digit counts up to the 256-byte cap. **Edges directly measured and bracketed on the 1-digit branch (`RESULTS6` — boundary-probes campaign record `RESULTS6.md`, two fresh Windows-oracle sessions — and `RESULTS5`+`RESULTS6` for cross-campaign canonical pairs):** `-720` opens (`.1-12:00`, `RESULTS6`) / `-721` refuses (`.1-12:01`, `.1-11:61`, `RESULTS6`); `-780` refuses across both spellings (`.1-12:60` `RESULTS6` ≡ `.1-13:00` `RESULTS5`, `RESULTS5`+`RESULTS6`); `+780` opens (`.1+13:00`, `.1+12:60`, `RESULTS6`) / `+781` refuses across both spellings (`.1+12:61` `RESULTS6`/`RESULTS5` ≡ `.1+13:01` `RESULTS5`, `RESULTS5`+`RESULTS6`). **Discrete measured refusal totals** (two fresh Word sessions, zero flips): **positive (11 totals):** `+781` (`+12:61` `RESULTS5`+`RESULTS6`, `+13:01` `RESULTS5`), `+840` (`+13:60`, `+14:00`), `+841` (`+13:61`, `+14:01`), `+900` (`+15:00`), `+1499` (`+24:59`), `+1500` (`+25:00` at fraction lengths 1, 2, 3, 4, 5, 7, 8), `+1501` (`+25:01`), `+1561` (`+25:61`), `+1599` (`+26:39`), `+1600` (`+26:40`), `+6039` (`+99:99`); **negative (11 totals):** `-721` (`-12:01`, `-11:61`), `-779` (`-12:59`), `-780` (`-12:60` `RESULTS6`, `-13:00` `RESULTS5`; `RESULTS5`+`RESULTS6`), `-781` (`-12:61`), `-840` (`-14:00`), `-841` (`-13:61`, `-14:01`), `-900` (`-15:00`), `-1500` (`-25:00`), `-1501` (`-25:01`), `-1599` (`-26:39`), `-6039` (`-99:99`) (`[A/B]`, `[G43–44]`, `RESULTS4`, `RESULTS5`, `RESULTS6` [boundary-probes campaign record `RESULTS6.md`, two fresh Windows-oracle sessions]). **Interpolation gaps** (every unmeasured span of totals between bounding measured refusals, with no opening found at any sampled out-of-window total): positive `+782..=+839`, `+842..=+899`, `+901..=+1498`, `+1502..=+1560`, `+1562..=+1598`, `+1601..=+6038`; negative `-722..=-778`, `-782..=-839`, `-842..=-899`, `-901..=-1499` (with `-1500` `.1-25:00` as measured endpoint), `-1502..=-1598`, `-1600..=-6038` (see item `(6)` below for full details); reduced precision with timezone (`2026Z`, `2026-12Z`, `2026-12+02:00`, `2026-12-05:00` `[B27]`, `2026-12-02Z`, `2026-12-02z`, `2026-12-02+02:00`, `2026-12-02+0200` `[B25]`); time-only lowercase `z` for any valid time (`[B29, G30–32]`) | `[T]`, `[A]`, `[B]`, `[B25]`, `[B27]`, `[B29]`, `[T+]`, `[N]`, `[F]`, `[M]`, `[G30–32]`, `[G41–46]`, `[H15–18]`, `RESULTS4`, `RESULTS5`, `RESULTS6` (boundary-probes campaign record `RESULTS6.md`, two fresh Windows-oracle sessions) |
| `nested-child` | Nested child element inside `dcterms:modified` at any text length: 300 digits + `<probe:child/>` (`[G83]`), canonical text + `<probe:child/>` (`[G84]`), `<probe:child/>` only (`[G85]`) | `[G83–85]` |
| `overlong` | Measured over-length text shapes inside `dcterms:modified` identified from bounded streaming facts across the 256-byte capture cap: 300 ASCII digits (`[G82]`) and canonical UTC prefix + 260 trailing ASCII digits (`[G86]`, 280 bytes). Capture loss on any other value abstains with `Incomplete` coverage | `[G82]`, `[G86]` |

### `dcterms:created` — measured rows (35 campaign rows: 15 round-1 + 12 `[G]` + 8 `[H]`; 34 distinct strings; owed mutant-level measurement beyond these)

`dcterms:created` is graded strictly on its own measured rows rather than borrowing unprobed
`dcterms:modified` cells:

- **OPENS (10):** canonical `Z`, 3-digit fraction (`.123Z` `[A §6]`), 5-digit fraction
  (`.12345Z` `[G80]`), 6-, 7-, and 8-digit fractions (`.123456Z` `[H27]`, `.1234567Z` `[H28]`,
  `.12345678Z` `[H29]`), `+02:00`, `+0200`, no-timezone, date-only (`[A §6]`). The created
  fraction + `Z` cliff is **pinned at exactly 9 digits** (`3, 5, 6, 7, 8` open; `9` refuses
  `[B36]`; lengths `1, 2, 4` and `>=10` remain unprobed and abstain).
- **REFUSES (25 campaign rows / 24 distinct strings):** bad hour `25` across valid dates/times
  (`[A §6 / B35, G70–72]`), bad month `13` across valid years/days/times (`[A §6, G73–75]`),
  missing seconds (`[A §6, G76]`), space separator (`[A §6, G77]`), lowercase `z` (`[A §6, G78]`),
  `UTC` suffix (`[A §6, G79]`), empty (`[A §6]`), **created-measured raw whitespace** — leading
  ASCII space (`[G81, H26]`), leading TAB (`[H22]`), trailing ASCII space (`[H23]`), leading
  newline (`[H24]`), trailing newline (`[H25]`) (scoped strictly to these 5 created-measured
  shapes; unmeasured `modified`-only whitespace shapes abstain on `created`), literal
  `"garbage"` (`[A §6 / B34]`), 9-digit fraction with `Z` (`[B36]`).
- **Owed measurement:** Every other value on `dcterms:created` abstains (no finding); full
  mutant-level equivalence between `dcterms:created` and `dcterms:modified` beyond these rows
  is unprobed and recorded as owed measurement.

### Abstention surface and explicit extrapolations

- **Abstention surface (emits no finding):** Complete (non-nested, `<=256`-byte) values landing
  outside the cells above abstain, including: any non-ASCII lexical input (such as Unicode minus
  `\u{2212}`, non-breaking space `\u{00A0}`, or multibyte UTF-8; structural `nested-child` checks
  on `dcterms:modified` apply only when text is not unresolved);
  unmeasured calendar/clock extrapolations (nonexistent dates or out-of-range fields not
  enumerated above, such as June 31, month 14, day 33, hour 27, minute 61, second 62, invalid
  fields combined with unprobed suffixes, or invalid-for-the-year ordinal/ISO-week slots such as
  `2023-366` and `2023-W53-7`); `1..=5`-digit bare no-timezone fractions and malformed
  dot fractions (bare `.`, `.abcZ`); unmeasured offset spellings (on bare no-fraction datetimes,
  the 78 unseparated carry-over spellings `+12:61..=+12:99` and `-11:61..=-11:99` and colon
  offsets beyond `+26:39` (`+1599` min) or `-25:00` (`-1500` min) except `+99:99`; compact
  offsets other than `+0200`/`+2500`, sign-only, single-digit hours other than `+2:00`, and
  malformed colons); reduced-precision values with unenumerated
  suffixes; bare `HH:MM:SS`, `25:04:05Z`, or time-only offsets other than `+02:00`; whitespace
  shapes beyond each carrier's enumerated rows (on `modified`: TAB replacing `T` as in
  `2026-12-02\t15:04:05Z`, CR/LF, trailing-only LF, or whitespace combined with other mutations;
  on `created`: all-space, trailing TAB, embedded TAB after `T`, TAB replacing `T`,
  newline-wrapped, CR/LF, or whitespace combined with other mutations); arbitrary unenumerated
  non-date text other than `"garbage"`; and `dcterms:created` values outside its measured rows
  above (such as created `1, 2, 4` or `10+` digit fractions, or created fraction+offset
  combinations). Unresolved general entity references (taking precedence over structural
  `nested-child` and `overlong` checks) and unmeasured capture-truncated (`>256`-byte) values on
  `dcterms:modified`, as well as over-length (`>256`-byte) / nested-child / unresolved-entity
  values on `dcterms:created`, abstain and mark the report `Incomplete` without claiming completion.
- **Family-level predicate generalizations and length-persistence extrapolations (all bounded to
  the scanner's 256-byte capture cap; above 256 bytes, only the measured `[G82]` 300-digit and
  `[G86]` canonical-UTC + 260-digit shapes emit `overlong` on `dcterms:modified`, and any other
  capture-truncated value abstains with `Incomplete` coverage):**
  Under the Family-Level Measured Predicate Contract above, `crates/validate/src/coreprops_timestamp.rs`
  combines two explicitly disclosed forms of generalization beyond literal probe strings:
  - **Validated-slot invariance:**
    (1) Valid calendar dates (`is_valid_date`) and valid clock times (`is_valid_time` /
    `is_valid_mm_ss`) across every measured refusal family, including time-only `25:MM:SS+02:00`
    (`25:04:05+02:00` measured `[B28]`, `15:04:05+02:00` open `[G87]`, `HH=25` refused across
    `00:00..59:59` on datetime `[G20–21, G70–72]`).
    (2) In-range colon offsets `-12:00..=+13:00` (`-720..=+780` total minutes) paired with
    `>=4`-digit dot fractions (4–11 and 16 digits measured at `+02:00` and `-05:00`, 6 digits at
    `+02:60`/`+02:99`, and the 4-digit cliff confirmed at both boundary endpoints `+13:00` and
    `-12:00` `[G48–49]`).
    (3) Separator-less 10-digit epoch integers `[0-9]{10}` (lower endpoint `0000000000` `[G60]`,
    interior `1764702245` `[T]`, and upper endpoint `9999999999` `[G61]` measured refusing; 9-
    and 11-digit controls abstain).
    (4) `dcterms:created` whitespace wrappers (`[G81, H22–26]`, scoped strictly to the 5
    created-measured whitespace shapes) and `dcterms:created` measured refusal families
    (`[A §6, B34–36, G70–79]`) across valid canonical UTC bases (`is_canonical_utc` / valid date
    and time slots), without borrowing unmeasured `modified`-only refusal shapes onto `created`.
  - **Length-persistence and unprobed interior-count extrapolations:**
    (5) Fraction-length persistence across unprobed interior counts (`14–15` on dot+`Z`; `11–15`
    on dot+no-timezone; `12–15` on dot+in-range colon offset; `4–6` and `10–15` on dot+`z`;
    `5–8` on datetime comma+`Z` and `4–8` on time-only comma+`Z`) and beyond the sampled ceiling
    (16 digits for dot fractions, 9 digits for comma fractions) up to the 256-byte cap.
    (6) Dot fraction + out-of-range colon offset: the decoder computes total minutes as
    `sign × (60·hh + mm)` (so `±99:99` totals `±6039`), and any colon offset whose total minutes
    fall outside the `[-720, +780]` window refuses as `timezone` across all positive digit counts
    up to the 256-byte cap. Both window edges are directly measured and bracketed on the same
    1-digit dot-fraction branch (`RESULTS6`, boundary-probes campaign record `RESULTS6.md`, two
    fresh Windows-oracle sessions, zero flips, joined with `RESULTS5` for the canonical matches at
    `-780` and `+781`): `-720` opens (`.1-12:00`, `RESULTS6`) and `-721` refuses (`.1-12:01`,
    `.1-11:61`, `RESULTS6`); `+780` opens in both canonical and minute-overflow spellings
    (`.1+13:00`, `.1+12:60`, `RESULTS6`) and `+781` refuses in both spellings (`.1+12:61` in
    `RESULTS6` and `RESULTS5`; canonical `.1+13:01` in `RESULTS5`, i.e. `RESULTS5`+`RESULTS6`),
    with minute-overflow spellings matching canonical spellings at equal totals across all four
    tested edge pairs: `-11:61` ≡ `-12:01` at `-721` (`RESULTS6`), `+12:60` ≡ `+13:00` at `+780`
    (`RESULTS6`), `-12:60` ≡ `-13:00` at `-780` (`RESULTS5`+`RESULTS6`: `.1-12:60` in `RESULTS6`,
    canonical `.1-13:00` in `RESULTS5`), and `+12:61` ≡ `+13:01` at `+781` (`RESULTS5`+`RESULTS6`:
    `.1+12:61` in `RESULTS6` and `RESULTS5`, canonical `.1+13:01` in `RESULTS5`). Measured refusals
    across `[A/B]`, `[G43–44]`, `RESULTS4`, `RESULTS5`, and `RESULTS6` (boundary-probes campaign
    record `RESULTS6.md`, two fresh Windows-oracle sessions; every cell confirmed in two
    independent fresh Word sessions, zero flips) are discrete samples at 11 positive totals —
    `+781` (`+12:61` `RESULTS5`+`RESULTS6`, `+13:01` `RESULTS5`), `+840` (`+13:60`, `+14:00`),
    `+841` (`+13:61`, `+14:01`), `+900` (`+15:00`), `+1499` (`+24:59`), `+1500` (`+25:00` at
    fraction lengths 1, 2, 3, 4, 5, 7, 8), `+1501` (`+25:01`), `+1561` (`+25:61`), `+1599`
    (`+26:39`), `+1600` (`+26:40`), and `+6039` (`+99:99`) — and 11 negative totals — `-721`
    (`-12:01`, `-11:61`), `-779` (`-12:59`), `-780` (`-12:60` `RESULTS6`, `-13:00` `RESULTS5`;
    `RESULTS5`+`RESULTS6`), `-781` (`-12:61`), `-840` (`-14:00`), `-841` (`-13:61`, `-14:01`),
    `-900` (`-15:00`), `-1500` (`-25:00`), `-1501` (`-25:01`), `-1599` (`-26:39`), and `-6039`
    (`-99:99`). No span of totals is claimed to be measured wholesale; every span with no measured
    sample is an explicit interpolation between its bounding measured refusal samples (with no
    opening found at any sampled out-of-window total):
      - **Positive interpolation gaps:** `+782..=+839` (between `+781` and `+840`), `+842..=+899`
        (between `+841` and `+900`), `+901..=+1498` (between `+900` and `+1499`), `+1502..=+1560`
        (between `+1501` and `+1561`), `+1562..=+1598` (between `+1561` and `+1599`), and
        `+1601..=+6038` (between `+1600` and `+6039`, containing e.g. `+3000`).
      - **Negative interpolation gaps:** `-722..=-778` (between `-721` and `-779`), `-782..=-839`
        (between `-781` and `-840`), `-842..=-899` (between `-841` and `-900`), `-901..=-1499`
        (between `-900` and measured endpoint `-1500` via `.1-25:00`), `-1502..=-1598` (between
        `-1501` and `-1599`), and `-1600..=-6038` (between `-1599` and `-6039`).
    Unsampled alternative spellings of measured totals (e.g. `+24:60` at `+1500` or `-24:60` at
    `-1500`) and fraction lengths beyond the sampled lengths (1–5, 7, 8 at `+25:00`; 1 digit at
    the remaining `RESULTS4`/`RESULTS5`/`RESULTS6` [boundary-probes campaign record `RESULTS6.md`,
    two fresh Windows-oracle sessions] offsets) are extrapolated across all positive digit counts
    up to the 256-byte cap.
    (7) `modified` all-space length (`"   "` measured) and newline-wrapped space-indent count
    (`0, 2, 4, 8` spaces measured).
