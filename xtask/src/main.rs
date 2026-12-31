//! Workspace tooling: `cargo xtask <command>`.
//!
//! Pure Rust (std + serde_json + sha2). External tools (`cargo`, `curl`, `tar`) are
//! invoked through `std::process::Command`.

mod assets;
mod cache_units;
mod docx_corpus;
mod ico;
mod layers;
mod parity;
mod stats;
mod version;
mod visual_diff;

use sha2::{Digest, Sha256};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::time::{Duration, Instant};

const USAGE: &str = "\
usage: cargo xtask <command>

commands:
  assets          check that every icon/image/font/asset is attributed in ATTRIBUTION.md
  layers          enforce the crate dependency layering (docs/architecture.md, Layers)
  wasm            cargo check --target wasm32-unknown-unknown for the wasm-safe crates and their wasm-safe test targets
  test            workspace tests (cargo nextest when installed, else cargo test), the interface
                  audit with its missing-translation report, then doctests
  i18n-report     the interface audit: fails on text that skips the catalog, and prints the
                  strings each language has no translation for (never a failure)
  language        the build embeds English Language data plus only what CRAFT_PROOF_EMBED names (`en`: English
                  only), or by default the carry-over locales (de, pl, pt, it, ru) until Language packs ship
  ci              fmt --check, clippy -D warnings, test (with the interface audit and its report),
                  language, doctest, assets, layers, wasm; prints how long each step took
                  (stops at first failure)
  corpus [--download]
                  show where test corpora live; --download fetches PngSuite into corpus/pngsuite
  docx-corpus --dir <path> [--out <report.json>] [--all-pages] [--timeout <secs>] [--cli <path>]
                  open, render and round-trip every .docx under a local corpus; writes JSON + Markdown
                  (--all-pages renders every page; --cli uses an existing wordcraft-cli;
                  `docx-corpus --help` lists all options)
  stats [--exact] count tests and lines per crate (--exact: ask the test harness via `-- --list`)
  parity          recompute the Word feature-parity summary in docs/parity-checklist.md
  version [set X.Y.Z[-pre]]
                  show the workspace version, or set it and update Cargo.lock
  visual-diff <ref.pdf> <test.pdf> <outdir> [--private] [--dpi N]
                  compare two PDFs of a document page by page (SSIM, line breaks, offsets);
                  needs poppler (pdftoppm, pdftotext)
  ico <out.ico> <in.png>...
                  pack square PNGs (<= 256 px) into a Windows .ico (see packaging/icons.sh)
";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let rest: Vec<&str> = args.iter().skip(1).map(String::as_str).collect();
    let result = match args.first().map(String::as_str) {
        Some("assets") => assets::run(&root()),
        Some("layers") => cmd_layers(),
        Some("wasm") => cmd_wasm(),
        Some("test") => cmd_test().and_then(|()| cmd_doctest()),
        Some("i18n-report") => cmd_i18n_report(),
        Some("language") => cmd_language(),
        Some("ci") => cmd_ci(),
        Some("corpus") => cmd_corpus(rest.contains(&"--download")),
        Some("docx-corpus") => docx_corpus::run(&rest),
        Some("stats") => stats::run(&root(), rest.contains(&"--exact")),
        Some("parity") => parity::run(&root()),
        Some("ico") => ico::run(&rest),
        Some("visual-diff") => visual_diff::run(&rest),
        Some("version") => version::run(&root(), &rest),
        Some("-h" | "--help" | "help") | None => {
            print!("{USAGE}");
            Ok(())
        }
        Some(other) => Err(format!("unknown command `{other}`\n\n{USAGE}")),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

/// Workspace root (parent of the xtask crate).
pub fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).parent().expect("xtask has a parent dir").to_path_buf()
}

pub fn cargo() -> Command {
    let mut c = Command::new(std::env::var("CARGO").unwrap_or_else(|_| "cargo".into()));
    c.current_dir(root());
    c
}

fn run(mut cmd: Command, what: &str) -> Result<(), String> {
    eprintln!("$ {what}");
    let status = cmd.status().map_err(|e| format!("{what}: failed to spawn: {e}"))?;
    if status.success() { Ok(()) } else { Err(format!("{what}: exited with {status}")) }
}

pub fn metadata() -> Result<serde_json::Value, String> {
    let out = cargo().args(["metadata", "--format-version", "1", "--no-deps"]).output().map_err(|e| format!("cargo metadata: {e}"))?;
    if !out.status.success() {
        return Err(format!("cargo metadata failed:\n{}", String::from_utf8_lossy(&out.stderr)));
    }
    serde_json::from_slice(&out.stdout).map_err(|e| format!("cargo metadata: bad JSON: {e}"))
}

