# New documents use Inter, a bundled font

New documents used to name Word's default font, Aptos. Microsoft gives Aptos away to install, but we may not ship it,
so on every machine without it, the default font was a missing font: drawn with a substitute and flagged with a
warning in the font box and status bar. We decided that the default font for body text and headings is Inter,
open-source (OFL-1.1) and close to Aptos in look, and that WordCraft ships it as a bundled font in every build,
desktop and web. Documents that already name Aptos keep it. Where Aptos is missing they are drawn in Inter first,
and they are still flagged, because Aptos really is missing.

Inter's files live in `assets/fonts/`, beside the three Inter cuts that were already bundled, and not in
storytold/craft-fonts as AGENTS.md rule 25 prefers. craft-fonts is an optional build input, and the web build keeps
only part of it, so a default font kept there would be missing in some builds.

## Considered options

- **Keep naming Aptos, draw it with an open font**: files match Word's, but no open font takes Aptos's widths, so
  the flag stays on the default text of every new document wherever Aptos isn't installed.
- **Inter from craft-fonts**: follows rule 25, but builds without CRAFT_FONTS_DIR, and the web build, would lack it.

## Consequences

- A DOCX saved from WordCraft names Inter. Someone opening it in Word without Inter sees Word's substitute. Saving
  Inter inside the document (OFL allows it) is a possible later feature.
- Layout measured with the default font changes: Inter is wider than the substitutes used before.
- Documents that name Aptos (most Word files from 2024 on) are drawn in Inter where Aptos is missing, not in
  Carlito as before. Inter is wider, so their lines wrap earlier and page counts can grow.
- A DOCX that names no font anywhere opens with its text in Times New Roman, as in Word, not in Inter: Inter is the
  default of new documents only (#10367). Its theme font slots still say Aptos, from craft-wordmodel's own
  defaults; changing those is a craft-libs change.
- Aptos Narrow is drawn in Inter too, which is not condensed, so such text comes out wider still.
- Every build is about 1.2 MB larger, from Inter Bold, Italic and Bold Italic.
