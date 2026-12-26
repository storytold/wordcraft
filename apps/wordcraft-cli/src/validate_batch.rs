//! Batch validation for `wordcraft-cli validate` (#8120, RFC-0018).
//!
//! Multiple operands, directory operands, `--jobs`, or `--quiet` run in batch mode with one shared
//! [`wordcraft_validate::PartCache`], a bounded-concurrency worker pool, deterministic path-sorted
//! streaming output, and RFC-0018 rule 1.2 exit codes (0 iff every file PASSes; 1 if any file is
//! FAIL, INCOMPLETE, or unreadable; 2 for usage errors detected during argument parsing).

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Condvar, Mutex};

use serde::Serialize;

use crate::Io;
use crate::args::ValidateArgs;
use crate::commands::{escape_report_text, verdict_label};
use crate::error::CliError;

type Result<T> = std::result::Result<T, CliError>;

/// Mirror of `wordcraft_validate`'s default `Limits::input_bytes` (512 MiB) so batch workers
/// enforce the same pre-read and in-read byte ceiling directly on their verified file handle
/// without re-opening by pathname through `validate_path`.
const VALIDATE_INPUT_LIMIT_BYTES: usize = 512 << 20;

/// Maximum recursive directory nesting depth for batch walks (matching base `fb22f5b3b`).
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

/// Buffered writer wrapper that never flushes implicitly on drop.
///
/// [`BatchSink::finish`] performs the only intended flush on the healthy path. Discarding any
/// remaining buffered bytes with [`std::io::BufWriter::into_parts`] in `Drop` guarantees that:
/// - after a `BrokenPipe` or other write error, drop never retries writing to the underlying sink;
/// - if the underlying `Write` panics, unwinding never triggers a second write.
struct ExplicitFlushBufWriter<W: Write> {
    inner: Option<std::io::BufWriter<W>>,
}

impl<W: Write> ExplicitFlushBufWriter<W> {
    fn new(inner: W) -> Self {
        Self { inner: Some(std::io::BufWriter::new(inner)) }
    }
}

impl<W: Write> Write for ExplicitFlushBufWriter<W> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        match self.inner.as_mut() {
            Some(writer) => writer.write(buf),
            None => Ok(buf.len()),
        }
    }

    fn write_all(&mut self, buf: &[u8]) -> std::io::Result<()> {
        match self.inner.as_mut() {
            Some(writer) => writer.write_all(buf),
            None => Ok(()),
        }
    }

    fn flush(&mut self) -> std::io::Result<()> {
        match self.inner.as_mut() {
            Some(writer) => writer.flush(),
            None => Ok(()),
        }
    }
}

impl<W: Write> Drop for ExplicitFlushBufWriter<W> {
    fn drop(&mut self) {
        if let Some(writer) = self.inner.take() {
            let _ = writer.into_parts();
        }
    }
}

/// Entry point from `commands::validate` for batch mode.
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
    let mut writer = ExplicitFlushBufWriter::new(&mut *io.out);
    run_batch_to(&a.files, config, &mut writer)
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
/// - Real directories are opened by handle and traversed recursively without following directory
///   symlinks.
/// - Directory symlinks are skipped both as an operand's final component (after stripping trailing
///   separators and `.`) and when discovered during recursive walks; explicitly supplied ancestor
///   path components (for example `/tmp/...` or `link/nested`) undergo normal OS resolution.
/// - Explicit file operands (regular files and symlinks to regular files) are validated regardless
///   of where a symlink operand's target lives.
/// - Walk-discovered `*.docx` file symlinks are governed separately by tree containment:
///   containment and [`FileIdentity`] are established through lookups bound to the selected
///   directory handle, and escaping links are skipped silently.
/// - Broken symlinks and metadata failures yield per-path IO errors.
enum PathKind {
    RealDir,
    DirSymlink,
    File(FileIdentity),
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
/// regardless of trailing `/` or `/.` spelling. For regular files and symlinks to regular files,
/// extracts the target object's [`FileIdentity`] directly from the classified object. Explicitly
/// supplied ancestor components undergo normal OS path resolution.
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
        Ok(PathKind::File(identify_explicit_regular(path, &final_md)?))
    } else {
        Ok(PathKind::Other)
    }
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

#[cfg(windows)]
fn classify_explicit_symlink(path: &Path) -> std::io::Result<PathKind> {
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    let handle = std::fs::OpenOptions::new().access_mode(0).custom_flags(FILE_FLAG_BACKUP_SEMANTICS).open(path)?;
    let md = handle.metadata()?;
    if md.is_dir() {
        Ok(PathKind::DirSymlink)
    } else if md.is_file() {
        Ok(PathKind::File(FileIdentity::from_windows_handle(&handle, &md)?))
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
        Err(FileIdentity::unsupported())
    } else {
        Ok(PathKind::Other)
    }
}

#[cfg(unix)]
fn identify_explicit_regular(_path: &Path, md: &std::fs::Metadata) -> std::io::Result<FileIdentity> {
    FileIdentity::from_unix_metadata(md)
}

#[cfg(windows)]
fn identify_explicit_regular(path: &Path, _md: &std::fs::Metadata) -> std::io::Result<FileIdentity> {
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    let handle = std::fs::OpenOptions::new().access_mode(0).custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS).open(path)?;
    let md = handle.metadata()?;
    FileIdentity::from_windows_handle(&handle, &md)
}