/// Resolve each lower-layer consumer separately. Resolving the whole workspace would
/// also enable the UI features requested by the app and the egui shell.
fn craft_tree(package: &str) -> Result<String, String> {
    let out = cargo()
        .args(["tree", "-p", package, "--all-features", "--target", "all", "--prefix", "depth", "--format", " {p} [{f}]", "--color", "never"])
        .output()
        .map_err(|e| format!("cargo tree for {package}: {e}"))?;
    if !out.status.success() {
        return Err(format!("cargo tree for {package} failed:\n{}", String::from_utf8_lossy(&out.stderr)));
    }
    String::from_utf8(out.stdout).map_err(|e| format!("cargo tree for {package}: {e}"))
}

fn cmd_layers() -> Result<(), String> {
    let crates = layers::from_metadata(&metadata()?)?;
    println!("Dependency layering (docs/architecture.md, Layers)\n");
    println!("{:<28} {:<14} workspace deps", "crate", "layer");
    for c in &crates {
        let ws: Vec<String> = c
            .deps
            .iter()
            .filter(|d| d.workspace)
            .map(|d| {
                let k = match d.kind {
                    layers::DepKind::Normal => "",
                    layers::DepKind::Dev => " (dev)",
                    layers::DepKind::Build => " (build)",
                };
                format!("{}{k}", layers::short_name(&d.name))
            })
            .collect();
        println!("{:<28} {:<14} {}", c.name, layers::describe(layers::classify(&c.name)), ws.join(", "));
    }
    let mut violations = layers::check(&crates);
    if violations.is_empty() {
        violations = layers::check_craft_trees(&crates, craft_tree)?;
    }
    println!();
    if violations.is_empty() {
        println!("OK: {} crates, no layering violations.", crates.len());
        Ok(())
    } else {
        println!("{} violation(s):", violations.len());
        for v in &violations {
            println!("  - {v}");
        }
        Err(format!("{} layering violation(s)", violations.len()))
    }
}

/// Workspace packages that must build for wasm32: all L0–L5 crates plus
/// the egui shell.
fn wasm_set() -> Result<Vec<String>, String> {
    let crates = layers::from_metadata(&metadata()?)?;
    Ok(crates
        .into_iter()
        .filter(|c| match layers::classify(&c.name) {
            Some(layers::Class::Layer(l)) => l <= 5 || layers::short_name(&c.name) == "ui-egui",
            Some(layers::Class::Standalone) => true,
            _ => false,
        })
        .map(|c| c.name)
        .collect())
}

/// Crates in `wasm_set()` whose test targets still rely on native-only APIs or
/// dev-dependencies (`proptest` -> `wait-timeout`, `rayon`, `egui_kittest`, `load_system_fonts`).
const WASM_TEST_EXCLUDED: &[&str] = &["doc", "docx", "fonts", "formats", "ui-egui", "validate", "zotero"];

fn wasm_test_set(set: &[String]) -> Vec<String> {
    set.iter().filter(|pkg| !WASM_TEST_EXCLUDED.contains(&layers::short_name(pkg))).cloned().collect()
}

fn wasm_summary(set: &[String], test_set: &[String]) -> String {
    format!("wasm32-unknown-unknown check: ok ({} crates, {} test crates: {})", set.len(), test_set.len(), test_set.join(", "))
}

/// Checks the wasm-safe crates for `wasm32-unknown-unknown` (first all library
/// targets together so features unify across the set, then `--tests` for the
/// subset whose test targets compile on wasm32). `--keep-going` still reports
/// every failing crate.
fn cmd_wasm() -> Result<(), String> {
    let set = wasm_set()?;
    if set.is_empty() {
        return Err("no wasm-safe crates found in the workspace metadata".into());
    }
    let mut args = vec!["check", "--target", "wasm32-unknown-unknown", "--keep-going"];
    args.extend(set.iter().flat_map(|pkg| ["-p", pkg]));
    cache_units::run(&args, &format!("cargo check --target wasm32-unknown-unknown --keep-going -p {}", set.join(" -p ")))?;
    let test_set = wasm_test_set(&set);
    if !test_set.is_empty() {
        let mut args = vec!["check", "--target", "wasm32-unknown-unknown", "--tests", "--keep-going"];
        args.extend(test_set.iter().flat_map(|pkg| ["-p", pkg]));
        cache_units::run(&args, &format!("cargo check --target wasm32-unknown-unknown --tests --keep-going -p {}", test_set.join(" -p ")))?;
    }
    println!("\n{}", wasm_summary(&set, &test_set));
    Ok(())
}

/// Test targets for the test build. Examples are left out so they aren't
/// linked; clippy `--all-targets` still compiles them.
const TEST_TARGETS: [&str; 4] = ["--workspace", "--lib", "--bins", "--tests"];

fn nextest_available() -> bool {
    cargo().args(["nextest", "--version"]).stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok_and(|s| s.success())
}

