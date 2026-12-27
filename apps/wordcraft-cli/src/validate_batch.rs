//! Batch validation for `wordcraft-cli validate` (#8120, RFC-0018).
//!
//! Multiple operands, directory operands, `--jobs`, or `--quiet` run in batch mode with one shared
//! [`wordcraft_validate::PartCache`], a bounded-concurrency worker pool, deterministic path-sorted
//! streaming output, and RFC-0018 rule 1.2 exit codes (0 iff every file PASSes; 1 if any file is
//! FAIL, INCOMPLETE, or unreadable; 2 for usage errors detected during argument parsing).

use std::collections::BTreeMap;
use std::ffi::OsStr;
#[cfg(unix)]
use std::io::Read;
use std::io::Write;
use std::path::{Path, PathBuf};
#[cfg(test)]
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Condvar, Mutex};

use serde::Serialize;

use crate::Io;
use crate::args::ValidateArgs;
use crate::commands::{escape_report_text, verdict_label};
use crate::error::CliError;

type Result<T> = std::result::Result<T, CliError>;

/// Mirror of `wordcraft_validate`'s default `Limits::input_bytes` (512 MiB) so Unix batch workers
/// enforce the same pre-read and in-read byte ceiling directly on their verified file handle
/// without re-opening by pathname through `validate_path`.
#[cfg(unix)]
const VALIDATE_INPUT_LIMIT_BYTES: usize = 512 << 20;

/// Maximum recursive directory nesting depth for batch walks (matching base `fb22f5b3b`).
#[cfg(any(unix, windows, test))]
const MAX_DIR_DEPTH: usize = 64;

/// Heuristic per-worker sizing baseline in MiB (`input_bytes` 512 MiB + `total_bytes` 512 MiB —
/// the validator's two raw byte limits, not a hard ceiling on total live heap across input bytes,
/// inflated buffers, decoded UTF-8 strings, scan facts, and queued output).
pub(crate) const VALIDATE_PER_FILE_BUDGET_MIB: usize = 1024;

/// Nominal worker-pool sizing target in MiB (excluding the 256 MiB shared `PartCache` budget):
/// yields a default concurrency heuristic of `4096 / 1024 = 4` workers so default parallelism
/// stays modest instead of scaling unboundedly with core count (#8120).
pub(crate) const VALIDATE_DEFAULT_MEMORY_MIB: usize = 4096;

/// Upper bound on default batch worker count derived from the concurrency heuristic above.
pub(crate) const VALIDATE_MAX_DEFAULT_JOBS: usize = VALIDATE_DEFAULT_MEMORY_MIB / VALIDATE_PER_FILE_BUDGET_MIB;

/// Whether `validate` arguments enter batch mode rather than the unchanged single-file path.
pub(crate) fn is_batch_invocation(a: &ValidateArgs) -> bool {
    a.files.len() > 1 || a.jobs.is_some() || a.quiet || a.files.iter().any(|p| is_dir_operand(p))
}

/// Default batch worker count bounded by the concurrency heuristic (`min(cores, 4)`), not core
/// count alone.
pub(crate) fn default_jobs_for(cores: usize) -> usize {
    cores.clamp(1, VALIDATE_MAX_DEFAULT_JOBS)
}

/// Host logical core count for default batch concurrency (falls back to `VALIDATE_MAX_DEFAULT_JOBS`).
fn available_cores() -> usize {
    std::thread::available_parallelism().map_or(VALIDATE_MAX_DEFAULT_JOBS, std::num::NonZeroUsize::get)
}

/// Resolve batch concurrency: an explicit `--jobs N` overrides the four-worker default cap; when
/// omitted, default concurrency is `default_jobs_for(default_cores())`.
pub(crate) fn resolve_batch_jobs(explicit: Option<usize>, default_cores: impl FnOnce() -> usize) -> usize {
    explicit.unwrap_or_else(|| default_jobs_for(default_cores()))
}

/// Whether batch validation uses a shared part cache, given `WORDCRAFT_VALIDATE_PART_CACHE`: on
/// unless explicitly `off` or `0` (for cached-vs-uncached equivalence testing).
pub(crate) fn part_cache_enabled(setting: Option<&OsStr>) -> bool {
    !matches!(setting.and_then(|v| v.to_str()), Some("off" | "0"))
}

/// Entry point from `commands::validate` for batch mode.
///
/// Writes directly to `io.out` and flushes after every completed row so results stream as they are
/// produced rather than sitting in an 8 KiB buffer until the end of the run.
pub(crate) fn run(a: ValidateArgs, io: &mut Io) -> Result<u8> {
    let jobs = resolve_batch_jobs(a.jobs, available_cores);
    let config = BatchConfig {
        jobs,
        quiet: a.quiet,
        json: a.json,
        use_cache: part_cache_enabled(std::env::var_os("WORDCRAFT_VALIDATE_PART_CACHE").as_deref()),
        #[cfg(test)]
        spawn_error_at: None,
    };
    run_batch_to(&a.files, config, &mut io.out)
}

/// Configuration for one streaming batch validation run.
#[derive(Clone, Copy)]
pub(crate) struct BatchConfig {
    pub(crate) jobs: usize,
    pub(crate) quiet: bool,
    pub(crate) json: bool,
    pub(crate) use_cache: bool,
    #[cfg(test)]
    pub(crate) spawn_error_at: Option<usize>,
}

/// Classification of an explicit filesystem operand under the batch link policy:
/// - Real directories are traversed recursively without following directory symlinks (on Unix,
///   opened by directory descriptor and traversed handle-relatively; on Windows, using the
///   pre-hardening `std::fs::read_dir` walk while safe 128-bit `FILE_ID_INFO` support is deferred
///   to `craft-libs`).
/// - Directory symlinks are skipped both as an operand's final component (after stripping trailing
///   separators and `.`) and when discovered during recursive walks; explicitly supplied ancestor
///   path components (for example `/tmp/...` or `link/nested`) undergo normal OS resolution.
/// - Explicit file operands (regular files and symlinks to regular files) are validated regardless
///   of where a symlink operand's target lives.
/// - On Unix, walk-discovered `*.docx` file symlinks are governed separately by tree containment:
///   containment and [`FileIdentity`] are established through lookups bound to the selected
///   directory handle, and escaping links are skipped silently.
/// - Dangling or looping non-`.docx` symlinks encountered during a walk are ignored; broken
///   `.docx` walk links, explicit broken-symlink operands, and metadata failures yield per-path
///   IO errors.
enum PathKind {
    RealDir,
    DirSymlink,
    #[cfg(unix)]
    File(FileIdentity),
    #[cfg(not(unix))]
    File,
    Other,
}

/// Strip trailing path separators and trailing `.` components without altering parent segments, so
/// `symlink_metadata` inspects the final component itself for spellings like `link/`, `link///`,
/// `link/.`, and `link/./.` rather than following the symlink via POSIX trailing-slash resolution.
fn strip_trailing_dot_and_sep(path: &Path) -> PathBuf {
    let normalized: PathBuf = path.components().collect();
    if normalized.as_os_str().is_empty() { path.to_path_buf() } else { normalized }
}

/// Fast check for [`is_batch_invocation`]: returns `true` iff `path` is a real directory or a
/// directory symlink (without opening file handles or extracting object identities).
fn is_dir_operand(path: &Path) -> bool {
    let probe = strip_trailing_dot_and_sep(path);
    let Ok(lmd) = std::fs::symlink_metadata(&probe) else {
        return false;
    };
    if lmd.file_type().is_symlink() {
        return std::fs::metadata(path).is_ok_and(|md| md.is_dir());
    }
    if probe.as_os_str() != path.as_os_str() {
        return std::fs::symlink_metadata(path).is_ok_and(|md| md.file_type().is_dir());
    }
    lmd.file_type().is_dir()
}

/// Classify an explicit operand's final component without following a final directory symlink
/// regardless of trailing `/` or `/.` spelling. On Unix, extracts the target object's
/// [`FileIdentity`] directly from the classified object. Explicitly supplied ancestor components
/// undergo normal OS path resolution.
#[cfg(not(windows))]
fn classify_path(path: &Path) -> std::io::Result<PathKind> {
    let probe = strip_trailing_dot_and_sep(path);
    let lmd = std::fs::symlink_metadata(&probe)?;
    if lmd.file_type().is_symlink() {
        return classify_explicit_symlink(path);
    }
    let final_md = if probe.as_os_str() != path.as_os_str() {
        // Re-check the caller's exact spelling so trailing `/` or `/.` on a regular file still
        // yields the OS's `ENOTDIR` error instead of classifying it as a readable file.
        std::fs::symlink_metadata(path)?
    } else {
        lmd
    };
    let final_ft = final_md.file_type();
    if final_ft.is_dir() {
        Ok(PathKind::RealDir)
    } else if final_ft.is_file() {
        #[cfg(unix)]
        {
            Ok(PathKind::File(identify_explicit_regular(path, &final_md)?))
        }
        #[cfg(not(unix))]
        {
            Err(unsupported_platform_error())
        }
    } else {
        Ok(PathKind::Other)
    }
}

#[cfg(windows)]
fn classify_path(path: &Path) -> std::io::Result<PathKind> {
    windows_compat::classify_path(path).map(|kind| match kind {
        windows_compat::RawPathKind::RealDir => PathKind::RealDir,
        windows_compat::RawPathKind::DirSymlink => PathKind::DirSymlink,
        windows_compat::RawPathKind::File => PathKind::File,
        windows_compat::RawPathKind::Other => PathKind::Other,
    })
}

