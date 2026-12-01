//! Integration test suite for `wordcraft-validate`.
//!
//! ## Shared-cache equivalence coverage (#8120)
//!
//! All 15 integration test modules route their ordinary `validate_bytes` / `validate_path` calls
//! through [`crate::validate_bytes`] and [`crate::validate_path`], which validate uncached and
//! twice through [`shared_cache`] and assert byte-identical JSON reports (verdict, findings,
//! coverage notes, `checks_run`).
//!
//! Exactly **four** integration tests do not complete the wrapper's uncached/cached comparison on
//! a default `cargo test -p wordcraft-validate` run (all other integration tests — 477 of 481,
//! i.e. 476 of the original 480 plus [`shared_cache_wrapper_coverage_ledger_is_accurate`] — do):
//!
//! 1. `validate::calibration_corpus_shared_cache_matches_uncached_twice`: runs its own uncached +
//!    two-pass cached comparison over all 27 calibration fixtures against an isolated `PartCache`
//!    and asserts real cache hits and inflate skips.
//! 2. `validate::validate_path_on_missing_file_is_an_io_error`: calls [`crate::validate_path`] on a
//!    nonexistent path and exits at the uncached I/O error before any cached pass runs.
//! 3. `validate::corpus_hook`: optional external corpus gate that returns early when
//!    `WORDCRAFT_VALIDATE_CORPUS` is unset; when set, every corpus `.docx` goes through
//!    [`crate::validate_path`] and completes both cached comparison passes.
//! 4. `round22::eocd64_coordinate_witness`: exercises `zip::ZipArchive` coordinates directly
//!    without calling the validator.

use std::cell::Cell;
use std::collections::BTreeSet;
use std::process::Command;

#[path = "../common/mod.rs"]
mod common;

/// The exact four integration tests that do not complete the shared-cache wrapper's
/// uncached/cached comparison on a default run (see module docs for the reason for each).
const WRAPPER_EXCEPTIONS: [&str; 4] = [
    "validate::calibration_corpus_shared_cache_matches_uncached_twice",
    "validate::validate_path_on_missing_file_is_an_io_error",
    OPTIONAL_CORPUS_TEST,
    "round22::eocd64_coordinate_witness",
];

const OPTIONAL_CORPUS_TEST: &str = "validate::corpus_hook";
const RECORD_COMPARISONS: &str = "WORDCRAFT_TEST_RECORD_WRAPPER_COMPARISONS";
const COMPLETION_PREFIX: &str = "wordcraft-validate wrapper completed: ";

thread_local! {
    static COMPLETED_COMPARISON: Cell<bool> = const { Cell::new(false) };
}

fn record_wrapper_comparison() {
    if !COMPLETED_COMPARISON.replace(true)
        && std::env::var_os(RECORD_COMPARISONS).is_some()
        && let Some(name) = std::thread::current().name()
    {
        eprintln!("{COMPLETION_PREFIX}{name}");
    }
}

/// One part cache shared by integration tests in this binary, so fixtures across all modules meet
/// in it the way files of one batch run do (same part names with different bytes, roles, or
/// budgets).
pub(crate) fn shared_cache() -> &'static wordcraft_validate::PartCache {
    static CACHE: std::sync::OnceLock<wordcraft_validate::PartCache> = std::sync::OnceLock::new();
    CACHE.get_or_init(wordcraft_validate::PartCache::new)
}

/// Shared-cache equivalence wrapper (#8120): validates uncached and twice through [`shared_cache`],
/// asserting byte-identical JSON reports (verdict, findings, coverage notes, `checks_run`) on every
/// pass. See module docs for the four named exceptions that do not complete a wrapper comparison.
#[allow(clippy::unwrap_used)]
pub(crate) fn validate_bytes(bytes: &[u8]) -> wordcraft_validate::Report {
    let plain = wordcraft_validate::validate_bytes(bytes);
    let want = serde_json::to_string(&plain).unwrap();
    for pass in 0..2 {
        let cached = wordcraft_validate::validate_bytes_with_cache(bytes, shared_cache());
        assert_eq!(want, serde_json::to_string(&cached).unwrap(), "cached pass {pass} must report identically");
    }
    record_wrapper_comparison();
    plain
}

/// Path entry point under the same shared-cache equivalence check as [`validate_bytes`].
#[allow(clippy::unwrap_used)]
pub(crate) fn validate_path(path: &std::path::Path) -> std::io::Result<wordcraft_validate::Report> {
    let plain = wordcraft_validate::validate_path(path)?;
    let want = serde_json::to_string(&plain).unwrap();
    for pass in 0..2 {
        let cached = wordcraft_validate::validate_path_with_cache(path, shared_cache())?;
        assert_eq!(want, serde_json::to_string(&cached).unwrap(), "cached pass {pass} of {} must report identically", path.display());
    }
    record_wrapper_comparison();
    Ok(plain)
}

/// Compare the harness's test inventory with the tests that finish both cached passes.
#[test]
#[allow(clippy::unwrap_used)]
fn shared_cache_wrapper_coverage_ledger_is_accurate() {
    let report = validate_bytes(&common::Doc::minimal().build());
    assert_eq!(report.verdict, wordcraft_validate::Verdict::Pass);
    assert!(COMPLETED_COMPARISON.get(), "the ledger test must complete its wrapper comparison");

    let executable = std::env::current_exe().unwrap();
    let inventory = Command::new(&executable).args(["--list", "--format", "terse"]).output().unwrap();
    assert!(inventory.status.success(), "could not list integration tests: {}", String::from_utf8_lossy(&inventory.stderr));
    let listed = String::from_utf8(inventory.stdout).unwrap();
    let mut expected: BTreeSet<_> = listed.lines().filter_map(|line| line.strip_suffix(": test")).collect();
    let corpus_configured = std::env::var("WORDCRAFT_VALIDATE_CORPUS").is_ok();
    for exception in WRAPPER_EXCEPTIONS {
        assert!(expected.contains(exception), "named wrapper exception `{exception}` missing from test inventory");
        if exception != OPTIONAL_CORPUS_TEST || !corpus_configured {
            expected.remove(exception);
        }
    }

    // Run the full inventory even when the parent is filtered or running tests concurrently.
    // The ledger test already ran its own comparison here; skip it in the child to avoid recursion.
    let thread = std::thread::current();
    let ledger = thread.name().unwrap();
    let run = Command::new(executable).args(["--format", "terse", "--nocapture", "--skip", ledger]).env(RECORD_COMPARISONS, "1").output().unwrap();
    assert!(run.status.success(), "integration test run failed:\n{}\n{}", String::from_utf8_lossy(&run.stdout), String::from_utf8_lossy(&run.stderr));
    let stderr = String::from_utf8_lossy(&run.stderr);
    let mut completed: BTreeSet<_> = stderr.lines().filter_map(|line| line.strip_prefix(COMPLETION_PREFIX)).collect();
    completed.insert(ledger);
    let missing: Vec<_> = expected.difference(&completed).collect();
    let unexpected: Vec<_> = completed.difference(&expected).collect();
    assert!(
        missing.is_empty() && unexpected.is_empty(),
        "wrapper coverage differs from test inventory\nmissing: {missing:?}\nunexpected: {unexpected:?}"
    );
}

mod ambiguous_sources;
mod entry_point_profiles;
mod owner_roles;
mod partial_glossary_discovery;
mod partial_root_discovery;
mod representation;
mod round20;
mod round20_recording;
mod round21;
mod round21_recording;
mod round22;
mod round23;
mod selected_sources;
mod validate;
mod whole_surface;