/// The interface audit. The `ci` nextest profile prints its report from the run of every test; `cargo
/// test` hides a passing test's output, so there it runs on its own.
const I18N_AUDIT: &str = "i18n::audit::untranslated_interface_text";
const I18N_AUDIT_FILTER: &str = "package(wordcraft-ui-egui) & test(=i18n::audit::untranslated_interface_text)";

/// The tests of a pull request's gate, as craft-common-actions' `select-tests` picked them: the crates its
/// changes reach. `None` runs every test, as on main, at night and on this computer.
fn selected_tests(tests: Option<&str>, filter: Option<&str>) -> Option<String> {
    match (tests, filter.map(str::trim).filter(|f| !f.is_empty())) {
        (Some("none"), _) => Some("none()".into()),
        (Some("some"), Some(filter)) => Some(filter.into()),
        _ => None,
    }
}

/// Every test, or a pull request's selection of them. One run for all of them keeps every core busy during
/// the audit, which takes minutes. The build is the same either way: Cargo would resolve other features for
/// some of the crates, and compile again what the cache holds.
fn cmd_test() -> Result<(), String> {
    let var = |name| std::env::var(name).ok();
    let selected = selected_tests(var("GATE_TESTS").as_deref(), var("GATE_TEST_FILTER").as_deref()).filter(|_| nextest_available());
    match selected.as_deref() {
        Some("none()") => {
            println!("no crate's tests reach this change: none run");
            return Ok(());
        }
        Some(filter) => {
            println!("this change reaches: {filter}");
            test_run(&["--profile", "ci", "-E", filter], &[])?;
            return if filter.contains("package(=wordcraft-ui-egui)") { check_audit_ran() } else { Ok(()) };
        }
        None => test_run(&["--profile", "ci"], &["--skip", I18N_AUDIT])?,
    }
    if nextest_available() { check_audit_ran() } else { cmd_i18n_report() }
}

/// Fails when no test matches `I18N_AUDIT_FILTER`. The `ci` profile's override for the audit matches nothing
/// after a rename, without a word from nextest, and the missing-translation report would be gone.
fn check_audit_ran() -> Result<(), String> {
    // CI turns colours on, whose codes would split the name in the output.
    let list = ["nextest", "list", "--color", "never", "--message-format", "oneline", "-E", I18N_AUDIT_FILTER];
    let out = cargo().args(list).args(TEST_TARGETS).stderr(Stdio::inherit()).output();
    let out = out.map_err(|e| format!("cargo nextest list: {e}"))?;
    if out.status.success() && String::from_utf8_lossy(&out.stdout).contains(I18N_AUDIT) {
        return Ok(());
    }
    Err(format!(
        "no test is named {I18N_AUDIT}: after a rename, update I18N_AUDIT and I18N_AUDIT_FILTER in xtask/src/main.rs and .config/nextest.toml"
    ))
}

/// The test `cmd_language` runs.
const LANGUAGE_CHECK: &str = "packs::tests::the_default_build_embeds_only_english";
const LANGUAGE_CHECK_FILTER: &str = "package(wordcraft-engine) & test(=packs::tests::the_default_build_embeds_only_english)";

/// CP4.4: the embedded locales are English plus what the build asked for: `CRAFT_PROOF_EMBED`
/// (craft-proof's build.rs; `en` alone is the English-only build), else the carry-over locales
/// until Language packs ship.
fn cmd_language() -> Result<(), String> {
    test_run(&["-E", LANGUAGE_CHECK_FILTER], &["--exact", LANGUAGE_CHECK])
}

/// Missing translations never fail the build: the report lists them in the log.
fn cmd_i18n_report() -> Result<(), String> {
    test_run(&["-E", I18N_AUDIT_FILTER, "--no-capture"], &["--exact", I18N_AUDIT, "--nocapture"])
}

/// A test run over `TEST_TARGETS`, with nextest arguments or, without nextest, libtest arguments.
/// Every run builds the same targets, so a second run reuses the first one's build.
fn test_run(nextest: &[&str], libtest: &[&str]) -> Result<(), String> {
    if nextest_available() {
        let args = [&["nextest", "run"][..], &TEST_TARGETS, nextest].concat();
        cache_units::run(&args, &format!("cargo nextest run {} {}", TEST_TARGETS.join(" "), nextest.join(" ")))
    } else {
        eprintln!("note: cargo-nextest is not installed, running cargo test (cargo install cargo-nextest --locked)");
        let args = [&["test"][..], &TEST_TARGETS, &["--"], libtest].concat();
        cache_units::run(&args, &format!("cargo test {} -- {}", TEST_TARGETS.join(" "), libtest.join(" ")))
    }
}

/// nextest does not run doctests.
fn cmd_doctest() -> Result<(), String> {
    cache_units::run(&["test", "--workspace", "--doc"], "cargo test --workspace --doc")
}

