//! Workspace tooling: `cargo xtask <command>`.
//!
//! Pure Rust (std + serde_json + sha2). External tools (`cargo`, `curl`, `tar`) are
//! invoked through `std::process::Command`.

mod assets;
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
  ci              fmt --check, clippy -D warnings, test, i18n-report, language, doctest, assets,
                  layers, wasm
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
        Some("test") => cmd_test().and_then(|()| cmd_i18n_report()).and_then(|()| cmd_doctest()),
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
    let mut c = cargo();
    c.args(["check", "--target", "wasm32-unknown-unknown", "--keep-going"]);
    for pkg in &set {
        c.args(["-p", pkg]);
    }
    run(c, &format!("cargo check --target wasm32-unknown-unknown --keep-going -p {}", set.join(" -p ")))?;
    let test_set = wasm_test_set(&set);
    if !test_set.is_empty() {
        let mut t = cargo();
        t.args(["check", "--target", "wasm32-unknown-unknown", "--tests", "--keep-going"]);
        for pkg in &test_set {
            t.args(["-p", pkg]);
        }
        run(t, &format!("cargo check --target wasm32-unknown-unknown --tests --keep-going -p {}", test_set.join(" -p ")))?;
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

/// The interface audit, which `cmd_i18n_report` runs on its own so its report is printed.
const I18N_AUDIT: &str = "i18n::audit::untranslated_interface_text";
const I18N_AUDIT_FILTER: &str = "package(wordcraft-ui-egui) & test(=i18n::audit::untranslated_interface_text)";

fn cmd_test() -> Result<(), String> {
    test_run(&["-E", &format!("not ({I18N_AUDIT_FILTER})")], &["--skip", I18N_AUDIT])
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
    let mut c = cargo();
    if nextest_available() {
        c.args(["nextest", "run"]).args(TEST_TARGETS).args(nextest);
        run(c, &format!("cargo nextest run {} {}", TEST_TARGETS.join(" "), nextest.join(" ")))
    } else {
        eprintln!("note: cargo-nextest is not installed, running cargo test (cargo install cargo-nextest --locked)");
        c.arg("test").args(TEST_TARGETS).arg("--").args(libtest);
        run(c, &format!("cargo test {} -- {}", TEST_TARGETS.join(" "), libtest.join(" ")))
    }
}

/// nextest does not run doctests.
fn cmd_doctest() -> Result<(), String> {
    let mut c = cargo();
    c.args(["test", "--workspace", "--doc"]);
    run(c, "cargo test --workspace --doc")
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
                let mut c = cargo();
                c.args(["clippy", "--workspace", "--all-targets", "--", "-D", "warnings"]);
                run(c, "cargo clippy --workspace --all-targets -- -D warnings")
            }),
        ),
        ("test", Box::new(cmd_test)),
        ("i18n-report", Box::new(cmd_i18n_report)),
        ("language", Box::new(cmd_language)),
        ("doctest", Box::new(cmd_doctest)),
        ("assets", Box::new(|| assets::run(&root()))),
        ("layers", Box::new(cmd_layers)),
        ("wasm", Box::new(cmd_wasm)),
    ];
    let mut done = Vec::new();
    for (name, f) in &steps {
        eprintln!("\n=== ci: {name} ===");
        if let Err(e) = f() {
            println!("\nCI summary:");
            for d in &done {
                println!("  ok    {d}");
            }
            println!("  FAIL  {name}: {e}");
            for (n, _) in steps.iter().skip(done.len() + 1) {
                println!("  skip  {n}");
            }
            return Err(format!("ci failed at `{name}`"));
        }
        done.push(*name);
    }
    println!("\nCI summary: all {} steps passed ({})", done.len(), done.join(", "));
    Ok(())
}