#[cfg(unix)]
fn classify_explicit_symlink(path: &Path) -> std::io::Result<PathKind> {
    let md = std::fs::metadata(path)?;
    if md.is_dir() {
        Ok(PathKind::DirSymlink)
    } else if md.is_file() {
        Ok(PathKind::File(FileIdentity::from_unix_metadata(&md)?))
    } else {
        Ok(PathKind::Other)
    }
}

#[cfg(not(any(unix, windows)))]
fn classify_explicit_symlink(path: &Path) -> std::io::Result<PathKind> {
    let md = std::fs::metadata(path)?;
    if md.is_dir() {
        Ok(PathKind::DirSymlink)
    } else if md.is_file() {
        Err(unsupported_platform_error())
    } else {
        Ok(PathKind::Other)
    }
}

#[cfg(unix)]
fn identify_explicit_regular(_path: &Path, md: &std::fs::Metadata) -> std::io::Result<FileIdentity> {
    FileIdentity::from_unix_metadata(md)
}

#[cfg(not(any(unix, windows)))]
fn unsupported_platform_error() -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::Unsupported, "cannot establish file identity on this platform")
}

#[cfg(unix)]
trait StatU64 {
    fn into_stat_u64(self) -> u64;
}

#[cfg(unix)]
impl StatU64 for u64 {
    fn into_stat_u64(self) -> u64 {
        self
    }
}

#[cfg(unix)]
impl StatU64 for u32 {
    fn into_stat_u64(self) -> u64 {
        u64::from(self)
    }
}

#[cfg(unix)]
impl StatU64 for i32 {
    fn into_stat_u64(self) -> u64 {
        i64::from(self).cast_unsigned()
    }
}

#[cfg(unix)]
impl StatU64 for i64 {
    fn into_stat_u64(self) -> u64 {
        self.cast_unsigned()
    }
}

#[cfg(unix)]
trait StatI64 {
    fn into_stat_i64(self) -> i64;
}

#[cfg(unix)]
impl StatI64 for i64 {
    fn into_stat_i64(self) -> i64 {
        self
    }
}

#[cfg(unix)]
impl StatI64 for i32 {
    fn into_stat_i64(self) -> i64 {
        i64::from(self)
    }
}

#[cfg(unix)]
impl StatI64 for u32 {
    fn into_stat_i64(self) -> i64 {
        i64::from(self)
    }
}

#[cfg(unix)]
impl StatI64 for u64 {
    fn into_stat_i64(self) -> i64 {
        self.cast_signed()
    }
}

/// Pre-hardening (`fb22f5b3b`) batch discovery and validation path, active on Windows under
/// option (a) while a safe 128-bit `FILE_ID_INFO` helper is deferred to `storytold/craft-libs`
/// under the workspace's `unsafe_code = "forbid"` rule, plus ignoring dangling/looping non-`.docx`
/// symlinks during directory walks.
///
/// Compiled on Windows as the active production path and on other hosts under `#[cfg(test)]` so
/// unit tests exercise this exact code directly at the abstraction boundary.
#[cfg(any(windows, test))]
pub(crate) mod windows_compat {
    use std::path::{Path, PathBuf};

    use super::{BatchError, MAX_DIR_DEPTH, is_docx_path, strip_trailing_dot_and_sep};

    #[derive(Debug, PartialEq, Eq)]
    pub(crate) enum RawPathKind {
        RealDir,
        DirSymlink,
        File,
        Other,
    }

    pub(crate) fn classify_path(path: &Path) -> std::io::Result<RawPathKind> {
        let probe = strip_trailing_dot_and_sep(path);
        let lmd = std::fs::symlink_metadata(&probe)?;
        let ft = lmd.file_type();
        if ft.is_symlink() {
            let md = std::fs::metadata(path)?;
            return Ok(if md.is_dir() {
                RawPathKind::DirSymlink
            } else if md.is_file() {
                RawPathKind::File
            } else {
                RawPathKind::Other
            });
        }
        let final_ft = if probe.as_os_str() != path.as_os_str() {
            // Re-check the caller's exact spelling so trailing `/` or `/.` on a regular file still
            // yields the OS's `ENOTDIR` error instead of classifying it as a readable file.
            std::fs::symlink_metadata(path)?.file_type()
        } else {
            ft
        };
        Ok(if final_ft.is_dir() {
            RawPathKind::RealDir
        } else if final_ft.is_file() {
            RawPathKind::File
        } else {
            RawPathKind::Other
        })
    }

    /// Whether a Windows symlink target-lookup error represents a dangling (not found) or looping
    /// symlink (`ERROR_CANT_RESOLVE_FILENAME`, 1921). Other metadata failures (such as permission
    /// denied or pathname too long) keep the pushed head's error row.
    pub(crate) fn is_windows_dangling_or_loop(kind: std::io::ErrorKind, raw_os_error: Option<i32>) -> bool {
        const ERROR_CANT_RESOLVE_FILENAME: i32 = 1921;
        kind == std::io::ErrorKind::NotFound || raw_os_error == Some(ERROR_CANT_RESOLVE_FILENAME)
    }

    fn is_dangling_or_loop_io_error(err: &std::io::Error) -> bool {
        #[cfg(windows)]
        {
            is_windows_dangling_or_loop(err.kind(), err.raw_os_error())
        }
        #[cfg(unix)]
        {
            err.kind() == std::io::ErrorKind::NotFound || err.raw_os_error() == Some(rustix::io::Errno::LOOP.raw_os_error())
        }
        #[cfg(not(any(unix, windows)))]
        {
            err.kind() == std::io::ErrorKind::NotFound
        }
    }

    pub(crate) fn collect_docx(dir: &Path, depth: usize, out: &mut Vec<PathBuf>, errors: &mut Vec<BatchError>) {
        if depth > MAX_DIR_DEPTH {
            errors.push((dir.to_path_buf(), "directory nesting limit exceeded".to_string()));
            return;
        }
        let read = match std::fs::read_dir(dir) {
            Ok(r) => r,
            Err(e) => {
                errors.push((dir.to_path_buf(), format!("cannot read directory: {e}")));
                return;
            }
        };
        for entry in read {
            let entry = match entry {
                Ok(en) => en,
                Err(e) => {
                    errors.push((dir.to_path_buf(), format!("cannot read directory entry: {e}")));
                    continue;
                }
            };
            let path = entry.path();
            let kind = match entry.file_type() {
                Ok(k) => k,
                Err(e) => {
                    errors.push((path, format!("cannot read file metadata: {e}")));
                    continue;
                }
            };
            if kind.is_dir() {
                collect_docx(&path, depth + 1, out, errors);
            } else if kind.is_symlink() {
                match std::fs::metadata(&path) {
                    Ok(md) if md.is_file() && is_docx_path(&path) => out.push(path),
                    Ok(_) => {}
                    Err(e) if !is_docx_path(&path) && is_dangling_or_loop_io_error(&e) => {}
                    Err(e) => errors.push((path, format!("cannot read file metadata: {e}"))),
                }
            } else if kind.is_file() && is_docx_path(&path) {
                out.push(path);
            }
        }
    }

    pub(crate) fn validate_path(path: &Path, cache: Option<&wordcraft_validate::PartCache>) -> std::io::Result<wordcraft_validate::Report> {
        match cache {
            Some(cache) => wordcraft_validate::validate_path_with_cache(path, cache),
            None => wordcraft_validate::validate_path(path),
        }
    }
}

/// Identity of the filesystem object approved during Unix batch discovery.
///
/// Binds validation to the discovered filesystem object, not to a content snapshot: captures
/// `(dev, ino, len, mtime, mtime_nsec)` from the approved object's metadata or `fstatat` result
/// and verifies against `fstat` on the worker's opened handle. On Windows, identity hardening is
/// not yet active (safe 128-bit `FILE_ID_INFO` is unavailable under `unsafe_code = "forbid"` and
/// deferred to `craft-libs`), so Windows retains the pre-hardening (`fb22f5b3b`) path-based
/// validation behaviour.
///
/// An in-place write to the same object after the worker's metadata check is a separate guarantee
/// not claimed here (and OS inode reuse after unlink with matching length and mtime is
/// indistinguishable without holding every discovered handle open).
#[cfg(unix)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FileIdentity {
    dev: u64,
    ino: u64,
    len: u64,
    mtime: i64,
    mtime_nsec: i64,
    #[cfg(test)]
    simulate_unsupported: bool,
}

#[cfg(unix)]
impl FileIdentity {
    fn from_unix_metadata(md: &std::fs::Metadata) -> std::io::Result<Self> {
        use std::os::unix::fs::MetadataExt;
        if !md.is_file() {
            return Err(std::io::Error::other("not a regular file"));
        }
        Ok(Self {
            dev: md.dev(),
            ino: md.ino(),
            len: md.len(),
            mtime: md.mtime(),
            mtime_nsec: md.mtime_nsec(),
            #[cfg(test)]
            simulate_unsupported: false,
        })
    }

    fn from_unix_stat(st: &rustix::fs::Stat) -> std::io::Result<Self> {
        if rustix::fs::FileType::from_raw_mode(st.st_mode) != rustix::fs::FileType::RegularFile {
            return Err(std::io::Error::other("not a regular file"));
        }
        Ok(Self {
            dev: st.st_dev.into_stat_u64(),
            ino: st.st_ino.into_stat_u64(),
            len: st.st_size.into_stat_u64(),
            mtime: st.st_mtime.into_stat_i64(),
            mtime_nsec: st.st_mtime_nsec.into_stat_i64(),
            #[cfg(test)]
            simulate_unsupported: false,
        })
    }