/// A line per finished step with its time, as a Markdown table for the job summary.
fn timing_table(done: &[(&str, Duration)]) -> String {
    let rows: String = done.iter().map(|(name, t)| format!("| {name} | {} |\n", t.as_secs())).collect();
    format!("| `cargo xtask ci` step | seconds |\n|---|---:|\n{rows}")
}

/// Adds the step times to the GitHub job summary, when there is one. Failing to write it fails nothing.
fn write_job_summary(done: &[(&str, Duration)]) {
    use std::io::Write;
    let Some(path) = std::env::var_os("GITHUB_STEP_SUMMARY").filter(|p| !p.is_empty()) else { return };
    let written = std::fs::OpenOptions::new().create(true).append(true).open(path).and_then(|mut f| writeln!(f, "{}", timing_table(done)));
    if let Err(e) = written {
        eprintln!("note: could not write the job summary: {e}");
    }
}

fn cmd_ci() -> Result<(), String> {
    type Step = (&'static str, Box<dyn Fn() -> Result<(), String>>);
    let steps: Vec<Step> = vec![
        (
            "fmt",
            Box::new(|| {
                let mut c = cargo();
                c.args(["fmt", "--all", "--", "--check"]);
                run(c, "cargo fmt --all -- --check")
            }),
        ),
        (
            "clippy",
            Box::new(|| {
                let args = ["clippy", "--workspace", "--all-targets", "--", "-D", "warnings"];
                cache_units::run(&args, "cargo clippy --workspace --all-targets -- -D warnings")
            }),
        ),
        ("test", Box::new(cmd_test)),
        ("language", Box::new(cmd_language)),
        ("doctest", Box::new(cmd_doctest)),
        ("assets", Box::new(|| assets::run(&root()))),
        ("layers", Box::new(cmd_layers)),
        ("wasm", Box::new(cmd_wasm)),
    ];
    cache_units::record_xtask()?;
    let mut done: Vec<(&str, Duration)> = Vec::new();
    for (name, f) in &steps {
        eprintln!("\n=== ci: {name} ===");
        let start = Instant::now();
        let result = f();
        done.push((name, start.elapsed()));
        if let Err(e) = result {
            write_job_summary(&done);
            println!("\nCI summary:");
            for (d, t) in &done[..done.len() - 1] {
                println!("  ok    {d} ({} s)", t.as_secs());
            }
            println!("  FAIL  {name}: {e}");
            for (n, _) in steps.iter().skip(done.len()) {
                println!("  skip  {n}");
            }
            return Err(format!("ci failed at `{name}`"));
        }
    }
    write_job_summary(&done);
    let times: Vec<String> = done.iter().map(|(d, t)| format!("{d} {} s", t.as_secs())).collect();
    println!("\nCI summary: all {} steps passed ({})", done.len(), times.join(", "));
    Ok(())
}

const PNGSUITE_URL: &str = "http://www.schaik.com/pngsuite/PngSuite-2017jul19.tgz";
/// The real archive is 68 KB, 178 entries and 256 KB expanded; the site has no HTTPS, so what
/// arrives is bounded (compressed size, entries, expanded bytes) and must match `PNGSUITE_SHA256`.
const PNGSUITE_MAX_ARCHIVE: u64 = 1 << 20;
const PNGSUITE_MAX_ENTRIES: usize = 1000;
const PNGSUITE_MAX_EXTRACTED: u64 = 16 << 20;
/// SHA-256 of the PngSuite-2017jul19.tgz published at `PNGSUITE_URL` (the host does not serve https).
const PNGSUITE_SHA256: &str = "0294b244c95a8342c01b00010cf34abdcabc7c6a34fd0fe1bd963917537bfdc8";

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes).as_slice().iter().fold(String::new(), |mut hex, b| {
        let _ = write!(hex, "{b:02x}");
        hex
    })
}

/// Refuses `bytes` unless their SHA-256, in lowercase hex, is `expected`.
fn verify_sha256(bytes: &[u8], expected: &str) -> Result<(), String> {
    let sha = sha256_hex(bytes);
    if sha == expected { Ok(()) } else { Err(format!("SHA-256 is {sha}, expected {expected}")) }
}

/// Makes every directory under `dir` (and `dir`) owner-writable, so a read-only directory that tar
/// restored from the archive doesn't stop the removal of the tree.
#[cfg(unix)]
fn make_dirs_writable(dir: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(m) = std::fs::symlink_metadata(&d) else { continue };
        if !m.is_dir() {
            continue;
        }
        let mut perms = m.permissions();
        perms.set_mode(perms.mode() | 0o700);
        let _ = std::fs::set_permissions(&d, perms);
        if let Ok(rd) = std::fs::read_dir(&d) {
            stack.extend(rd.flatten().map(|e| e.path()));
        }
    }
}

