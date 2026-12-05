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
| Second, unselected `mc:Choice` (after Supported `mc:Choice`) | OPENS |
| `mc:Fallback` while a Supported `mc:Choice` precedes it | OPENS |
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
2. **Supported-selected branch**: outside every `mc:AlternateContent`, or inside
   the Supported-selected branch of every enclosing `mc:AlternateContent`. Each
   `mc:Choice` evaluates to one of three states:
   - **Supported**: `Requires` is absent (measured `r1`), or every
     whitespace-delimited prefix resolves by exact URI equality to the closed
     allowlist of Word MCE capability URIs (`w`, anchored on `wps`, plus Word's
     shipped 2010/2012 WordprocessingML and DrawingML capability URIs).
   - **Unresolved**: any `Requires` prefix resolves to an unlisted URI, fails to
     resolve (undeclared, malformed, or entity-obscured), or `Requires` is empty
     or entity-obscured. An Unresolved `Choice` makes the whole enclosing
     `mc:AlternateContent`'s selection uncertain; no branch in it (that Choice,
     later Choices, or `mc:Fallback`) may be treated as selected.
   - **Unsupported**: reserved for capabilities a Word measurement proves Word
     rejects without confounding MCE rejection; currently unpopulated (no
     capability is populated by inference).
   `mc:Fallback` is treated as selected only when `mc:AlternateContent` contains
   no `Choice` at all; a `mc:Fallback` behind any `Choice` (`Supported`,
   `Unresolved`, or `Unsupported`) is never treated as selected.
3. **Measured fractional geometry**: raw (undecoded, unnormalized) XML attribute
   values matching `[ ]*-?[0-9]+\.[0-9]+[ ]*` with an `i64`-representable signed
   whole part in `wR`/`hR` on `a:arcTo` in either the Transitional
   (`http://schemas.openxmlformats.org/drawingml/2006/main`) or Strict
   (`http://purl.oclc.org/ooxml/drawingml/main`) DrawingML namespace.

Every other invalid geometry finding is graded `Warning` and does not fail a
package. **Warning grade precedence** for measured fractional radii:

1. **Strict parts and definitively unselected enclosing `mc:AlternateContent`
   branches** (for example, a second `mc:Choice` or `mc:Fallback` after a
   Supported `mc:Choice`) report `Warning` with `Observed` evidence (Word
   toleration is measured).
2. **Unresolved part profiles and unresolved `AlternateContent` selections**
   report `Warning` with `MsDocumented` evidence only in a non-Strict part with
   no definitively unselected enclosing branch.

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

## Element content in text-only containers (`STRUCT-TEXT-CHILD`, #8232)