#[cfg(not(any(unix, windows)))]
fn identify_explicit_regular(_path: &Path, _md: &std::fs::Metadata) -> std::io::Result<FileIdentity> {
    Err(FileIdentity::unsupported())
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

/// Windows 128-bit object identity abstraction (`FILE_ID_INFO`) and fail-closed probe boundary.
///
/// Microsoft documents that `GetFileInformationByHandle`'s 64-bit `(nFileIndexHigh, nFileIndexLow)`
/// can be nonunique on ReFS, where objects carry 128-bit file identifiers. Rejecting zero alone
/// cannot establish identity there. Both per-file verification and directory-handle comparison
/// therefore require the full 64-bit volume serial number and non-zero 128-bit file ID from
/// `FILE_ID_INFO`, and fail closed with `ErrorKind::Unsupported` whenever only a legacy 64-bit
/// index or an all-zero / unavailable ID is available.
#[cfg(any(windows, test))]
pub(crate) mod windows_identity {
    use std::io;

    /// Raw `FILE_ID_INFO` fields queried from an open Windows handle (64-bit volume serial number
    /// and 128-bit `FILE_ID_128`). `None` signals that `FILE_ID_INFO` is unavailable (for example
    /// only a legacy 64-bit `BY_HANDLE_FILE_INFORMATION` index is reachable), which fails closed.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(crate) struct WindowsRawFileIdInfo {
        pub(crate) volume_serial_number: u64,
        pub(crate) file_id: [u8; 16],
    }

    /// Validated 128-bit Windows filesystem object identifier shared by file and directory checks.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(crate) struct WindowsObjectId {
        volume_serial_number: u64,
        file_id: [u8; 16],
    }

    impl WindowsObjectId {
        pub(crate) fn from_probe(probe: Option<WindowsRawFileIdInfo>, object_kind: &str) -> io::Result<Self> {
            match probe {
                Some(raw) => {
                    if raw.file_id == [0u8; 16] {
                        return Err(io::Error::new(
                            io::ErrorKind::Unsupported,
                            format!("cannot establish 128-bit {object_kind} identity on this filesystem"),
                        ));
                    }
                    Ok(Self { volume_serial_number: raw.volume_serial_number, file_id: raw.file_id })
                }
                None => Err(io::Error::new(
                    io::ErrorKind::Unsupported,
                    format!("cannot establish 128-bit {object_kind} identity: FILE_ID_INFO is unavailable"),
                )),
            }
        }
    }

    /// Per-file Windows object identity combining the full 64-bit volume serial, 128-bit file ID,
    /// byte length, and last-write timestamp.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(crate) struct WindowsFileIdentity {
        id: WindowsObjectId,
        len: u64,
        last_write_time: Option<u64>,
    }

    impl WindowsFileIdentity {
        pub(crate) fn from_probe(probe: Option<WindowsRawFileIdInfo>, len: u64, last_write_time: Option<u64>) -> io::Result<Self> {
            let id = WindowsObjectId::from_probe(probe, "file")?;
            Ok(Self { id, len, last_write_time })
        }

        pub(crate) fn verify_probe(&self, probe: io::Result<Option<WindowsRawFileIdInfo>>, len: u64, last_write_time: Option<u64>) -> io::Result<()> {
            let opened = probe
                .and_then(|p| Self::from_probe(p, len, last_write_time))
                .map_err(|e| io::Error::other(format!("cannot verify file identity: {e}")))?;
            if opened == *self { Ok(()) } else { Err(io::Error::other("file changed between discovery and validation")) }
        }
    }

    /// Query a live Windows handle for `FILE_ID_INFO`.
    ///
    /// Workspace lints enforce `unsafe_code = "forbid"` and no safe crate in `Cargo.lock` wraps
    /// `GetFileInformationByHandleEx(FileIdInfo)`. Until a safe `FILE_ID_INFO` helper is provided
    /// (for example in `storytold/craft-libs`), this fails closed by returning `Ok(None)` rather
    /// than relying on the 64-bit `GetFileInformationByHandle` index.
    #[cfg(windows)]
    pub(crate) fn query_handle_file_id(_handle: &std::fs::File) -> io::Result<Option<WindowsRawFileIdInfo>> {
        Ok(None)
    }
}

/// Windows directory-enumeration root preservation and handle-binding policy.
///
/// `cap-primitives 4.0.3`'s `read_base_dir` reconstructs a path via `GetFinalPathNameByHandleW`
/// and strips exactly four characters, turning extended UNC roots (`\\?\UNC\server\share\tree`)
/// into relative paths (`UNC\server\share\tree`). This module validates and preserves all rooted
/// Windows directory forms end-to-end without stripping `\\?\`, rejects malformed/unrooted/device
/// forms, and fails closed whenever enumeration cannot be bound to the open directory handle.
#[cfg(any(windows, test))]
pub(crate) mod windows_enum_path {
    use std::io;

    const BS: u16 = b'\\' as u16;
    const FS: u16 = b'/' as u16;
    const Q: u16 = b'?' as u16;
    const DOT: u16 = b'.' as u16;
    const COLON: u16 = b':' as u16;
    const STAR: u16 = b'*' as u16;
    const RBRACE: u16 = b'}' as u16;