#[cfg(not(unix))]
fn make_dirs_writable(_dir: &Path) {}

/// Moves every file under `src` to the same relative path under `dst`, creating directories as
/// needed and replacing a file already there (a symlink is replaced, not followed). Files of `dst`
/// that `src` doesn't have are left alone. A file where the other side has a directory is an error.
fn merge_tree(src: &Path, dst: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dst)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let target = dst.join(entry.file_name());
        let existing_is_dir = std::fs::symlink_metadata(&target).map(|m| m.is_dir());
        if entry.file_type()?.is_dir() {
            if existing_is_dir.is_ok_and(|d| !d) {
                return Err(std::io::Error::other(format!("{} is not a directory", target.display())));
            }
            merge_tree(&entry.path(), &target)?;
        } else {
            if existing_is_dir.unwrap_or(false) {
                return Err(std::io::Error::other(format!("{} is a directory", target.display())));
            }
            std::fs::rename(entry.path(), &target)?;
        }
    }
    Ok(())
}

/// Removes the tree at `path` (nothing to do when it is absent), first making its directories writable.
fn remove_tree(path: &Path) -> std::io::Result<()> {
    if std::fs::symlink_metadata(path).is_err() {
        return Ok(());
    }
    make_dirs_writable(path);
    std::fs::remove_dir_all(path)
}

/// Bytes of the files under `dir`; `u64::MAX` when any part of it cannot be read, so the caller refuses it.
fn dir_bytes(dir: &std::path::Path) -> u64 {
    let mut total = 0u64;
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else { return u64::MAX };
        for e in rd {
            let Ok(e) = e else { return u64::MAX };
            match e.metadata() {
                Ok(m) if m.is_dir() => stack.push(e.path()),
                Ok(m) => total = total.saturating_add(m.len()),
                Err(_) => return u64::MAX,
            }
        }
    }
    total
}

/// The most bytes of a tar listing read before the archive is refused: far above the real
/// archive's, so a long-named member can't make the listing itself the memory cost.
const PNGSUITE_MAX_LISTING: u64 = 1 << 20;

/// The member listing of the tar.gz at `tgz` (`tar -tzf`, or `-tvzf` when `verbose`), read line by
/// line: tar is killed and the archive refused as soon as the listing passes `PNGSUITE_MAX_ENTRIES`
/// lines or `PNGSUITE_MAX_LISTING` bytes, so the whole listing is never held in memory.
fn tar_listing(tgz: &Path, verbose: bool) -> Result<String, String> {
    use std::io::{BufRead, Read};
    let flags = if verbose { "-tvzf" } else { "-tzf" };
    let mut child = Command::new("tar")
        .arg(flags)
        .arg(tgz)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("tar {flags}: failed to spawn: {e}"))?;
    let Some(out) = child.stdout.take() else { return Err(format!("tar {flags}: no stdout")) };
    let mut reader = std::io::BufReader::new(out.take(PNGSUITE_MAX_LISTING + 1));
    let mut text = Vec::new();
    let mut lines = 0usize;
    let mut stop = None;
    loop {
        match reader.read_until(b'\n', &mut text) {
            Ok(0) => break,
            Ok(_) => {
                lines += 1;
                if lines > PNGSUITE_MAX_ENTRIES || text.len() as u64 > PNGSUITE_MAX_LISTING {
                    stop = Some("the listing is too long".to_string());
                    break;
                }
            }
            Err(e) => {
                stop = Some(format!("tar {flags}: {e}"));
                break;
            }
        }
    }
    if let Some(why) = stop {
        let _ = child.kill();
        let _ = child.wait();
        return Err(why);
    }
    let status = child.wait().map_err(|e| format!("tar {flags}: {e}"))?;
    if status.success() { Ok(String::from_utf8_lossy(&text).into_owned()) } else { Err(format!("tar {flags} failed ({status})")) }
}

/// Whether the file bytes of the tar.gz at `tgz` add up to at most `max`, found by streaming them
/// through `tar -xzOf` and counting: nothing is written to disk, and a decompression bomb is cut
/// off (the child is killed) as soon as it passes `max`.
fn expands_within(tgz: &Path, max: u64) -> Result<bool, String> {
    use std::io::Read;
    let mut child = Command::new("tar")
        .arg("-xzOf")
        .arg(tgz)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("tar -xzOf: failed to spawn: {e}"))?;
    let Some(out) = child.stdout.take() else { return Err("tar -xzOf: no stdout".into()) };
    let n = std::io::copy(&mut out.take(max.saturating_add(1)), &mut std::io::sink()).map_err(|e| format!("tar -xzOf: {e}"))?;
    if n > max {
        let _ = child.kill();
        let _ = child.wait();
        return Ok(false);
    }
    // Within the cap only counts when tar read the whole archive: an early exit proves nothing.
    let status = child.wait().map_err(|e| format!("tar -xzOf: {e}"))?;
    if status.success() { Ok(true) } else { Err(format!("tar -xzOf {} failed ({status}); archive refused", tgz.display())) }
}

