# WebAssembly code-section attribution

> **Last updated:** 2026-12-19 · Deferred plan §4.1a (#6552), current `main` baseline.

## Reproduce the measurement

From the workspace root, supply the same optional build inputs as the web release,
including the `craft-i18n.rev` checkout and `craft-fonts` at the web release's pinned
revision. Build the unstripped linker output before Trunk, wasm-bindgen or wasm-opt
post-processing:

```sh
CARGO_PROFILE_RELEASE_STRIP=none cargo build --release --locked --target wasm32-unknown-unknown -p wordcraft-web
cargo xtask wasm-attr target/wasm32-unknown-unknown/release/wordcraft-web.wasm
```

If `CARGO_TARGET_DIR` is set, pass the corresponding artifact path to `wasm-attr`.
The tool reads the Wasm function name subsection, skips imported functions when
mapping code bodies to function indices, demangles Rust symbols and groups function
body bytes by the leading crate namespace or a qualified impl's named receiver.
Missing names and names without a usable leading namespace go into
`<unattributed>`. The code section payload also includes the function count and each function's encoded body length,
which are reported separately from the body totals. Raw symbol attribution is an
estimate because inlining, generic instantiations and LTO affect ownership.

## Recorded result

Measured on 2026-12-19, from upstream WordCraft `2d1cc745578` (v0.21.0),
with Rust 1.100.1, the workspace release profile (opt-level 3, thin LTO,
16 codegen units), `CARGO_PROFILE_RELEASE_STRIP=none`, one Cargo job and
`-C link-arg=--threads=1` for the WASM target. `CRAFT_I18N_DIR` used
`02f5956811881daad9ea25c87501671b1e140a97`, `CRAFT_FONTS_DIR` used the
web release's `b076417b5880bd4154bd22f00695b1d28c6bea83` font manifest
(all 13 listed font hashes matched), and `CRAFT_PROOF_EMBED` was unset.
This is the current upstream baseline for the deferred plan's historical
`wasmification` branch.

| Measurement | Bytes or count |
|---|---:|
| Unstripped module | 226,651,258 |
| Code section payload | 153,320,760 |
| Encoded function bodies (locals and instructions) | 152,978,333 |
| Function count and body-length encodings | 342,427 |
| Defined functions | 204,434 |
| Imported functions | 855 |
| Defined functions with a name | 204,434 |
| Body bytes attributed to a namespace | 145,628,199 (95.20%) |
| Whole unstripped module, gzip -9 -n | 51,980,942 |

Observed module SHA-256: `062681a339399a9eb3bdf45c66a417030428d5286ea4fcbbfb1dce9176c615dd`.
The code payload total was also checked directly against the encoded section header.
Repeating `wasm-attr` produced identical output.

Largest namespace estimates (of 239 reported rows, including the unattributed bucket):

| Namespace | Body bytes | Share | Functions |
|---|---:|---:|---:|
| `craft_ui_contract` | 52,261,719 | 34.16% | 81,768 |
| `core` | 15,977,640 | 10.44% | 20,550 |
| `alloc` | 10,122,464 | 6.62% | 17,689 |
| `<unattributed>` | 7,350,134 | 4.80% | 23,371 |
| `wordcraft_ui_egui` | 6,669,196 | 4.36% | 4,876 |
| `craft_ui_widgets` | 5,222,399 | 3.41% | 8,933 |
| `wordcraft_engine` | 4,594,556 | 3.00% | 2,638 |
| `serde` | 3,345,110 | 2.19% | 1,706 |
| `craft_ui_patterns` | 2,713,238 | 1.77% | 1,266 |
| `serde_json` | 2,693,351 | 1.76% | 3,621 |
| `hashbrown` | 2,557,422 | 1.67% | 3,240 |
| `wordcraft_doc` | 2,310,130 | 1.51% | 2,036 |
| `tiff` | 1,743,979 | 1.14% | 1,418 |
| `craft_image_codecs` | 1,682,844 | 1.10% | 811 |
| `read_fonts` | 1,640,344 | 1.07% | 1,525 |
| `egui` | 1,495,387 | 0.98% | 2,166 |
| `craft_behavior` | 1,470,945 | 0.96% | 1,946 |
| `craft_docx` | 1,419,022 | 0.93% | 578 |
| `skrifa` | 1,364,479 | 0.89% | 1,262 |
| `craft_wordmodel` | 1,253,741 | 0.82% | 1,089 |
| Remaining 219 namespaces | 25,090,233 | 16.40% | 21,945 |
| **Total** | **152,978,333** | **100.00%** | **204,434** |

## Implication for the deferred size budget

At this linker-output stage the code payload alone is 153.32 MB (decimal),
23.59 times the 6.50 MB raw main-module target. Even with all other
sections removed it would require 146,820,760 fewer code payload bytes.
The largest namespace is `craft_ui_contract` (52.26 MB of bodies),
followed by `core` and `alloc`, which include generic instantiations and may
contain code generated on behalf of their consumers. Namespaces shared by
multiple versions are aggregated. The largest namespaces provide starting points
for the cold-code investigation in #6560.

These measurements precede Trunk's wasm-bindgen and wasm-opt transformations.
The 51.98 MB gzip figure includes the name and other custom sections and data.
The optimized delivered artifact needs its own raw and gzip measurement for the
6.50 MB and 2.20 MB budgets. Reachability and split/optimization experiments in
#6560 remain necessary to determine the achievable main-module size.

The full namespace table is reproducible with the command above. The generated
WASM module is a disposable build artifact.