    #[cfg(test)]
    pub(crate) fn simulated_unsupported_for_test() -> Self {
        Self { dev: 0, ino: 0, len: 0, mtime: 0, mtime_nsec: 0, simulate_unsupported: true }
    }

    fn verify_opened(&self, _handle: &std::fs::File, opened_md: &std::fs::Metadata) -> std::io::Result<()> {
        use std::os::unix::fs::MetadataExt;
        #[cfg(test)]
        if self.simulate_unsupported {
            return Err(std::io::Error::new(std::io::ErrorKind::Unsupported, "cannot verify file identity: 128-bit FILE_ID_INFO is unavailable"));
        }
        if opened_md.is_file()
            && opened_md.dev() == self.dev
            && opened_md.ino() == self.ino
            && opened_md.len() == self.len
            && opened_md.mtime() == self.mtime
            && opened_md.mtime_nsec() == self.mtime_nsec
        {
            Ok(())
        } else {
            Err(std::io::Error::other("file changed between discovery and validation"))
        }
    }
}

/// One admitted batch file (paired on Unix with the object identity approved during discovery).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct BatchFile {
    pub(crate) path: PathBuf,
    #[cfg(unix)]
    pub(crate) identity: FileIdentity,
}

/// Render a Windows UTF-16 path as a UTF-8 identifier with real single-backslash separators for
/// valid paths and an unambiguous tagged encoding for ill-formed UTF-16 names.
///
/// - Valid UTF-16 paths are returned verbatim (so text rows print single backslashes and decoded
///   JSONL `path` values equal the Windows path).
/// - Ill-formed UTF-16 paths (containing one or more unpaired UTF-16 surrogates) are prefixed with
///   `<utf16>:` (using characters forbidden in Windows paths so no valid path can collide with it),
///   with every literal `\` escaped as `\\` and every unpaired surrogate code unit rendered as
///   `\u{HHHH}`. This keeps every ill-formed path distinct from every valid path and from every
///   different ill-formed path in both text and decoded JSONL output.
#[cfg(any(windows, test))]
pub(crate) fn format_windows_wide_path(wide: &[u16]) -> String {
    if let Ok(valid) = String::from_utf16(wide) {
        return valid;
    }
    use std::fmt::Write as _;
    const TAG: &str = "<utf16>:";
    let mut out = String::with_capacity(TAG.len() + wide.len());
    out.push_str(TAG);
    for decoded in std::char::decode_utf16(wide.iter().copied()) {
        match decoded {
            Ok('\\') => out.push_str("\\\\"),
            Ok(c) => out.push(c),
            Err(unpaired) => {
                let _ = write!(out, "\\u{{{:04x}}}", unpaired.unpaired_surrogate());
            }
        }
    }
    out
}

/// Render a native filesystem path as a UTF-8 identifier for batch text and JSONL rows:
/// - On Unix, literal `\` in a filename is escaped as `\\` and each invalid UTF-8 byte is escaped
///   as `\xHH`, keeping the identifier injective across valid UTF-8 and raw-byte filenames.
/// - On Windows, valid UTF-16 paths keep real single-backslash separators verbatim (so text rows
///   show single backslashes and JSONL `path` strings decode to real Windows paths), while
///   ill-formed UTF-16 paths (unpaired surrogates) render through [`format_windows_wide_path`]'s
///   `<utf16>:` tagged encoding with `\` doubled and unpaired surrogates rendered as `\u{HHHH}`.
pub(crate) fn format_native_path(path: &Path) -> String {
    #[cfg(unix)]
    {
        use std::fmt::Write as _;
        use std::os::unix::ffi::OsStrExt;
        let bytes = path.as_os_str().as_bytes();
        if let Ok(s) = std::str::from_utf8(bytes) {
            return if s.contains('\\') { s.replace('\\', "\\\\") } else { s.to_string() };
        }
        let mut out = String::with_capacity(bytes.len());
        for chunk in bytes.utf8_chunks() {
            for ch in chunk.valid().chars() {
                if ch == '\\' {
                    out.push_str("\\\\");
                } else {
                    out.push(ch);
                }
            }
            for &b in chunk.invalid() {
                let _ = write!(out, "\\x{b:02x}");
            }
        }
        out
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        if let Some(s) = path.to_str() {
            return s.to_string();
        }
        let wide: Vec<u16> = path.as_os_str().encode_wide().collect();
        format_windows_wide_path(&wide)
    }
    #[cfg(not(any(unix, windows)))]
    {
        path.display().to_string()
    }
}

/// One batch file's outcome: its report, or the IO error that kept it from being validated.
#[cfg(test)]
pub(crate) type BatchOutcome = (PathBuf, std::result::Result<wordcraft_validate::Report, String>);

/// A per-path collection error captured before validation begins.
pub(crate) type BatchError = (PathBuf, String);

/// Deterministic test hooks fired during Unix directory discovery so unit tests can mutate
/// directories mid-walk without timing races.
#[cfg(all(unix, test))]
pub(crate) enum DiscoveryHookPoint<'a> {
    /// Fires after a subdirectory entry is classified as a directory, immediately before opening
    /// it for recursion.
    DescendDir(&'a Path),
    /// Fires after a walked regular `*.docx` entry is classified, immediately before deriving its
    /// discovery-time [`FileIdentity`].
    StatWalkedFile(&'a Path),
    /// Fires during walked-symlink containment after canonical resolution yields an in-tree
    /// relative suffix, immediately before the root-anchored nofollow lookup derives identity.
    VerifySymlinkTarget(&'a Path),
}

#[cfg(all(unix, test))]
struct TestDiscoveryControls<'a> {
    fail_root_canonicalize: bool,
    on_hook: &'a mut dyn FnMut(DiscoveryHookPoint<'_>),
}

/// Expand batch operands into the sorted `(path, identity)` work list plus per-operand errors
/// under the batch link policy ([`PathKind`]):
/// - Real directories are traversed recursively for `*.docx` files (case-insensitive extension)
///   without canonicalizing up front (on Unix, using directory-handle-relative lookups; on
///   Windows, using `std::fs::read_dir`).
/// - Directory symlinks are skipped as an operand's final target and during walks (explicitly
///   supplied ancestor components undergo normal OS resolution).
/// - Explicit regular-file operands and explicit symlinks to regular files are admitted regardless
///   of where the target lives.
/// - During a walk, non-`*.docx` symlinks are ignored only when their target lookup succeeds or
///   fails as dangling (not found) or looping; other metadata failures (such as permission denied
///   or pathname too long) emit per-path metadata errors. Eligible `*.docx` symlinks undergo a
///   metadata check (so broken `.docx` links emit metadata errors and directory symlinks named
///   `*.docx` skip silently); on Unix, regular-file `*.docx` links additionally require
///   containment proof and identity derivation bound to the selected root directory handle
///   (escaping links skip silently; unverified links fail closed).
/// - Unreadable, broken-`.docx`-symlink, missing, or unidentifiable entries become error entries
///   that never abort the batch.
pub(crate) fn collect_batch_files(operands: &[PathBuf]) -> (Vec<BatchFile>, Vec<BatchError>) {
    #[cfg(all(unix, test))]
    let mut noop = |_: DiscoveryHookPoint<'_>| {};
    #[cfg(all(unix, test))]
    let mut controls = TestDiscoveryControls { fail_root_canonicalize: false, on_hook: &mut noop };
    #[cfg(all(unix, test))]
    return collect_batch_files_inner(operands, &mut controls);
    #[cfg(not(all(unix, test)))]
    collect_batch_files_inner(operands)
}

