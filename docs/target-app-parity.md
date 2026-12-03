# WordCraft parity with Microsoft Word

> **Last reviewed:** 2026-11-28 · **Last updated:** 2026-11-28 · **Change:** minor (Readiness estimates re-measured against main `6fbf780789` after the craft-ui port (#7101, #7671): full ~60% → ~63%, mainstream ~55% → ~56%, essentials ~63% → ~62%; feature-area and dimension scores re-scored with evidence); previously minor (Roadmap and parity summary refreshed against the 28 Nov parity run (#7969): catalog coverage 510 / 522 (97.7%), measured counts redone, craft-ui port (#7101) and its tracker (#7671) recorded; readiness estimates unchanged); previously trivial (Proofing: freestanding custom dictionary file support, #5840; previously trivial: Equations: `\int` + Space leaves ∫ waiting for its limits, `_a^b` then Space builds them, and the operand typed next goes inside, observed in Word for Windows on #4938, #4917; no percentage change; previously trivial: Tables row: Table Properties applies to the selected rows, columns and cells, #4857; no percentage change); previously trivial (Tables row: tables nest 18 deep at most, so a .json save reads back, #3618); previously trivial (Tables row: Table Properties applies to the selected rows, columns and cells, #4857; no percentage change); previously trivial (Recipient labels continue across product-sized sheets instead of stopping after the first sheet (#4880)); previously trivial (Insert Table of Figures lists any caption label, #3013; previously trivial: Performance row: typing no longer starts render threads on every repaint, #3027; previously trivial: shapes inserted in a row are all kept, #2019; previously trivial: East Asian typography: `w:eastAsianLayout` kept on save, not laid out; previously trivial: Ink to Shape recognises arrows; previously trivial: Windows Magnifier follows the caret onto a new line, #1119; previously trivial: table border drags with Ctrl and Alt, from the left edge and of selected cells, #711; previously trivial: table column and row markers on the rulers, #700; previously trivial: table borders and the resize handle drag on the page, #217; previously trivial: all 12 bibliography styles, #383; previously trivial: formatting revisions landed, #41; previously trivial: Draw Table and Eraser landed, #303; previously minor: readiness table with hours per audience; full number back to the additive weighted sum, 60%; mainstream and essentials numbers added; alpha gate checked; previously major: full re-measure against Word for Mac 16.113.4; replaces the parity tables that lived in ROADMAP.md) · **Target:** Microsoft Word (Microsoft 365) for Mac 16.113.4
> **Last reviewed:** 2026-10-10 · **Last updated:** 2026-11-07 · **Change:** trivial (Proofing: freestanding custom dictionary file support, #5840; previously trivial: Equations: `\int` + Space leaves ∫ waiting for its limits, `_a^b` then Space builds them, and the operand typed next goes inside, observed in Word for Windows on #4938, #4917; no percentage change; previously trivial: Tables row: Table Properties applies to the selected rows, columns and cells, #4857; no percentage change); previously trivial (Tables row: tables nest 18 deep at most, so a .json save reads back, #3618); previously trivial (Tables row: Table Properties applies to the selected rows, columns and cells, #4857; no percentage change); previously trivial (Recipient labels continue across product-sized sheets instead of stopping after the first sheet (#4880)); previously trivial (East Asian typography: 割注 (`w:eastAsianLayout/@w:combine`) is laid out as two half-size sub-lines in one line; previously trivial (Insert Table of Figures lists any caption label, #3013; previously trivial: Performance row: typing no longer starts render threads on every repaint, #3027; previously trivial: shapes inserted in a row are all kept, #2019; previously trivial: East Asian typography: `w:eastAsianLayout` kept on save, not laid out; previously trivial: Ink to Shape recognises arrows; previously trivial: Windows Magnifier follows the caret onto a new line, #1119; previously trivial: table border drags with Ctrl and Alt, from the left edge and of selected cells, #711; previously trivial: table column and row markers on the rulers, #700; previously trivial: table borders and the resize handle drag on the page, #217; previously trivial: all 12 bibliography styles, #383; previously trivial: formatting revisions landed, #41; previously trivial: Draw Table and Eraser landed, #303; previously minor: readiness table with hours per audience; full number back to the additive weighted sum, 60%; mainstream and essentials numbers added; alpha gate checked; previously major: full re-measure against Word for Mac 16.113.4; replaces the parity tables that lived in ROADMAP.md) · **Target:** Microsoft Word (Microsoft 365) for Mac 16.113.4

The authoritative assessment of how close WordCraft is to Microsoft Word. [`ROADMAP.md`](../ROADMAP.md)
summarizes it; [`gaps.md`](gaps.md) itemizes every shortfall; the deep checklists are
[`file-format-parity.md`](file-format-parity.md), [`layout-parity.md`](layout-parity.md),
[`typing-parity.md`](typing-parity.md), [`ui-parity.md`](ui-parity.md),
[`hardware-parity.md`](hardware-parity.md) and [`localization-parity.md`](localization-parity.md).
The generated ribbon checklist is [`parity-checklist.md`](parity-checklist.md).

Labels → New Document with one label per recipient continues across sheets for all selected recipients (#4880). The final sheet leaves unused labels blank; address mapping, fixed-text and single-label modes stay unchanged. This is label generation, not a new Update Labels or Finish & Merge template workflow. Readiness estimates are unchanged.

## Headline (2026-11-28, origin/main `6fbf780789`, v0.19.1 + later merges)

| Number | Value | Kind |
|---|---|---|
| Ribbon/menu catalog coverage | **510 / 522 (97.7%)** | **measured**: `cargo xtask parity`, as written to the checked-in [`parity-checklist.md`](parity-checklist.md) by #7969 (2026-11-28) |
| Feature breadth (weighted, beyond the ribbon: dialog options, citation styles, proofing languages, chart types, UI languages) | **~85%** (was ~80%) | estimated: about 100 dialog names (was 16 modal dialogs), 28 interface languages plus English (was 13), 10 built-in proofing languages (was 5) |
| Feature depth (weighted by use, table below) | **~71%** (was ~68%) | estimated |
| **Ready for real work** (full target) | **~63%** (range 58–66%; was ~60%) | estimated: weighted sum over the dimension table ([By dimension](#by-dimension)) |
| **Mainstream practitioner** | **~56%** (was ~55%) | estimated, same method |
| **Essentials user** | **~62%** (was ~63%) | estimated, same method |
| Remaining effort to beta | **~175–275 h** of Opus 5.5 agent wall-clock (was ~150–230 h): finishing epic #7671 (~25–45 h) plus the blocking beta list ([gaps.md](gaps.md) #1–#7), which lifts file formats, layout, stability and UI enough to reach ~75% | estimated |
| Remaining effort to full parity with Word desktop | **~775–1,300 h** (was ~750–1,250 h; #7671 added) | estimated |
| Commands | 678 distinct engine command ids (+ `ui.*` commands in the front end) | measured (source count: unique ids in `CommandSpec::new("…"` under `crates/engine/src`) |
| Tests | 5,826 `#[test]` functions + 9 `proptest!` lines | measured (source count: `grep` over `crates`, `apps`, `xtask`) |
| Code | ~374,200 lines of Rust in 15 crates, 3 apps and xtask | measured (`wc -l` over every `.rs` file in `crates`, `apps`, `xtask`) |

The percentage estimates in this table and below were re-measured 2026-11-28 against main `6fbf780789`, after the craft-ui port (#7101). Its regressions are tracked in epic #7671 (59 sub-issues, 14 closed). The re-measure used merged PRs since 2026-10-10, open bugs, the companion docs and #7671; nothing was compared against Word page by page. The hours were not re-priced area by area: they are the 2026-10-10 hours plus the #7671 work. The command, test and code counts were re-counted on 2026-11-28; the older numbers (431, 852, ~88,700) used the same kind of count and are out of date, though the earlier counting rules may have differed.

**Stage: alpha.** All six core workflows passed the [alpha gate](roadmap.md#alpha-gate-core-workflows) before the craft-ui port (not re-run since); see [`ROADMAP.md`](../ROADMAP.md) for why it isn't beta, and the distance.

## What we measured against

- **Microsoft Word for Mac 16.113.4** (Microsoft 365 subscription build, installed on the owner's Mac
  at `/Applications/Microsoft Word.app`; version read with `mdls`, bundle modified 2026-10-06).
- Inspected black-box, by **file listing only**, as `AGENTS.md` § Clean room requires (no bundle file
  was opened or read): 31 `.lproj` folders (30 interface languages plus Base), 120 proofing tools
  under `SharedSupport/Proofing Tools` (spellers, grammars, hyphenators and thesauri for ~50
  languages), 12 bibliography styles under `Resources/Style` (APA 6th, Chicago, GB 7714, GOST name
  and title, Harvard Anglia, IEEE, ISO 690 author-date and numerical, MLA 7th, SIST02, Turabian),
  11 Quick Style sets plus Word 2010, Office themes, a PDF print-dialog extension (`WordPDE.plugin`),
  ink rendering (`InkRender.bundle`), a Copilot backstage bundle, and text converters (Excel 2.x–11,
  Recover Text).
- Word's file formats, ribbon, dialogs and keyboard shortcuts from Microsoft's public documentation
  and our knowledge of Word for Windows and Mac (Microsoft 365). Windows-only features (PDF Reflow
  open, Works/WordPerfect import) are counted, because a Word user on Windows expects them.
- WordCraft as it is on origin/main today: source (catalog, command registry, readers/writers,
  layout), tests, the i18n catalogs, open issues (2,275 as of 2026-11-28) and open PRs (1,535 as of 2026-11-28), git history.
- **Not done this pass:** opening real-world .docx files in both apps and comparing pages. There is
  no real-world corpus in the repo (Word-produced files can't be committed), and the disk budget
  ruled out building. That comparison is the first gap in [`gaps.md`](gaps.md).

## Feature areas

Percent is depth and fidelity against Word, not presence. Weight is our estimate of the share of a
typical Word user's time spent in the area (sums to 100). Hours are Opus 5.5 agent wall-clock to
full parity for the area.

| Area | Weight | Parity | Was (2026-10-10) | Hours | Evidence and what's missing |
|---|---|---|---|---|---|
| Typing, selection, clipboard, undo, find/replace | 12 | 85% | 85% | 8–12 | Typing parity pinned by `tests/typing.rs` ([typing-parity.md](typing-parity.md)). Paste Special (#235), Advanced Find (#234) and Column Selection (#237) landed; Clipboard pane landed (#264). **2026-11-28:** Clipboard pane landed (#264, #323). Held at 85%: the port broke caret moves at 255-character runs (#7826) and PopClip copy and paste (#7712); pasting JPG pictures can freeze the UI (#7137). |
| Character and paragraph formatting | 11 | 84% | 82% | 8–12 | Nearly every property, Font/Paragraph dialogs, character border, Phonetic Guide (#288), Enclose Characters (#297); Design › Paragraph Spacing presets update built-in paragraph styles (#1913). Kerning for fonts in the Font dialog. Missing: stylistic-set options in the Font dialog's Advanced tab. **2026-11-28:** Up: OpenType ligatures from `w14:ligatures` (#2351) and the Asian Typography tab (#323) landed. |
| Styles and themes | 8 | 77% | 74% | 8–12 | Gallery, pane, create/modify, style sets, themes. Style Inspector landed (#236). Missing: style separators, linked-style edge cases; Word ships 11 Quick Style sets plus dozens of themes, we ship our own smaller set. **2026-11-28:** Up: Manage Styles landed (#270, #323). Style separators still missing; the port changed the Styles gallery look (#7678, #7679). |
| Lists | 6 | 78% | 78% | 5–8 | Bullets, numbering, multilevel, restart, `w:lvlOverride` levels (#134), Word's list AutoFormat and Enter/Backspace behaviour. Missing: Define New Multilevel List dialog depth, list styles, legal numbering edge cases. **2026-11-28:** No change: no landed work on the missing items found. |
| Tables | 8 | 78% | 76% | 10–16 | Merge/split, styles (cell text takes style formatting, #104), custom table styles saved in the .docx (#256), Word 2013 edge, floating tables, rows split across pages, sort, formula, cell gridlines (#243), Draw Table and Eraser (#303), tables nested 18 deep at most, so a .json save or AutoRecover snapshot reads back even with rich content in the deepest cell (#1596, #3618; the .docx reader and writer keep 24; Word has no limit). Cell Margins opens an editable dialog initialized from table defaults and preserves unchanged values (#1960). Missing: splitting or erasing around vertically merged cells, nested-table polish. Dragging column and row borders and the resize handle on the page (#217) and the column and row markers on the rulers (#700) landed, with Word's Ctrl, Alt, left-edge and selected-cells drags (#711), and so did selecting columns, rows and cells, the "+" insert buttons, the move handle and double-click AutoFit on the page, Select Column, and drags and Shift+arrows over cells selecting whole cells; right-clicking a cell offers the table's commands, following the selection as in Word (Delete Cells, Rows, Columns or Table, Merge and Split Cells, Distribute, AutoFit, Text Direction, Insert Caption…, Table Properties…); cell text direction landed (#245). **2026-11-28:** Up: Split Cells on merged cells and Convert Text to Table dialogs (#2592, #2913), table paste into cells (#6742). Open: Convert Text to Table drops section breaks (#5548, critical). |
| Page layout and sections | 7 | 74% | 70% | 12–20 | Margins, size, columns, breaks, page borders, line numbers, vertical alignment, drop caps, hyphenation. Vertical sections (tbRl/btLr) landed (#491). Detail: [layout-parity.md](layout-parity.md). **2026-11-28:** Up: newspaper columns balance (#353, #6821) and RTL sections landed (#362). |
| Headers, footers, page numbers, fields | 5 | 74% | 70% | 8–12 | First/even/odd, link to previous, TOC as an updatable field (#52), cross-references to real bookmarks (#227). Field coverage is a subset of Word's ~90 field codes. **2026-11-28:** Up: field codes shown, edited, locked and stepped through (#349) and a Field dialog (#5062). |
| Footnotes and endnotes | 3 | 60% | 60% | 3–5 | Placed and editable, numbers from Word files (#103); long notes continue onto the next page under the continuation separator (#352). Footnote and Endnote dialog with options per section: below text, end of section, number format, start at, restart each section or page, custom mark, convert (#385). **2026-11-28:** No change: small fixes only (#2647, #1663). |
| References (TOC, citations, bibliography, captions, index, TOA) | 5 | 65% | 65% | 12–20 | Working first versions, Zotero integration (#189), Zotero/Mendeley `ADDIN` fields round-trip. Caption, Index, Mark Entry, Custom TOC, Table of Figures and Create/Edit Source dialogs; updates honour the TOC (`\o \u \t \f \n \p \h`), table of figures (`\c \a \n \p`, any caption label, so a list of tables sits beside a list of figures; #3013), INDEX (`\c \e \h \r`), XE (`\b \i \t \r`) and SEQ/STYLEREF chapter switches (#402); Insert Caption… on the right-click menu of pictures, shapes, text boxes and charts (#1230). All 12 of Word's bibliography styles (APA, MLA, Chicago, IEEE, Harvard, ISO 690 author-date and numerical, Turabian, GB/T 7714, GOST name and title sort, SIST02; #383); bibliography sources saved in DOCX (#790). Manage Sources imports Word's bibliography file (`b:Sources`, `Sources.xml`, #2640). **2026-11-28:** No change: inserting a citation mid-paragraph deletes the rest of it (#7045, critical, open). |
| Review (proofing UI, comments, track changes, compare, protect) | 8 | 72% | 72% | 15–25 | Comment balloons, tracked insert/delete incl. paragraph marks (#244, #125), Compare / Combine with comparison settings (case, white space, formatting, tables, word or character level, #412), Restrict Editing pane with formatting and editing restrictions, exceptions for everyone and a password (#412). Formatting revisions (#41): kept in DOCX, recorded while tracking, accepted/rejected, "Formatted: …" balloons and change bars. Moves (#400): kept in DOCX, recorded on a tracked cut and paste, accepted/rejected at either end, green markup and "Moved from/to" balloons. Show revisions in balloons takes tracked deletions in the body out of the text into "Deleted: …" balloons (insertions stay inline, as in Word; deletions in headers, footers, notes and text boxes, and in print and PDF, stay inline). Missing: drag-and-drop moves, insert/delete balloons, Translate, Block Authors, modern comment threads/mentions. Lowered: these gaps are confirmed by source (no `rPrChange` anywhere). **2026-11-28:** No change: Compare still loses content in several cases (#6273, #5571, #3749, open). |
| Proofing (spelling, grammar, thesaurus, languages) | 5 | 52% | 44% | 20–40 | English, Polish, Portuguese, Italian and Czech (system Hunspell, #1048), chosen per run from its language (`w:lang`): English word list (Moby plus our supplement of modern words such as "desktop", #520) and rule-based grammar; Polish against the installed Hunspell dictionary through a Hunspell-style affix engine, Polish grammar rules and TeX hyphenation patterns (2026-10-10); Portuguese (pt-BR) against the installed VERO Hunspell dictionary — the affix engine reads its `FLAG UTF-8` flags, continuation classes and forbidden spellings — with accent-first suggestions, conservative grammar rules and TeX patterns (2026-10-12); Italian (it-IT) against the installed Hunspell dictionary through the same affix engine, with accent-first suggestions and conservative grammar rules. Languages with neither a built-in nor an installed dictionary are left unmarked. The custom dictionary persists across sessions (#40), and freestanding custom dictionary files (such as Microsoft Word's CUSTOM.DIC in UTF-16LE with BOM) can be selected in File › Options › Proofing (#5840). Word ships 120 proofing tools for ~50 languages plus Editor (style refinements, similarity). Issues #25, #40, #100. **2026-11-28:** Up: 10 built-in proofing languages (was 5; [gaps.md](gaps.md) #8) and Language packs in Options (#5208, #5515). Still far from Word's ~50. |
| Mailings | 2 | 70% | 70% | 6–10 | Mail merge from CSV, fields, rules (IF, SKIPIF, NEXT, NEXTIF, evaluated alike in preview and merge), fields in headers/footers (one section per letter), preview, envelopes, labels. Select Recipients takes a typed list, CSV (#247) or a sheet of an Excel (.xlsx/.xlsm) or OpenDocument (.ods) workbook, with Select Table to pick the sheet (#334); no Outlook/Contacts/Access data sources, no email merge. **2026-11-28:** No change: no new data sources landed. |
| Pictures, shapes, text boxes, WordArt | 6 | 64% | 60% | 20–30 | Insert, crop, recolour, styles, floating placement like Word (#136), wrap (square/top-bottom/behind/front), text boxes edit and overflow (#46), VML text boxes (#242), free rotation and flips with a rotation handle (#332), text-box text direction (90°, 270°, stacked), Align Text and linked text boxes (#369), Icons: an original icon library drawn in code with a searchable picker, inserted as pictures and recoloured with Icon Color (#309), Drawing Canvas with Fit/Expand/Scale and DOCX `wpc:wpc` (#344; members edited by command, not yet dragged inside the canvas; the canvas rotates and flips as a whole). Missing: text in a freely rotated text box, shape effects, online pictures, screenshot (WordArt effects and glued connectors landed in #416). **2026-11-28:** Up: Group (#267, #323) and Tight/Through contour wrap (#354) landed; Format Shape pane gained Line and Layout sections (#5896). |
| Equations | 1 | 78% | 75% | 4–8 | OMML read/write, OpenType MATH layout, in-place editor with an Equation tab (#191); typed `\int`, `\sum`… + Space wait for their limits (`_a^b`), any character that can't continue `\name` corrects it (`\int_0^1`), and an operator built without an operand takes the caret into it, as observed in Word for Windows on #4938 (#4917, `equation::tests::an_autocorrected_operator_waits_for_its_limits`). Missing: ink equations. **2026-11-28:** Up: long display equations wrap at operators (#326). The port broke the Equation tab galleries (#7975). |
| Charts, SmartArt, Draw/ink, 3D models, icons | 4 | 30% | 3% | 70–110 | Icons landed (#309; an original library drawn in code). Draw: pens, pencil, highlighter, stroke eraser and Hide Ink (#307), ink saved as DrawingML freeforms; Lasso Select (move, recolour, delete), Add Pen gallery, Ink to Shape (line, arrow, rectangle, ellipse, triangle, polygon) and Ink Replay (#395); Ink to Math, pressure and Word's own InkML missing; charts: Insert › Chart makes column, bar (clustered and stacked), line, area, pie, doughnut and scatter charts with Chart Design (change type, Edit Data grid, title, legend, data labels) and saves them as real chart parts (#409); charts from Word are drawn (#292) and kept on save (#319) but stay read-only; SmartArt is drawn and kept (#292, #319); Insert › SmartArt (#497) creates and edits list, process, cycle, hierarchy, pyramid, radial, matrix and Venn graphics with our own layouts, a Text Pane and the SmartArt Design tab, saved as diagram parts with the drawing; SmartArt from other programs stays read-only. **2026-11-28:** Re-scored from 3%, which predates Insert › Chart (#409) and Insert › SmartArt (#497): WordCraft's own charts and SmartArt are editable, Word's are drawn and kept (#292, #319) but read-only. The port broke the Insert Diagram dialog and Diagram Design tab (#7973, #7974). |
| View (modes, zoom, panes, windows) | 3 | 70% | 72% | 6–10 | Print/web/draft/read/focus, dark page (#194), pages side by side when zoomed out (#251), navigation pane; Outline view with the Outlining tab: levels, promote/demote, moving with collapsed content, expand/collapse, Show Level, first line only, text formatting (#493). Switch Windows, Arrange All, View Side by Side and Synchronous Scrolling across the native windows (#322). Missing: Split, Master Document, Immersive Reader depth. **2026-11-28:** Down: port regressions in the View tab and Read Mode (#7985, #7988, #8019, #8020); #7988 fixed by #8025. |
| Backstage, printing, options | 3 | 64% | 58% | 12–20 | New/Home pages (#254), save prompts (#151), web printing via the browser (#209). Desktop printing still goes through PDF; Options has a fraction of Word's panes. **2026-11-28:** Up: native printing through craft-print (#783) with N-up, booklets and scale to paper (#641, #2108), and Word's Options panes (#492). Port regressions in File › Options and the File menu (#7987, #8018, #8022). |
| Right-to-left and complex scripts | 1 | 58% | 50% | 15–25 | UAX #9, Arabic shaping, RTL paragraphs (#207). No kashida justification; open bug reports (#215, #211, #199, #66, #63, #48, #19) need re-testing against #207. **2026-11-28:** Up: RTL tables and sections (#362), letters join across formatting (#4093), Hebrew and Arabic copy from PDF as words (#1383), Arabic interface mirrored. Kashida still missing; #199 and #66 open; screen readers get wrong RTL positions since the port (#7823). |
| East Asian typography | 1 | 35% | 25% | 13–22 | IME input works (winit fixes pending, #155–#164). Vertical text in sections, text boxes and cells with upright ideographs (#491; no `vert` glyph alternates). Ruby/Phonetic Guide with DOCX round trip (#288); document grid (lines per page, characters per line, #391). Two lines in one and horizontal in vertical (`w:eastAsianLayout`) are kept on save but not laid out. No Asian line-break options. **2026-11-28:** Up: Asian Typography tab (#323), automatic Asian/Latin spacing laid out (#2358), Enclose Characters (#297). |
| Accessibility | 1 | 45% | 50% | 10–18 | AccessKit enabled in eframe. Alt Text pane for pictures, shapes, text boxes, groups, charts and tables with Mark as decorative, all round-tripping in DOCX (#386). The Accessibility pane groups errors, warnings and tips with jump-to and one-click fixes; rules for alt text, heading order, header rows, blank table rows/columns, merged cells, low contrast (WCAG ratio), floating objects and blank paragraphs. Screen-reader access to the document canvas is still untested (#18); no reading-order tools. The document canvas describes its text, headings, lists, tables, links, pictures and caret to screen readers through AccessKit (#488); Windows Magnifier follows the caret, onto a new line too (#1119). **2026-11-28:** Down: since the port, screen readers get wrong positions for right-to-left and vertical text (#7823, P0); a macOS accessibility client can freeze the UI (#6893). |
| Typing, selection, clipboard, undo, find/replace | 12 | 85% | 85% | 8–12 | Typing parity pinned by `tests/typing.rs` ([typing-parity.md](typing-parity.md)). Paste Special (#235), Advanced Find (#234) and Column Selection (#237) landed; Clipboard pane still missing (PR #264 open). |
| Character and paragraph formatting | 11 | 82% | 85% | 8–12 | Nearly every property, Font/Paragraph dialogs, character border, Phonetic Guide (#288), Enclose Characters (#297). Kerning for fonts in the Font dialog. Missing: Asian Typography, ligature/stylistic-set options in the Font dialog's Advanced tab. |
| Styles and themes | 8 | 74% | 75% | 8–12 | Gallery, pane, create/modify, style sets, themes. Style Inspector landed (#236). Missing: Manage Styles (#270 open), style separators, linked-style edge cases; Word ships 11 Quick Style sets plus dozens of themes, we ship our own smaller set. |
| Lists | 6 | 78% | 75% | 5–8 | Bullets, numbering, multilevel, restart, `w:lvlOverride` levels (#134), Word's list AutoFormat and Enter/Backspace behaviour. Missing: Define New Multilevel List dialog depth, list styles, legal numbering edge cases. |
| Tables | 8 | 76% | 72% | 10–16 | Merge/split, styles (cell text takes style formatting, #104), custom table styles saved in the .docx (#256), Word 2013 edge, floating tables, rows split across pages, sort, formula, cell gridlines (#243), Draw Table and Eraser (#303), tables nested 18 deep at most, so a .json save or AutoRecover snapshot reads back even with rich content in the deepest cell (#1596, #3618; the .docx reader and writer keep 24; Word has no limit). Cell Margins opens an editable dialog initialized from table defaults and preserves unchanged values (#1960). Missing: splitting or erasing around vertically merged cells, nested-table polish. Dragging column and row borders and the resize handle on the page (#217) and the column and row markers on the rulers (#700) landed, with Word's Ctrl, Alt, left-edge and selected-cells drags (#711), and so did selecting columns, rows and cells, the "+" insert buttons, the move handle and double-click AutoFit on the page, Select Column, and drags and Shift+arrows over cells selecting whole cells; right-clicking a cell offers the table's commands, following the selection as in Word (Delete Cells, Rows, Columns or Table, Merge and Split Cells, Distribute, AutoFit, Text Direction, Insert Caption…, Table Properties…); cell text direction landed (#245). |
| Page layout and sections | 7 | 70% | 72% | 12–20 | Margins, size, columns, breaks, page borders, line numbers, vertical alignment, drop caps, hyphenation. Columns don't balance; RTL sections missing. Vertical sections (tbRl/btLr) landed (#491). Detail: [layout-parity.md](layout-parity.md). |
| Headers, footers, page numbers, fields | 5 | 70% | 70% | 8–12 | First/even/odd, link to previous, TOC as an updatable field (#52), cross-references to real bookmarks (#227). Field coverage is a subset of Word's ~90 field codes; Field dialog missing. |
| Footnotes and endnotes | 3 | 60% | 60% | 3–5 | Placed and editable, numbers from Word files (#103); long notes continue onto the next page under the continuation separator (#352). Footnote and Endnote dialog with options per section: below text, end of section, number format, start at, restart each section or page, custom mark, convert (#385). |
| References (TOC, citations, bibliography, captions, index, TOA) | 5 | 65% | 60% | 12–20 | Working first versions, Zotero integration (#189), Zotero/Mendeley `ADDIN` fields round-trip. Caption, Index, Mark Entry, Custom TOC, Table of Figures and Create/Edit Source dialogs; updates honour the TOC (`\o \u \t \f \n \p \h`), table of figures (`\c \a \n \p`, any caption label, so a list of tables sits beside a list of figures; #3013), INDEX (`\c \e \h \r`), XE (`\b \i \t \r`) and SEQ/STYLEREF chapter switches (#402); Insert Caption… on the right-click menu of pictures, shapes, text boxes and charts (#1230). All 12 of Word's bibliography styles (APA, MLA, Chicago, IEEE, Harvard, ISO 690 author-date and numerical, Turabian, GB/T 7714, GOST name and title sort, SIST02; #383); bibliography sources saved in DOCX (#790). Manage Sources imports Word's bibliography file (`b:Sources`, `Sources.xml`, #2640). |
| Review (proofing UI, comments, track changes, compare, protect) | 8 | 72% | 75% | 15–25 | Comment balloons, tracked insert/delete incl. paragraph marks (#244, #125), Compare / Combine with comparison settings (case, white space, formatting, tables, word or character level, #412), Restrict Editing pane with formatting and editing restrictions, exceptions for everyone and a password (#412). Formatting revisions (#41): kept in DOCX, recorded while tracking, accepted/rejected, "Formatted: …" balloons and change bars. Moves (#400): kept in DOCX, recorded on a tracked cut and paste, accepted/rejected at either end, green markup and "Moved from/to" balloons. Show revisions in balloons takes tracked deletions in the body out of the text into "Deleted: …" balloons (insertions stay inline, as in Word; deletions in headers, footers, notes and text boxes, and in print and PDF, stay inline). Missing: drag-and-drop moves, insert/delete balloons, Translate, Block Authors, modern comment threads/mentions. Lowered: these gaps are confirmed by source (no `rPrChange` anywhere). |
| Proofing (spelling, grammar, thesaurus, languages) | 5 | 44% | (in Review) | 20–40 | English, Polish, Portuguese, Italian and Czech (system Hunspell, #1048), chosen per run from its language (`w:lang`): English word list (Moby plus our supplement of modern words such as "desktop", #520) and rule-based grammar; Polish against the installed Hunspell dictionary through a Hunspell-style affix engine, Polish grammar rules and TeX hyphenation patterns (2026-10-10); Portuguese (pt-BR) against the installed VERO Hunspell dictionary — the affix engine reads its `FLAG UTF-8` flags, continuation classes and forbidden spellings — with accent-first suggestions, conservative grammar rules and TeX patterns (2026-10-12); Italian (it-IT) against the installed Hunspell dictionary through the same affix engine, with accent-first suggestions and conservative grammar rules. Other languages are left unmarked. The custom dictionary persists across sessions (#40), and freestanding custom dictionary files (such as Microsoft Word's CUSTOM.DIC in UTF-16LE with BOM) can be selected in File › Options › Proofing (#5840). Word ships 120 proofing tools for ~50 languages plus Editor (style refinements, similarity). Issues #25, #40, #100. |
| Mailings | 2 | 70% | 70% | 6–10 | Mail merge from CSV, fields, rules (IF, SKIPIF, NEXT, NEXTIF, evaluated alike in preview and merge), fields in headers/footers (one section per letter), preview, envelopes, labels. Select Recipients takes a typed list or CSV (#247); no Excel/Outlook/Contacts data sources, no email merge. |
| Pictures, shapes, text boxes, WordArt | 6 | 60% | 60% | 20–30 | Insert, crop, recolour, styles, floating placement like Word (#136), wrap (square/top-bottom/behind/front), text boxes edit and overflow (#46), VML text boxes (#242), free rotation and flips with a rotation handle (#332), WordArt: text fill (solid, gradient, none), outline, shadow, glow and reflection with our own styles, and Transform warps along arch, circle, wave, slant, inflate/deflate, chevron and triangle (other presets kept and drawn flat), connectors (straight, elbow, curved, arrowheads) glued to shapes' connection sites and re-routed when those move (#416). Missing: tight/through contour wrap, rotated text-box text, group (#267 open), shape effects, WordArt 3-D/bevel and editing text in its bent form, connector routing around shapes, Drawing Canvas, Icons, online pictures, screenshot. |
| Mailings | 2 | 70% | 70% | 6–10 | Mail merge from CSV, fields, rules (IF, SKIPIF, NEXT, NEXTIF, evaluated alike in preview and merge), fields in headers/footers (one section per letter), preview, envelopes, labels. Select Recipients takes a typed list, CSV (#247) or a sheet of an Excel (.xlsx/.xlsm) or OpenDocument (.ods) workbook, with Select Table to pick the sheet (#334); no Outlook/Contacts/Access data sources, no email merge. |
| Pictures, shapes, text boxes, WordArt | 6 | 60% | 60% | 20–30 | Insert, crop, recolour, styles, floating placement like Word (#136), wrap (square/top-bottom/behind/front), text boxes edit and overflow (#46), VML text boxes (#242), free rotation and flips with a rotation handle (#332), text-box text direction (90°, 270°, stacked), Align Text and linked text boxes (#369), Icons: an original icon library drawn in code with a searchable picker, inserted as pictures and recoloured with Icon Color (#309), Drawing Canvas with Fit/Expand/Scale and DOCX `wpc:wpc` (#344; members edited by command, not yet dragged inside the canvas; the canvas rotates and flips as a whole). Missing: tight/through contour wrap, text in a freely rotated text box, group (#267 open), shape effects, WordArt, connectors, online pictures, screenshot. |
| Equations | 1 | 75% | 20% (with Draw) | 4–8 | OMML read/write, OpenType MATH layout, in-place editor with an Equation tab (#191); typed `\int`, `\sum`… + Space wait for their limits (`_a^b`), any character that can't continue `\name` corrects it (`\int_0^1`), and an operator built without an operand takes the caret into it, as observed in Word for Windows on #4938 (#4917, `equation::tests::an_autocorrected_operator_waits_for_its_limits`). Missing: line breaking of long display equations, ink equations. |
| Charts, SmartArt, Draw/ink, 3D models, icons | 4 | 3% | (20% with equations) | 70–110 | Icons landed (#309; an original library drawn in code). Draw: pens, pencil, highlighter, stroke eraser and Hide Ink (#307), ink saved as DrawingML freeforms; Lasso Select (move, recolour, delete), Add Pen gallery, Ink to Shape (line, arrow, rectangle, ellipse, triangle, polygon) and Ink Replay (#395); Ink to Math, pressure and Word's own InkML missing; charts: Insert › Chart makes column, bar (clustered and stacked), line, area, pie, doughnut and scatter charts with Chart Design (change type, Edit Data grid, title, legend, data labels) and saves them as real chart parts (#409); charts from Word are drawn (#292) and kept on save (#319) but stay read-only; SmartArt is drawn and kept (#292, #319); Insert › SmartArt (#497) creates and edits list, process, cycle, hierarchy, pyramid, radial, matrix and Venn graphics with our own layouts, a Text Pane and the SmartArt Design tab, saved as diagram parts with the drawing; SmartArt from other programs stays read-only. |
| View (modes, zoom, panes, windows) | 3 | 72% | 70% | 6–10 | Print/web/draft/read/focus, dark page (#194), pages side by side when zoomed out (#251), navigation pane; Outline view with the Outlining tab: levels, promote/demote, moving with collapsed content, expand/collapse, Show Level, first line only, text formatting (#493). Switch Windows, Arrange All, View Side by Side and Synchronous Scrolling across the native windows (#322). Missing: Split, Master Document, Immersive Reader depth. |
| Backstage, printing, options | 3 | 58% | 55% | 12–20 | New/Home pages (#254), save prompts (#151), web printing via the browser (#209). Desktop printing still goes through PDF; Options has a fraction of Word's panes. |
| Right-to-left and complex scripts | 1 | 50% | 55% | 15–25 | UAX #9, Arabic shaping, RTL paragraphs (#207). No RTL sections/tables, kashida justification or mirrored UI; open bug reports (#215, #211, #199, #66, #63, #48, #19) need re-testing against #207. |
| East Asian typography | 1 | 25% | not rated | 13–22 | IME input works (winit fixes pending, #155–#164). Vertical text in sections, text boxes and cells with upright ideographs (#491; no `vert` glyph alternates). Ruby/Phonetic Guide with DOCX round trip (#288); document grid (lines per page, characters per line, #391). Two lines in one (割注, `w:eastAsianLayout/@w:combine`) is laid out: two half-size sub-lines inside one line with round or square brackets, in horizontal and vertical text; horizontal in vertical (`w:vert`) is kept on save but not laid out. No enclose characters, Asian line-break options. |
| Accessibility | 1 | 50% | not rated | 10–18 | AccessKit enabled in eframe. Alt Text pane for pictures, shapes, text boxes, groups, charts and tables with Mark as decorative, all round-tripping in DOCX (#386). The Accessibility pane groups errors, warnings and tips with jump-to and one-click fixes; rules for alt text, heading order, header rows, blank table rows/columns, merged cells, low contrast (WCAG ratio), floating objects and blank paragraphs. Screen-reader access to the document canvas is still untested (#18); no reading-order tools. The document canvas describes its text, headings, lists, tables, links, pictures and caret to screen readers through AccessKit (#488); Windows Magnifier follows the caret, onto a new line too (#1119). |
| Agent control (CLI, MCP, control channel, macro record/playback) | 0 | beyond Word | 100%+ | — | Every action is a command id usable from CLI, MCP and a keyed control port. Word has VBA and Office.js instead (see Ecosystem). |

Weighted feature depth: **~71%** (was ~68%; Σ weight × parity / 100 over the table): (12·85 + 11·84 + 8·77 + 6·78 + 8·78 + 7·74 + 5·74 + 3·60 + 5·65 + 8·72 + 5·52 + 2·70 + 6·64 + 1·78 + 4·30 + 3·70 + 3·64 + 1·58 + 1·35 + 1·45) / 100 = 71.4. The Mailings and Pictures rows were listed twice; the older copy of each was removed. Neither sum counted the copies.

## Readiness numbers: full, mainstream practitioner, essentials user

Three numbers, each with its own hours. The
**full** number is the additive weighted sum over the dimension table below. **Mainstream** and
**essentials** average depth over the areas in scope, then multiply by written-down discounts for
what still stops real work. The stage follows the full number and the core-workflow gate.

| Audience | Ready | Opus 5.5 agent wall-clock hours to ~95% | Work that dominates |
|---|---|---|---|
| Full target (ready for real work) | **~63%** (was ~60%) | **~675–1,150 h** (70–80% parallelizes) | Breadth: charts/SmartArt/Draw, localization and proofing languages, East Asian and RTL typography, `.doc` writing, PDF Reflow, ecosystem; plus everything below |
| Mainstream practitioner | **~56%** (was ~55%) | **~325–550 h** (~65% parallelizes) | Finishing #7671 (multi-window data loss #7822 first), DOCX real-world fidelity and preserving charts/SmartArt, pagination fidelity, formatting revisions, dialog depth, objects, stability |
| Essentials user | **~62%** (was ~63%) | **~105–165 h** (~50% parallelizes) | The #7671 regressions an essentials user meets (#7822, idle CPU #7674, dialog labels #7976), install/launch stability, opening files people send (corpus subset, chart fallbacks), native printing, picture handling, English spelling depth |

Hours are calibrated as in [Calibration](#calibration-of-hours-from-this-repos-history) and are
subsets: essentials ⊂ mainstream ⊂ full. Mainstream to ~95%: its areas' depth (~180–280 h) plus
the file-exchange, stability and interaction work behind the discounts (~135–225 h). Essentials to
~95%: launch/install stability (15–25 h), opening received files (30–50 h), native printing (6–10
h), pictures and tables (12–18 h), spelling depth (8–12 h), polish (10–20 h).
2026-11-28: each audience's hours are the 2026-10-10 hours plus the #7671 work it meets (full and
mainstream ~25–45 h, essentials ~15–25 h). The areas were not re-priced one by one, so work done
since 2026-10-10 (native printing, column balancing) is not yet taken off.

### The discounts (evidence)

| Discount | Mainstream | Essentials | Evidence |
|---|---|---|---|
| Interaction fidelity | ×0.93 | — | Typing pinned to Word (`tests/typing.rs`), ribbon, keytips, mini-toolbar; about 100 dialog names (`dialogs::route`, was 16 modal dialogs), 140 (macOS) / 158 (Linux, Windows) of Word's ~250 shortcuts ([gaps.md](gaps.md) #24), picture and shape complaints closed (#82, #142). Held at ×0.93, not raised, because of port regressions: caret moves stop at 255-character runs (#7826), Customize Keyboard can't assign a shortcut (#7971), dialog labels missing or clipped (#7976, #7982) |
| Discoverability and UI clarity | — | ×0.93 (was ×0.95) | Word-style ribbon a Word user already knows, command search, keytips; but since the port the View tab lost group labels (#7985), command search lost locations and shortcuts (#7983), disabled buttons are unreadable (#7978) and disabled-reason tooltips are gone (#7824) |
| Stability on real machines | ×0.87 (was ×0.90) | ×0.90 (launch and install) | Never-crash standard, hostile-param fuzzing, panic guard; old freezes and install conflicts closed (#77, #59, #31, #218, #64, #73, #106, #51). But the port added multi-window data loss (#7822, P0) and ~85% idle CPU (#7674); open: closing or crashing with a second document (#5809, #5563), Windows freezes (#6104, #5801), GPU-reset panic (#7187), startup failures (#170, #6031, #5363, #7096) and data-loss bugs (#7045, #7069, #5548). Launch and install held: old failures closed, new ones opened |
| Exchanging files with Word users | ×0.92 (was ×0.90) | ×0.92 (opening files people send) | Word opens our .docx; `.doc` import; charts, SmartArt and OLE now kept on save (#319), encrypted files open (#55), double-click open on macOS released (#223). Still no real-world corpus test; DOCX drops modern charts with a text fallback (#7238); legacy `.doc` import loses table merges, padding and alignment (#7300–#7306), which holds essentials at ×0.92 |
| Product | **×0.744** (0.93 × 0.87 × 0.92; was ×0.753) | **×0.770** (0.93 × 0.90 × 0.92; was ×0.787) | |

### Full target (ready for real work): ~63%

The additive weighted sum over the [dimension table](#by-dimension): **0.30·71 + 0.20·65 + 0.15·60 +
0.10·62 + 0.10·45 + 0.05·70 + 0.04·45 + 0.03·95 + 0.01·45 + 0.02·15 = 62.9 ≈ 63%** (range 58–66%).
Was 0.30·68 + 0.20·60 + 0.15·55 + 0.10·65 + 0.10·50 + 0.05·75 + 0.04·27 + 0.03·95 + 0.01·40 +
0.02·15 = 60.5 (the old formula wrote 25 for Localization; the table said 27). No
multiplicative discounts: stability, file formats, layout and UI are weighted dimensions here.

### Mainstream practitioner: ~56%

The typical professional Word user (office, legal, academic, writing) in their own language, weekly
work only. Left out: equations, mail merge, Draw/ink, East Asian and right-to-left typography,
accessibility tools, proofing in other languages, add-ins/VBA, Copilot, cloud and co-authoring,
dictation and pens.

| Area | Weight | Depth |
|---|---|---|
| Typing, selection, clipboard, undo, find/replace | 17 | 85% |
| Character and paragraph formatting | 16 | 84% (was 82%) |
| Styles | 9 | 77% (was 74%) |
| Tables | 9 | 78% (was 76%) |
| Review (comments, track changes) | 9 | 72% |
| Lists | 8 | 78% |
| Page layout and sections | 6 | 74% (was 70%) |
| Headers, footers, page numbers, fields | 5 | 74% (was 70%) |
| Proofing in the user's language (English) | 5 | 60% (was 55%) |
| Pictures, shapes, text boxes | 5 | 64% (was 60%) |
| References (TOC, captions, citations) | 4 | 65% |
| Footnotes | 2 | 60% |
| Charts and SmartArt (pasted from Excel or received) | 2 | 25% (was 3%) |
| Print and PDF | 2 | 72% (was 65%) |
| View | 1 | 70% (was 72%) |

Base ≈ **75%** (75.3; was 73.1); **75.3% × 0.744 = 56.0 ≈ 56%**. English proofing: American, British and Canadian spelling each against its own word list ([gaps.md](gaps.md) #8). Received charts are drawn and kept (#292, #319) but read-only. Print and PDF: native printing (#783, #641).

### Essentials user: ~62%

Someone who uses only the core of Word: create or open a document, type and format it, a list, a
picture, a simple table, spelling, undo, save, PDF or print, default settings. Advanced options,
professional workflows and file-exchange edge cases are left out, as is everything left out of
mainstream.

| Feature | Weight | Depth |
|---|---|---|
| Typing, selection, copy/paste, undo | 20 | 85% |
| Font, size, bold/italic/underline, colour, highlight | 15 | 88% |
| New, open, save, AutoSave, templates | 12 | 78% (was 80%) |
| Alignment, line spacing, indents | 8 | 85% |
| Bullets and numbering | 8 | 85% |
| Spelling (English) | 8 | 68% (was 65%) |
| Insert, move and resize a picture | 7 | 68% (was 65%) |
| Simple table | 6 | 80% (was 78%) |
| Heading styles from the gallery | 5 | 78% |
| Print and export PDF | 5 | 78% (was 70%) |
| Find and replace | 3 | 85% |
| Page numbers and a simple header | 3 | 75% |

Base ≈ **81%** (80.8; was 80.0); **80.8% × 0.770 = 62.2 ≈ 62%**. Open and save down for multi-window data loss (#7822) and recent documents that don't open on Linux (#7322); pictures up as #82 and #142 closed; print up for native printing (#783).

### User evidence (GitHub, 2026-10-10; no issue was filed by a storytold org member)

- **120 issues** filed by 80+ outside users in 5 days; about 60 closed, most fixed within a day.
- **Praise:** 4 issues or comments ("Awesome job guys!" #28, "amazing how much it advanced" #146,
  "appreciate the repo" #57, thanks in #73/#51). **"Switched from Word" reports: 0.**
- **Open issues by kind** (hand-classified, ~56 open at classification): **~21 core-path bugs**
  (install/launch: #64, #73, #106, #51, #47, #170, #218; hangs: #77, #59, #31; editing: #82, #142,
  #44, #45, #217, #95; files and saving: #187, #195, #279, #18; printing #15; several may already
  be fixed on main), **~11 right-to-left and language** reports (#19, #48, #63, #66, #199, #211,
  #215, #25, #40, #56, #100), **~24 feature requests or minor bugs** (catalog parity, macros,
  passwords, cloud, theming).
- Reading: people are trying WordCraft as a Word replacement and report core-path problems more
  than niche ones; the install and stability discount is earned.

## By dimension

Weights are our estimate of how much each dimension decides whether a professional can switch from
Word. Their weighted sum is the **full ready for real work** number.

| Dimension | Weight | Parity | Was (2026-10-10) | Hours to full | Doc | Evidence |
|---|---|---|---|---|---|---|
| Features (depth, table above) | 30% | 71% | 68% | 200–325 (was written 210–335; corrected from the rows) | this file | Weighted table above. Up: Field dialog, column balancing, Group, contour wrap, native printing, 10 proofing languages, Insert › Chart and SmartArt re-scored (#349, #353, #267, #354, #783, #409, #497); down for port regressions in View, Accessibility and Equation galleries (#7985, #7823, #7975). Hours: the area table sums to 265–435 h; the Page layout, Footnotes, RTL and East Asian rows (43–72 h) are counted under Layout and the Proofing row (20–40 h) under Localization, so they aren't counted twice |
| File formats (DOCX fidelity first) | 20% | 65% | 60% | 185–300 | [file-format-parity.md](file-format-parity.md) | Up: charts, SmartArt and OLE kept on save (#319), encrypted packages open and save (#55, #281), Word 2003 XML opens and saves (#548, #1081), content controls kept (#381), a structural `.docx` checker (#5875). Still no real-world corpus test (gap #1); open critical file bugs: modern charts dropped with a text fallback (#7238), Word 2010 number formats lost (#5318), Compare drops the comments part (#6273); legacy `.doc` table import losses (#7300–#7306) |
| Layout and pagination fidelity | 15% | 60% | 55% | 90–145 | [layout-parity.md](layout-parity.md) | Up: all three missing items named here landed: column balancing (#353, #6821), footnote continuation (#352) and the document grid (#391); RTL sections (#362). Still: Aptos has no metric-matched substitute, so lines break differently from Word; no page-by-page comparison with Word; compatibility modes beyond 15 partial ([gaps.md](gaps.md) #4) |
| UI/UX fidelity | 10% | 62% | 65% | 65–100 + #7671 | [ui-parity.md](ui-parity.md) | Before the port it rose: about 100 dialog names (was 16), 140/158 shortcuts (was 125), Customize Keyboard and Customize Ribbon/Quick Access (#368, #379). The port took more back: 45 of #7671's 59 sub-issues are open, among them Customize Keyboard can't assign a shortcut (#7971), dialog labels missing or text clipped (#7976, #7982), previews shrunk (#7977), unreadable disabled buttons (#7978) and the ribbon 12 px short (#7680); #8025 and #8031 fixed #7988 and #7970 |
| Stability | 10% | 45% | 50% | 25–45 + #7671 P0s | [gaps.md](gaps.md) | Down: the port added multi-window data loss (#7822, P0). Open: closing or crashing with a second document (#5809, #5563), Windows freezes (#6104, #5801), a GPU-reset panic (#7187), startup failures (#170, #6031, #5363, #7096), data-loss bugs (#7045, #7069, #5548); 47 open issues marked critical. Old freezes and the no-admin write failure are closed (#77, #59, #31, #218). Seven weeks of field history now, not 5 days |
| Performance | 5% | 70% | 75% | 10–20 | [layout-parity.md](layout-parity.md) | Down: since the port the app uses ~85% CPU while idle (#7674; #7719 merged, #7881, #7882, #7912, #7913 in review); starting a new document lagged 20+ s in v0.18.1 (#7688). 61 ms cold layout and 1.4 ms relayout on a 188-page document (measured 2026-10-06, not re-run: no bench for it); scrolling a 1,096-page one-table document ~2–5 ms a frame (#811); no large real-world documents measured |
| Localization | 4% | 45% | 27% | 75–120 + native review | [localization-parity.md](localization-parity.md) | Up. Measured at the `craft-i18n.rev` pin (`e56d262`): 36 locales have a non-empty `wordcraft.tsv`, and 28 of them are in the app's language list (English makes 29; Word has 30; was 13). `cargo xtask i18n-report`'s check, run on this branch, finds 510–595 strings missing in 19 of them and 841–934 in nine (de, et, ja, pt-br, sr, sr-latn, uk, zh-hans, zh-hant). Set against each catalog's translated rows, that is ~80–84% and ~70–73% complete; that's an upper bound, as some rows may be stale. The report prints no English total. No catalog has had a native-speaker review. Proofing: 10 built-in languages against Word's ~50 ([gaps.md](gaps.md) #8). The 8 other catalogs (bn, fa, he, id, ka, lv, nb, sk) aren't offered yet |
| Platforms | 3% | 95% | 95% | 5–10 | [ROADMAP.md](../ROADMAP.md) | No change: macOS (universal, signed), Windows x64/x86/arm64, Linux (AppImage/deb/rpm/Flatpak), FreeBSD, web. Launch failures on single setups (Raspberry Pi OS #7096, Windows without `Windows.Data.Pdf.dll` #6031) are counted under Stability. Word's iPad/iPhone/Android apps are out of scope |
| Hardware | 1% | 45% | 40% | 20–40 | [hardware-parity.md](hardware-parity.md) | Up: native printing on desktop through craft-print with printer choice, copies, duplex, N-up, booklets and scale to paper (#783, #641, #2108); Linux Read Aloud through espeak-ng or Speech Dispatcher. No pen pressure, no dictation; GPU drawing and HiDPI fine. Ink hours are in the Features row (Draw tab) |
| Ecosystem and plugins | 2% | 15% | 15% | 40–80 | [gaps.md](gaps.md) | No change: Zotero built in, macros record/play commands, `.docm` macros preserved (#172), Templates and Add-ins dialog with Organizer (#382). No VBA execution, no Office add-ins, no EndNote/Mendeley plugins, no cloud storage (WebDAV in progress, #4877) or co-authoring |
| AI features | 0% | 40% | 40% | 15–30 | [gaps.md](gaps.md) | No change: beyond Word for external agents (MCP, CLI). No in-app writing assistant; the chat and assistant PRs closed unmerged (#178, #815). Weight 0: Copilot is a paid add-on and not what decides a switch |

**Ready for real work = 0.30·71 + 0.20·65 + 0.15·60 + 0.10·62 + 0.10·45 + 0.05·70 + 0.04·45 +
0.03·95 + 0.01·45 + 0.02·15 = 62.9 ≈ 63%** (was 60.5 ≈ 60%).

## Methodology

- **Measured** numbers come from the source on origin/main: the catalog/registry diff (the same
  computation as `cargo xtask parity`), `#[test]` counts, i18n catalog rows, reader/writer element
  coverage (`grep` over `crates/docx`, `crates/docbin`, `crates/formats`) and the Word bundle
  listing. Nothing was built or run this pass (disk budget).
- **Estimated** numbers are judgements from that evidence plus Word's documented feature set. The
  previous estimate (~62% "real feature parity", 2026-10-06) measured feature depth only. This pass
  splits it into feature depth (67%, up: equations, .doc import, RTL, text boxes, Zotero landed) and
  ready-for-real-work (60%, additive weighted sum), which adds file fidelity, stability,
  localization and the rest. A multiplicative version (~47%) was briefly used the same day and
  reverted; no new evidence.
- **Why the hours went up** from "120–150 h to 100%" (2026-10-06): that figure left out
  localization, multilingual proofing, ecosystem, hardware, PDF Reflow and `.doc` writing, and
  priced DOCX corpus fidelity at 10 h. The new evidence is the Word bundle inventory (30 UI
  languages, 120 proofing tools, 12 bibliography styles), the 62 open issues as of 2026-10-10 (crashes, freezes,
  RTL reports) and the size of comparable work actually done (below).
- **2026-11-28 re-measure** (main `6fbf780789`, after the craft-ui port): each area and dimension
  was re-scored from the 1,863 PRs merged since 2026-10-10, the open bugs (814 labelled `bug`, 47
  marked critical), the companion docs (each last reviewed 2026-10-10 to 2026-10-12, with small
  updates through November) and epic #7671. A number moved only where landed work or an open
  regression supports it. The interface catalogs were counted at the `craft-i18n.rev` pin, and the missing-translation
  report was run once (see the Localization row). The app was not run, and nothing was compared with Word page by page.

### Calibration of hours (from this repo's history)

The repo is five days old (first commit 2026-10-05 20:23, `40c5d51` 2026-10-10): 124
commits, 95 merged PRs, ~85,600 lines of Rust. PRs are written by agents, so their size and
open-to-merge time bound the agent time:

| PR | Work | Lines added | PR open → merged |
|---|---|---|---|
| #191 | Equations: OMML import/export, math layout, editor and Equation tab | 9,666 | 5.2 h |
| #145 | Word 97-2003 `.doc` reader (spec-based) | 4,488 | 10.2 h |
| #189 | Zotero integration with a ribbon tab | 3,043 | 4.7 h |
| #207 | Right-to-left and Persian text (bidi, shaping, DOCX) | 2,048 | 4.2 h |
| #46 | Text boxes and floating objects (edit, drag, wrap, overflow) | 2,628 | 36.1 h (incl. review wait) |
| #136 | Place floating objects the way Word does (fidelity work) | 574 | 10.8 h |

Rule of thumb used: **a new, self-contained subsystem runs ~600–1,000 tested lines per agent hour**
(equations, Zotero, RTL: 4–10 h each); **fidelity work against Word's observed behaviour runs
~5–10× slower per line** (#136, #138, #104: 0.5–1 h per 100 lines, mostly comparing and testing).
Most of the remaining gap is the second kind, which is why the hours are high relative to the
code already written. About 70–80% of the hours parallelize across agents by area (formats, layout,
objects, localization, proofing are independent crates). Human time is needed for: native-speaker
review of translations, owner decisions (cloud/co-authoring scope, AI provider, VBA scope), a
licensed or commissioned metric-compatible Aptos substitute, and a real-world DOCX corpus that
can be used without committing Word output.

## Revision history

| Date | Change | Summary |
|---|---|---|
| 2026-10-15 | trivial | Complex scripts and right-to-left: Latin text with digits, hyphens, spaces and punctuation after a Persian or Arabic word reads as typed ("2-naphthol" no longer shows as "naphthol-2"), as in Word (#2150); no percentage change |
| 2026-10-26 | trivial | View › Window across the native windows (#322): View catalog 26/29 → 29/29; View row text only, percentages unchanged |
| 2026-10-30 | trivial | Equations: `\int`, `\sum` and the other n-ary operators typed with AutoCorrect wait for their limits: `_x^y` then Space gives the operator its limits, Space alone builds it without, and the operand typed next goes inside it; any character that can't continue `\name` corrects it (`\int_0^1`); observed in Word for Windows on #4938 (#4917); no percentage change |
| 2026-10-30 | trivial | Tables row: tables nest 18 deep at most, so a `.json` save or AutoRecover snapshot reads back, rich content in the deepest cell included (it was 24, which a `.json` save could not reopen); the .docx reader and writer still keep 24 (#3618); no percentage change |
| 2026-10-29 | trivial | Recipient labels continue across product-sized sheets instead of stopping after the first sheet (#4880). Filtered/sorted order, product geometry and single-label mode retained; readiness estimates unchanged. |
| 2026-10-29 | trivial | PDF figure tagging reuses requested paragraph prefixes within each export (#3614); alternative text, decorative roles and drawing/page order stay unchanged; synthetic controls, readiness estimates unchanged. |
| 2026-10-22 | trivial | East Asian typography row: 割注 (`w:eastAsianLayout/@w:combine`) laid out as two half-size sub-lines in one line; no percentage change |
| 2026-10-18 | trivial | References: Insert Table of Figures dialog; a table of figures lists any caption label (`TOC \c`), without label and number (`\a`), without page numbers (`\n`) or with them after the text (`\p`); Word's switch order is recognised and the leader kept on update (#3013); no percentage change |
| 2026-10-15 | trivial | Pictures, shapes, text boxes: Insert › Shapes adds the new shape beside the selection, as Word draws it, so a second shape no longer replaces the first (still selected after its insert) and selected text stays; a picture still replaces a selected picture, as in Word (#2019) |
| 2026-10-19 | trivial | Performance row: render threads reused while typing (#3027) |
| 2026-10-15 | trivial | Pictures, shapes, text boxes: Picture Styles, Picture Border and Artistic Effects draw again from the picture under them, so a second style replaces the first instead of framing the frame (Thick Frame then Simple Frame is a simple frame), a border replaces the border and keeps the style, a style replaces the border, and an effect replaces the effect (None removes it), as in Word; transparency was already absolute (#2052) |
| 2026-10-18 | trivial | References row: Manage Sources imports Word's `Sources.xml` bibliography file (#2640); no percentage change |
| 2026-10-16 | trivial | East Asian typography row: `w:eastAsianLayout` kept on save, not laid out; no percentage change |
| 2026-10-15 | trivial | Equations: a script or limit after `_` or `^` is the whole run of letters and digits (`V_dd`, `x^ab`), as in Word for Mac 16.113.4, and Linear format writes it bare (#1609) |
| 2026-10-15 | trivial | Tables: Cell Margins (#1960) opens initialized from table defaults and applies edits only after confirmation; per-cell margins remain intact |
| 2026-10-15 | trivial | Pictures, shapes, text boxes: Insert › Shapes adds the new shape beside the selection, as Word draws it, so a second shape no longer replaces the first (still selected after its insert) and selected text stays; a picture still replaces a selected picture, as in Word (#2019) |
| 2026-10-15 | trivial | Pictures, shapes, text boxes: Picture Styles, Picture Border and Artistic Effects draw again from the picture under them, so a second style replaces the first instead of framing the frame (Thick Frame then Simple Frame is a simple frame), a border replaces the border and keeps the style, a style replaces the border, and an effect replaces the effect (None removes it), as in Word; transparency was already absolute (#2052) |
| 2026-10-16 | trivial | References: Insert Caption… on the right-click menu of pictures, shapes, text boxes and charts, captions in the object's own cell (#1230); no percentage change |
| 2026-10-12 | minor | Czech proofing review: short-word splits rank after deletion, NOSUGGEST excludes suggestions while accepting typed forms, affix comments apply only to headers, ratios keep spaces and repeated-word messages use Czech quotes; synthetic engine end-to-end and latency checks |
| 2026-10-12 | minor | Czech spelling from the installed Hunspell dictionary, runtime-table suggestions and generic checks; Czech interface writes cs-CZ documents; no Czech hyphenation patterns bundled; estimates unchanged |
| 2026-10-13 | trivial | Windows Magnifier follows the caret onto a new line (#1119): Accessibility row updated; no percentage change |
| 2026-10-14 | trivial | Tables: nesting stops at 24 levels, the depth .docx keeps (#1596); Tables row updated, no percentage change |
| 2026-10-12 | minor | Italian proofing: it-IT spelling, accent-first suggestions and conservative grammar; Proofing row updated, 42% → 44% |
| 2026-10-12 | trivial | The 62 open issues and ~45 open PRs cited as evidence are dated 2026-10-10 (the measurement pass); not re-counted (197 issues were open on 2026-10-12) |
| 2026-10-11 | trivial | Tables: Ctrl, Alt, left-edge and selected-cells border drags (#711); Tables row updated, no percentage change |
| 2026-10-11 | trivial | Tables: column and row markers on the rulers (#700); Tables row updated, no percentage change |
| 2026-10-11 | trivial | Tables: the table context menu, its items following the selection as in Word (Delete Cells, Rows, Columns or Table, Merge and Split Cells, Distribute, AutoFit, Text Direction, Insert Caption…, Table Properties…); Tables row updated, no percentage change |
| 2026-10-11 | trivial | Tables: ordinary drags, Shift+arrows and Shift+click over cells select whole cells, as in Word; Tables row updated, no percentage change |
| 2026-10-11 | trivial | Tables: selection areas for columns, rows and cells, "+" insert buttons, the move handle and double-click AutoFit on the page; Select Column (catalog 484/499); Tables row updated, no percentage change |
| 2026-10-12 | minor | Portuguese proofing (pt-BR spelling from the installed VERO dictionary, accent-first suggestions, grammar, hyphenation; Review › Language gains Português (Brasil)): Proofing 40% → 42%; other dimensions unchanged at this precision |
| 2026-10-12 | trivial | Proofing: custom dictionary persists across sessions (#40); no percentage change |
| 2026-10-11 | trivial | Proofing: runs in a language without a dictionary are skipped instead of flagged against the English dictionary (#100); no percentage change |
| 2026-10-11 | minor | Polish interface (13 UI languages) and Polish proofing with per-run languages: Proofing 35% → 40% (25–45 h → 20–40 h), Localization 25% → 27%; feature depth and readiness unchanged at this precision |
| 2026-10-11 | trivial | Tables: column and row borders and the resize handle drag on the page (#217); Tables row and interaction-fidelity evidence updated, no percentage change |
| 2026-10-11 | trivial | Review: Show revisions in balloons takes tracked deletions in the body out of the text into "Deleted: …" balloons (it drew like the comments-and-formatting mode before); Review row updated, no percentage change |
| 2026-10-11 | trivial | Insert › SmartArt (#497): charts/SmartArt row updated; catalog 429/451 → 437/458 (95.4%); no percentage change |
| 2026-10-11 | trivial | Outline view depth (#493): View row updated; catalog 428/450 → 441/463 (95.2%) with the Outlining tab rows |
| 2026-10-11 | trivial | Screen readers can read the document canvas (#488): Accessibility row updated; no percentage change |
| 2026-10-11 | trivial | Compare settings, Restrict Editing pane and AutoCorrect Options (#412): Review row updated; no percentage change |
| 2026-10-11 | trivial | Pictures, shapes, text boxes, WordArt: WordArt text effects and Transform warps, connectors glued to shapes (#416); catalog 423/448 → 428/453 (94.5%); no percentage change |
| 2026-10-11 | trivial | Content controls kept, shown and edited, Developer › Controls (#381); catalog +11 rows, all live (402/434 → 413/445, 92.8%); no percentage change |
| 2026-10-11 | trivial | Insert › Chart (#409): charts row updated, catalog 408/439; no percentage change |
| 2026-10-11 | trivial | Accessibility 35% → 50%: Alt Text pane for every object and tables, decorative flag, deeper checker with an Accessibility pane (#386); weight 1, headline unchanged |
| 2026-10-11 | trivial | References: Caption, Index, Mark Entry, Custom Table of Contents and Create/Edit Source dialogs, with the field switches they write honoured on update (#402); no percentage change |
| 2026-10-11 | trivial | Move tracking (#400): Review row updated; no percentage change |
| 2026-10-11 | trivial | Footnotes and endnotes: Footnote and Endnote dialog, options per section (position, format, start, restart each section/page), convert notes (#385); no percentage change |
| 2026-10-11 | trivial | Pictures, shapes, text boxes: text direction, Align Text and linked text boxes (Create Link / Break Link), DOCX `bodyPr` `vert`/`anchor` and `wps:linkedTxbx` (#369); no percentage change |
| 2026-10-10 | trivial | Drawing Canvas (#344): Insert › Shapes › New Drawing Canvas and Draw › Drawing Canvas live; catalog 402/434 → 404/434 (93.1%) |
| 2026-10-11 | trivial | Mailings: Excel and OpenDocument spreadsheets as recipient lists (#334); score unchanged |
| 2026-10-11 | trivial | Insert › Icons (#309): catalog 402/434 → 403/434 (92.9%); moved from missing to done under pictures and shapes |
| 2026-10-11 | trivial | Enclose Characters (#297): catalog 402/434 → 403/434 (92.9%) |
| 2026-10-11 | trivial | Phonetic Guide (ruby) landed (#288): catalog +1 feature |
| 2026-10-11 | trivial | Shortcut count 101 → 125 (#330) |
| 2026-10-11 | trivial | Equation fixes: removing numbers keeps every row (#444), caret moves keep imported OMML (#446), build-up on a caret move is an undoable edit (#447), LaTeX `\text{}` keeps its spaces (#448); no percentage change |
| 2026-10-11 | trivial | English spelling (#520): common modern words ("desktop", "download", "email"…) recognised via our supplement list; Proofing row updated, no percentage change |
| 2026-10-12 | minor | Local desktop recovery implemented; original files are protected, password sessions skip plaintext recovery. Crash prevention and broader field/soak validation remain. No change to stability or readiness estimates. |
| 2026-10-11 | trivial | References: all 12 of Word's bibliography styles (eight more: Harvard, ISO 690 ×2, Turabian, GB/T 7714, GOST ×2, SIST02) (#383); no percentage change |
| 2026-10-11 | trivial | Mail merge fixes (#427–#430): SKIPIF drops matching records, NEXT advances later fields, IF previews, header/footer fields merge; Mailings row updated, no percentage change |
| 2026-10-11 | trivial | Formatting revisions (#41): Review row updated; no percentage change |
| 2026-10-16 | trivial | Font dialog: Kerning for fonts and its Points and above size; Character and paragraph formatting row updated, no percentage change |
| 2026-10-14 | trivial | Ink to Shape recognises single-stroke arrows |
| 2026-10-11 | trivial | #395: Lasso Select, Add Pen, Ink to Shape and Ink Replay; catalog 423/448 → 427/448 (95.3%) |
| 2026-10-10 | trivial | #307: Draw tab pens, eraser and Hide Ink; catalog 384/430 → 390/430 (90.7%) |
| 2026-10-11 | trivial | Vertical sections (#491): Page layout and East Asian rows updated; no percentage change |
| 2026-10-10 | trivial | Draw Table and Eraser (#303): catalog 384/430 → 387/430 (90.0%) |
| 2026-10-10 | trivial | Pictures, shapes, text boxes: free rotation and flips, rotation handle, rotated wrap bounds, DOCX `a:xfrm` rot/flipH/flipV (#332); no percentage change |
| 2026-10-10 | minor | Merged main (12 PRs): Paste Special, Advanced Find, Column Selection, Style Inspector, custom table styles, gridlines, zoom buttons, touchpad scrolling, File Info fields, Serbian. Catalog 378/428 → 384/430 (89.3%); typing 82→85%, styles 72→74%, tables 74→76%; feature depth 67→68%; mainstream 54→55%; full stays ~60%, essentials ~63% |
| 2026-10-10 | minor | Readiness table: hours to ~95% per audience (full ~650–1,100 h, mainstream ~300–500 h, essentials ~90–140 h). Full number restored to the additive weighted sum, ~47% → ~60%: no new evidence; beta distance back to ~15 points and ~150–230 h |
| 2026-10-11 | trivial | East Asian typography 15% → 25%: document grid (#391); kinsoku and Asian Typography options already landed |
| 2026-10-10 | minor | Added mainstream practitioner (~54%) and essentials user (~63%) numbers with written weights and discounts; full ready-for-real-work recomputed with the same multiplicative discounts: 60% → ~47% (method change, not new product evidence; stage stays alpha: above 40% and the gate passes); beta now ~450–700 h to the 75% bar; user-evidence counts from GitHub |
| 2026-10-10 | minor | Stage checked against the core-workflow alpha gate: passes, stays alpha |
| 2026-10-10 | major | Created from ROADMAP.md's "Parity by area" and "Estimate to 100%" sections; full re-measure against Word for Mac 16.113.4 (bundle listing, catalog diff from source, issue tracker); split into feature depth (67%) and ready for real work (60%); added proofing, East Asian, accessibility areas and the dimension table; hours re-calibrated from PR history |
| 2026-10-06 | major | First estimate in ROADMAP.md: ~62% real feature parity, 120–150 h to 100% |
| 2026-10-15 | trivial | Character and paragraph formatting: Design › Paragraph Spacing presets update built-in paragraph styles (#1913); no percentage change |
| 2026-10-29 | trivial | Tables row: Table Properties' row, column and cell settings apply to the selection, as in Word (#4857); no percentage change |
| 2026-11-07 | trivial | Proofing: freestanding custom dictionary file support (plain UTF-8 and Word CUSTOM.DIC UTF-16LE with BOM) in File › Options › Proofing (#5840); no percentage change |
| 2026-11-28 | minor | Refreshed against the 28 Nov parity run (#7969): catalog coverage 510 / 522 (97.7%); commands, tests and lines of code re-counted from source; open issue and PR counts updated. The percentage estimates are unchanged: they predate the craft-ui port (#7101), whose regressions are tracked in epic #7671, and are being re-measured. |
| 2026-11-28 | minor | Re-measured against main `6fbf780789` after the craft-ui port (#7101, #7671). Full ~60% → ~63%, mainstream ~55% → ~56%, essentials ~63% → ~62%, feature depth ~68% → ~71%, breadth ~80% → ~85%. Dimensions: Features 68 → 71, File formats 60 → 65, Layout 55 → 60, UI/UX 65 → 62, Stability 50 → 45, Performance 75 → 70, Localization 27 → 45, Hardware 40 → 45; Platforms, Ecosystem and AI unchanged. Beta ~150–230 h → ~175–275 h, full parity ~750–1,250 h → ~775–1,300 h (#7671 work added; areas not re-priced). Duplicate Mailings and Pictures rows removed; superseded "missing" notes dropped; Features hours corrected to the rows, 200–325 h |