/// Why a tar listing can't be extracted safely, if it can't: `names` is the `tar -tzf` output (one
/// member name per line) and `verbose` the `tar -tvzf` output, whose first character on each line is the
/// member type. Only regular files (`-`) and directories (`d`) with relative names that never climb
/// out of the target (`..`) are allowed, so a symlink, hard link or device can't be planted.
fn unsafe_tar_member(names: &str, verbose: &str) -> Option<String> {
    for name in names.lines() {
        let climbs = name.split(['/', '\\']).any(|part| part == "..");
        if climbs || name.starts_with(['/', '\\']) || name.as_bytes().get(1) == Some(&b':') {
            return Some(format!("name {name:?}"));
        }
    }
    for line in verbose.lines() {
        if !matches!(line.chars().next(), Some('-' | 'd')) {
            return Some(format!("entry type in {line:?}"));
        }
    }
    None
}

fn cmd_corpus(download: bool) -> Result<(), String> {
    let corpus = root().join("corpus");
    println!(
        "Test corpora live under {} (git-ignored, never committed).
Tests that use a corpus skip cleanly when it is absent.

  corpus/pngsuite/   PngSuite (public domain) — wordcraft-codecs compares every file
                     against the `image` crate. Fetch: cargo xtask corpus --download
  corpus/psd/        PSD samples from MIT/BSD projects (ag-psd, psd-tools test data).
                     Copy files in manually; licences must be MIT/BSD/CC0.
  corpus/tiff/       libtiff pics (optional)
  corpus/exr/        OpenEXR sample images (optional)
  corpus/raw/        raw.pixls.us samples, CC0 (optional)
",
        corpus.display()
    );
    if !download {
        return Ok(());
    }
    let dest = corpus.join("pngsuite");
    std::fs::create_dir_all(&corpus).map_err(|e| format!("create {}: {e}", corpus.display()))?;
    // Every path this attempt writes carries its process id, so a second download in the same
    // checkout can't swap the archive between the checks and the extraction, and a failed or refused
    // attempt only ever removes what it made: files reach `corpus/pngsuite` only from a checked copy.
    let pid = std::process::id();
    let tgz = corpus.join(format!("PngSuite-2017jul19.{pid}.tgz"));
    let staging = corpus.join(format!(".pngsuite-staging-{pid}"));
    let refuse = |why: String| {
        let _ = std::fs::remove_file(&tgz);
        Err(why)
    };
    let mut curl = Command::new("curl");
    curl.args(["-fsSL", "--max-time", "120", "--max-filesize"]).arg(PNGSUITE_MAX_ARCHIVE.to_string()).arg("-o").arg(&tgz).arg(PNGSUITE_URL);
    if let Err(e) = run(curl, &format!("curl {PNGSUITE_URL}")) {
        return refuse(e);
    }
    if std::fs::metadata(&tgz).map_or(true, |m| m.len() > PNGSUITE_MAX_ARCHIVE) {
        return refuse(format!("the PngSuite download is larger than {PNGSUITE_MAX_ARCHIVE} bytes"));
    }
    let bytes = match std::fs::read(&tgz) {
        Ok(b) => b,
        Err(e) => return refuse(format!("read {}: {e}", tgz.display())),
    };
    if let Err(e) = verify_sha256(&bytes, PNGSUITE_SHA256) {
        return refuse(format!("the PngSuite download doesn't match the pinned archive ({e}); nothing was extracted"));
    }
    let names = match tar_listing(&tgz, false) {
        Ok(l) => l,
        Err(e) => return refuse(format!("the PngSuite download isn't a tar.gz of at most {PNGSUITE_MAX_ENTRIES} entries ({e})")),
    };
    let verbose = match tar_listing(&tgz, true) {
        Ok(l) => l,
        Err(e) => return refuse(format!("the PngSuite download isn't a readable tar.gz ({e})")),
    };
    if let Some(why) = unsafe_tar_member(&names, &verbose) {
        return refuse(format!("the PngSuite archive has an unsafe member ({why}); nothing was extracted"));
    }
    match expands_within(&tgz, PNGSUITE_MAX_EXTRACTED) {
        Ok(true) => {}
        Ok(false) => return refuse(format!("the PngSuite archive expands to more than {PNGSUITE_MAX_EXTRACTED} bytes; nothing was extracted")),
        Err(e) => return refuse(e),
    }
    if let Err(e) = remove_tree(&staging) {
        return refuse(format!("remove the stale {}: {e}", staging.display()));
    }
    let discard = |why: String| {
        if let Err(e) = remove_tree(&staging) {
            eprintln!("warning: could not remove {}: {e}", staging.display());
        }
        refuse(why)
    };
    if let Err(e) = std::fs::create_dir_all(&staging) {
        return discard(format!("create {}: {e}", staging.display()));
    }
    let mut tar = Command::new("tar");
    tar.arg("-xzf").arg(&tgz).arg("-C").arg(&staging);
    if let Err(e) = run(tar, "tar -xzf PngSuite-2017jul19.tgz") {
        return discard(e);
    }
    let _ = std::fs::remove_file(&tgz);
    if dir_bytes(&staging) > PNGSUITE_MAX_EXTRACTED {
        return discard(format!("the PngSuite archive expanded to more than {PNGSUITE_MAX_EXTRACTED} bytes; {} is unchanged", dest.display()));
    }
    let n = std::fs::read_dir(&staging)
        .map(|d| d.flatten().filter(|e| e.file_type().is_ok_and(|t| t.is_file()) && e.path().extension().is_some_and(|x| x == "png")).count())
        .unwrap_or(0);
    if n == 0 {
        return discard(format!("no PNG files extracted; {} is unchanged", dest.display()));
    }
    // Move the checked files into place one by one: `dest` is never moved aside, so it is always
    // there for the tests, and files in it that the archive doesn't carry stay.
    make_dirs_writable(&staging);
    if let Err(e) = merge_tree(&staging, &dest) {
        return discard(format!("install the extracted PngSuite into {}: {e}; files already moved stay in place", dest.display()));
    }
    if let Err(e) = remove_tree(&staging) {
        eprintln!("warning: could not remove {}: {e}", staging.display());
    }
    println!("PngSuite: {n} PNG files in {}", dest.display());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_step_has_a_row_with_its_time_in_order() {
        let done = [("fmt", Duration::from_secs(6)), ("test", Duration::from_millis(61_900))];
        let table = timing_table(&done);
        let row = |name: &str, seconds: &str| table.lines().position(|l| l.contains(name) && l.contains(seconds));
        let (fmt, test) = (row("fmt", "6"), row("test", "61"));
        assert!(fmt.is_some() && fmt < test, "{table}");
    }

    /// `cmd_test` relies on the `ci` profile to print the audit's report: a renamed test or a changed
    /// filter would drop it without a failure.
    #[test]
    fn the_ci_profile_prints_the_audit() {
        let config = std::fs::read_to_string(root().join(".config/nextest.toml")).unwrap();
        let block = config.split("[[profile.ci.overrides]]").skip(1).find(|block| block.contains(I18N_AUDIT_FILTER));
        assert!(block.is_some_and(|block| block.contains("success-output = \"immediate\"")), "{config}");
    }

    /// A value nobody expects must run every test, never none.
    #[test]
    fn only_a_clear_selection_leaves_tests_out() {
        let filter = Some("package(=wordcraft-validate) | package(=wordcraft-cli)");
        assert_eq!(selected_tests(Some("some"), filter).as_deref(), filter);
        assert_eq!(selected_tests(Some("none"), None).as_deref(), Some("none()"));
        for (tests, filter) in [(None, filter), (Some("all"), Some("all()")), (Some("some"), None), (Some("some"), Some(" ")), (Some(""), filter)] {
            assert_eq!(selected_tests(tests, filter), None, "{tests:?} {filter:?}");
        }
    }

    #[test]
    fn wasm_summary_lists_only_crates_with_checked_test_targets() {
        let included = "wordcraft-geom".to_string();
        let excluded: Vec<String> = WASM_TEST_EXCLUDED.iter().map(|s| format!("wordcraft-{s}")).collect();
        let mut set = vec![included.clone()];
        set.extend(excluded.iter().cloned());

        let test_set = wasm_test_set(&set);
        assert!(test_set.contains(&included));
        for pkg in &excluded {
            assert!(!test_set.contains(pkg), "{pkg} should be excluded from wasm_test_set");
        }

        let summary = wasm_summary(&set, &test_set);
        for pkg in &test_set {
            assert!(summary.contains(pkg), "summary should include {pkg}: {summary}");
        }
        for pkg in &excluded {
            assert!(!summary.contains(pkg), "summary should omit excluded {pkg}: {summary}");
        }
    }
}