/// Test seam exposing mid-discovery mutation hooks and synthetic root-canonicalize failure on Unix.
#[cfg(all(unix, test))]
pub(crate) fn collect_batch_files_with_controls<F>(
    operands: &[PathBuf],
    fail_root_canonicalize: bool,
    mut on_hook: F,
) -> (Vec<BatchFile>, Vec<BatchError>)
where
    F: FnMut(DiscoveryHookPoint<'_>),
{
    let mut controls = TestDiscoveryControls { fail_root_canonicalize, on_hook: &mut on_hook };
    collect_batch_files_inner(operands, &mut controls)
}

fn collect_batch_files_inner(
    operands: &[PathBuf],
    #[cfg(all(unix, test))] controls: &mut TestDiscoveryControls<'_>,
) -> (Vec<BatchFile>, Vec<BatchError>) {
    let mut files = Vec::new();
    let mut errors: Vec<BatchError> = Vec::new();
    for op in operands {
        match classify_path(op) {
            Ok(PathKind::RealDir) => {
                #[cfg(all(unix, test))]
                collect_real_dir(op, &mut files, &mut errors, controls);
                #[cfg(not(all(unix, test)))]
                collect_real_dir(op, &mut files, &mut errors);
            }
            Ok(PathKind::DirSymlink) => {}
            #[cfg(unix)]
            Ok(PathKind::File(identity)) => files.push(BatchFile { path: op.clone(), identity }),
            #[cfg(not(unix))]
            Ok(PathKind::File) => files.push(BatchFile { path: op.clone() }),
            Ok(PathKind::Other) => errors.push((op.clone(), "not a regular file or directory".to_string())),
            Err(e) => errors.push((op.clone(), e.to_string())),
        }
    }
    files.sort_by(|a, b| a.path.cmp(&b.path));
    errors.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    (files, errors)
}

#[cfg(unix)]
mod unix_walk {
    use std::ffi::{CStr, OsStr, OsString};
    use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
    use std::os::unix::ffi::{OsStrExt, OsStringExt};
    use std::path::{Component, Path, PathBuf};

    use rustix::fs::{AtFlags, CWD, Dir, FileType, Mode, OFlags, Stat, fstat, openat, readlinkat, statat};
    use rustix::io::Errno;

    use super::{BatchError, BatchFile, FileIdentity, MAX_DIR_DEPTH, StatU64, is_docx_path, strip_trailing_dot_and_sep};
    #[cfg(test)]
    use super::{DiscoveryHookPoint, TestDiscoveryControls};

    const MAX_SYMLINK_HOPS: usize = 40;

    /// Stack-allocated chain of open directory descriptors from the selected root directory down to
    /// the current directory being enumerated; every link was opened with `O_NOFOLLOW | O_DIRECTORY`.
    struct DirFrame<'a> {
        fd: BorrowedFd<'a>,
        parent: Option<&'a DirFrame<'a>>,
    }

    enum DirFdRef<'a> {
        Borrowed(BorrowedFd<'a>),
        Owned(OwnedFd),
    }

    impl DirFdRef<'_> {
        fn as_fd(&self) -> BorrowedFd<'_> {
            match self {
                Self::Borrowed(fd) => *fd,
                Self::Owned(fd) => fd.as_fd(),
            }
        }
    }

    enum PendingComp {
        Parent,
        Normal(OsString),
    }

    enum ExternalTarget {
        Absolute(PathBuf),
        RelativeFromRoot(PathBuf),
    }

    enum SymlinkOutcome {
        Admit(Stat),
        Skip,
        Err(std::io::Error),
    }

    struct WalkCtx<'a, 'c> {
        root_path: &'a Path,
        canonical_root: Option<Result<PathBuf, String>>,
        out: &'a mut Vec<BatchFile>,
        errors: &'a mut Vec<BatchError>,
        #[cfg(test)]
        controls: &'a mut TestDiscoveryControls<'c>,
        #[cfg(not(test))]
        _marker: std::marker::PhantomData<&'c ()>,
    }

    impl WalkCtx<'_, '_> {
        #[cfg(test)]
        fn fire_hook(&mut self, point: DiscoveryHookPoint<'_>) {
            (self.controls.on_hook)(point);
        }

        fn canonical_root(&mut self, root_fd: BorrowedFd<'_>) -> Result<PathBuf, String> {
            if let Some(cached) = &self.canonical_root {
                return cached.clone();
            }
            #[cfg(test)]
            if self.controls.fail_root_canonicalize {
                let err = std::io::Error::other("simulated root canonicalize failure").to_string();
                self.canonical_root = Some(Err(err.clone()));
                return Err(err);
            }
            let resolved = resolve_canonical_root(self.root_path, root_fd).map_err(|e| e.to_string());
            self.canonical_root = Some(resolved.clone());
            resolved
        }
    }

    pub(super) fn collect_real_dir(
        op: &Path,
        out: &mut Vec<BatchFile>,
        errors: &mut Vec<BatchError>,
        #[cfg(test)] controls: &mut TestDiscoveryControls<'_>,
    ) {
        let probe = strip_trailing_dot_and_sep(op);
        let root_fd = match open_dir_for_read_nofollow(CWD, probe.as_os_str()) {
            Ok(fd) => fd,
            Err(e) => {
                errors.push((op.to_path_buf(), format!("cannot read directory: {e}")));
                return;
            }
        };
        let mut ctx = WalkCtx {
            root_path: op,
            canonical_root: None,
            out,
            errors,
            #[cfg(test)]
            controls,
            #[cfg(not(test))]
            _marker: std::marker::PhantomData,
        };
        collect_dir_fd(root_fd, None, op, 0, &mut ctx);
    }

    fn open_dir_for_read_nofollow<P: rustix::path::Arg, Fd: AsFd>(dirfd: Fd, name: P) -> std::io::Result<OwnedFd> {
        openat(dirfd, name, OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC, Mode::empty()).map_err(std::io::Error::from)
    }

    /// Open an intermediate real directory strictly for path lookup (needing search permission, not
    /// read permission where `O_PATH` or `O_SEARCH` is supported), never following a symlink.
    fn open_dir_for_lookup_os(dirfd: BorrowedFd<'_>, name: &OsStr) -> Result<OwnedFd, Errno> {
        let base = OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        #[cfg(any(target_os = "linux", target_os = "android", target_os = "freebsd"))]
        {
            openat(dirfd, name, OFlags::PATH | base, Mode::empty())
        }
        #[cfg(target_vendor = "apple")]
        {
            let search = OFlags::from_bits_retain(0x4000_0000);
            match openat(dirfd, name, search | base, Mode::empty()) {
                Err(Errno::INVAL) => openat(dirfd, name, OFlags::RDONLY | base, Mode::empty()),
                other => other,
            }
        }
        #[cfg(not(any(target_os = "linux", target_os = "android", target_os = "freebsd", target_vendor = "apple")))]
        {
            openat(dirfd, name, OFlags::RDONLY | base, Mode::empty())
        }
    }

    fn resolve_canonical_root(root_path: &Path, root_fd: BorrowedFd<'_>) -> std::io::Result<PathBuf> {
        let root_stat = fstat(root_fd).map_err(std::io::Error::from)?;
        let root_id = (root_stat.st_dev.into_stat_u64(), root_stat.st_ino.into_stat_u64());

        #[cfg(target_vendor = "apple")]
        let candidate =
            rustix::fs::getpath(root_fd).map(|c| PathBuf::from(OsString::from_vec(c.into_bytes()))).or_else(|_| std::fs::canonicalize(root_path))?;

        #[cfg(not(target_vendor = "apple"))]
        let candidate = {
            #[cfg(any(target_os = "linux", target_os = "android"))]
            let from_fd = {
                use std::os::fd::AsRawFd;
                std::fs::read_link(format!("/proc/self/fd/{}", root_fd.as_raw_fd())).ok().filter(|p| p.is_absolute())
            };
            #[cfg(not(any(target_os = "linux", target_os = "android")))]
            let from_fd: Option<PathBuf> = None;

            match from_fd {
                Some(p) => std::fs::canonicalize(&p).or_else(|_| std::fs::canonicalize(root_path))?,
                None => std::fs::canonicalize(root_path)?,
            }
        };

        let check = statat(CWD, &candidate, AtFlags::SYMLINK_NOFOLLOW).map_err(std::io::Error::from)?;
        let check_id = (check.st_dev.into_stat_u64(), check.st_ino.into_stat_u64());
        if check_id != root_id {
            return Err(std::io::Error::other("directory root changed during discovery"));
        }
        Ok(candidate)
    }

    /// Check whether the accumulated descendant pathname `path` itself exceeds the OS pathname
    /// limit (`ENAMETOOLONG`). Descriptor-relative `openat(dirfd, short_name)` can otherwise walk
    /// past `PATH_MAX` where base `fb22f5b3b`'s `std::fs::read_dir(&path)` emitted one directory
    /// error (`ENAMETOOLONG`) and stopped. Acting ONLY on `Errno::NAMETOOLONG` from `lstat` never
    /// follows symlinks and keeps short relative paths under deep CWDs unaffected.
    fn path_name_too_long(path: &Path) -> Option<std::io::Error> {
        match statat(CWD, path, AtFlags::SYMLINK_NOFOLLOW) {
            Err(Errno::NAMETOOLONG) => Some(std::io::Error::from(Errno::NAMETOOLONG)),
            _ => None,
        }
    }

    fn collect_dir_fd(dir_fd: OwnedFd, parent: Option<&DirFrame<'_>>, dir_path: &Path, depth: usize, ctx: &mut WalkCtx<'_, '_>) {
        if depth > MAX_DIR_DEPTH {
            ctx.errors.push((dir_path.to_path_buf(), "directory nesting limit exceeded".to_string()));
            return;
        }
        let mut dir = match Dir::new(dir_fd) {
            Ok(d) => d,
            Err(e) => {
                ctx.errors.push((dir_path.to_path_buf(), format!("cannot read directory: {}", std::io::Error::from(e))));
                return;
            }
        };
        while let Some(entry_res) = dir.read() {
            let entry = match entry_res {
                Ok(en) => en,
                Err(e) => {
                    ctx.errors.push((dir_path.to_path_buf(), format!("cannot read directory entry: {}", std::io::Error::from(e))));
                    continue;
                }
            };
            let raw_name = entry.file_name();
            let name_bytes = raw_name.to_bytes();
            if name_bytes == b"." || name_bytes == b".." {
                continue;
            }
            let cur_fd = match dir.fd() {
                Ok(fd) => fd,
                Err(e) => {
                    ctx.errors.push((dir_path.to_path_buf(), format!("cannot read directory: {}", std::io::Error::from(e))));
                    return;
                }
            };
            let frame = DirFrame { fd: cur_fd, parent };
            let path = dir_path.join(OsStr::from_bytes(name_bytes));
            dispatch_entry(&frame, raw_name, entry.file_type(), path, depth, ctx);
        }
    }

    fn dispatch_entry(frame: &DirFrame<'_>, raw_name: &CStr, d_type: FileType, path: PathBuf, depth: usize, ctx: &mut WalkCtx<'_, '_>) {
        let (kind, preloaded) = match d_type {
            FileType::Unknown => match statat(frame.fd, raw_name, AtFlags::SYMLINK_NOFOLLOW) {
                Ok(st) => (FileType::from_raw_mode(st.st_mode), Some(st)),
                Err(e) => {
                    ctx.errors.push((path, format!("cannot read file metadata: {}", std::io::Error::from(e))));
                    return;
                }
            },
            known => (known, None),
        };
        match kind {
            FileType::Directory => {
                if depth >= MAX_DIR_DEPTH {
                    ctx.errors.push((path, "directory nesting limit exceeded".to_string()));
                    return;
                }
                if let Some(e) = path_name_too_long(&path) {
                    ctx.errors.push((path, format!("cannot read directory: {e}")));
                    return;
                }
                #[cfg(test)]
                ctx.fire_hook(DiscoveryHookPoint::DescendDir(&path));
                match open_dir_for_read_nofollow(frame.fd, raw_name) {
                    Ok(child_fd) => collect_dir_fd(child_fd, Some(frame), &path, depth + 1, ctx),
                    Err(e) => ctx.errors.push((path, format!("cannot read directory: {e}"))),
                }
            }
            FileType::Symlink => admit_walked_symlink(frame, raw_name, path, ctx),
            FileType::RegularFile if is_docx_path(&path) => admit_walked_file(frame.fd, raw_name, preloaded, path, ctx),
            _ => {}
        }
    }

    /// Admit a walk-discovered regular `*.docx` entry via `fstatat(dirfd, name, AT_SYMLINK_NOFOLLOW)`.
    /// Discovery-time OS failures emit the raw `e.to_string()` (matching base's worker error text).
    fn admit_walked_file(dir_fd: BorrowedFd<'_>, raw_name: &CStr, preloaded: Option<Stat>, path: PathBuf, ctx: &mut WalkCtx<'_, '_>) {
        if let Some(e) = path_name_too_long(&path) {
            ctx.errors.push((path, e.to_string()));
            return;
        }
        #[cfg(test)]
        ctx.fire_hook(DiscoveryHookPoint::StatWalkedFile(&path));
        let st = match preloaded {
            Some(st) => st,
            None => match statat(dir_fd, raw_name, AtFlags::SYMLINK_NOFOLLOW) {
                Ok(st) => st,
                Err(e) => {
                    ctx.errors.push((path, std::io::Error::from(e).to_string()));
                    return;
                }
            },
        };
        if FileType::from_raw_mode(st.st_mode) != FileType::RegularFile {
            ctx.errors.push((path, "file changed during directory discovery".to_string()));
            return;
        }
        match FileIdentity::from_unix_stat(&st) {
            Ok(identity) => ctx.out.push(BatchFile { path, identity }),
            Err(e) => ctx.errors.push((path, e.to_string())),
        }
    }

    /// Admit a walk-discovered symlink iff it is a `*.docx` candidate whose target is a regular
    /// file reached strictly inside the selected directory handle.
    ///
    /// Non-`.docx` symlinks are ignored only when their target lookup succeeds or fails as
    /// dangling (`ENOENT`) or looping (`ELOOP`); other metadata failures (such as `ENAMETOOLONG`
    /// or `EACCES`) retain the pushed head's metadata error. Dangling/looping `.docx` symlinks
    /// keep the pushed head's metadata error, and directory symlinks named `*.docx` are skipped.
    fn admit_walked_symlink(frame: &DirFrame<'_>, raw_name: &CStr, path: PathBuf, ctx: &mut WalkCtx<'_, '_>) {
        let is_candidate = is_docx_path(&path);
        if let Some(e) = path_name_too_long(&path) {
            ctx.errors.push((path, format!("cannot read file metadata: {e}")));
            return;
        }
        // Step 0: preserve base's metadata check for broken links and non-regular / non-`.docx`
        // targets without canonicalizing the root or target. Non-candidate symlinks ignore only
        // dangling (`ENOENT`) or looping (`ELOOP`) target lookups; other failures stay per-path
        // metadata errors. This metadata is used only for eligibility, never for `FileIdentity`.
        let probe = match statat(frame.fd, raw_name, AtFlags::empty()) {
            Ok(st) => st,
            Err(e) => {
                if !is_candidate && matches!(e, Errno::NOENT | Errno::LOOP) {
                    return;
                }
                ctx.errors.push((path, format!("cannot read file metadata: {}", std::io::Error::from(e))));
                return;
            }
        };
        if FileType::from_raw_mode(probe.st_mode) != FileType::RegularFile || !is_candidate {
            return;
        }
        match resolve_walked_symlink(frame, raw_name, &path, ctx) {
            SymlinkOutcome::Admit(st) => match FileIdentity::from_unix_stat(&st) {
                Ok(identity) => ctx.out.push(BatchFile { path, identity }),
                Err(e) => ctx.errors.push((path, format!("cannot read file metadata: {e}"))),
            },
            SymlinkOutcome::Skip => {}
            SymlinkOutcome::Err(e) => ctx.errors.push((path, format!("cannot read file metadata: {e}"))),
        }
    }

    fn collect_frame_ancestors<'a>(frame: &'a DirFrame<'a>) -> (BorrowedFd<'a>, Vec<DirFdRef<'a>>) {
        let mut chain = Vec::new();
        let mut cur = Some(frame);
        let mut root_fd = frame.fd;
        while let Some(node) = cur {
            root_fd = node.fd;
            chain.push(DirFdRef::Borrowed(node.fd));
            cur = node.parent;
        }
        chain.reverse();
        (root_fd, chain)
    }

    fn push_relative_target(pending: &mut Vec<PendingComp>, bytes: &[u8]) {
        for seg in bytes.split(|&b| b == b'/').rev() {
            match seg {
                b"" | b"." => {}
                b".." => pending.push(PendingComp::Parent),
                name => pending.push(PendingComp::Normal(OsString::from_vec(name.to_vec()))),
            }
        }
    }

    fn append_pending(base: &mut PathBuf, pending: &[PendingComp]) {
        for comp in pending.iter().rev() {
            match comp {
                PendingComp::Parent => base.push(".."),
                PendingComp::Normal(name) => base.push(name),
            }
        }
    }

    fn resolve_walked_symlink(frame: &DirFrame<'_>, raw_name: &CStr, link_path: &Path, ctx: &mut WalkCtx<'_, '_>) -> SymlinkOutcome {
        let (root_fd, mut ancestors) = collect_frame_ancestors(frame);
        let mut pending = vec![PendingComp::Normal(OsString::from_vec(raw_name.to_bytes().to_vec()))];
        let mut hops = 0usize;
        let mut require_dir = false;

        while let Some(comp) = pending.pop() {
            match comp {
                PendingComp::Parent => {
                    if ancestors.len() > 1 {
                        ancestors.pop();
                    } else {
                        let mut tail = PathBuf::from("..");
                        append_pending(&mut tail, &pending);
                        return verify_external_target(root_fd, ExternalTarget::RelativeFromRoot(tail), require_dir, link_path, ctx);
                    }
                }
                PendingComp::Normal(name) => {
                    let cur_fd = ancestors[ancestors.len() - 1].as_fd();
                    if pending.is_empty() {
                        match step_final_component(cur_fd, &name, &mut pending, &mut hops, &mut require_dir) {
                            FinalStep::Continue => {}
                            FinalStep::Admit(st) => return SymlinkOutcome::Admit(st),
                            FinalStep::Skip => return SymlinkOutcome::Skip,
                            FinalStep::External(ext) => return verify_external_target(root_fd, ext, require_dir, link_path, ctx),
                            FinalStep::Err(e) => return SymlinkOutcome::Err(e),
                        }
                    } else {
                        match step_intermediate_component(cur_fd, &name, &mut pending, &mut hops) {
                            MidStep::Descend(child) => ancestors.push(DirFdRef::Owned(child)),
                            MidStep::Continue => {}
                            MidStep::External(ext) => return verify_external_target(root_fd, ext, require_dir, link_path, ctx),
                            MidStep::Err(e) => return SymlinkOutcome::Err(e),
                        }
                    }
                }
            }
        }
        SymlinkOutcome::Skip
    }

    enum FinalStep {
        Continue,
        Admit(Stat),
        Skip,
        External(ExternalTarget),
        Err(std::io::Error),
    }

    fn step_final_component(
        cur_fd: BorrowedFd<'_>,
        name: &OsStr,
        pending: &mut Vec<PendingComp>,
        hops: &mut usize,
        require_dir: &mut bool,
    ) -> FinalStep {
        let st = match statat(cur_fd, name, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(st) => st,
            Err(e) => return FinalStep::Err(e.into()),
        };
        match FileType::from_raw_mode(st.st_mode) {
            FileType::Symlink => {
                *hops += 1;
                if *hops > MAX_SYMLINK_HOPS {
                    return FinalStep::Err(Errno::LOOP.into());
                }
                let target = match readlinkat(cur_fd, name, Vec::new()) {
                    Ok(t) => t,
                    Err(e) => return FinalStep::Err(e.into()),
                };
                let bytes = target.as_bytes();
                if bytes.is_empty() {
                    return FinalStep::Err(Errno::NOENT.into());
                }
                if bytes.ends_with(b"/") {
                    *require_dir = true;
                }
                if bytes.starts_with(b"/") {
                    return FinalStep::External(ExternalTarget::Absolute(PathBuf::from(OsString::from_vec(bytes.to_vec()))));
                }
                push_relative_target(pending, bytes);
                FinalStep::Continue
            }
            FileType::RegularFile => {
                if *require_dir {
                    FinalStep::Err(Errno::NOTDIR.into())
                } else {
                    FinalStep::Admit(st)
                }
            }
            _ => FinalStep::Skip,
        }
    }

    enum MidStep {
        Descend(OwnedFd),
        Continue,
        External(ExternalTarget),
        Err(std::io::Error),
    }

    fn step_intermediate_component(cur_fd: BorrowedFd<'_>, name: &OsStr, pending: &mut Vec<PendingComp>, hops: &mut usize) -> MidStep {
        match open_dir_for_lookup_os(cur_fd, name) {
            Ok(child) => MidStep::Descend(child),
            Err(open_err) => {
                let is_link =
                    statat(cur_fd, name, AtFlags::SYMLINK_NOFOLLOW).is_ok_and(|st| FileType::from_raw_mode(st.st_mode) == FileType::Symlink);
                if !is_link {
                    return MidStep::Err(open_err.into());
                }
                *hops += 1;
                if *hops > MAX_SYMLINK_HOPS {
                    return MidStep::Err(Errno::LOOP.into());
                }
                let target = match readlinkat(cur_fd, name, Vec::new()) {
                    Ok(t) => t,
                    Err(e) => return MidStep::Err(e.into()),
                };
                let bytes = target.as_bytes();
                if bytes.is_empty() {
                    return MidStep::Err(Errno::NOENT.into());
                }
                if bytes.starts_with(b"/") {
                    let mut full = PathBuf::from(OsString::from_vec(bytes.to_vec()));
                    append_pending(&mut full, pending);
                    return MidStep::External(ExternalTarget::Absolute(full));
                }
                push_relative_target(pending, bytes);
                MidStep::Continue
            }
        }
    }

    /// Resolve an absolute or root-crossing symlink target via canonicalization ONLY as a hint to
    /// derive a relative suffix under `root_fd`, then re-walk that suffix strictly from `root_fd`
    /// with `O_NOFOLLOW | O_DIRECTORY` on every intermediate component and `AT_SYMLINK_NOFOLLOW`
    /// on the final file so identity is always derived from an object strictly inside `root_fd`.
    fn verify_external_target(
        root_fd: BorrowedFd<'_>,
        target: ExternalTarget,
        require_dir: bool,
        link_path: &Path,
        ctx: &mut WalkCtx<'_, '_>,
    ) -> SymlinkOutcome {
        if require_dir {
            return SymlinkOutcome::Err(Errno::NOTDIR.into());
        }
        let canon_root = match ctx.canonical_root(root_fd) {
            Ok(c) => c,
            Err(e) => return SymlinkOutcome::Err(std::io::Error::other(e)),
        };
        let candidate = match target {
            ExternalTarget::Absolute(abs) => abs,
            ExternalTarget::RelativeFromRoot(rel) => canon_root.join(rel),
        };
        let canon_target = match std::fs::canonicalize(&candidate) {
            Ok(c) => c,
            Err(e) => return SymlinkOutcome::Err(e),
        };
        let Ok(rel_suffix) = canon_target.strip_prefix(&canon_root) else {
            return SymlinkOutcome::Skip;
        };
        if rel_suffix.as_os_str().is_empty() {
            return SymlinkOutcome::Skip;
        }

        #[cfg(test)]
        ctx.fire_hook(DiscoveryHookPoint::VerifySymlinkTarget(link_path));
        let _ = link_path;

        lookup_strictly_inside_root(root_fd, rel_suffix)
    }

    fn lookup_strictly_inside_root(root_fd: BorrowedFd<'_>, rel_suffix: &Path) -> SymlinkOutcome {
        let mut names = Vec::new();
        for comp in rel_suffix.components() {
            match comp {
                Component::Normal(n) => names.push(n),
                _ => return SymlinkOutcome::Err(std::io::Error::other("cannot verify symlink containment")),
            }
        }
        let Some((final_name, parents)) = names.split_last() else {
            return SymlinkOutcome::Skip;
        };
        let mut cur = DirFdRef::Borrowed(root_fd);
        for parent in parents {
            match open_dir_for_lookup_os(cur.as_fd(), parent) {
                Ok(next) => cur = DirFdRef::Owned(next),
                Err(e) => {
                    return SymlinkOutcome::Err(std::io::Error::other(format!("cannot verify symlink containment: {}", std::io::Error::from(e))));
                }
            }
        }
        match statat(cur.as_fd(), *final_name, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(st) if FileType::from_raw_mode(st.st_mode) == FileType::RegularFile => SymlinkOutcome::Admit(st),
            Ok(_) => SymlinkOutcome::Err(std::io::Error::other("file changed during directory discovery")),
            Err(e) => SymlinkOutcome::Err(std::io::Error::from(e)),
        }
    }
}