    /// Classification of a validated rooted Windows directory path.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(crate) enum WindowsRootKind {
        /// Verbatim extended UNC root: `\\?\UNC\<server>\<share>[\<rest>]`.
        ExtendedUnc,
        /// Verbatim extended drive root: `\\?\<drive>:\[<rest>]`.
        ExtendedLocal,
        /// Verbatim extended volume GUID root: `\\?\Volume{<guid>}\[<rest>]`.
        ExtendedVolume,
        /// Plain UNC root: `\\<server>\<share>[\<rest>]`.
        PlainUnc,
        /// Plain drive-rooted local path: `<drive>:\[<rest>]`.
        PlainLocal,
    }

    /// A validated rooted Windows directory path in UTF-16 code units, preserving UNC and
    /// extended prefixes end-to-end.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub(crate) struct ValidatedWindowsEnumPath {
        pub(crate) kind: WindowsRootKind,
        pub(crate) wide: Vec<u16>,
    }

    fn is_ascii_letter(u: u16) -> bool {
        (u16::from(b'A')..=u16::from(b'Z')).contains(&u) || (u16::from(b'a')..=u16::from(b'z')).contains(&u)
    }

    fn starts_with_ascii_ci(slice: &[u16], ascii: &[u8]) -> bool {
        slice.len() >= ascii.len() && slice.iter().zip(ascii.iter()).all(|(&u, &b)| u <= 0x7f && (u as u8).eq_ignore_ascii_case(&b))
    }

    fn is_valid_host_or_share(seg: &[u16]) -> bool {
        !seg.is_empty() && seg != [DOT] && seg != [DOT, DOT] && !seg.iter().any(|&u| matches!(u, COLON | Q | STAR))
    }

    fn validate_rest_segments(rest: &[u16]) -> io::Result<()> {
        let trimmed = rest.strip_suffix(&[BS]).unwrap_or(rest);
        if trimmed.is_empty() {
            return Ok(());
        }
        for seg in trimmed.split(|&u| u == BS) {
            if seg.is_empty() || seg == [DOT] || seg == [DOT, DOT] {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "invalid component in Windows directory path"));
            }
        }
        Ok(())
    }

    fn validate_unc_tail(tail: &[u16]) -> io::Result<()> {
        let mut split = tail.splitn(3, |&u| u == BS);
        let server = split.next().unwrap_or(&[]);
        let share = split.next().unwrap_or(&[]);
        if !is_valid_host_or_share(server) || !is_valid_host_or_share(share) {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "malformed Windows UNC directory root"));
        }
        if let Some(rest) = split.next() {
            validate_rest_segments(rest)?;
        }
        Ok(())
    }

    fn strip_volume_guid_prefix(after: &[u16]) -> Option<&[u16]> {
        if !starts_with_ascii_ci(after, b"Volume{") {
            return None;
        }
        let close = after[7..].iter().position(|&u| u == RBRACE)?;
        let guid = &after[7..7 + close];
        if guid.is_empty() || guid.contains(&BS) {
            return None;
        }
        let after_brace = &after[7 + close + 1..];
        after_brace.strip_prefix(&[BS])
    }

    /// Validate a UTF-16 Windows directory path (for example from `GetFinalPathNameByHandleW`),
    /// preserving extended UNC, extended local, extended volume, plain UNC, and plain local roots
    /// without stripping `\\?\`, and failing closed on relative, mangled, device, or malformed
    /// paths.
    pub(crate) fn normalize_windows_enum_path(wide: &[u16]) -> io::Result<ValidatedWindowsEnumPath> {
        if wide.is_empty() || wide.contains(&0) || wide.contains(&FS) {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "invalid Windows directory path"));
        }
        if let Some(after) = wide.strip_prefix(&[BS, BS, Q, BS]) {
            if starts_with_ascii_ci(after, b"UNC\\") {
                validate_unc_tail(&after[4..])?;
                return Ok(ValidatedWindowsEnumPath { kind: WindowsRootKind::ExtendedUnc, wide: wide.to_vec() });
            }
            if after.len() >= 3 && is_ascii_letter(after[0]) && after[1] == COLON && after[2] == BS {
                validate_rest_segments(&after[3..])?;
                return Ok(ValidatedWindowsEnumPath { kind: WindowsRootKind::ExtendedLocal, wide: wide.to_vec() });
            }
            if let Some(rest) = strip_volume_guid_prefix(after) {
                validate_rest_segments(rest)?;
                return Ok(ValidatedWindowsEnumPath { kind: WindowsRootKind::ExtendedVolume, wide: wide.to_vec() });
            }
            return Err(io::Error::new(io::ErrorKind::InvalidData, "unsupported or malformed extended Windows directory root"));
        }
        if wide.starts_with(&[BS, BS, DOT, BS]) {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "refusing to enumerate Windows device namespace path"));
        }
        if wide.len() >= 3 && wide[0] == BS && wide[1] == BS && !matches!(wide[2], Q | DOT | BS) {
            validate_unc_tail(&wide[2..])?;
            return Ok(ValidatedWindowsEnumPath { kind: WindowsRootKind::PlainUnc, wide: wide.to_vec() });
        }
        if wide.len() >= 3 && is_ascii_letter(wide[0]) && wide[1] == COLON && wide[2] == BS {
            validate_rest_segments(&wide[3..])?;
            return Ok(ValidatedWindowsEnumPath { kind: WindowsRootKind::PlainLocal, wide: wide.to_vec() });
        }
        Err(io::Error::new(io::ErrorKind::InvalidData, "unrooted or malformed Windows directory path"))
    }

    /// Enforce handle-binding for Windows directory enumeration.
    ///
    /// When native handle-bound enumeration (`GetFileInformationByHandleEx(FileFullDirectoryInfo)`
    /// or `NtQueryDirectoryFile`) is unavailable, UNC roots cannot be bound to the open directory
    /// handle via pathname-based `std::fs::read_dir` (remote SMB/DFS paths are not locked against
    /// server-side swaps by a local handle), so UNC roots fail closed with a directory error.
    pub(crate) fn verify_windows_enum_binding(validated: &ValidatedWindowsEnumPath, handle_bound_enumeration: bool) -> io::Result<()> {
        if handle_bound_enumeration {
            return Ok(());
        }
        match validated.kind {
            WindowsRootKind::ExtendedUnc | WindowsRootKind::PlainUnc => {
                Err(io::Error::new(io::ErrorKind::Unsupported, "cannot bind Windows UNC directory enumeration to the open handle"))
            }
            WindowsRootKind::ExtendedLocal | WindowsRootKind::PlainLocal | WindowsRootKind::ExtendedVolume => Ok(()),
        }
    }
}

