# Clipboard: WordCraft Fragment

> **Last reviewed:** 2026-10-18 · **Last updated:** 2026-12-11 · **Change:** minor (table styles travel with a copied table; ported onto the craft clipboard; the desktop transport and the HTML and RTF spacing wait for craft-libs)

Each WordCraft window is a process of its own, and a copy's rich fragment lived only in the window
it was made in. Pasting into another window went through the system clipboard's HTML, which loses
what HTML can't say: paragraph and character styles, a document's own Normal and defaults, list
definitions, spacing and indents that come from styles, text box stories. The HTML was also
exported in the built-in styles, so even the font of the source's Normal was lost.

Copy now also offers the copy to the clipboard as a **WordCraft Fragment** (`ClipItem::custom` with
the MIME type `application/x-wordcraft-fragment`, UTF-8 JSON), so another WordCraft window pastes it
as it was. `ui-egui`'s `system_clipboard` writes it with the copy and reads it back (`wordcraft`
param of the paste commands).

The clipboard of craft-libs (the pinned `craft-platform`) writes and reads only the flavours it
lists (text, HTML, RTF, MathML, pictures, SVG, PDF), so on the desktop system clipboards the
fragment is not carried yet: another window pastes the HTML, RTF or text as before. It works on
any clipboard that keeps custom flavours (the in-memory clipboard of the tests).

The transport depends on the craft-libs custom-format change
(`SystemClipboard::custom_format(mime, windows_name)`). Once the craft-libs rev is bumped, the app
registers `.custom_format("application/x-wordcraft-fragment", "WordCraft Fragment")` where it builds
its `SystemClipboard` (`apps/wordcraft/src/main.rs`, marked `TODO(craft-libs custom formats)`), and
the fragment travels on Windows (a registered format), macOS and Wayland. On X11 it can be read but
not written: arboard owns the selection, so a copy made on X11 offers the HTML, RTF and text only.
A Windows block may be read back with trailing NUL bytes; `native_clip::decode` trims them.

## Payload

JSON, at most 64 MB (`native_clip::MAX_NATIVE_BYTES`):

```json
{"format": "wordcraft-fragment", "version": 1, "text": "…", "doc": { …Document… }, "media": {"image1.png": "<base64>"}}
```

`doc` is a `wordcraft_doc::Document` whose body is the copied blocks and whose parts are the text box
stories they show, with the source document's styles, numbering and revisions. `media` holds only
the pictures the copy refers to (found in one pass over the copy's strings). Reading it is lenient
and bounded like opening a `.json` document: size-capped, unknown fields ignored, runs repaired
(`Document::normalize_runs`).

Memory: the cap is on the JSON. A paste holds the JSON, the parsed `Document` and the decoded
pictures (about three quarters of their base64) at once, so a copy at the cap can briefly take a
few times 64 MB. That is the price of pasting the pictures themselves; a copy too large for the cap
isn't written at all, and the other window pastes the HTML.

## Paste

`edit.paste`, `edit.pasteMerge` and `edit.pasteSpecial` take it as the `wordcraft` param; the desktop
front end fills it from the clipboard (`Services::clipboard_native`).

1. **This window's copy** (the payload's hash is the one Copy made here): the session's own fragment
   goes in, as before.
2. **Another window's copy**: the styles the destination lacks come with it (a list a style gives is
   renumbered with it), its lists and pictures are adopted, and, as Word's *Keep Source Formatting*
   does, wherever a style it uses means something else here (another Normal font, Heading size,
   default spacing) the source's look is set as direct formatting on the paragraphs, paragraph marks
   and runs that don't set it themselves. Styles that mean the same in both documents stay clean.
3. A payload whose text is not the clipboard's text is stale (another program copied since) and is
   ignored; so is anything that doesn't read as a payload. The HTML, RTF or text is pasted then.

WordCraft's own copy (either case) keeps its paragraph formatting as Word's Keep Source Formatting
does: a pasted paragraph whose mark came with the copy is formatted as it was — the first one too,
though it joins the paragraph the paste starts in (it used to keep that paragraph's formatting
whenever it had any, so a DOCX's spacing before and after and line spacing were lost) — and so is
a whole paragraph (copied from its start to its end, as Word's smart paragraph selection takes its
mark) pasted into an empty one. A piece of a paragraph pasted into text takes that paragraph's.

**Table styles.** A copied table carries the table styles it uses (with the ones they are based on),
because the copy's document has the source's style sheet. Pasting adds the definitions the
destination lacks (`native_clip::carry_table_styles`), for another window's copy and for this
window's copy pasted into another document (a new one, say). When the destination has a table style
of that id with another definition, both stay: the copied definition is added under a new id
(`Name (Id1)`) and the pasted table uses it. A definition that is the same is not added again.
Paragraph and character styles are different: `Document::adopt` leaves a style the destination has
by id as it is, and the source's look is set as direct formatting (above); a table style has no
such fallback, so it is renamed instead. A program or window that only gets the HTML or text has no
style to carry: the HTML writer gives each cell the look the style resolves to as direct shading and
borders, so the table looks the same but is no longer in the style.

Merge Formatting and Keep Text Only work on it as on any other paste.

## Other programs

Copy's HTML and RTF are exported with the source document's styles, lists, tracked changes and
pictures (`native_clip::copy_document`). The writers (craft-html, craft-rtf) and the flow model
are craft-libs': paragraph spacing, line spacing and indents as they resolve in the source
document (style chain, table style, document defaults) reach HTML and RTF only where the paragraph
sets them itself. Writing the resolved values (HTML `margin-*`, `line-height`, `text-indent`; RTF
`\sb \sa \sl \li \ri \fi`) is a craft-libs change; `html_and_rtf_carry_paragraph_spacing` and
`table_cells_take_their_table_style_spacing` in `crates/formats/src/tests.rs` pin it.

Tests: `crates/engine/src/cmd/native_clip.rs` (round trip, keep source look, own copy, stale and
hostile payloads, pictures, `clipboard_table_style_survives_new_document_and_html_only_transport`,
`clipboard_table_style_collision_preserves_both_definitions`) and `crates/ui-egui/src/system_clipboard.rs`
(`a_copy_pastes_with_its_formatting_in_another_window`).

## Revision history

| Date | Change | Summary |
|---|---|---|
| 2026-10-18 | new | WordCraft Fragment on the Windows clipboard; Paste keeps another window's formatting; own copies keep paragraph spacing; HTML and RTF carry spacing, line spacing and indents |
| 2026-12-11 | minor | Ported onto the craft clipboard (`ClipItem::custom`); the desktop transport and the resolved paragraph spacing in HTML and RTF need craft-libs |
| 2026-12-11 | minor | A copied table brings its table styles; a name the destination already has keeps both definitions (#6175, by Mastermegamind) |