#[cfg(unix)]
use unix_walk::collect_real_dir;

#[cfg(windows)]
fn collect_real_dir(op: &Path, out: &mut Vec<BatchFile>, errors: &mut Vec<BatchError>) {
    let mut paths = Vec::new();
    windows_compat::collect_docx(op, 0, &mut paths, errors);
    out.extend(paths.into_iter().map(|path| BatchFile { path }));
}

#[cfg(not(any(unix, windows)))]
fn collect_real_dir(op: &Path, _out: &mut Vec<BatchFile>, errors: &mut Vec<BatchError>) {
    errors.push((op.to_path_buf(), format!("cannot read directory: {}", unsupported_platform_error())));
}

fn is_docx_path(path: &Path) -> bool {
    path.extension().is_some_and(|e| e.eq_ignore_ascii_case("docx"))
}

/// One deterministic item in the sorted batch emission schedule.
enum BatchItem {
    Error(PathBuf, String),
    File(BatchFile),
}

/// Merge pre-sorted collection errors and files into one deterministic emission order matching
/// stable sorting by native `PathBuf` (with errors before files on an identical path).
fn merge_batch_items(files: Vec<BatchFile>, errors: Vec<BatchError>) -> Vec<BatchItem> {
    let mut items = Vec::with_capacity(files.len() + errors.len());
    let mut f_iter = files.into_iter().peekable();
    let mut e_iter = errors.into_iter().peekable();
    while let (Some(e), Some(f)) = (e_iter.peek(), f_iter.peek()) {
        if e.0 <= f.path {
            if let Some((p, msg)) = e_iter.next() {
                items.push(BatchItem::Error(p, msg));
            }
        } else if let Some(file) = f_iter.next() {
            items.push(BatchItem::File(file));
        }
    }
    items.extend(e_iter.map(|(p, msg)| BatchItem::Error(p, msg)));
    items.extend(f_iter.map(BatchItem::File));
    items
}

