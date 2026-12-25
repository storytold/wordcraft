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

## ZIP entry version needed to extract (#8233)

All probes kept every part's payload bytes fixed on private corpus document
`ef8618d18c2b28212d341b7954c17d925b38219fb3866c6aea3429286fb89be0`
(false-negative census, signature 8), which carries `0x0314` on 29 of 31
entries. The integration tests generate their own minimal packages in memory
and never derive from the private corpus.

**Provenance on record for `Evidence::Observed` (`0x0314`):** issue `#8233`
records that corpus document
`ef8618d18c2b28212d341b7954c17d925b38219fb3866c6aea3429286fb89be0`
(false-negative census, signature 8; `0x0314` on 29 of 31 entries) failed the
Windows census leg and was refused by Word for Mac `16.114.4` in the recovery
class (unreadable-content, No/Yes). Issue `#8233` further records the
fixed-payload control outcomes below: normalizing the field to the plain
version (`20/10`) in both local and central headers opens the document, fixing
only one header copy still refuses, a single entry (`[Content_Types].xml`
alone) carrying `0x0314` suffices to refuse, and uniform version `45`
(`0x002d`) opens. Campaign artefacts date the census leg to 2026-11-23 and the
Mac oracle capture of this document to 2026-11-30 (recovery-prompt class
recorded in the table). No number in this section was measured from Word's
output or UI: `0x0314` and the control values are byte values read from the
package files themselves; Word contributed only open/refuse outcomes. Details
not recorded in `#8233` or the campaign artefacts (exact Word for Windows build
number, and per-probe dates/open-path detail for the follow-up control probes)
remain explicitly marked **unrecorded** below rather than invented.

| Probe (same package, fixed part bytes) | Consumer & open path | Build | Date | Outcome |
|---|---|---|---|---|
| Raw `0x0314` in both local and central header copies (29 of 31 entries) | Desktop Word on Windows (false-negative census leg, signature 8) | Unrecorded | 2026-11-23 (census artefacts) | Failed |
| Raw `0x0314` in both local and central header copies (29 of 31 entries) | Desktop Word for Mac — recovery prompt (unreadable-content class, No/Yes; oracle capture, 2026-11-30) | `16.114.4` | 2026-11-30 | Refused, recovery class (unreadable-content, No/Yes) |
| Single affected entry (`[Content_Types].xml` alone) carrying `0x0314` | Desktop Word (per-probe open-path/platform detail beyond `#8233` unrecorded) | Unrecorded | Unrecorded | Refused to open |
| Normalized only the central copy to plain version (`20/10`; local copy left at `0x0314`) | Desktop Word (per-probe open-path/platform detail beyond `#8233` unrecorded) | Unrecorded | Unrecorded | Still refused |
| Normalized only the local copy to plain version (`20/10`; central copy left at `0x0314`) | Desktop Word (per-probe open-path/platform detail beyond `#8233` unrecorded) | Unrecorded | Unrecorded | Still refused |
| Normalized both local and central header copies to plain version (`20/10`) | Desktop Word (per-probe open-path/platform detail beyond `#8233` unrecorded) | Unrecorded | Unrecorded | Opened |
| Uniform `0x002d` (45) control | Desktop Word (per-probe open-path/platform detail beyond `#8233` unrecorded) | Unrecorded | Unrecorded | Opened |

**Grading:**

- **Error / ByConstruction (pending attestation)**: raw version-needed-to-extract
  value equal to `0x0314`, in either the local or the central header copy, on any
  entry. Nothing else is graded `Error`. The `#8233` desktop Word refusal
  measurements recorded above ran on an uncommittable private census document
  without `run_id` or `harness_version`, so the grade is `ByConstruction` under
  `Basis::PendingAttestation` (probes: `[]`) until a future clean-room anchored
  fixture upgrades the stamp back to `Observed`.
- **Warning / MsDocumented (EXPEDIENT INTERIM — measurement owed)**: any other
  raw version-needed-to-extract value above `0x003f` in either header copy
  (PKWARE `APPNOTE.TXT` §4.4.3 defines the version-needed-to-extract values,
  and 63 / `0x003f`, ZIP 6.3, is the highest value APPNOTE defines; values
  above it are undefined by the specification). No value in `0x0040`–`0xFFFF`
  other than `0x0314` has been consumer-measured yet.
- **No finding**: raw values `<= 0x003f`.

**Unrecorded provenance metadata for the completed `#8233` `0x0314` probes (not in `#8233` or repository artefacts; not invented):**

- Per-probe execution dates for the follow-up control probes (single-entry
  and normalization controls).
- Exact Word for Windows build number (Windows census leg).
- Per-probe open-path detail (and per-platform/build detail for the follow-up
  controls) beyond what `#8233` states.

**Unmeasured scope (consumer measurement owed):**

- Word for the web outcomes for `0x0314` and all control probes.
- Consumer outcomes for unmeasured raw values `> 0x003f` other than `0x0314`
  (covering the EXPEDIENT INTERIM warning band).
- Consumer outcomes for ambiguous local-header geometry (multi-disk archives,
  duplicate ZIP64 extra blocks, unresolved or disagreeing ZIP64 sentinels, and
  malformed central extra fields), which are withheld by design below.

**Withheld local-header attribution and unreadable local headers:**

- Local-header probing validates the 30-byte fixed prefix, signature, and
  declared filename + extra-field lengths against the bytes available before
  the central directory. If the local header is truncated or its variable
  fields cross into the central directory, no finding is emitted from the local
  copy; the report records a coverage note and marks `Incomplete`.
- Local-header attribution runs only when the archive footer disk is `0`, at
  most one ZIP64 (`0x0001`) central extra block is present (with well-formed
  extra headers), the entry's starting disk is known to be `0` (explicit fixed
  `0`, or fixed `0xFFFF` resolved to `0` by that single ZIP64 block), and any
  `0xFFFFFFFF` local-offset sentinel resolves unambiguously from that same
  single ZIP64 block (and any full ZIP64 block agrees with the fixed offset).
  On any other disk, duplicate/unresolved/disagreeing ZIP64 geometry, or
  malformed central extra fields, local attribution is withheld while the
  central copy is still checked on its own. Local/central filename mismatch is
  not consulted: entries are paired by the central record's resolved offset,
  and a shipped negative control (`round20` `h6`) requires a name-mismatched
  archive to `Pass`. Following `wordcraft-validate`'s existing convention for
  withheld checks ("suppression without report-level incompleteness would
  manufacture PASS"), a withheld local attribution always records a coverage
  note and marks `Incomplete` (overridden to `Fail` if the central copy or
  another check produces an `Error`/`Corrupt` finding).
