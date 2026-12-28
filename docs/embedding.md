# Use the WordCraft engine in a Rust front end

The [engine](../crates/engine) can edit and paginate a document without starting
WordCraft or opening a window. The [example](../crates/engine/examples/embed_engine.rs)
simulates a click, inserts text, undoes and redoes the edit, renders a page and
checks the text after saving and reopening a DOCX in memory.

From the WordCraft checkout, run

```sh
cargo run --locked -p wordcraft-engine --example embed_engine
```

It prints the page dimensions in pixels followed by `Café hours have changed`.
It leaves no document on disk.

## Try it in a separate Cargo project

For a project next to a WordCraft checkout, add these dependencies to its manifest.

```toml
[dependencies]
serde_json = "1"
wordcraft-engine = { path = "../wordcraft/crates/engine" }
```

Cargo reads patches from the consuming workspace root. Bring over the
`[patch.crates-io]` entries for `krilla`, the `hayro` family and `linesweeper`
from [the same checkout](../Cargo.toml). The engine example needs no windowing
or egui patches. Use the example as `src/main.rs` and run `cargo run`.

Keep the checkout and its patches at a known commit and check the example again
when updating. The Rust crates share the application version. This example
uses the current source API and makes no stability guarantee across releases.

## Connect a window

- **Session.** Create a `Session` from a `doc::Document` and keep it across
  events. `io::open_bytes` and `io::save_bytes` choose a format from the name.
  The host handles file dialogs, storage and confirmation of writes.
- **Input.** Subtract the displayed page's origin from pointer coordinates and
  divide by the number of pixels per point used to draw it. Pass those page
  coordinates and the zero-based page index to `layout.hit`. The example edits
  the body. For notes and other stories, check `layout.story_at` first. Use
  the returned position directly. Text offsets are UTF-8 byte offsets.
- **Commands.** Send the caret position and edits through `Session::run`.
  Inspect `session.registry.all()` for available commands and handle command errors.
  A host supplies its own controls and shortcuts. Desktop `ui.*` commands
  belong to the desktop front end.
- **Painting.** Ask for `session.layout()` again after edits. Use the current
  page and document together. `render::render_page` returns row-major
  premultiplied RGBA8 pixels. Paint the caret or selection as an overlay using
  `layout.caret_on` or `layout.selection_rects` and the same page transform.

See the [layers and data flow](architecture.md) for the boundary between
the engine, rendering and the desktop UI.