**Inclusion criterion (critic disposition (a)):** Emit `Error / Observed` ONLY
when `(container, child_class, placement)` matches an exact, unconfounded
REFUSES cell on record below. Unmeasured sibling containers stay out of the rule
set; the confounded `V9` row (a text container inside an `a:ext` payload subtree
with a non-exempt element child; `F40` is its clean refusal control, not a
withheld fixture) withholds to `Incomplete`; every other
candidate combination in the four checked containers (`w:t`, `w:instrText`,
`w:delText`, `a:t`) grades `Warning / MsDocumented` (`EXPEDIENT INTERIM —
measurement owed`, tracked under #8839 and #8848).

**Provenance:**
- Falseneg census signature 8, isolated 2026-11-30 / 2026-12-01 (Word for Mac
  16.114.4 open-failure class and Word for Windows refusal).
- Word for Windows probe batch 1 (`C0`/`C1`, `V1`–`V11`) and batch 2
  (`F40`–`F42`); every refusal was re-probed in a second session to confirm
  reproducibility.
- Repository regression fixtures in `crates/validate/tests/it/validate.rs` are
  original synthetic packages generated by the shared `Doc` test builder
  (including model-valid chart twins whose `c:plotArea` contains a chart-type
  element and consistent relationship ids). Corpus files never enter the
  repository.

### Measured verdict table (literal Error set)

Every unconfounded refusing row below is graded `Error / Observed`
(`Verdict::Fail`) for its exact probed `(container, child_class, placement)`
cell only. Every opening row produces no finding (`Verdict::Pass`). The
confounded `a:ext` row (`V9`, paired with refusal control `F40`) is withheld
(`Verdict::Incomplete`) only when a non-exempt element child is present; `F40`
has no element child in any text container and expects `Verdict::Pass` from this
check.

| Fixture | Shape (exact probed cell) | Word for Windows | Validator verdict & grade |
| --- | --- | --- | --- |
| `C0` | Clean minimal control document | Opens | `Pass` (no finding) |
| `C1` | `w:t` in main document part (via package `officeDocument` rel) with no-namespace `<br/>` child (mixed content with escaped `&lt;br /&gt;` and trailing text) | Refuses (also Word for Mac 16.114.4) | `Fail` — `Error / Observed` |
| `V3` | `w:t` in main document part with no-namespace `<span>` child | Refuses | `Fail` — `Error / Observed` |
| `V4` | `w:t` in main document part with foreign-namespace element child (non-WML, non-ignorable) | Refuses | `Fail` — `Error / Observed` |
| `F42` | `w:t` in main document part with DrawingML-namespace element child (e.g. `<a:br/>`) | Refuses | `Fail` — `Error / Observed` |
| `V5` | `w:instrText` in main document part only, with no-namespace element child (`<br/>`) | Refuses | `Fail` — `Error / Observed` |
| `V6` | `w:delText` in main document part only, with no-namespace element child (`<br/>`) | Refuses | `Fail` — `Error / Observed` |
| `V7` | `a:t` with no-namespace element child (`<br/>`) in the exact root-to-`a:t` probed DrawingML table carrier (`w:document/w:body/w:p/w:r/w:drawing/wp:inline/a:graphic/a:graphicData[@uri="http://schemas.openxmlformats.org/drawingml/2006/table"]/a:tbl/a:tr/a:tc/a:txBody/a:p/a:r/a:t`) or active chart title (`w:document/w:body/w:p/w:r/w:drawing/wp:inline/a:graphic/a:graphicData[@uri="http://schemas.openxmlformats.org/drawingml/2006/chart"]/c:chart` -> `chart` rel -> exact `chart+xml` -> exact root-to-`a:t` `c:chartSpace/c:chart/c:title/c:tx/c:rich/a:p/a:r/a:t`) | Refuses | `Fail` — `Error / Observed` |
| `F41` | `a:t` with `<a:br/>` child in the same probed DrawingML table or active chart-title carrier (`a:t` tolerates no `<a:br/>`, unlike `w:t` with `<w:br/>`) | Refuses | `Fail` — `Error / Observed` |
| `V8` | `w:t` in a `w:hdr` part bound by an active `w:headerReference` (`w:type` in `default`/`first`/`even`) under an active `w:sectPr` (`w:document/w:body/w:sectPr` or `w:document/w:body/w:p/w:pPr/w:sectPr`) in `document.xml` (`header` rel + exact `header+xml` CT), with no-namespace element child (`<br/>`) | Refuses | `Fail` — `Error / Observed` |
| `V9` | `w:t` inside an `a:ext` payload subtree (`wp:docPr/a:extLst/a:ext`) with a non-exempt element child | Refuses (**confounded** — see `F40` below) | **Withheld** — `Incomplete` (no finding; never Errors) |
| `F40` | Benign `a:ext` inside `wp:docPr/a:extLst` (no text-container element child defect) | Refuses on its own | `Pass` from `STRUCT-TEXT-CHILD` (refusal control demonstrating `V9` is confounded; paired-control design owed under #8848) |
| `V1` | `w:t` with WML-vocabulary `<w:br/>` child | Opens | `Pass` (no finding) |
| `V2` | `w:t` with WML-vocabulary `<w:tab/>` child | Opens | `Pass` (no finding) |
| `V10` | Element child in a text container in an unreferenced/orphan part, even with a header or chart content-type override | Opens | `Pass` (no finding) |
| `V11` | Run wrapped in `mc:Ignorable` content that Word discards | Opens | `Pass` (no finding) |

**Confound note (`a:ext`, `V9` / `F40`):** Batch 2 (`F40`) shows that the
refusal control — a benign `a:ext` inside `wp:docPr/a:extLst` with no
text-container element child defect — refuses on its own, so `V9` is confounded
and does not establish that the `w:t` child caused refusal. Withholding inside
an `a:ext` payload subtree applies **only when a text container contains a
non-exempt element child** (excluding known-open `<w:br/>` and `<w:tab/>` in
`w:t`); such candidates are **withheld to `Incomplete`** (never graded `Error`).
A text-only `w:t` inside `a:ext` (like the clean refusal control `F40`) does not
trigger `STRUCT-TEXT-CHILD` and expects `Pass`. A paired-control measurement
design for `a:ext` payloads is owed under #8848.

### Expedient interim scope (`Warning / MsDocumented` — measurement owed)

Everything else in the `(container, child_class, placement)` candidate space
outside the literal Error table and known OPENS grades **Warning /
MsDocumented** (`EXPEDIENT INTERIM — measurement owed`; tracked under #8839 and
#8848):

- Other containers' WML-vocabulary children (`w:instrText`, `w:delText`, `a:t`
  with `<w:br/>` or other `NS_W` children) and `w:t` with non-`br`/non-`tab`
  WML children.
- Unprobed cross-cells (e.g. `w:instrText` or `w:delText` with foreign or
  DrawingML children; `a:t` with non-`a:br` DrawingML or foreign children;
  `w:t` in an active `w:hdr` with foreign or DrawingML children).
- Unprobed placements: `w:instrText` / `w:delText` outside the main document
  part; `w:t` in footers, footnotes, endnotes, comments, glossary, or in a
  header part reached only via a private/unreferenced relationship, an inactive
  `w:sectPr` placement (outside `w:body/w:sectPr` and
  `w:body/w:p/w:pPr/w:sectPr`), or a `w:headerReference` with an invalid/missing
  `w:type` (outside `default`/`first`/`even`); `a:t` outside the exact root-to-`a:t`
  probed DrawingML table or active chart-title carrier chains (including nested
  `c:chartSpace` inside extension payloads, unmeasured `a:graphicData/@uri`
  values, and uppercase `+XML` chart content types, which reach the scanner via
  case-insensitive `+xml` XML classification without widening the Error table).

### Scope, part consumption, and Markup Compatibility

- **Error part consumption (no general reachability):** Error gating is
  restricted to: (1) the main document part established by the package
  `officeDocument` relationship (`pkg.main`); (2) `w:hdr` parts explicitly
  referenced by an active, in-scope `w:headerReference` (`w:type` in
  `default`/`first`/`even`) inside an active `w:sectPr` (`w:document/w:body/w:sectPr`
  or `w:document/w:body/w:p/w:pPr/w:sectPr`) in `document.xml` via a
  `header` relationship with exact `header+xml` content type; and (3) the exact
  single root-to-`a:t` probed carrier chains with their probed
  `a:graphicData/@uri` values (`w:document/w:body/w:p/w:r/w:drawing/wp:inline/a:graphic/a:graphicData[@uri="http://schemas.openxmlformats.org/drawingml/2006/table"]/a:tbl/a:tr/a:tc/a:txBody/a:p/a:r/a:t`,
  or `w:document/w:body/w:p/w:r/w:drawing/wp:inline/a:graphic/a:graphicData[@uri="http://schemas.openxmlformats.org/drawingml/2006/chart"]/c:chart[@r:id]`
  -> `chart` relationship -> exact `chart+xml` content type -> exact
  root-to-`a:t` `c:chartSpace/c:chart/c:title/c:tx/c:rich/a:p/a:r/a:t`). Broader relationship reachability (`pkg.reachable`) is kept
  only for interim `Warning` grading. The shared `PartRole` classifier is
  untouched (#8839 owns it). Orphan parts (`V10`) and opaque non-WML/DML parts
  skip `STRUCT-TEXT-CHILD` and its MCE bookkeeping completely.
- **Uniform entity withholding:** Entity-obscured child namespaces withhold to
  `Incomplete` uniformly across all four containers (`w:t`, `w:instrText`,
  `w:delText`, `a:t`).
- **Markup Compatibility (local handling replaced when #8848 lands):**
  - `mc:ProcessContent` unwraps containers it names (making them transparent so
    their children are evaluated against the enclosing container) instead of
    suppressing their subtrees.
  - `mc:Choice` / `mc:Fallback` selection uses the shared `DML-COORDINATE`
    three-state `mc:Choice/@Requires` capability evaluation (exact Word
    capability URI allowlist including `drawing/2012/main` / `a15` and valid
    XML NCName prefixes).
  - **Leading-`mc:Fallback` bail-out:** If an `mc:AlternateContent` block has
    a leading `mc:Fallback` (the placement where this branch diverges from
    shipped #8231), affected `STRUCT-TEXT-CHILD` scope bails out to
    `Incomplete` instead of resolving — both for in-branch text-container
    defects and when a header or chart part's only otherwise-qualifying carrier
    reference (`w:headerReference` or `c:chart`) sits inside a leading
    `mc:Fallback` (or unresolved MCE branch). Carrier withholding applies
    **only to candidates that would grade `Error` on an active carrier** (for
    example, `w:t` with a no-namespace child in `w:hdr`, or `a:t` with a
    no-namespace or `<a:br/>` child in a chart title); a candidate that would
    only grade interim `Warning` regardless of carrier activation (for example,
    `w:t` with a resolved foreign child in a header whose only reference is in
    a leading `mc:Fallback`) is not withheld and still emits its interim
    `Warning`. References in definitively resolved `mc:Choice` / unselected
    `mc:Fallback` branches behave normally. Local handling is replaced when
    #8848 lands.
  - **Accepted safe false negative (ignorable chart namespace, #8848):** Because
    `http://schemas.openxmlformats.org/drawingml/2006/chart` is not in the local
    `is_ignorable_understood` set, declaring `mc:Ignorable="c"` on a chart
    hides its `a:t` subtree from `STRUCT-TEXT-CHILD`. This silent miss is
    accepted as a safe false negative for this cycle and attached to the #8848
    namespace census.
  - Active `mc:Ignorable` URI sets and `mc:ProcessContent` entry sets are
    deduplicated and capped. Whenever branch selection, `mc:Ignorable`,
    `mc:ProcessContent`, or a relevant element's namespace cannot be determined
    (including an unresolved entity in a namespace declaration or exceeding the
    MCE scope cap), `STRUCT-TEXT-CHILD` is withheld and the verdict is marked
    `Incomplete`, never guessed.
- **Shared XML classifier (`+xml` casing):** `is_xml_content_type` matches the
  `+xml` suffix ASCII case-insensitively so uppercase `+XML` parts (such as
  `...chart+XML`) reach XML scanning; Condition 1's literal gating ensures this
  never widens the Error table (such parts grade Warning or clean, never Error).

### Owed content-model candidates (not added)

Under the inclusion criterion (measured first), the following text-only sibling
containers from the OOXML content models have no consumer measurement yet and
stay out of the rule set (no findings emitted):

- `w:delInstrText` (deleted field instruction text, `CT_Text`)
- `w:fldData` (legacy field data, `CT_Text`)
- `m:t` (Office Math text run, `CT_Text`)
- `c:v` (DrawingML chart cached string/numeric value, `ST_Xstring`)

### Known cap interactions

- **Narrower carrier reference collection and the reference cap (accepted):**
  Because carrier reference collection now rejects invalid placements (non-exact
  paths, unprobed `a:graphicData/@uri`, inactive `w:sectPr`, or invalid
  `w:type`), it no longer spends the per-kind carrier reference budget on them,
  so in a cap-saturated document a later active reference to a defective header
  or chart can now be retained instead of truncated away. The grading predicate
  is unchanged and only exact measured `Error` cells can be promoted this way,
  so the behaviour is accepted as correct. (Active and MCE-withheld carrier
  references also use independent per-kind budgets so withheld references can
  never crowd out a later active reference.)
- **Withholding and the finding cap (accepted):** Withholding an affected
  leading-`mc:Fallback` or unresolved-branch candidate emits zero findings, so a
  withheld header's interim `Warning`s (up to the 5,000-entry finding cap) no
  longer exhaust the finding budget and drop a later part's defect to
  `Incomplete`. The grading predicate is unchanged and only exact measured
  `Error` cells can be promoted from cap-dropped `Incomplete` to `Error` this
  way; this behaviour is accepted as correct.

### Known inherited limitation

- **Depth check Start-only mismatch:** `STRUCT-TEXT-CHILD` runs inside the
  shared XML scanner (`scan_part`), which checks the element nesting depth
  budget (`state.frames.len() >= acc.limits.depth`) on `Event::Start` only and
  not on `Event::Empty`. An empty element child at exactly the depth limit is
  therefore still visited rather than stopping at the depth cap. This behaviour
  is inherited from the shared scanner and is intentionally left untouched here
  to avoid widening the blast radius across unrelated checks.