/// Typed JSONL row for one validated file. Flattening [`wordcraft_validate::Report`] directly
/// preserves its exact recursive field order (`verdict`, `findings`, `coverage_notes`,
/// `checks_run`, and each finding's `rule`, `severity`, `evidence`, `part`, `message`) without
/// passing through a key-sorting `serde_json::Value` map.
#[derive(Serialize)]
struct BatchReportRow<'a> {
    path: &'a str,
    #[serde(flatten)]
    report: &'a wordcraft_validate::Report,
}

/// Typed JSONL row mirroring [`BatchReportRow`] for a verified file that exceeds
/// [`VALIDATE_INPUT_LIMIT_BYTES`] (matching `wordcraft_validate::validate_path`'s `INCOMPLETE`
/// report field-for-field and in exact field order).
#[cfg(unix)]
#[derive(Serialize)]
struct BatchIncompleteRow<'a> {
    path: &'a str,
    verdict: wordcraft_validate::Verdict,
    findings: &'a [wordcraft_validate::Finding],
    coverage_notes: &'a [&'a str],
    checks_run: &'a [&'static str],
}

/// Typed JSONL row for one unreadable or per-path error operand.
#[derive(Serialize)]
struct BatchErrorRow<'a> {
    path: &'a str,
    error: &'a str,
}

#[derive(Serialize)]
struct BatchSummaryFields {
    files: usize,
    passed: usize,
    failed: usize,
    incomplete: usize,
    errors: usize,
    seconds: f64,
    files_per_second: f64,
}

#[derive(Serialize)]
struct BatchSummaryRow {
    summary: BatchSummaryFields,
}

/// Incremental summary counts and RFC-0018 exit code for a batch run.
#[derive(Default)]
struct BatchSummary {
    passed: usize,
    failed: usize,
    incomplete: usize,
    errors: usize,
}

impl BatchSummary {
    fn total(&self) -> usize {
        self.passed + self.failed + self.incomplete + self.errors
    }

    /// Batch exit code under RFC-0018 rule 1.2: 0 iff every file passed (no FAIL, INCOMPLETE, or
    /// per-file error); 1 otherwise.
    fn exit_code(&self) -> u8 {
        u8::from(self.failed > 0 || self.incomplete > 0 || self.errors > 0)
    }

    fn record_status(&mut self, status: BatchStatus) {
        match status {
            BatchStatus::Verdict(wordcraft_validate::Verdict::Pass) => self.passed += 1,
            BatchStatus::Verdict(wordcraft_validate::Verdict::Fail) => self.failed += 1,
            BatchStatus::Verdict(wordcraft_validate::Verdict::Incomplete) => self.incomplete += 1,
            BatchStatus::Error => self.errors += 1,
        }
    }

