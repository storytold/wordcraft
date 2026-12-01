#[path = "../common/mod.rs"]
mod common;

/// One part cache shared by every integration test in this binary, so fixtures across all modules
/// meet in it the way files of one batch run do (same part names with different bytes, roles, or
/// budgets).
pub(crate) fn shared_cache() -> &'static wordcraft_validate::PartCache {
    static CACHE: std::sync::OnceLock<wordcraft_validate::PartCache> = std::sync::OnceLock::new();
    CACHE.get_or_init(wordcraft_validate::PartCache::new)
}

/// Acceptance contract (#8120): every integration fixture across the entire suite is validated
/// uncached and twice through [`shared_cache`], asserting byte-identical JSON reports (verdict,
/// findings, coverage notes, checks_run) on every pass.
#[allow(clippy::unwrap_used)]
pub(crate) fn validate_bytes(bytes: &[u8]) -> wordcraft_validate::Report {
    let plain = wordcraft_validate::validate_bytes(bytes);
    let want = serde_json::to_string(&plain).unwrap();
    for pass in 0..2 {
        let cached = wordcraft_validate::validate_bytes_with_cache(bytes, shared_cache());
        assert_eq!(want, serde_json::to_string(&cached).unwrap(), "cached pass {pass} must report identically");
    }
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
    Ok(plain)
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