/// Identity of the filesystem object approved during batch discovery.
///
/// Binds validation to the discovered filesystem object, not to a content snapshot:
/// - On Unix, captures `(dev, ino, len, mtime, mtime_nsec)` from the approved object's metadata or
///   `fstatat` result and verifies against `fstat` on the worker's opened handle.
/// - On Windows, requires the full 64-bit volume serial number and non-zero 128-bit file ID
///   (`FILE_ID_INFO`) together with byte length and last-write timestamp on the open handle
///   (never re-deriving a pathname after open, and failing closed whenever only the legacy 64-bit
///   `GetFileInformationByHandle` index is available).
/// - On other platforms where no stable object identifier is available, discovery and verification
///   fail closed with an I/O error rather than validating unverified bytes.
///
/// An in-place write to the same object after the worker's metadata check is a separate guarantee
/// not claimed here (and OS inode/file-index reuse after unlink with matching length and mtime is
/// indistinguishable without holding every discovered handle open).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FileIdentity {
    #[cfg(unix)]
    dev: u64,
    #[cfg(unix)]
    ino: u64,
    #[cfg(unix)]
    len: u64,
    #[cfg(unix)]
    mtime: i64,
    #[cfg(unix)]
    mtime_nsec: i64,
    #[cfg(all(unix, test))]
    simulate_unsupported: bool,
    #[cfg(windows)]
    win: windows_identity::WindowsFileIdentity,
    #[cfg(not(any(unix, windows)))]
    _unconstructible: (),
}

impl FileIdentity {
    #[cfg(unix)]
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

    #[cfg(unix)]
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

    #[cfg(all(unix, test))]
    pub(crate) fn simulated_unsupported_for_test() -> Self {
        Self { dev: 0, ino: 0, len: 0, mtime: 0, mtime_nsec: 0, simulate_unsupported: true }
    }

    #[cfg(windows)]
    fn from_windows_handle(handle: &std::fs::File, md: &std::fs::Metadata) -> std::io::Result<Self> {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x10;
        if !md.is_file() || md.file_type().is_symlink() || (md.file_attributes() & FILE_ATTRIBUTE_DIRECTORY != 0) {
            return Err(std::io::Error::other("not a regular file"));
        }
        let probe = windows_identity::query_handle_file_id(handle)?;
        let last_write = match md.last_write_time() {
            0 => None,
            t => Some(t),
        };
        let win = windows_identity::WindowsFileIdentity::from_probe(probe, md.file_size(), last_write)?;
        Ok(Self { win })
    }

    #[cfg(not(any(unix, windows)))]
    fn unsupported() -> std::io::Error {
        std::io::Error::new(std::io::ErrorKind::Unsupported, "cannot establish file identity on this platform")
    }

    #[cfg(unix)]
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

    #[cfg(windows)]
    fn verify_opened(&self, handle: &std::fs::File, opened_md: &std::fs::Metadata) -> std::io::Result<()> {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x10;
        if !opened_md.is_file() || opened_md.file_type().is_symlink() || (opened_md.file_attributes() & FILE_ATTRIBUTE_DIRECTORY != 0) {
            return Err(std::io::Error::other("file changed between discovery and validation"));
        }
        let last_write = match opened_md.last_write_time() {
            0 => None,
            t => Some(t),
        };
        self.win.verify_probe(windows_identity::query_handle_file_id(handle), opened_md.file_size(), last_write)
    }

    #[cfg(not(any(unix, windows)))]
    fn verify_opened(&self, _handle: &std::fs::File, _opened_md: &std::fs::Metadata) -> std::io::Result<()> {
        Err(Self::unsupported())
    }
}

/// One admitted batch file paired with the object identity approved during discovery.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct BatchFile {
    pub(crate) path: PathBuf,
    pub(crate) identity: FileIdentity,
}

/// Render a native filesystem path as an injective UTF-8 identifier for batch text and JSONL rows:
/// - Literal `\` is always escaped as `\\` (even on valid UTF-8 paths) so a valid filename
///   containing literal `\xfe` or `\u{d800}` never collides with an escaped invalid byte or
///   unpaired surrogate, and never collides with control-character escapes in text mode.
/// - Valid UTF-8 paths without `\` are returned verbatim.
/// - On Unix, each invalid UTF-8 byte is escaped as `\xHH`.
/// - On Windows, each unpaired UTF-16 surrogate code unit is escaped as `\u{HHHH}`.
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
        use std::fmt::Write as _;
        use std::os::windows::ffi::OsStrExt;
        if let Some(s) = path.to_str() {
            return if s.contains('\\') { s.replace('\\', "\\\\") } else { s.to_string() };
        }
        let mut out = String::new();
        for decoded in std::char::decode_utf16(path.as_os_str().encode_wide()) {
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

/// Deterministic test hooks fired during directory discovery so unit tests can mutate directories
/// mid-walk without timing races.
#[cfg(test)]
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

#[cfg(test)]
struct TestDiscoveryControls<'a> {
    fail_root_canonicalize: bool,
    on_hook: &'a mut dyn FnMut(DiscoveryHookPoint<'_>),
}