    fn write_summary<W: Write>(&self, out: &mut W, json: bool, elapsed: f64) -> std::io::Result<()> {
        let total = self.total();
        let rate = if elapsed > 0.0 { total as f64 / elapsed } else { 0.0 };
        let line = if json {
            let row = BatchSummaryRow {
                summary: BatchSummaryFields {
                    files: total,
                    passed: self.passed,
                    failed: self.failed,
                    incomplete: self.incomplete,
                    errors: self.errors,
                    seconds: (elapsed * 100.0).round() / 100.0,
                    files_per_second: (rate * 10.0).round() / 10.0,
                },
            };
            let mut summary = serde_json::to_string(&row).unwrap_or_default();
            summary.push('\n');
            summary
        } else {
            format!(
                "{total} files: {} passed, {} failed, {} incomplete, {} errors in {elapsed:.2}s ({rate:.1} files/s)\n",
                self.passed, self.failed, self.incomplete, self.errors
            )
        };
        out.write_all(line.as_bytes())
    }
}

#[derive(Clone, Copy)]
enum BatchStatus {
    Verdict(wordcraft_validate::Verdict),
    Error,
}

/// Compact per-file output ready for ordered emission; full [`wordcraft_validate::Report`] values
/// are released immediately after formatting so peak batch memory stays independent of file count.
struct PreparedOutcome {
    status: BatchStatus,
    /// Formatted line including trailing `\n`, or `None` when suppressed by `--quiet`.
    line: Option<String>,
}

/// Outcome of validating one verified file handle before line formatting.
#[cfg(unix)]
enum ValidatedFile {
    Report(wordcraft_validate::Report),
    /// Verified file exceeded [`VALIDATE_INPUT_LIMIT_BYTES`] without being read unbounded into
    /// memory; formatted identically to `wordcraft_validate::validate_path`'s `INCOMPLETE` report.
    Oversized {
        note: String,
    },
}

/// Format one finalized validation [`wordcraft_validate::Report`] from an already-rendered path
/// identifier into a [`PreparedOutcome`].
fn format_batch_report_id(path_id: &str, report: &wordcraft_validate::Report, quiet: bool, json: bool) -> PreparedOutcome {
    let verdict = report.verdict;
    if quiet && verdict == wordcraft_validate::Verdict::Pass {
        return PreparedOutcome { status: BatchStatus::Verdict(verdict), line: None };
    }
    let line = if json {
        let mut row = serde_json::to_string(&BatchReportRow { path: path_id, report }).unwrap_or_default();
        row.push('\n');
        row
    } else {
        let shown = escape_report_text(path_id);
        let word = verdict_label(verdict);
        let n = report.findings.len();
        let noun = if n == 1 { "finding" } else { "findings" };
        format!("{shown}: {word} ({n} {noun})\n")
    };
    PreparedOutcome { status: BatchStatus::Verdict(verdict), line: Some(line) }
}

/// Format one finalized validation [`wordcraft_validate::Report`] into a [`PreparedOutcome`] so
/// the caller can drop the `Report` immediately.
fn format_batch_report(path: &Path, report: &wordcraft_validate::Report, quiet: bool, json: bool) -> PreparedOutcome {
    let path_id = format_native_path(path);
    format_batch_report_id(&path_id, report, quiet, json)
}

/// Format one oversized-file `INCOMPLETE` outcome identically to [`format_batch_report`].
#[cfg(unix)]
fn format_batch_oversized(path: &Path, note: &str, json: bool) -> PreparedOutcome {
    let path_id = format_native_path(path);
    let verdict = wordcraft_validate::Verdict::Incomplete;
    let line = if json {
        let mut row = serde_json::to_string(&BatchIncompleteRow { path: &path_id, verdict, findings: &[], coverage_notes: &[note], checks_run: &[] })
            .unwrap_or_default();
        row.push('\n');
        row
    } else {
        let shown = escape_report_text(&path_id);
        format!("{shown}: {} (0 findings)\n", verdict_label(verdict))
    };
    PreparedOutcome { status: BatchStatus::Verdict(verdict), line: Some(line) }
}

/// Format one verified-handle validation result into a [`PreparedOutcome`].
#[cfg(unix)]
fn format_batch_validated(path: &Path, outcome: &std::result::Result<ValidatedFile, String>, quiet: bool, json: bool) -> PreparedOutcome {
    match outcome {
        Ok(ValidatedFile::Report(report)) => format_batch_report(path, report, quiet, json),
        Ok(ValidatedFile::Oversized { note }) => format_batch_oversized(path, note, json),
        Err(e) => format_batch_error(path, e, json),
    }
}

/// Format one pre-collected or validation IO error row from an already-rendered path identifier.
fn format_batch_error_id(path_id: &str, err: &str, json: bool) -> PreparedOutcome {
    let line = if json {
        let mut row = serde_json::to_string(&BatchErrorRow { path: path_id, error: err }).unwrap_or_default();
        row.push('\n');
        row
    } else {
        format!("{}: ERROR {}\n", escape_report_text(path_id), escape_report_text(err))
    };
    PreparedOutcome { status: BatchStatus::Error, line: Some(line) }
}

/// Format one pre-collected or validation IO error row.
fn format_batch_error(path: &Path, err: &str, json: bool) -> PreparedOutcome {
    let path_id = format_native_path(path);
    format_batch_error_id(&path_id, err, json)
}

/// Bounded-window coordination between worker threads and the ordered emitter.
struct WindowState {
    next_dispatch: usize,
    next_emit: usize,
    ready: BTreeMap<usize, PreparedOutcome>,
    aborted: bool,
}

/// Shared synchronization primitives for one streaming batch pool.
struct PoolSync {
    state: Mutex<WindowState>,
    can_dispatch: Condvar,
    can_emit: Condvar,
    window: usize,
}

impl PoolSync {
    fn new(window: usize) -> Self {
        Self {
            state: Mutex::new(WindowState { next_dispatch: 0, next_emit: 0, ready: BTreeMap::new(), aborted: false }),
            can_dispatch: Condvar::new(),
            can_emit: Condvar::new(),
            window,
        }
    }

    fn abort(&self) {
        if let Ok(mut st) = self.state.lock() {
            st.aborted = true;
        }
        self.can_dispatch.notify_all();
        self.can_emit.notify_all();
    }

    fn claim_next_file(&self, items: &[BatchItem]) -> Option<usize> {
        let mut st = self.state.lock().ok()?;
        loop {
            if st.aborted {
                return None;
            }
            if st.next_dispatch < st.next_emit {
                st.next_dispatch = st.next_emit;
            }
            while st.next_dispatch < items.len() && matches!(items[st.next_dispatch], BatchItem::Error(..)) {
                st.next_dispatch += 1;
            }
            if st.next_dispatch >= items.len() {
                return None;
            }
            if st.next_dispatch < st.next_emit.saturating_add(self.window) {
                let claimed = st.next_dispatch;
                st.next_dispatch += 1;
                return Some(claimed);
            }
            st = self.can_dispatch.wait(st).ok()?;
        }
    }

    fn publish_ready(&self, idx: usize, prepared: PreparedOutcome) {
        if let Ok(mut st) = self.state.lock() {
            st.ready.insert(idx, prepared);
            self.can_emit.notify_one();
        }
    }

    /// Take the next ordered outcome without advancing `next_emit` yet; the caller either calls
    /// [`Self::advance_emit`] after writing cleanly or [`Self::abort`] on a fatal write error so
    /// workers never open another dispatch slot after stdout fails.
    fn take_next_emit(&self, items: &[BatchItem], json: bool) -> Option<PreparedOutcome> {
        let mut st = self.state.lock().ok()?;
        loop {
            let item = items.get(st.next_emit)?;
            match item {
                BatchItem::Error(path, msg) => {
                    return Some(format_batch_error(path, msg, json));
                }
                BatchItem::File(_) => {
                    let idx = st.next_emit;
                    if let Some(prepared) = st.ready.remove(&idx) {
                        return Some(prepared);
                    }
                    if st.aborted {
                        return None;
                    }
                    st = self.can_emit.wait(st).ok()?;
                }
            }
        }
    }

    fn advance_emit(&self) {
        if let Ok(mut st) = self.state.lock() {
            st.next_emit += 1;
            self.can_dispatch.notify_all();
        }
    }
}

/// Releases waiters if a worker or startup sequence unwinds or fails early.
struct AbortGuard<'a> {
    sync: &'a PoolSync,
    armed: bool,
}

impl Drop for AbortGuard<'_> {
    fn drop(&mut self) {
        if self.armed {
            self.sync.abort();
        }
    }
}

/// Streaming sink state that flushes every emitted row immediately, stops writing on `BrokenPipe`
/// (while continuing validation to preserve the batch verdict), and records any other I/O error so
/// the runner can abort remaining workers promptly.
struct BatchSink<'a, W: Write> {
    out: &'a mut W,
    summary: BatchSummary,
    stdout_closed: bool,
    io_error: Option<std::io::Error>,
}

impl<'a, W: Write> BatchSink<'a, W> {
    fn new(out: &'a mut W) -> Self {
        Self { out, summary: BatchSummary::default(), stdout_closed: false, io_error: None }
    }

    fn has_io_error(&self) -> bool {
        self.io_error.is_some()
    }

    fn emit(&mut self, prepared: PreparedOutcome) {
        self.summary.record_status(prepared.status);
        if let Some(line) = prepared.line
            && !self.stdout_closed
            && self.io_error.is_none()
            && let Err(e) = self.out.write_all(line.as_bytes()).and_then(|()| self.out.flush())
        {
            if e.kind() == std::io::ErrorKind::BrokenPipe {
                self.stdout_closed = true;
            } else {
                self.io_error = Some(e);
            }
        }
    }