#[cfg(test)]
mod corpus_tests {
    use super::*;

    #[test]
    fn a_tarball_that_expands_past_the_cap_is_refused_without_extracting() {
        let dir = std::env::temp_dir().join(format!("wc-xtask-corpus-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("big"), vec![0u8; 100_000]).unwrap();
        let tgz = dir.join("a.tgz");
        let made = Command::new("tar").arg("-czf").arg(&tgz).arg("-C").arg(&dir).arg("big").status();
        assert!(made.is_ok_and(|s| s.success()), "tar could not create the test archive");
        assert_eq!(expands_within(&tgz, 100_000), Ok(true));
        assert_eq!(expands_within(&tgz, 99_999), Ok(false));
        // A truncated archive makes tar fail: not a within-cap answer.
        let bytes = std::fs::read(&tgz).unwrap();
        std::fs::write(&tgz, &bytes[..bytes.len() / 2]).unwrap();
        assert!(expands_within(&tgz, 1 << 20).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_listing_past_the_entry_limit_is_refused_while_read() {
        let dir = std::env::temp_dir().join(format!("wc-xtask-listing-{}", std::process::id()));
        let src = dir.join("src");
        std::fs::create_dir_all(&src).unwrap();
        for i in 0..=PNGSUITE_MAX_ENTRIES {
            std::fs::write(src.join(format!("f{i}")), b"").unwrap();
        }
        let tgz = dir.join("many.tgz");
        let made = Command::new("tar").arg("-czf").arg(&tgz).arg("-C").arg(&src).arg(".").status();
        assert!(made.is_ok_and(|s| s.success()), "tar could not create the test archive");
        assert!(tar_listing(&tgz, false).is_err());
        assert!(tar_listing(&tgz, true).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_tree_with_a_read_only_directory_is_removed() {
        let dir = std::env::temp_dir().join(format!("wc-xtask-readonly-{}", std::process::id()));
        let locked = dir.join("locked");
        std::fs::create_dir_all(&locked).unwrap();
        std::fs::write(locked.join("a.png"), b"x").unwrap();
        let mut perms = std::fs::metadata(&locked).unwrap().permissions();
        perms.set_readonly(true);
        std::fs::set_permissions(&locked, perms).unwrap();
        assert!(remove_tree(&dir).is_ok());
        assert!(!dir.exists());
        assert!(remove_tree(&dir).is_ok(), "an absent tree is not an error");
    }

    #[test]
    fn merging_replaces_archive_files_and_keeps_the_others() {
        let dir = std::env::temp_dir().join(format!("wc-xtask-merge-{}", std::process::id()));
        let (src, dst) = (dir.join("src"), dir.join("dst"));
        std::fs::create_dir_all(src.join("sub")).unwrap();
        std::fs::create_dir_all(dst.join("sub")).unwrap();
        std::fs::write(src.join("a.png"), b"new").unwrap();
        std::fs::write(src.join("sub/b.png"), b"new").unwrap();
        std::fs::write(dst.join("a.png"), b"old").unwrap();
        std::fs::write(dst.join("sub/local.png"), b"mine").unwrap();
        merge_tree(&src, &dst).unwrap();
        assert_eq!(std::fs::read(dst.join("a.png")).unwrap(), b"new");
        assert_eq!(std::fs::read(dst.join("sub/b.png")).unwrap(), b"new");
        assert_eq!(std::fs::read(dst.join("sub/local.png")).unwrap(), b"mine");
        // A file against a directory is refused rather than replaced.
        std::fs::create_dir_all(src.join("clash")).unwrap();
        std::fs::write(dst.join("clash"), b"file").unwrap();
        assert!(merge_tree(&src, &dst).is_err());
        assert_eq!(std::fs::read(dst.join("clash")).unwrap(), b"file");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn only_the_bytes_with_the_pinned_digest_pass() {
        // The published SHA-256 test vector for "abc".
        let abc = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        assert_eq!(verify_sha256(b"abc", abc), Ok(()));
        assert!(verify_sha256(b"abd", abc).is_err());
        assert!(verify_sha256(b"abc", PNGSUITE_SHA256).is_err());
    }

    #[test]
    fn unsafe_tar_members_are_refused() {
        let ok_names = "PngSuite/\nPngSuite/basn0g01.png\n";
        let ok_verbose = "drwxr-xr-x 0/0 0 2017-07-19 00:00 PngSuite/\n-rw-r--r-- 0/0 164 2017-07-19 00:00 PngSuite/basn0g01.png\n";
        assert_eq!(unsafe_tar_member(ok_names, ok_verbose), None);
        assert!(unsafe_tar_member("../evil.png\n", "-rw-r--r-- 0/0 1 2017-07-19 00:00 ../evil.png\n").is_some());
        assert!(unsafe_tar_member("a/../../evil.png\n", "-rw-r--r-- 0/0 1 2017-07-19 00:00 a/../../evil.png\n").is_some());
        assert!(unsafe_tar_member("/etc/evil.png\n", "-rw-r--r-- 0/0 1 2017-07-19 00:00 /etc/evil.png\n").is_some());
        assert!(unsafe_tar_member("link\n", "lrwxrwxrwx 0/0 0 2017-07-19 00:00 link -> /etc\n").is_some());
        assert!(unsafe_tar_member("dev\n", "crw-r--r-- 0/0 0 2017-07-19 00:00 dev\n").is_some());
    }
}