/// Refuses archive members that could write outside the extraction directory:
/// absolute paths, `..` components, backslashes and empty names.
fn check_member_names(listing: &str) -> Result<(), String> {
    for name in listing.lines() {
        let unsafe_name = name.is_empty() || name.starts_with('/') || name.contains('\\') || name.split('/').any(|part| part == "..");
        if unsafe_name {
            return Err(format!("refusing to extract: unsafe archive member `{name}`"));
        }
    }
    Ok(())
}

/// Accepts only regular files and directories (the first character of `tar -tv` mode).
fn check_member_types(verbose_listing: &str) -> Result<(), String> {
    for line in verbose_listing.lines() {
        if !matches!(line.chars().next(), Some('-' | 'd')) {
            return Err(format!("refusing to extract: archive member is not a regular file or directory: `{line}`"));
        }
    }
    Ok(())
}

fn tar_listing(tgz: &Path, flags: &str) -> Result<String, String> {
    let out = Command::new("tar").arg(flags).arg(tgz).output().map_err(|e| format!("tar {flags}: failed to spawn: {e}"))?;
    if !out.status.success() {
        return Err(format!("tar {flags}: exited with {}", out.status));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn check_archive_members(tgz: &Path) -> Result<(), String> {
    check_member_names(&tar_listing(tgz, "-tzf")?)?;
    check_member_types(&tar_listing(tgz, "-tvzf")?)
}

const PNGSUITE_URL: &str = "http://www.schaik.com/pngsuite/PngSuite-2017jul19.tgz";
/// SHA-256 of the PngSuite-2017jul19.tgz published at `PNGSUITE_URL` (the host does not serve https).
const PNGSUITE_SHA256: &str = "0294b244c95a8342c01b00010cf34abdcabc7c6a34fd0fe1bd963917537bfdc8";

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes).as_slice().iter().fold(String::new(), |mut hex, b| {
        let _ = write!(hex, "{b:02x}");
        hex
    })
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
    std::fs::create_dir_all(&dest).map_err(|e| format!("create {}: {e}", dest.display()))?;
    let tgz = corpus.join("PngSuite-2017jul19.tgz");
    let mut curl = Command::new("curl");
    curl.args(["-fsSL", "-o"]).arg(&tgz).arg(PNGSUITE_URL);
    run(curl, &format!("curl {PNGSUITE_URL}"))?;
    let bytes = std::fs::read(&tgz).map_err(|e| format!("read {}: {e}", tgz.display()))?;
    let sha = sha256_hex(&bytes);
    if sha != PNGSUITE_SHA256 {
        return Err(format!("refusing to extract {}: SHA-256 is {sha}, expected {PNGSUITE_SHA256}", tgz.display()));
    }
    check_archive_members(&tgz)?;
    let mut tar = Command::new("tar");
    tar.arg("-xzf").arg(&tgz).arg("-C").arg(&dest);
    run(tar, "tar -xzf PngSuite-2017jul19.tgz")?;
    let _ = std::fs::remove_file(&tgz);
    let n = std::fs::read_dir(&dest).map(|d| d.flatten().filter(|e| e.path().extension().is_some_and(|x| x == "png")).count()).unwrap_or(0);
    println!("PngSuite: {n} PNG files in {}", dest.display());
    if n == 0 { Err("no PNG files extracted".into()) } else { Ok(()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn archive_member_check_rejects_escaping_names_and_links() {
        assert!(check_member_names("basn0g01.png\nsub/x.png\n./y.png\n").is_ok());
        assert!(check_member_names("a.png\n../evil\n").is_err());
        assert!(check_member_names("a/../../evil\n").is_err());
        assert!(check_member_names("/etc/passwd\n").is_err());
        assert!(check_member_names("a\\..\\b\n").is_err());
        assert!(check_member_types("-rw-r--r-- 0/0 10 2017-07-19 a.png\ndrwxr-xr-x 0/0 0 2017-07-19 d/\n").is_ok());
        assert!(check_member_types("lrwxrwxrwx 0/0 0 2017-07-19 l -> /etc\n").is_err());
        assert!(check_member_types("hrw-r--r-- 0/0 0 2017-07-19 h link to a.png\n").is_err());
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