    fn finish(mut self, json: bool, elapsed: f64) -> Result<u8> {
        if !self.stdout_closed && self.io_error.is_none() {
            let written = self.summary.write_summary(self.out, json, elapsed).and_then(|()| self.out.flush());
            if let Err(e) = written
                && e.kind() != std::io::ErrorKind::BrokenPipe
            {
                self.io_error = Some(e);
            }
        }
        if let Some(error) = self.io_error {
            return Err(CliError::Failed(error.to_string()));
        }
        Ok(self.summary.exit_code())
    }
}

/// Open `file.path` once, verify the opened handle matches the discovery-approved [`FileIdentity`],
/// enforce [`VALIDATE_INPUT_LIMIT_BYTES`] directly on that verified handle (mirroring
/// `wordcraft_validate::validate_path`'s read semantics), and validate exactly the bytes read from
/// that handle via `validate_bytes` / `validate_bytes_with_cache`.
#[cfg(unix)]
fn validate_verified_file(file: &BatchFile, cache: Option<&wordcraft_validate::PartCache>) -> std::io::Result<ValidatedFile> {
    let handle = std::fs::File::open(&file.path)?;
    let opened_md = handle.metadata()?;
    file.identity.verify_opened(&handle, &opened_md)?;

    if opened_md.len() > VALIDATE_INPUT_LIMIT_BYTES as u64 {
        return Ok(ValidatedFile::Oversized {
            note: format!(
                "{} is {} bytes, over the {}-byte examination limit; it was not examined",
                file.path.display(),
                opened_md.len(),
                VALIDATE_INPUT_LIMIT_BYTES
            ),
        });
    }

    // Read with an explicit byte limit from the verified handle: a file that grows while being
    // read, or that lies about its size, must not be pulled into memory unbounded.
    let mut reader = handle.take(VALIDATE_INPUT_LIMIT_BYTES as u64 + 1);
    let mut bytes = Vec::with_capacity(opened_md.len().min(1 << 20) as usize);
    reader.read_to_end(&mut bytes)?;
    if bytes.len() > VALIDATE_INPUT_LIMIT_BYTES {
        return Ok(ValidatedFile::Oversized {
            note: format!(
                "{} grew past the {}-byte examination limit while being read; it was not examined",
                file.path.display(),
                VALIDATE_INPUT_LIMIT_BYTES
            ),
        });
    }

    let report = match cache {
        Some(cache) => wordcraft_validate::validate_bytes_with_cache(&bytes, cache),
        None => wordcraft_validate::validate_bytes(&bytes),
    };
    Ok(ValidatedFile::Report(report))
}

#[cfg(unix)]
fn validate_and_format_file(file: &BatchFile, cache: Option<&wordcraft_validate::PartCache>, quiet: bool, json: bool) -> PreparedOutcome {
    let outcome = validate_verified_file(file, cache).map_err(|e| e.to_string());
    format_batch_validated(&file.path, &outcome, quiet, json)
}

#[cfg(windows)]
fn validate_and_format_file(file: &BatchFile, cache: Option<&wordcraft_validate::PartCache>, quiet: bool, json: bool) -> PreparedOutcome {
    match windows_compat::validate_path(&file.path, cache) {
        Ok(report) => format_batch_report(&file.path, &report, quiet, json),
        Err(e) => format_batch_error(&file.path, &e.to_string(), json),
    }
}

#[cfg(not(any(unix, windows)))]
fn validate_and_format_file(file: &BatchFile, _cache: Option<&wordcraft_validate::PartCache>, _quiet: bool, json: bool) -> PreparedOutcome {
    format_batch_error(&file.path, &unsupported_platform_error().to_string(), json)
}

fn worker_loop(
    sync: &PoolSync,
    items: &[BatchItem],
    cache: Option<&wordcraft_validate::PartCache>,
    quiet: bool,
    json: bool,
    #[cfg(test)] validated_count: Option<&AtomicUsize>,
) {
    let mut guard = AbortGuard { sync, armed: true };
    while let Some(idx) = sync.claim_next_file(items) {
        let BatchItem::File(file) = &items[idx] else { continue };
        #[cfg(test)]
        if let Some(counter) = validated_count {
            counter.fetch_add(1, Ordering::SeqCst);
        }
        let prepared = validate_and_format_file(file, cache, quiet, json);
        sync.publish_ready(idx, prepared);
    }
    guard.armed = false;
}

/// Core streaming batch runner parameterized over its output sink (used by [`run`] and unit tests).
pub(crate) fn run_batch_to<W: Write>(operands: &[PathBuf], config: BatchConfig, out: &mut W) -> Result<u8> {
    let started = std::time::Instant::now();
    let (files, errors) = collect_batch_files(operands);
    #[cfg(test)]
    return run_batch_plan(files, errors, config, started, out, None);
    #[cfg(not(test))]
    run_batch_plan(files, errors, config, started, out)
}

/// Test seam counting how many files workers actually begin validating during a batch run.
#[cfg(test)]
pub(crate) fn run_batch_to_counting<W: Write>(operands: &[PathBuf], config: BatchConfig, out: &mut W, validated_count: &AtomicUsize) -> Result<u8> {
    let started = std::time::Instant::now();
    let (files, errors) = collect_batch_files(operands);
    run_batch_plan(files, errors, config, started, out, Some(validated_count))
}

/// Test seam for running the worker pool and ordered emitter over an already-collected
/// `(files, errors)` plan so swapped-path tests can deterministically replace files between
/// discovery and worker execution.
#[cfg(all(unix, test))]
pub(crate) fn run_batch_collected_to<W: Write>(files: Vec<BatchFile>, errors: Vec<BatchError>, config: BatchConfig, out: &mut W) -> Result<u8> {
    run_batch_plan(files, errors, config, std::time::Instant::now(), out, None)
}

fn run_batch_plan<W: Write>(
    files: Vec<BatchFile>,
    errors: Vec<BatchError>,
    config: BatchConfig,
    started: std::time::Instant,
    out: &mut W,
    #[cfg(test)] validated_count: Option<&AtomicUsize>,
) -> Result<u8> {
    let workers = config.jobs.min(files.len());
    let items = merge_batch_items(files, errors);
    let sync = PoolSync::new(workers.saturating_mul(2).max(1));
    let cache = config.use_cache.then(wordcraft_validate::PartCache::new);
    let mut sink = BatchSink::new(out);

    if workers == 0 {
        for item in &items {
            if let BatchItem::Error(path, msg) = item {
                sink.emit(format_batch_error(path, msg, config.json));
                if sink.has_io_error() {
                    break;
                }
            }
        }
    } else {
        std::thread::scope(|scope| -> std::io::Result<()> {
            // Keep armed across both startup and the ordered emission loop: if worker spawning
            // fails or the output sink panics while emitting, drop marks the pool aborted and
            // wakes blocked workers before `thread::scope` joins them.
            let mut abort = AbortGuard { sync: &sync, armed: true };
            for _index in 0..workers {
                #[cfg(test)]
                if config.spawn_error_at == Some(_index) {
                    return Err(std::io::Error::other("injected worker spawn failure"));
                }
                std::thread::Builder::new().spawn_scoped(scope, || {
                    #[cfg(test)]
                    worker_loop(&sync, &items, cache.as_ref(), config.quiet, config.json, validated_count);
                    #[cfg(not(test))]
                    worker_loop(&sync, &items, cache.as_ref(), config.quiet, config.json);
                })?;
            }

            while let Some(prepared) = sync.take_next_emit(&items, config.json) {
                sink.emit(prepared);
                if sink.has_io_error() {
                    sync.abort();
                    break;
                }
                sync.advance_emit();
            }
            abort.armed = false;
            Ok(())
        })
        .map_err(|error| CliError::Failed(format!("could not start a batch validation worker: {error}")))?;
    }

    sink.finish(config.json, started.elapsed().as_secs_f64())
}

#[cfg(test)]
pub(crate) fn batch_exit_code(outcomes: &[BatchOutcome]) -> u8 {
    let mut summary = BatchSummary::default();
    for (_, r) in outcomes {
        match r {
            Ok(report) => summary.record_status(BatchStatus::Verdict(report.verdict)),
            Err(_) => summary.record_status(BatchStatus::Error),
        }
    }
    summary.exit_code()
}

#[cfg(test)]
pub(crate) fn render_batch_with_path_ids(
    outcomes: &[(String, std::result::Result<wordcraft_validate::Report, String>)],
    quiet: bool,
    json: bool,
    elapsed: f64,
) -> String {
    let mut out = Vec::new();
    let mut summary = BatchSummary::default();
    for (path_id, r) in outcomes {
        let prepared = match r {
            Ok(report) => format_batch_report_id(path_id, report, quiet, json),
            Err(err) => format_batch_error_id(path_id, err, json),
        };
        summary.record_status(prepared.status);
        if let Some(line) = prepared.line {
            let _ = out.write_all(line.as_bytes());
        }
    }
    let _ = summary.write_summary(&mut out, json, elapsed);
    String::from_utf8(out).unwrap_or_default()
}

#[cfg(test)]
pub(crate) fn render_batch(outcomes: &[BatchOutcome], quiet: bool, json: bool, elapsed: f64) -> String {
    let formatted: Vec<(String, std::result::Result<wordcraft_validate::Report, String>)> =
        outcomes.iter().map(|(path, r)| (format_native_path(path), r.clone())).collect();
    render_batch_with_path_ids(&formatted, quiet, json, elapsed)
}
