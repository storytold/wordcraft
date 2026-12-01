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

use std::sync::atomic::{AtomicUsize, Ordering};

#[path = "../common/mod.rs"]
mod common;

/// The exact four integration tests that do not complete the shared-cache wrapper's
/// uncached/cached comparison on a default run (see module docs for the reason for each).
pub(crate) const WRAPPER_EXCEPTIONS: [(&str, &str); 4] = [
    ("validate.rs", "fn calibration_corpus_shared_cache_matches_uncached_twice("),
    ("validate.rs", "fn validate_path_on_missing_file_is_an_io_error("),
    ("validate.rs", "fn corpus_hook("),
    ("round22.rs", "fn eocd64_coordinate_witness("),
];

/// Count of completed uncached-vs-2×-cached wrapper comparisons in this test binary.
static WRAPPER_COMPARISONS: AtomicUsize = AtomicUsize::new(0);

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
    WRAPPER_COMPARISONS.fetch_add(1, Ordering::Relaxed);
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
    WRAPPER_COMPARISONS.fetch_add(1, Ordering::Relaxed);
    Ok(plain)
}

/// L7 guard: verifies the wrapper completes uncached/cached comparisons, confirms no integration
/// module outside `main.rs` and the calibration-corpus test calls `wordcraft_validate::validate_*`
/// directly, and keeps the four named exceptions accurate (including `corpus_hook` still routing
/// through `validate_path` when `WORDCRAFT_VALIDATE_CORPUS` is set).
#[test]
#[allow(clippy::unwrap_used)]
fn shared_cache_wrapper_coverage_ledger_is_accurate() {
    let before = WRAPPER_COMPARISONS.load(Ordering::Relaxed);
    let report = validate_bytes(&common::Doc::minimal().build());
    assert_eq!(report.verdict, wordcraft_validate::Verdict::Pass);
    assert!(WRAPPER_COMPARISONS.load(Ordering::Relaxed) > before, "wrapper must record completed uncached/cached comparisons");

    let it_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/it");
    let mut files: Vec<std::path::PathBuf> = std::fs::read_dir(&it_dir)
        .unwrap()
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|ext| ext == "rs"))
        .collect();
    files.sort();

    // Every named exception must still exist in its declared module.
    for (file_name, needle) in WRAPPER_EXCEPTIONS {
        let body = std::fs::read_to_string(it_dir.join(file_name)).unwrap();
        assert!(body.contains(needle), "named wrapper exception `{needle}` missing from `{file_name}`");
    }

    // `corpus_hook` must keep routing corpus files through `crate::validate_path` (not direct).
    let validate_src = std::fs::read_to_string(it_dir.join("validate.rs")).unwrap();
    let corpus_start = validate_src.find("fn corpus_hook(").unwrap();
    let corpus_fn = &validate_src[corpus_start..corpus_start + 800];
    assert!(
        corpus_fn.contains("validate_path(&path)") && !corpus_fn.contains("wordcraft_validate::validate_path"),
        "corpus_hook must route through crate::validate_path when WORDCRAFT_VALIDATE_CORPUS is set"
    );

    // No integration test module outside `main.rs` (the wrapper itself) and the single direct
    // calibration-corpus test may call `wordcraft_validate::validate_bytes` or `validate_path`.
    for path in &files {
        let name = path.file_name().unwrap().to_str().unwrap();
        if name == "main.rs" {
            continue;
        }
        let body = std::fs::read_to_string(path).unwrap();
        let direct_bytes = body.matches("wordcraft_validate::validate_bytes").count();
        let direct_path = body.matches("wordcraft_validate::validate_path(").count();
        let allowed_direct_path = usize::from(name == "validate.rs");
        assert_eq!(direct_bytes, 0, "{name} must not bypass crate::validate_bytes directly");
        assert_eq!(
            direct_path, allowed_direct_path,
            "{name} has unexpected direct wordcraft_validate::validate_path calls ({direct_path} != {allowed_direct_path})"
        );
    }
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
