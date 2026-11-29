# Changelog

All notable changes to WordCraft are documented in this file.
The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and the project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added

- DOCX: Word 2010 custom number formats (`w:numFmt w:val="custom" w:format="…"`, patent-style `[0001]` paragraph numbering) are read and re-emitted on save, so the format round-trips instead of degrading to `[1]` and being stripped (#5318, #5317).
- Control protocol: `list.define` / `list.get` expose each level's `customFormat` — omitted keeps the level's pattern unless `format` is supplied; `null` clears it, while a supplied pattern is retained even alongside `format`. Recognized patterns determine the label; a wrong-typed value is rejected with a parameter error.

### Fixed

- Recognized custom formats render zero-padded like Word's own sample list (`[0001]`, `[0002]`, … from `w:lvlText "[%1]"`), including under a `none` or `bullet` file fallback, while legal numbering (`isLgl`) keeps decimal for every level.
- A usable numbering tab (Word's "tab stop after number") carries text to its stop ahead of default stops; a patent-list position was compared with Word’s PDF export. Blocked, passed or out-of-span destinations use ordinary stops; float and boundary controls are synthetic, and the fallback is not itself span-guarded.
