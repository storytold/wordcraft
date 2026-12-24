# Feature naming

WordCraft uses **Diagram**, **Diagram Design**, **Diagram Styles**, and **Decorative Text** for its own creation and editing features. Existing command IDs, public Rust type names and file-format mappings remain unchanged.

## Stable identities

The saved/control-channel contextual tab key `SmartArt Design` remains stable. Display-time localization maps that key to Diagram Design; dispatch and saved ribbon layouts do not depend on the new visible name. `insert.smartArt`, `smartArt.*`, `insert.wordArt`, `wordArt.*`, dialog IDs and icon IDs remain stable.

OOXML diagram/WordArt mappings, existing document-owned names and attribution are untouched. This is a naming change, not a legal determination.

## Translation dependency and readiness

WordCraft embeds shared catalogs from craft-i18n at `craft-i18n.rev`. The companion catalog PR must merge, then this pin must be advanced to its upstream commit before this app draft is marked ready. Until then, newly renamed labels can fall back to English. Do not merge the app change first.

The companion includes localized feature labels for every offered non-English language. Native-speaker review, the normal engine/UI/OOXML tests, visual ribbon/dialog checks and full CI remain required.

## Regression guards

`crates/ui-egui/tests/display_names.rs` scans production UI and engine command
strings for the former feature labels, while retaining the exact saved tab identity
and its command locations. It does not ban public Rust types, command IDs, document
content or the external-format parity catalog. The companion catalog regression
checks all renamed translations and pins the 17 shared GridCraft language/script
variants. Missing translations continue to fall back to English.

## Reduce Picture Size

Checked 2026-12-07 for the labels Reduce Picture Size, Reduce Size, Reduce Size to Show, Picture resolution, Picture memory limit and Reduce them to show (`picture.reduce`, `picture.tooLarge`, `file.options pictureMemoryMiB`).

- Own words: none is on the craft-contrib names list. Word's feature for this is Compress Pictures; WordCraft's `picture.compress` keeps its own label.
- Descriptive use: "reduce picture size" and "reduce image size" describe this operation in unrelated products and help pages (Sony PictureGear, MAGIX, Watermarkly, ReducePhotoSize). A web search found no trademark record for the phrase.
- Not yet run: the USPTO, EUIPO/TMview and WIPO Global Brand Database searches. Until they are, the pull request asks a Craft owner to confirm, as rule 5 says.