/// Expand batch operands into the sorted `(path, identity)` work list plus per-operand errors
/// under the split operand vs walk-discovered link policy ([`PathKind`]):
/// - Real directories are opened by handle without canonicalizing up front and walked recursively
///   for `*.docx` files (case-insensitive extension) using directory-handle-relative lookups.
/// - Directory symlinks are skipped as an operand's final target and during walks (explicitly
///   supplied ancestor components undergo normal OS resolution).
/// - Explicit regular-file operands and explicit symlinks to regular files are admitted with the
///   target object's [`FileIdentity`], regardless of where the target lives.
/// - Walk-discovered symlinked `*.docx` files undergo base's metadata check first (so broken links
///   emit metadata errors and non-candidate links skip silently without canonicalization); only
///   eligible regular-file `*.docx` links require containment proof and identity derivation bound
///   to the selected root directory handle. Escaping links are skipped silently; unverified links
///   fail closed.
/// - Unreadable, broken-symlink, missing, or unidentifiable entries become error entries that
///   never abort the batch.
pub(crate) fn collect_batch_files(operands: &[PathBuf]) -> (Vec<BatchFile>, Vec<BatchError>) {
    #[cfg(test)]
    let mut noop = |_: DiscoveryHookPoint<'_>| {};
    #[cfg(test)]
    let mut controls = TestDiscoveryControls { fail_root_canonicalize: false, on_hook: &mut noop };
    #[cfg(test)]
    return collect_batch_files_inner(operands, &mut controls);
    #[cfg(not(test))]
    collect_batch_files_inner(operands)
}

/// Test seam exposing mid-discovery mutation hooks and synthetic root-canonicalize failure.
#[cfg(test)]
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

