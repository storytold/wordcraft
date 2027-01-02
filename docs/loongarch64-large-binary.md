# LoongArch (loong64): linking binaries larger than 128 MiB

## Symptom

On `loongarch64-unknown-linux-gnu`, the release `wordcraft` binary fails to link:

```
error: linking with `cc` failed
/usr/bin/ld: .../libring-*.rlib(...-p256.o): relocation R_LARCH_B26 overflow 0xfffffffff6503498
... in function `OPENSSL_memset' ... against symbol `memset@@GLIBC_2.36'
```

## Cause

LoongArch `bl` branches use the 26-bit `R_LARCH_B26` relocation, which reaches only
±128 MiB. The release app's linked `.text` is larger than that (233 MB of input `.text`
before `--gc-sections`; `wordcraft-cli` is about 67 MB and links fine). Code more than
128 MiB from the `.plt` cannot call libc with `bl`, and neither GNU `ld` nor `lld`
generates long-call thunks for LoongArch. This is an instruction-set limit, not a bug in
WordCraft, `ring`, or the packaging script, and it is the same on every loong64 Linux
distribution and toolchain.

## Fix: the medium code model

The medium code model emits `pcaddu18i + jirl` (`%call36`, ±128 GiB) for every direct call
instead of `bl`. WordCraft enables it for the loongarch64 target only, in the repository's
`.cargo/config.toml`:

```toml
[target.loongarch64-unknown-linux-gnu]
rustflags = ["-C", "code-model=medium"]

[env]
CFLAGS_loongarch64_unknown_linux_gnu = "-mcmodel=medium"
CXXFLAGS_loongarch64_unknown_linux_gnu = "-mcmodel=medium"
```

Rust code (including the LTO'ed standard library) uses `-C code-model=medium`. The C code
that the `cc` crate compiles (ring) needs the same model through the target-specific
`CFLAGS`/`CXXFLAGS` variables. Cargo passes these to build scripts, and `cc` reads them for
the loongarch64 target. Other targets are unaffected.

Nothing needs to be set in the shell on the build machine when using this checkout:
`packaging/linux/package.sh` runs Cargo from the repository root, which picks up the
config.

### Setting it through the Cargo environment instead

For a build environment that sets its own flags (CI, a distro build) or does not read the
repository config, set the same flags in the environment:

```sh
export CARGO_TARGET_LOONGARCH64_UNKNOWN_LINUX_GNU_RUSTFLAGS="-C code-model=medium"
export CFLAGS_loongarch64_unknown_linux_gnu="-mcmodel=medium"
export CXXFLAGS_loongarch64_unknown_linux_gnu="-mcmodel=medium"
```

Notes:

- `RUSTFLAGS` overrides the `[target.*] rustflags` from `.cargo/config.toml`; if it is
  set, append `-C code-model=medium` to it.
- Cargo's `[env]` does not overwrite a variable already set in the environment. Add
  `force = true` to those entries in `.cargo/config.toml` if the build environment exports
  the same variable name with a different value.

## Rebuilding and checking

Changing rustflags invalidates every Rust artifact, so the whole release build is redone.
After changing the C flags, remove stale C objects as well:

```sh
cargo clean -p ring    # or cargo clean
./packaging/linux/package.sh --formats "deb tar"
```

To check the toolchain supports it and the flag took effect:

```sh
rustc --print code-models | grep medium                  # prints: medium
cargo rustc --release -p wordcraft -- --emit asm
grep -c call36 target/release/deps/wordcraft-*.s         # greater than 0
```

Disassembled calls show `pcaddu18i` + `jirl` (`R_LARCH_CALL36`) instead of `bl`. The cost
on loong64 is 8 bytes per call site instead of 4 (slightly larger, slightly slower code).

## Alternative (not used)

Shrinking the binary below 128 MiB of `.text` (for example full LTO, `opt-level = "s"`,
`panic = "abort"`) would also avoid the limit, but it changes optimisation for every
platform, needs the same full rebuild, and is not guaranteed to get under 128 MiB.