fn collect_batch_files_inner(operands: &[PathBuf], #[cfg(test)] controls: &mut TestDiscoveryControls<'_>) -> (Vec<BatchFile>, Vec<BatchError>) {
    let mut files = Vec::new();
    let mut errors: Vec<BatchError> = Vec::new();
    for op in operands {
        match classify_path(op) {
            Ok(PathKind::RealDir) => {
                #[cfg(test)]
                collect_real_dir(op, &mut files, &mut errors, controls);
                #[cfg(not(test))]
                collect_real_dir(op, &mut files, &mut errors);
            }
            Ok(PathKind::DirSymlink) => {}
            Ok(PathKind::File(identity)) => files.push(BatchFile { path: op.clone(), identity }),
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

    /// Admit a walk-discovered symlink iff it is an eligible `*.docx` regular-file link whose
    /// target is reached strictly inside the selected directory handle.
    fn admit_walked_symlink(frame: &DirFrame<'_>, raw_name: &CStr, path: PathBuf, ctx: &mut WalkCtx<'_, '_>) {
        if let Some(e) = path_name_too_long(&path) {
            ctx.errors.push((path, format!("cannot read file metadata: {e}")));
            return;
        }
        // Step 0: preserve base's metadata check for broken and non-candidate links without
        // canonicalizing the root or link target. This metadata is used only for eligibility,
        // never for `FileIdentity`.
        let probe = match statat(frame.fd, raw_name, AtFlags::empty()) {
            Ok(st) => st,
            Err(e) => {
                ctx.errors.push((path, format!("cannot read file metadata: {}", std::io::Error::from(e))));
                return;
            }
        };
        if FileType::from_raw_mode(probe.st_mode) != FileType::RegularFile || !is_docx_path(&path) {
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
mod windows_walk {
    use std::ffi::{OsStr, OsString};
    use std::fs::File;
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use std::os::windows::fs::OpenOptionsExt as StdOpenOptionsExt;
    use std::path::{Component, Path, PathBuf};

    use cap_primitives::fs::{OpenOptions, OpenOptionsExt, open, open_dir_nofollow, read_link_contents};

    use super::{BatchError, BatchFile, FileIdentity, MAX_DIR_DEPTH, is_docx_path, strip_trailing_dot_and_sep, windows_enum_path, windows_identity};
    #[cfg(test)]
    use super::{DiscoveryHookPoint, TestDiscoveryControls};

    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    const FILE_SHARE_READ: u32 = 0x0000_0001;
    const FILE_SHARE_WRITE: u32 = 0x0000_0002;

    struct DirFrame<'a> {
        dir: &'a File,
        rel_from_root: PathBuf,
    }

    struct WalkCtx<'a, 'c> {
        root_path: &'a Path,
        root_dir: &'a File,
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

        fn canonical_root(&mut self) -> Result<PathBuf, String> {
            if let Some(cached) = &self.canonical_root {
                return cached.clone();
            }
            #[cfg(test)]
            if self.controls.fail_root_canonicalize {
                let err = std::io::Error::other("simulated root canonicalize failure").to_string();
                self.canonical_root = Some(Err(err.clone()));
                return Err(err);
            }
            let resolved = resolve_canonical_root(self.root_path, self.root_dir).map_err(|e| e.to_string());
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
        let root_dir = match open_root_dir_nofollow(op) {
            Ok(d) => d,
            Err(e) => {
                errors.push((op.to_path_buf(), format!("cannot read directory: {e}")));
                return;
            }
        };
        let mut ctx = WalkCtx {
            root_path: op,
            root_dir: &root_dir,
            canonical_root: None,
            out,
            errors,
            #[cfg(test)]
            controls,
            #[cfg(not(test))]
            _marker: std::marker::PhantomData,
        };
        let root_frame = DirFrame { dir: &root_dir, rel_from_root: PathBuf::new() };
        collect_dir_handle(&root_frame, op, 0, &mut ctx);
    }

    fn open_root_dir_nofollow(op: &Path) -> std::io::Result<File> {
        let probe = strip_trailing_dot_and_sep(op);
        let dir = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .open(&probe)?;
        let md = dir.metadata()?;
        if !md.is_dir() || md.file_type().is_symlink() {
            return Err(std::io::Error::other("directory changed during discovery"));
        }
        Ok(dir)
    }

    fn dir_handle_id(dir: &File) -> std::io::Result<windows_identity::WindowsObjectId> {
        let probe = windows_identity::query_handle_file_id(dir)?;
        windows_identity::WindowsObjectId::from_probe(probe, "directory")
    }

    fn resolve_canonical_root(root_path: &Path, root_dir: &File) -> std::io::Result<PathBuf> {
        let root_id = dir_handle_id(root_dir)?;
        let canon = std::fs::canonicalize(root_path)?;
        let check_dir =
            std::fs::OpenOptions::new().access_mode(0).custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT).open(&canon)?;
        if dir_handle_id(&check_dir)? != root_id {
            return Err(std::io::Error::other("directory root changed during discovery"));
        }
        Ok(canon)
    }

    /// Enumerate an open Windows directory handle without `cap_primitives::fs::read_base_dir`'s
    /// four-character strip (which mangles `\\?\UNC\server\share\tree` into relative
    /// `UNC\server\share\tree`). Validates and preserves the root end-to-end, fails closed for
    /// UNC roots whose pathname-based `read_dir` cannot be bound to `dir`, and confirms 128-bit
    /// `FILE_ID_INFO` directory identity before reading local directories.
    fn read_windows_dir_bound(dir: &File) -> std::io::Result<std::fs::ReadDir> {
        let raw_path = winx::file::get_file_path(dir)?;
        let wide: Vec<u16> = raw_path.as_os_str().encode_wide().collect();
        let validated = windows_enum_path::normalize_windows_enum_path(&wide)?;
        windows_enum_path::verify_windows_enum_binding(&validated, false)?;

        let expected_id = dir_handle_id(dir)?;
        let enum_path = PathBuf::from(OsString::from_wide(&validated.wide));
        let check_dir =
            std::fs::OpenOptions::new().access_mode(0).custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT).open(&enum_path)?;
        if dir_handle_id(&check_dir)? != expected_id {
            return Err(std::io::Error::other("directory changed during discovery"));
        }
        std::fs::read_dir(&enum_path)
    }

    fn open_entry_nofollow(dir: &File, name: &OsStr) -> std::io::Result<File> {
        let mut opts = OpenOptions::new();
        opts.access_mode(0).custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS);
        open(dir, Path::new(name), &opts)
    }

    fn collect_dir_handle(frame: &DirFrame<'_>, dir_path: &Path, depth: usize, ctx: &mut WalkCtx<'_, '_>) {
        if depth > MAX_DIR_DEPTH {
            ctx.errors.push((dir_path.to_path_buf(), "directory nesting limit exceeded".to_string()));
            return;
        }
        let read = match read_windows_dir_bound(frame.dir) {
            Ok(r) => r,
            Err(e) => {
                ctx.errors.push((dir_path.to_path_buf(), format!("cannot read directory: {e}")));
                return;
            }
        };
        for entry in read {
            let entry = match entry {
                Ok(en) => en,
                Err(e) => {
                    ctx.errors.push((dir_path.to_path_buf(), format!("cannot read directory entry: {e}")));
                    continue;
                }
            };
            dispatch_entry(frame, &entry, dir_path, depth, ctx);
        }
    }

    fn dispatch_entry(frame: &DirFrame<'_>, entry: &std::fs::DirEntry, dir_path: &Path, depth: usize, ctx: &mut WalkCtx<'_, '_>) {
        let name = entry.file_name();
        let path = dir_path.join(&name);
        let kind = match entry.file_type() {
            Ok(k) => k,
            Err(e) => {
                ctx.errors.push((path, format!("cannot read file metadata: {e}")));
                return;
            }
        };
        if kind.is_dir() {
            if depth >= MAX_DIR_DEPTH {
                ctx.errors.push((path, "directory nesting limit exceeded".to_string()));
                return;
            }
            #[cfg(test)]
            ctx.fire_hook(DiscoveryHookPoint::DescendDir(&path));
            match open_dir_nofollow(frame.dir, Path::new(&name)) {
                Ok(child_dir) => {
                    let child_frame = DirFrame { dir: &child_dir, rel_from_root: frame.rel_from_root.join(&name) };
                    collect_dir_handle(&child_frame, &path, depth + 1, ctx);
                }
                Err(e) => ctx.errors.push((path, format!("cannot read directory: {e}"))),
            }
        } else if kind.is_symlink() {
            admit_walked_symlink(frame, &name, path, ctx);
        } else if kind.is_file() && is_docx_path(&path) {
            admit_walked_file(frame.dir, &name, path, ctx);
        }
    }

    fn admit_walked_file(dir: &File, name: &OsStr, path: PathBuf, ctx: &mut WalkCtx<'_, '_>) {
        #[cfg(test)]
        ctx.fire_hook(DiscoveryHookPoint::StatWalkedFile(&path));
        let handle = match open_entry_nofollow(dir, name) {
            Ok(h) => h,
            Err(e) => {
                ctx.errors.push((path, e.to_string()));
                return;
            }
        };
        let md = match handle.metadata() {
            Ok(md) => md,
            Err(e) => {
                ctx.errors.push((path, e.to_string()));
                return;
            }
        };
        if !md.is_file() || md.file_type().is_symlink() {
            ctx.errors.push((path, "file changed during directory discovery".to_string()));
            return;
        }
        match FileIdentity::from_windows_handle(&handle, &md) {
            Ok(identity) => ctx.out.push(BatchFile { path, identity }),
            Err(e) => ctx.errors.push((path, e.to_string())),
        }
    }

    fn admit_walked_symlink(frame: &DirFrame<'_>, name: &OsStr, path: PathBuf, ctx: &mut WalkCtx<'_, '_>) {
        // Step 0: preserve base's metadata check for broken and non-candidate links without
        // canonicalization. Never used as `FileIdentity`.
        let probe = match std::fs::metadata(&path) {
            Ok(md) => md,
            Err(e) => {
                ctx.errors.push((path, format!("cannot read file metadata: {e}")));
                return;
            }
        };
        if !probe.is_file() || !is_docx_path(&path) {
            return;
        }

        // Step 1: try sandboxed resolution directly from `root_dir` (handles all relative in-tree
        // symlinks without canonicalization).
        let rel_link = frame.rel_from_root.join(name);
        let mut opts = OpenOptions::new();
        opts.access_mode(0);
        match open(ctx.root_dir, &rel_link, &opts) {
            Ok(handle) => match handle.metadata().and_then(|md| FileIdentity::from_windows_handle(&handle, &md)) {
                Ok(identity) => ctx.out.push(BatchFile { path, identity }),
                Err(e) => ctx.errors.push((path, format!("cannot read file metadata: {e}"))),
            },
            // `cap_primitives` signals escape attempts (absolute link or `..` past root) with a
            // synthetic `PermissionDenied` (`raw_os_error().is_none()`): check via Step 2.
            Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied && e.raw_os_error().is_none() => {
                verify_external_symlink(frame, name, path, ctx);
            }
            Err(e) => ctx.errors.push((path, format!("cannot read file metadata: {e}"))),
        }
    }

    fn verify_external_symlink(frame: &DirFrame<'_>, name: &OsStr, path: PathBuf, ctx: &mut WalkCtx<'_, '_>) {
        let target = match read_link_contents(frame.dir, Path::new(name)) {
            Ok(t) => t,
            Err(e) => {
                ctx.errors.push((path, format!("cannot read file metadata: {e}")));
                return;
            }
        };
        let canon_root = match ctx.canonical_root() {
            Ok(c) => c,
            Err(e) => {
                ctx.errors.push((path, format!("cannot read file metadata: {e}")));
                return;
            }
        };
        let candidate = if target.is_absolute() { target } else { canon_root.join(&frame.rel_from_root).join(target) };
        let canon_target = match std::fs::canonicalize(&candidate) {
            Ok(c) => c,
            Err(e) => {
                ctx.errors.push((path, format!("cannot read file metadata: {e}")));
                return;
            }
        };
        let Ok(rel_suffix) = canon_target.strip_prefix(&canon_root) else {
            return;
        };
        if rel_suffix.as_os_str().is_empty() {
            return;
        }
        #[cfg(test)]
        ctx.fire_hook(DiscoveryHookPoint::VerifySymlinkTarget(&path));

        match lookup_strictly_inside_root(ctx.root_dir, rel_suffix) {
            Ok(Some(identity)) => ctx.out.push(BatchFile { path, identity }),
            Ok(None) => {}
            Err(e) => ctx.errors.push((path, format!("cannot read file metadata: {e}"))),
        }
    }

    fn lookup_strictly_inside_root(root_dir: &File, rel_suffix: &Path) -> std::io::Result<Option<FileIdentity>> {
        let mut names = Vec::new();
        for comp in rel_suffix.components() {
            match comp {
                Component::Normal(n) => names.push(n),
                _ => return Err(std::io::Error::other("cannot verify symlink containment")),
            }
        }
        let Some((final_name, parents)) = names.split_last() else {
            return Ok(None);
        };
        let mut owned_dir: Option<File> = None;
        for &parent in parents {
            let cur = owned_dir.as_ref().unwrap_or(root_dir);
            let next =
                open_dir_nofollow(cur, Path::new(parent)).map_err(|e| std::io::Error::other(format!("cannot verify symlink containment: {e}")))?;
            owned_dir = Some(next);
        }
        let parent_dir = owned_dir.as_ref().unwrap_or(root_dir);
        let handle = open_entry_nofollow(parent_dir, *final_name)?;
        let md = handle.metadata()?;
        if !md.is_file() || md.file_type().is_symlink() {
            return Err(std::io::Error::other("file changed during directory discovery"));
        }
        FileIdentity::from_windows_handle(&handle, &md).map(Some)
    }
}

#[cfg(windows)]
use windows_walk::collect_real_dir;

#[cfg(not(any(unix, windows)))]
fn collect_real_dir(op: &Path, _out: &mut Vec<BatchFile>, errors: &mut Vec<BatchError>, #[cfg(test)] _controls: &mut TestDiscoveryControls<'_>) {
    errors.push((op.to_path_buf(), format!("cannot read directory: {}", FileIdentity::unsupported())));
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
        if json {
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
            let summary = serde_json::to_string(&row).unwrap_or_default();
            writeln!(out, "{summary}")
        } else {
            writeln!(
                out,
                "{total} files: {} passed, {} failed, {} incomplete, {} errors in {elapsed:.2}s ({rate:.1} files/s)",
                self.passed, self.failed, self.incomplete, self.errors
            )
        }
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
enum ValidatedFile {
    Report(wordcraft_validate::Report),
    /// Verified file exceeded [`VALIDATE_INPUT_LIMIT_BYTES`] without being read unbounded into
    /// memory; formatted identically to `wordcraft_validate::validate_path`'s `INCOMPLETE` report.
    Oversized {
        note: String,
    },
}

/// Format one finalized validation [`wordcraft_validate::Report`] into a [`PreparedOutcome`] so
/// the caller can drop the `Report` immediately.
fn format_batch_report(path: &Path, report: &wordcraft_validate::Report, quiet: bool, json: bool) -> PreparedOutcome {
    let path_id = format_native_path(path);
    let verdict = report.verdict;
    if quiet && verdict == wordcraft_validate::Verdict::Pass {
        return PreparedOutcome { status: BatchStatus::Verdict(verdict), line: None };
    }
    let line = if json {
        let mut row = serde_json::to_string(&BatchReportRow { path: &path_id, report }).unwrap_or_default();
        row.push('\n');
        row
    } else {
        let shown = escape_report_text(&path_id);
        let word = verdict_label(verdict);
        let n = report.findings.len();
        let noun = if n == 1 { "finding" } else { "findings" };
        format!("{shown}: {word} ({n} {noun})\n")
    };
    PreparedOutcome { status: BatchStatus::Verdict(verdict), line: Some(line) }
}

/// Format one oversized-file `INCOMPLETE` outcome identically to [`format_batch_report`].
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
fn format_batch_validated(path: &Path, outcome: &std::result::Result<ValidatedFile, String>, quiet: bool, json: bool) -> PreparedOutcome {
    match outcome {
        Ok(ValidatedFile::Report(report)) => format_batch_report(path, report, quiet, json),
        Ok(ValidatedFile::Oversized { note }) => format_batch_oversized(path, note, json),
        Err(e) => format_batch_error(path, e, json),
    }
}

/// Format one pre-collected or validation IO error row.
fn format_batch_error(path: &Path, err: &str, json: bool) -> PreparedOutcome {
    let path_id = format_native_path(path);
    let line = if json {
        let mut row = serde_json::to_string(&BatchErrorRow { path: &path_id, error: err }).unwrap_or_default();
        row.push('\n');
        row
    } else {
        format!("{}: ERROR {}\n", escape_report_text(&path_id), escape_report_text(err))
    };
    PreparedOutcome { status: BatchStatus::Error, line: Some(line) }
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

    fn take_next_emit(&self, items: &[BatchItem], json: bool) -> Option<PreparedOutcome> {
        let mut st = self.state.lock().ok()?;
        loop {
            let item = items.get(st.next_emit)?;
            match item {
                BatchItem::Error(path, msg) => {
                    let prepared = format_batch_error(path, msg, json);
                    st.next_emit += 1;
                    self.can_dispatch.notify_all();
                    return Some(prepared);
                }
                BatchItem::File(_) => {
                    let idx = st.next_emit;
                    if let Some(prepared) = st.ready.remove(&idx) {
                        st.next_emit += 1;
                        self.can_dispatch.notify_all();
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
}

/// Releases waiters if a worker or startup sequence unwinds or fails early.
struct AbortGuard<'a> {
    sync: &'a PoolSync,
    armed: bool,
}

impl Drop for AbortGuard<'_> {
    fn drop(&mut self) {
        if self.armed {
            if let Ok(mut st) = self.sync.state.lock() {
                st.aborted = true;
            }
            self.sync.can_dispatch.notify_all();
            self.sync.can_emit.notify_all();
        }
    }
}

/// Buffered sink state that stops writing on `BrokenPipe` while recording any other I/O error.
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

    fn emit(&mut self, prepared: PreparedOutcome) {
        self.summary.record_status(prepared.status);
        if let Some(line) = prepared.line
            && !self.stdout_closed
            && self.io_error.is_none()
            && let Err(e) = self.out.write_all(line.as_bytes())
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

fn worker_loop(sync: &PoolSync, items: &[BatchItem], cache: Option<&wordcraft_validate::PartCache>, quiet: bool, json: bool) {
    let mut guard = AbortGuard { sync, armed: true };
    while let Some(idx) = sync.claim_next_file(items) {
        let BatchItem::File(file) = &items[idx] else { continue };
        let outcome = validate_verified_file(file, cache).map_err(|e| e.to_string());
        let prepared = format_batch_validated(&file.path, &outcome, quiet, json);
        drop(outcome);
        sync.publish_ready(idx, prepared);
    }
    guard.armed = false;
}

/// Core streaming batch runner parameterized over its output sink (used by [`run`] and unit tests).
pub(crate) fn run_batch_to<W: Write>(operands: &[PathBuf], config: BatchConfig, out: &mut W) -> Result<u8> {
    let started = std::time::Instant::now();
    let (files, errors) = collect_batch_files(operands);
    run_batch_plan(files, errors, config, started, out)
}

/// Test seam for running the worker pool and ordered emitter over an already-collected
/// `(files, errors)` plan so swapped-path tests can deterministically replace files between
/// discovery and worker execution.
#[cfg(test)]
pub(crate) fn run_batch_collected_to<W: Write>(files: Vec<BatchFile>, errors: Vec<BatchError>, config: BatchConfig, out: &mut W) -> Result<u8> {
    run_batch_plan(files, errors, config, std::time::Instant::now(), out)
}

fn run_batch_plan<W: Write>(
    files: Vec<BatchFile>,
    errors: Vec<BatchError>,
    config: BatchConfig,
    started: std::time::Instant,
    out: &mut W,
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
                    worker_loop(&sync, &items, cache.as_ref(), config.quiet, config.json);
                })?;
            }

            while let Some(prepared) = sync.take_next_emit(&items, config.json) {
                sink.emit(prepared);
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
pub(crate) fn render_batch(outcomes: &[BatchOutcome], quiet: bool, json: bool, elapsed: f64) -> String {
    let mut out = Vec::new();
    let mut summary = BatchSummary::default();
    for (path, r) in outcomes {
        let prepared = match r {
            Ok(report) => format_batch_report(path, report, quiet, json),
            Err(err) => format_batch_error(path, err, json),
        };
        summary.record_status(prepared.status);
        if let Some(line) = prepared.line {
            let _ = out.write_all(line.as_bytes());
        }
    }
    let _ = summary.write_summary(&mut out, json, elapsed);
    String::from_utf8(out).unwrap_or_default()
}
