//! Sibling temporary files owned by one save. The destination changes only after preparation
//! succeeds; concurrent saves have separate files and the last successful replacement wins.
//!
//! When a folder or network share refuses overwrite-in-rename (`ReplaceIfExists`), non-encrypted
//! saves first try moving the existing destination into an exclusive sibling backup folder and
//! installing the replacement via a non-replacing move. Only for ordinary unencrypted document
//! saves on a confirmed network volume—and never on local disks, exports, encrypted saves,
//! symlinks, or read-only files—if move-aside is also refused, `safe_save` backs up the existing
//! file to the persistent per-user recovery folder and writes in place with writer exclusion,
//! verification, and recovery registration (`docs/adr/0002-in-place-save-fallback.md`).
//!
//! When the folder refuses the temporary file (macOS privacy protection, #2138, or a read-only
//! folder), an existing destination is never written in place: it is left exactly as it was and
//! the error says to use Save As to another folder or to give WordCraft access to this one. Only
//! a destination that doesn't exist yet, so has no previous version to lose, is created directly;
//! a failed direct write removes it again.
use super::DocumentFile;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::recovery::{
    InPlaceBackupManifest, MAX_IN_PLACE_BACKUP_BYTES, in_place_dir, lock_in_place_registration, new_record_id, write_in_place_manifest,
};

/// Counts saves-side changes to recovery records (in-place backup created, retained backup
/// registered, undeletable leftover recorded), so a caller can tell whether one save touched them.
static RECOVERY_RECORD_EVENTS: AtomicU64 = AtomicU64::new(0);

/// The number of recovery record changes made by saves in this process so far.
pub(crate) fn recovery_record_events() -> u64 {
    RECOVERY_RECORD_EVENTS.load(Ordering::Relaxed)
}

fn note_recovery_record_event() {
    RECOVERY_RECORD_EVENTS.fetch_add(1, Ordering::Relaxed);
}

/// Maximum lifetime for retained sibling move-aside backup folders before automatic expiry.
const RETAINED_BACKUP_MAX_AGE: std::time::Duration = std::time::Duration::from_secs(24 * 60 * 60);
/// Minimum age before cleaning an empty/probe-only leftover backup folder so concurrent probes are not interrupted.
const RETAINED_PROBE_ORPHAN_MIN_AGE: std::time::Duration = std::time::Duration::from_secs(60);
/// Maximum number of retained move-aside backup folders kept per destination folder.
const MAX_RETAINED_BACKUP_DIRS_PER_FOLDER: usize = 2;

/// Specific destination files on confirmed network volumes where replacement already failed and
/// deleting the sibling staged temporary file after an in-place commit was denied
/// (`PermissionDenied`, e.g. a Create+Write without Delete share). Tracked per-destination with
/// the leftover temp path (plus any leftover backup probe folder) and leftover temp fingerprint
/// (and destination/temp `(dev, ino)` on Unix) so subsequent in-place saves can recheck delete
/// support, permissions, and identity before skipping sibling staging (#10034).
static IN_PLACE_UNDELETABLE_DESTS: Mutex<Vec<UndeletableInPlaceRecord>> = Mutex::new(Vec::new());

#[derive(Clone)]
struct UndeletableInPlaceRecord {
    path: PathBuf,
    leftover_temp: PathBuf,
    leftover_dir: Option<PathBuf>,
    #[cfg(unix)]
    dev_ino: (u64, u64),
    #[cfg(unix)]
    leftover_temp_dev_ino: (u64, u64),
    #[cfg(windows)]
    file_id: (u32, u64),
    #[cfg(windows)]
    leftover_temp_file_id: (u32, u64),
    leftover_temp_fingerprint: FileFingerprint,
}

/// Fallback strategy when atomic rename replacement is refused by a share or filesystem (#10034).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum FallbackPolicy {
    /// An unverified source could alias any existing destination.
    CreateOnly,
    /// Atomic rename replacement only (no sibling backup move, no in-place copy): used when
    /// encrypting with a password so a failed cleanup or interruption cannot leave plaintext behind.
    AtomicOnly,
    /// Replacement only (atomic rename or exclusive-folder backup-and-rename, never in-place):
    /// preserves hard links and ensures the destination is never overwritten in place.
    ReplaceOnly,
    /// Full fallback chain including backed-up in-place overwrite on confirmed network volumes:
    /// enabled only for ordinary unencrypted document saves.
    AllowInPlace,
}

#[derive(Clone, Copy)]
struct SavePolicy<'a> {
    fallback: FallbackPolicy,
    conditional: bool,
    recovery_root: Option<&'a Path>,
}

/// Writes `bytes` safely to `path`, replacing an existing destination atomically via a
/// temporary file. If the destination's folder refuses the temporary file, a new file
/// is created directly and removed on failure; an existing file is left untouched.
pub(super) fn write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    write_checked(path, bytes, FallbackPolicy::ReplaceOnly, false, None, |_| Ok(())).map(|_| ())
}

/// Check the file actually held by a fallback, even after its public name was vacated.
pub(super) struct SaveFile<'a> {
    pub(super) meta: &'a fs::Metadata,
    pub(super) handle: Option<&'a File>,
    pub(super) moved: bool,
}

/// [`write`], calling `check` once the new bytes are ready, just before they replace (or create)
/// the destination (and again before retries or fallbacks): an error from it leaves the
/// destination as it was. Returns the new file's metadata as it was put in place (a rename keeps
/// its size and modified time).
pub(super) fn write_checked(
    path: &Path,
    bytes: &[u8],
    policy: FallbackPolicy,
    conditional: bool,
    recovery_root: Option<&Path>,
    check: impl FnMut(Option<SaveFile<'_>>) -> io::Result<()>,
) -> io::Result<DocumentFile> {
    write_checked_with_ops(path, bytes, SavePolicy { fallback: policy, conditional, recovery_root }, check, &mut RealOps)
}

// Prefer complete, atomic publication. Some volumes support neither a
// no-replace rename nor hard links. Only exclusive creation is safe there.
fn save_new_document(
    path: &Path,
    bytes: &[u8],
    mut check: impl FnMut() -> io::Result<()>,
    publish: impl FnOnce(&Path) -> io::Result<()>,
) -> io::Result<DocumentFile> {
    match Temporary::create_with_attributes(path, false, 0) {
        Ok(mut temp) => {
            temp.file()?.write_all(bytes)?;
            sync_file(temp.file()?)?;
            let meta = temp.prepared_file()?;
            check()?;
            match publish(&temp.path) {
                Ok(()) => {
                    temp.committed = true;
                    return Ok(meta);
                }
                Err(e)
                    if matches!(e.kind(), io::ErrorKind::Unsupported | io::ErrorKind::PermissionDenied)
                        || (cfg!(windows) && e.raw_os_error() == Some(1)) => {}
                Err(e) => return Err(e),
            }
        }
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {}
        Err(e) => return Err(e),
    }
    check()?;
    let mut options = OpenOptions::new();
    options.read(true).write(true).create_new(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.share_mode(1); // FILE_SHARE_READ, deny writers and replacement until close.
    }
    let mut file = options.open(path)?;
    // The name is visible during this fallback. Never unlink it on failure:
    // another writer may already have replaced the directory entry.
    file.write_all(bytes)
        .and_then(|()| sync_file(&file))
        .map_err(|err| attach_cleanup_error(err, &format!("an incomplete file may remain at {}", path.display())))?;
    checked_bytes_stamp(file, path, bytes, true)
}

fn write_checked_with_ops(
    path: &Path,
    bytes: &[u8],
    save: SavePolicy<'_>,
    mut check: impl FnMut(Option<SaveFile<'_>>) -> io::Result<()>,
    ops: &mut impl SaveOps,
) -> io::Result<DocumentFile> {
    if save.fallback == FallbackPolicy::CreateOnly {
        return save_new_document(path, bytes, || check(None), |from| ops.restore_no_replace(from, path)).map_err(explain);
    }
    let existing = match fs::metadata(path) {
        Ok(meta) if meta.is_file() => Some(meta),
        Ok(_) => None,
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        Err(e) => return Err(e),
    };
    let permissions = existing.as_ref().map(fs::Metadata::permissions);
    check_writable_destination(cfg!(windows), permissions.as_ref(), &mut || check(None))?;
    if save.fallback == FallbackPolicy::AllowInPlace
        && (!save.conditional || cfg!(windows))
        && ops.is_network_volume(path)
        && let Some(record) = reusable_undeletable_in_place_record(path, ops)
    {
        match overwrite_in_place_from_bytes(path, bytes, save, &record, &mut check, ops) {
            Ok(meta) => return Ok(meta),
            Err(InPlaceBytesError::OpenFailed) => {
                // Destination may no longer accept a writable open or no longer matches the
                // validated file identity; clear the stale record and fall back to normal replacement.
                clear_undeletable_in_place_dest(path);
            }
            Err(InPlaceBytesError::Other(e)) => return Err(explain(e)),
        }
    }
    // A new document gets the usual mode (0666 less the umask); a replaced one keeps its own,
    // and its temporary file stays private until that mode is applied.
    let private = permissions.is_some();
    let windows_attrs = kept_windows_attributes(existing.as_ref());
    let written = replace_with_ops(
        path,
        private,
        windows_attrs,
        save,
        &mut check,
        |file| {
            file.write_all(bytes)?;
            if let Some(permissions) = permissions {
                preserve_permissions(file, permissions)?;
            }
            // Synchronize the prepared file before replacing the destination. Directory durability
            // and network-filesystem/power-loss guarantees are outside this operation's contract.
            sync_file(file)
        },
        ops,
    );
    written.map_err(explain)
}

/// Mask for Windows `FILE_ATTRIBUTE_HIDDEN` (`0x2`) and `FILE_ATTRIBUTE_SYSTEM` (`0x4`), which
/// `std::fs::Permissions` does not track and must be passed at file creation (#10034).
#[cfg(any(windows, test))]
fn filter_kept_windows_attributes(raw_attributes: u32) -> u32 {
    const KEPT_ATTRIBUTES: u32 = 0x2 | 0x4;
    raw_attributes & KEPT_ATTRIBUTES
}

fn kept_windows_attributes(meta: Option<&fs::Metadata>) -> u32 {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        meta.map_or(0, |m| filter_kept_windows_attributes(m.file_attributes()))
    }
    #[cfg(not(windows))]
    {
        let _ = meta;
        0
    }
}

/// On Windows, `Permissions` only tracks `FILE_ATTRIBUTE_READONLY`. Stop before creating a
/// temporary file if the destination is read-only so `set_permissions` failures on writable
/// SMB/NAS shares can be tolerated without hiding read-only files (#10034).
fn check_writable_destination(windows: bool, permissions: Option<&fs::Permissions>, check: &mut impl FnMut() -> io::Result<()>) -> io::Result<()> {
    if windows && permissions.is_some_and(fs::Permissions::readonly) {
        check()?;
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, "file is read-only"));
    }
    Ok(())
}

pub(super) fn preserve_permissions(file: &File, permissions: fs::Permissions) -> io::Result<()> {
    // macOS SMB can reject even a no-op chmod when the server lets the user write and
    // rename files but bars ACL changes (#10086). Skip it if the modes already match.
    #[cfg(unix)]
    if file.metadata().is_ok_and(|meta| meta.permissions() == permissions) {
        return Ok(());
    }
    keep_permissions(file.set_permissions(permissions))
}

/// Flushes `file` to stable storage (`sync_all`). On Apple platforms that is a full flush
/// (`F_FULLFSYNC`); where the file system can't do one (SMB shares and virtual file systems
/// refuse it with `ENOTSUP` #6155, `EINVAL`, or `ENOTTY`), this falls back to a plain `fsync`,
/// as Apple's own `removefile` and SQLite do. Plain `fsync` flushes to the drive controller but
/// does not guarantee disk cache durability; any other error is returned as it is.
fn sync_file(file: &File) -> io::Result<()> {
    #[cfg(target_vendor = "apple")]
    let plain = || rustix::fs::fsync(file).map_err(io::Error::from);
    #[cfg(not(target_vendor = "apple"))]
    let plain = || Ok(());
    or_plain_fsync(file.sync_all(), plain)
}

/// Returns `full`, or calls `fsync()` when `full` failed only because the file system can't do a full flush.
fn or_plain_fsync(full: io::Result<()>, fsync: impl FnOnce() -> io::Result<()>) -> io::Result<()> {
    match full {
        Err(e) if full_flush_unsupported(&e) => fsync(),
        other => other,
    }
}

/// Whether `e` is a file system refusing a full flush (`F_FULLFSYNC`): `ENOTSUP` (45, SMB),
/// `EINVAL` (22), or `ENOTTY` (25) on Apple platforms. Never elsewhere: there `sync_all` is a plain `fsync`.
fn full_flush_unsupported(e: &io::Error) -> bool {
    const EINVAL: i32 = 22;
    const ENOTTY: i32 = 25;
    const ENOTSUP: i32 = 45;
    cfg!(target_vendor = "apple") && matches!(e.raw_os_error(), Some(ENOTSUP | EINVAL | ENOTTY))
}

/// A folder that keeps no Unix modes refuses to set one with "Operation not supported": a NAS
/// share mounted by GVFS (`smb://` in the Linux file manager) refuses every mode change (#3003).
/// So does KDE's kio-fuse (WebDAV/SMB, e.g. behind the Flatpak document portal), which maps
/// KIO's unsupported-action error to ENOTTY on chmod (#6924).
/// On Windows, some SMB/NAS shares refuse `SetFileInformationByHandle` on the fresh temp file
/// with `PermissionDenied` even though the destination is writable (#10034); read-only files
/// were already rejected by [`check_writable_destination`].
/// There is no mode to keep on such shares, so the save goes on; any other failure still stops it.
fn keep_permissions(set: io::Result<()>) -> io::Result<()> {
    keep_permissions_on(cfg!(windows), set)
}

fn keep_permissions_on(windows: bool, set: io::Result<()>) -> io::Result<()> {
    match set {
        Err(e) if not_supported(&e) || (windows && e.kind() == io::ErrorKind::PermissionDenied) => Ok(()),
        set => set,
    }
}

/// ENOTSUP and EOPNOTSUPP, which std doesn't count as `Unsupported` (only ENOSYS), plus that kind.
/// On Linux/Android also ENOTTY, which kio-fuse returns for a mode change its worker can't do (#6924).
fn not_supported(e: &io::Error) -> bool {
    const CODES: &[i32] = if cfg!(any(target_os = "linux", target_os = "android")) {
        &[95, 25]
    } else if cfg!(any(target_os = "macos", target_os = "ios")) {
        &[45, 102]
    } else if cfg!(target_os = "openbsd") {
        &[45, 91]
    } else if cfg!(target_os = "netbsd") {
        &[45, 86]
    } else if cfg!(any(target_os = "freebsd", target_os = "dragonfly")) {
        &[45]
    } else {
        &[]
    };
    e.kind() == io::ErrorKind::Unsupported || e.raw_os_error().is_some_and(|code| CODES.contains(&code))
}

#[cfg(test)]
fn replace_with(
    path: &Path,
    private: bool,
    fallback: FallbackPolicy,
    check: &mut impl FnMut(Option<SaveFile<'_>>) -> io::Result<()>,
    prepare: impl FnOnce(&mut File) -> io::Result<()>,
) -> io::Result<DocumentFile> {
    let save = SavePolicy { fallback, conditional: false, recovery_root: None };
    replace_with_ops(path, private, 0, save, check, prepare, &mut RealOps)
}

fn replace_with_ops(
    path: &Path,
    private: bool,
    windows_attrs: u32,
    save: SavePolicy<'_>,
    check: &mut impl FnMut(Option<SaveFile<'_>>) -> io::Result<()>,
    prepare: impl FnOnce(&mut File) -> io::Result<()>,
    ops: &mut impl SaveOps,
) -> io::Result<DocumentFile> {
    let mut temp = match Temporary::create_with_attributes(path, private, windows_attrs) {
        Ok(temp) => temp,
        // macOS only lets an app write the file picked in the Save panel inside a protected
        // folder (Desktop, Documents, Downloads, iCloud Drive), not a sibling temporary file
        // (#2138); a read-only folder refuses it too.
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
            check(None)?;
            return create_directly(path, e, prepare);
        }
        Err(e) => return Err(e),
    };
    if let Err(err) = prepare(temp.file()?) {
        return Err(temp.discard_reporting(err, ops));
    }
    temp.commit_with_ops(path, save, check, ops)
}

/// No temporary file may be created beside `path` (`refused` says why). A file that doesn't exist
/// yet is created directly (there is no previous version to lose) and removed again if the save
/// fails. Anything already at `path` is left untouched: overwriting it in place could destroy the
/// only copy, so the error says how to save safely instead.
fn create_directly(path: &Path, refused: io::Error, prepare: impl FnOnce(&mut File) -> io::Result<()>) -> io::Result<DocumentFile> {
    // `create_new` never opens an existing file or follows a link, so it can't touch one.
    let mut file = match OpenOptions::new().write(true).create_new(true).open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
            return Err(guided(
                refused,
                "This folder doesn't let WordCraft create the temporary file a safe save needs, so the existing file was left unchanged.",
            ));
        }
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => return Err(guided(e, "WordCraft can't create files in this folder.")),
        Err(e) => return Err(e),
    };
    #[cfg(any(unix, windows))]
    let created = super::NativeVersion::snapshot(&file).and_then(|s| s.native.map(|v| v.identity));
    let failed = match prepare(&mut file).and_then(|()| DocumentFile::written(file, path)) {
        Ok(saved) => return Ok(saved),
        Err(failed) => failed,
    };
    // A failed adoption can mean another file took the public name.
    #[cfg(any(unix, windows))]
    if created.is_none() || crate::file_access::file_identity(path).ok() != created {
        return Err(attach_cleanup_error(failed, "could not verify the newly created file for cleanup"));
    }
    match fs::remove_file(path) {
        Ok(()) => Err(failed),
        Err(e) => Err(io::Error::new(failed.kind(), format!("{failed}; removing the incomplete new file also failed ({e})"))),
    }
}

/// A save refused for want of folder access, already worded with what to do about it.
#[derive(Debug)]
struct Guided(String);

impl std::fmt::Display for Guided {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Guided {}

#[derive(Debug)]
struct ErrorWithContext {
    source: io::Error,
    context: String,
}

impl std::fmt::Display for ErrorWithContext {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}; {}", self.source, self.context)
    }
}

impl std::error::Error for ErrorWithContext {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.source.get_ref().map(|e| e as &(dyn std::error::Error + 'static)).or(Some(&self.source))
    }
}

pub(super) fn has_error<T: std::error::Error + 'static>(err: &io::Error) -> bool {
    let mut cur: Option<&(dyn std::error::Error + 'static)> = err.get_ref().map(|e| e as &(dyn std::error::Error + 'static));
    while let Some(e) = cur {
        if e.is::<T>() {
            return true;
        }
        cur = e.source();
    }
    false
}

/// `e`, then `why`, then how to save anyway: Save As to another folder, or access to this one.
fn guided(e: io::Error, why: &str) -> io::Error {
    let access = if cfg!(target_os = "macos") {
        "allow WordCraft to use this folder in System Settings › Privacy & Security › Files and Folders"
    } else {
        "get write access to this folder"
    };
    io::Error::new(e.kind(), Guided(format!("{e}. {why} Use Save As to save the document in another folder, or {access}, then save again.")))
}

/// A permission error on macOS usually means its privacy protection keeps WordCraft out of the
/// folder; say where to allow it (errors from [`guided`] already do).
fn explain(e: io::Error) -> io::Error {
    let worded = has_error::<Guided>(&e);
    if cfg!(target_os = "macos") && e.kind() == io::ErrorKind::PermissionDenied && !worded {
        return io::Error::new(
            e.kind(),
            format!(
                "{e}. macOS may be blocking WordCraft from this folder: allow it in System Settings › Privacy & Security › Files and Folders, or save somewhere else"
            ),
        );
    }
    e
}

fn is_windows_sharing_violation(windows: bool, e: &io::Error) -> bool {
    const ERROR_SHARING_VIOLATION: i32 = 32;
    const ERROR_LOCK_VIOLATION: i32 = 33;
    windows && matches!(e.raw_os_error(), Some(ERROR_SHARING_VIOLATION | ERROR_LOCK_VIOLATION))
}

fn is_transient_rename_error(windows: bool, e: &io::Error) -> bool {
    windows && (e.kind() == io::ErrorKind::PermissionDenied || is_windows_sharing_violation(windows, e))
}

/// Whether a refused replacement goes on to the fallbacks. `ResourceBusy` (EBUSY) is how a Samba
/// share opened from a Linux file manager can refuse to replace a file (#4931); it is never written in place.
fn should_fallback_replace(e: &io::Error) -> bool {
    matches!(e.kind(), io::ErrorKind::PermissionDenied | io::ErrorKind::AlreadyExists | io::ErrorKind::ResourceBusy)
        || is_windows_sharing_violation(cfg!(windows), e)
}

/// Whether the file at `path` is gone. For a moment the system can go on listing a file that a
/// network share has already deleted, so a listed file is opened too (#4931).
fn is_gone(path: &Path) -> bool {
    is_gone_with(path, || {
        let mut options = OpenOptions::new();
        options.read(true);
        // Never wait for a pipe, or follow a link, that took the file's place in between.
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::custom_flags(&mut options, libc::O_NOFOLLOW | libc::O_NONBLOCK);
        options.open(path).map(drop)
    })
}

fn is_gone_with(path: &Path, open: impl FnOnce() -> io::Result<()>) -> bool {
    let missing = |e: io::Error| e.kind() == io::ErrorKind::NotFound;
    match fs::symlink_metadata(path) {
        Ok(meta) => meta.is_file() && open().err().is_some_and(missing),
        Err(e) => missing(e),
    }
}

fn eligible_existing_regular_file(destination: &Path) -> bool {
    let Ok(meta) = fs::symlink_metadata(destination) else {
        return false;
    };
    if !meta.is_file() || meta.file_type().is_symlink() {
        return false;
    }
    !(cfg!(windows) && meta.permissions().readonly())
}

fn attach_cleanup_error(err: io::Error, context: &str) -> io::Error {
    io::Error::new(err.kind(), ErrorWithContext { source: err, context: context.to_string() })
}

fn attach_leftover_dir(err: io::Error, leftover_dir: Option<&Path>) -> io::Error {
    match leftover_dir {
        Some(dir) => attach_cleanup_error(err, &format!("removing temporary folder {} also failed", dir.display())),
        None => err,
    }
}

fn both_copies_left_error(err: io::Error, restore_err: io::Error, backup: &Path, temp: &Path) -> io::Error {
    io::Error::new(
        err.kind(),
        format!("{err}; restoring the previous file from {} also failed ({restore_err}); the new copy is at {}", backup.display(), temp.display()),
    )
}

fn pick_temp_path<T>(destination: &Path, kind: &str, exhausted: &str, mut try_path: impl FnMut(PathBuf) -> io::Result<Option<T>>) -> io::Result<T> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    for _ in 0..128 {
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = destination.with_file_name(format!(".wordcraft-save-{kind}{}-{id}.tmp", std::process::id()));
        if let Some(found) = try_path(path)? {
            return Ok(found);
        }
    }
    Err(io::Error::new(io::ErrorKind::AlreadyExists, exhausted))
}

fn create_private_dir_mode(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        let mut b = fs::DirBuilder::new();
        b.mode(0o700);
        b.create(path)
    }
    #[cfg(not(unix))]
    {
        fs::DirBuilder::new().create(path)
    }
}

fn open_private_file_rw(path: &Path, exclusive: bool) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true).write(true);
    if exclusive {
        options.create_new(true);
    } else {
        options.create(true).truncate(false);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct FileFingerprint {
    len: u64,
    modified: Option<std::time::SystemTime>,
    h1: u64,
    h2: u64,
}

impl FileFingerprint {
    fn encode(&self) -> String {
        match self.modified.and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()) {
            Some(d) => format!("{}:{:016x}:{:016x}:{}:{}", self.len, self.h1, self.h2, d.as_secs(), d.subsec_nanos()),
            None => format!("{}:{:016x}:{:016x}:none", self.len, self.h1, self.h2),
        }
    }

    fn decode(s: &str) -> Option<Self> {
        let mut parts = s.trim().split(':');
        let len = parts.next()?.parse().ok()?;
        let h1 = u64::from_str_radix(parts.next()?, 16).ok()?;
        let h2 = u64::from_str_radix(parts.next()?, 16).ok()?;
        let modified = match (parts.next()?, parts.next()) {
            ("none", None) => None,
            (secs_s, Some(nanos_s)) => {
                let secs: u64 = secs_s.parse().ok()?;
                let nanos: u32 = nanos_s.parse().ok()?;
                if nanos >= 1_000_000_000 {
                    return None;
                }
                Some(std::time::UNIX_EPOCH.checked_add(std::time::Duration::new(secs, nanos))?)
            }
            _ => return None,
        };
        if parts.next().is_some() {
            return None;
        }
        Some(Self { len, modified, h1, h2 })
    }
}

fn read_full_or_eof(file: &mut impl Read, buf: &mut [u8]) -> io::Result<usize> {
    let mut total = 0;
    while total < buf.len() {
        match file.read(&mut buf[total..]) {
            Ok(0) => break,
            Ok(n) => total += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(total)
}

fn fingerprint_open_file(file: &mut File) -> io::Result<FileFingerprint> {
    let meta = file.metadata()?;
    file.seek(io::SeekFrom::Start(0))?;
    fingerprint_reader(file, &meta)
}

fn fingerprint_reader(file: &mut impl Read, meta: &fs::Metadata) -> io::Result<FileFingerprint> {
    let mut h1: u64 = 0xcbf29ce484222325;
    let mut h2: u64 = 0x9e3779b97f4a7c15;
    let mut total: u64 = 0;
    let mut buf = [0u8; 16 * 1024];
    loop {
        let n = read_full_or_eof(file, &mut buf)?;
        if n == 0 {
            break;
        }
        total = total.saturating_add(n as u64);
        for &b in &buf[..n] {
            h1 ^= u64::from(b);
            h1 = h1.wrapping_mul(0x100000001b3);
            h2 = h2.wrapping_add(u64::from(b)).wrapping_mul(0x9e3779b97f4a7c15);
            h2 ^= h2 >> 30;
        }
    }
    Ok(FileFingerprint { len: total, modified: meta.modified().ok(), h1, h2 })
}

// Capture the retention marker before the exchange. Never treat a late write
// through a previously opened descriptor as a disposable, unchanged backup.
#[cfg(target_os = "linux")]
pub(super) fn confirmed_backup_marker(file: impl Read, meta: &fs::Metadata) -> io::Result<FileFingerprint> {
    let fp = fingerprint_reader(&mut file.take(meta.len() + 1), meta)?;
    if fp.len != meta.len() {
        return Err(io::Error::other("The confirmed output file changed"));
    }
    Ok(fp)
}

#[cfg(target_os = "linux")]
pub(super) fn retain_confirmed_backup(root: Option<&Path>, destination: &Path, file: &Path, sibling: &Path, marker: FileFingerprint) -> bool {
    // Without a store, report the path and keep the unlisted backup out of routine pruning.
    let (Some(root), Some(dir)) = (root, file.parent()) else { return false };
    let holder = BackupHolder { dir: dir.to_owned(), file: file.to_owned() };
    if !record_move_aside_backup(Some(root), destination, &holder, Some(marker)) {
        return false;
    }
    prune_retained_backup_dirs(destination, Some(sibling), &RealOps);
    true
}

fn fingerprint_file(path: &Path) -> io::Result<FileFingerprint> {
    let mut file = File::open(path)?;
    fingerprint_open_file(&mut file)
}

#[cfg(test)]
pub(crate) fn backup_file_fingerprint(path: &Path) -> io::Result<String> {
    fingerprint_file(path).map(|fp| fp.encode())
}

pub(crate) fn backup_open_file_fingerprint(file: &mut File) -> io::Result<String> {
    fingerprint_open_file(file).map(|fp| fp.encode())
}

trait SaveOps {
    fn rename(&self, from: &Path, to: &Path) -> io::Result<()>;
    fn create_dir(&self, path: &Path) -> io::Result<()>;
    fn remove_file(&self, path: &Path) -> io::Result<()>;
    fn remove_dir(&self, path: &Path) -> io::Result<()>;
    fn hard_link(&self, from: &Path, to: &Path) -> io::Result<()>;
    fn os_noreplace_rename(&self, from: &Path, to: &Path) -> Option<io::Result<()>> {
        #[cfg(any(target_vendor = "apple", target_os = "linux"))]
        {
            try_os_noreplace_rename(from, to)
        }
        #[cfg(not(any(target_vendor = "apple", target_os = "linux")))]
        {
            let _ = (from, to);
            None
        }
    }
    fn restore_no_replace(&self, from: &Path, to: &Path) -> io::Result<()>;
    fn write_new(&mut self, src_path: &Path, dst: &mut File) -> Result<(), WriteNewError> {
        default_write_new(src_path, dst)
    }
    fn write_new_bytes(&mut self, bytes: &[u8], dst: &mut File) -> Result<(), WriteNewError> {
        default_write_new_bytes(bytes, dst)
    }
    fn verify_after_close(&self) -> bool {
        true
    }
    fn is_network_volume(&self, path: &Path) -> bool {
        is_network_volume_real(path)
    }
    fn is_gone(&self, path: &Path) -> bool {
        is_gone(path)
    }
    fn rename_retry_delays_ms(&self) -> &'static [u64] {
        if cfg!(windows) { &[15, 30, 60] } else { &[] }
    }
    fn is_retryable_rename_error(&self, e: &io::Error) -> bool {
        is_transient_rename_error(cfg!(windows), e)
    }
}

struct RealOps;

impl SaveOps for RealOps {
    fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
        fs::rename(from, to)
    }

    fn create_dir(&self, path: &Path) -> io::Result<()> {
        create_private_dir_mode(path)
    }

    fn remove_file(&self, path: &Path) -> io::Result<()> {
        retry_on_windows_sharing(|| fs::remove_file(path))
    }

    fn remove_dir(&self, path: &Path) -> io::Result<()> {
        for _ in 0..10 {
            match retry_on_windows_sharing(|| fs::remove_dir(path)) {
                Err(e) if cfg!(windows) && e.kind() == io::ErrorKind::DirectoryNotEmpty => {
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                other => return other,
            }
        }
        fs::remove_dir(path)
    }

    fn hard_link(&self, from: &Path, to: &Path) -> io::Result<()> {
        fs::hard_link(from, to)
    }

    fn restore_no_replace(&self, from: &Path, to: &Path) -> io::Result<()> {
        no_replace_move_with(from, to, self)
    }
}

fn dest_key(destination: &Path) -> PathBuf {
    fs::canonicalize(destination).unwrap_or_else(|_| destination.to_path_buf())
}

#[cfg(unix)]
fn unix_dev_ino(meta: &fs::Metadata) -> (u64, u64) {
    use std::os::unix::fs::MetadataExt;
    (meta.dev(), meta.ino())
}

#[cfg(unix)]
fn same_unix_file(a: &fs::Metadata, b: &fs::Metadata) -> bool {
    unix_dev_ino(a) == unix_dev_ino(b)
}

#[cfg(windows)]
fn windows_file_id(path: &Path) -> Option<(u32, u64)> {
    use winsafe::co;
    let path_str = path.to_str()?;
    let (hfile, _) = winsafe::HFILE::CreateFile(
        path_str,
        co::GENERIC::default(),
        Some(co::FILE_SHARE::READ | co::FILE_SHARE::WRITE | co::FILE_SHARE::DELETE),
        None,
        co::DISPOSITION::OPEN_EXISTING,
        co::FILE_ATTRIBUTE::NORMAL,
        Some(co::FILE_FLAG::OPEN_REPARSE_POINT),
        None,
        None,
    )
    .ok()?;
    let info = hfile.GetFileInformationByHandle().ok()?;
    if info.dwFileAttributes.has(co::FILE_ATTRIBUTE::REPARSE_POINT) || info.dwFileAttributes.has(co::FILE_ATTRIBUTE::DIRECTORY) {
        return None;
    }
    let file_index = info.nFileIndex();
    (file_index != 0).then_some((info.dwVolumeSerialNumber, file_index))
}

fn confirm_leftover_temp_identity(record: &UndeletableInPlaceRecord) -> bool {
    let Ok(temp_meta) = fs::symlink_metadata(&record.leftover_temp) else {
        return false;
    };
    if !temp_meta.is_file() || temp_meta.file_type().is_symlink() {
        return false;
    }
    #[cfg(unix)]
    if unix_dev_ino(&temp_meta) != record.leftover_temp_dev_ino {
        return false;
    }
    #[cfg(windows)]
    if windows_file_id(&record.leftover_temp) != Some(record.leftover_temp_file_id) {
        return false;
    }
    fingerprint_file(&record.leftover_temp).is_ok_and(|fp| fp == record.leftover_temp_fingerprint)
}

#[cfg(test)]
fn should_reuse_undeletable_in_place(destination: &Path, ops: &impl SaveOps) -> bool {
    reusable_undeletable_in_place_record(destination, ops).is_some()
}

fn reusable_undeletable_in_place_record(destination: &Path, ops: &impl SaveOps) -> Option<UndeletableInPlaceRecord> {
    let key = dest_key(destination);
    let record = IN_PLACE_UNDELETABLE_DESTS.lock().ok().and_then(|paths| paths.iter().find(|r| r.path == key).cloned())?;
    let Ok(meta) = fs::symlink_metadata(destination) else {
        clear_undeletable_in_place_record(&record);
        return None;
    };
    if !meta.is_file() || meta.file_type().is_symlink() || meta.permissions().readonly() {
        clear_undeletable_in_place_record(&record);
        return None;
    }
    #[cfg(unix)]
    if unix_dev_ino(&meta) != record.dev_ino {
        clear_undeletable_in_place_record(&record);
        return None;
    }
    #[cfg(windows)]
    if windows_file_id(destination) != Some(record.file_id) {
        clear_undeletable_in_place_record(&record);
        return None;
    }
    if matches!(fs::symlink_metadata(&record.leftover_temp), Err(e) if e.kind() == io::ErrorKind::NotFound) {
        if let Some(dir) = &record.leftover_dir {
            let _ = cleanup_backup_dir(dir, ops);
        }
        clear_undeletable_in_place_record(&record);
        return None;
    }
    if !confirm_leftover_temp_identity(&record) {
        clear_undeletable_in_place_record(&record);
        return None;
    }
    match ops.remove_file(&record.leftover_temp) {
        Ok(()) => {
            if let Some(dir) = &record.leftover_dir {
                let _ = cleanup_backup_dir(dir, ops);
            }
            clear_undeletable_in_place_record(&record);
            None
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            if let Some(dir) = &record.leftover_dir {
                let _ = cleanup_backup_dir(dir, ops);
            }
            clear_undeletable_in_place_record(&record);
            None
        }
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => Some(record),
        Err(_) => {
            clear_undeletable_in_place_record(&record);
            None
        }
    }
}

fn opened_destination_matches_record(_dst: &File, destination: &Path, original_meta: &fs::Metadata, expected: &UndeletableInPlaceRecord) -> bool {
    #[cfg(unix)]
    if unix_dev_ino(original_meta) != expected.dev_ino {
        return false;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        let Ok(path_meta) = fs::symlink_metadata(destination) else {
            return false;
        };
        // `dst` holds `FILE_SHARE_READ` (excluding delete/rename), so `destination` cannot be
        // swapped away while `dst` is open; confirm handle metadata matches the path and verify
        // the file ID against `expected.file_id` before backing up or writing.
        if path_meta.file_type().is_symlink()
            || original_meta.creation_time() != path_meta.creation_time()
            || original_meta.file_size() != path_meta.file_size()
        {
            return false;
        }
        if windows_file_id(destination) != Some(expected.file_id) {
            return false;
        }
    }
    #[cfg(not(windows))]
    let _ = destination;
    #[cfg(not(any(unix, windows)))]
    let _ = (original_meta, expected);
    true
}

fn is_backup_dir_name(name: &std::ffi::OsStr) -> bool {
    name.to_str().is_some_and(|n| n.starts_with(".wordcraft-save-backup-dir-") && n.ends_with(".tmp"))
}

fn backup_dir_seq_key(path: &Path) -> Option<(u64, u64)> {
    let name = path.file_name()?.to_str()?;
    let inner = name.strip_prefix(".wordcraft-save-backup-dir-")?.strip_suffix(".tmp")?;
    let (pid, seq) = inner.rsplit_once('-')?;
    Some((pid.parse().ok()?, seq.parse().ok()?))
}

fn lock_backup_file_if_present(path: &Path) -> Result<Option<File>, ()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        let file = match OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(path) {
            Ok(f) => f,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(_) => return Ok(None),
        };
        match file.try_lock() {
            Ok(()) => Ok(Some(file)),
            Err(fs::TryLockError::WouldBlock) => Err(()),
            Err(fs::TryLockError::Error(_)) => Ok(None),
        }
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        Ok(None)
    }
}

fn revalidate_backup_file(path: &Path, guard: Option<&mut File>, expected: FileFingerprint) -> bool {
    let actual = match guard {
        Some(file) => fingerprint_open_file(file),
        None => fingerprint_file(path),
    };
    matches!(actual, Ok(fp) if fp == expected)
}

fn cleanup_backup_dir(dir: &Path, ops: &impl SaveOps) -> bool {
    cleanup_checked(dir, ops, None)
}

// A lock protects an inode, not its directory entry. Move the candidate
// aside without replacement and check what moved before deleting it.
#[cfg(target_os = "linux")]
fn retire_verified_backup(dir: &Path, guard: &mut File, fp: FileFingerprint) -> bool {
    use rustix::fs::{RenameFlags, renameat_with};
    use std::os::unix::fs::OpenOptionsExt;
    let Ok(parent) = OpenOptions::new().read(true).custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW).open(dir) else { return false };
    let Ok(nonce) = getrandom::u64() else { return false };
    let name = format!(".retiring-{nonce:016x}");
    let rename = |from: &str, to: &str| renameat_with(&parent, from, &parent, to, RenameFlags::NOREPLACE);
    if rename("backup.orig", &name).is_err() {
        return false;
    }
    let verified = fingerprint_open_file(guard).is_ok_and(|actual| actual == fp)
        && guard.metadata().is_ok_and(|meta| {
            use std::os::unix::fs::MetadataExt;
            rustix::fs::statat(&parent, name.as_str(), rustix::fs::AtFlags::SYMLINK_NOFOLLOW)
                .is_ok_and(|entry| entry.st_dev == meta.dev() && entry.st_ino == meta.ino())
        });
    // This only retires a superseded version. The advisory lock cannot
    // prevent a writer with an old descriptor changing it between the last
    // fingerprint check and unlink. Such late writes can lose their last name.
    if verified && rustix::fs::unlinkat(&parent, name.as_str(), rustix::fs::AtFlags::empty()).is_ok() {
        return true;
    }
    if rename(&name, "backup.orig").is_err() {
        log::warn!("Could not restore a changed backup. Kept it at {}", dir.join(name).display());
    }
    false
}

fn cleanup_checked(dir: &Path, ops: &impl SaveOps, expected: Option<FileFingerprint>) -> bool {
    let Some(name) = dir.file_name() else {
        return false;
    };
    if !is_backup_dir_name(name) {
        return false;
    }
    let Ok(meta) = fs::symlink_metadata(dir) else {
        return false;
    };
    if !meta.is_dir() || meta.file_type().is_symlink() {
        return false;
    }
    let Ok(mut lock_guard) = lock_backup_file_if_present(&dir.join("backup.orig")) else {
        return false;
    };
    // A writer can finish between the retention scan and deletion. Verify again
    // while holding the deletion lock and keep that lock through the unlink.
    if let Some(fp) = expected {
        #[cfg(unix)]
        if lock_guard.is_none() {
            return false;
        }
        #[cfg(target_os = "linux")]
        if !lock_guard.as_mut().is_some_and(|file| retire_verified_backup(dir, file, fp)) {
            return false;
        }
        #[cfg(not(target_os = "linux"))]
        if !revalidate_backup_file(&dir.join("backup.orig"), lock_guard.as_mut(), fp) {
            return false;
        }
    }
    for file_name in ["backup.orig", "probe-1", "probe-2", "committed"] {
        #[cfg(target_os = "linux")]
        if expected.is_some() && file_name == "backup.orig" {
            continue;
        }
        let file_path = dir.join(file_name);
        if let Err(e) = ops.remove_file(&file_path)
            && e.kind() != io::ErrorKind::NotFound
        {
            return false;
        }
    }
    drop(lock_guard);
    match ops.remove_dir(dir) {
        Ok(()) => true,
        Err(e) if e.kind() == io::ErrorKind::NotFound => true,
        Err(_) => false,
    }
}

// An apparently empty stage can become active while we prune. Never unlink
// backup.orig or its marker here. Removing a nonempty directory fails safely.
fn cleanup_orphan_probes(dir: &Path, ops: &impl SaveOps) {
    if !fs::symlink_metadata(dir).is_ok_and(|meta| meta.is_dir()) {
        return;
    }
    for probe in ["probe-1", "probe-2"] {
        let _ = ops.remove_file(&dir.join(probe));
    }
    let _ = ops.remove_dir(dir);
}

fn prune_retained_backup_dirs(destination: &Path, keep_dir: Option<&Path>, ops: &impl SaveOps) {
    let parent = match destination.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };
    let Ok(entries) = fs::read_dir(parent) else {
        return;
    };
    let now = std::time::SystemTime::now();
    let mut retained_with_orig = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !is_backup_dir_name(&entry.file_name()) || keep_dir.is_some_and(|k| k == path) {
            continue;
        }
        let Ok(dir_meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if !dir_meta.is_dir() || dir_meta.file_type().is_symlink() {
            continue;
        }
        let orig_path = path.join("backup.orig");
        match fs::symlink_metadata(&orig_path) {
            Ok(orig_meta) => {
                if !orig_meta.is_file() || orig_meta.file_type().is_symlink() {
                    continue;
                }
                let committed_path = path.join("committed");
                let Ok(committed_meta) = fs::symlink_metadata(&committed_path) else {
                    continue;
                };
                if !committed_meta.is_file() || committed_meta.file_type().is_symlink() {
                    continue;
                }
                let Some(expected_fp) = fs::read_to_string(&committed_path).ok().and_then(|s| FileFingerprint::decode(&s)) else {
                    continue;
                };
                let Ok(mut lock_guard) = lock_backup_file_if_present(&orig_path) else {
                    continue;
                };
                if !revalidate_backup_file(&orig_path, lock_guard.as_mut(), expected_fp) {
                    let _ = ops.remove_file(&committed_path);
                    continue;
                }
                drop(lock_guard);
                let activity_time = match (dir_meta.modified().ok(), orig_meta.modified().ok()) {
                    (Some(d), Some(f)) => d.max(f),
                    (Some(t), None) | (None, Some(t)) => t,
                    (None, None) => std::time::UNIX_EPOCH,
                };
                if now.duration_since(activity_time).is_ok_and(|age| age >= RETAINED_BACKUP_MAX_AGE) {
                    let _ = cleanup_checked(&path, ops, Some(expected_fp));
                } else {
                    retained_with_orig.push((activity_time, backup_dir_seq_key(&path), path, expected_fp));
                }
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                if dir_meta.modified().ok().and_then(|m| now.duration_since(m).ok()).is_some_and(|age| age >= RETAINED_PROBE_ORPHAN_MIN_AGE) {
                    cleanup_orphan_probes(&path, ops);
                }
            }
            Err(_) => {}
        }
    }
    retained_with_orig.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)).then_with(|| b.2.cmp(&a.2)));
    let keep_others = MAX_RETAINED_BACKUP_DIRS_PER_FOLDER.saturating_sub(usize::from(keep_dir.is_some()));
    for (_, _, dir, expected) in retained_with_orig.into_iter().skip(keep_others) {
        let _ = cleanup_checked(&dir, ops, Some(expected));
    }
}

fn record_undeletable_in_place_dest_with_dir(destination: &Path, leftover_temp: &Path, leftover_dir: Option<PathBuf>) {
    note_recovery_record_event();
    let Ok(meta) = fs::symlink_metadata(destination) else {
        return;
    };
    if !meta.is_file() || meta.file_type().is_symlink() {
        return;
    }
    let Ok(temp_meta) = fs::symlink_metadata(leftover_temp) else {
        return;
    };
    if !temp_meta.is_file() || temp_meta.file_type().is_symlink() {
        return;
    }
    let Ok(leftover_temp_fingerprint) = fingerprint_file(leftover_temp) else {
        return;
    };
    #[cfg(windows)]
    let Some(file_id) = windows_file_id(destination) else {
        return;
    };
    #[cfg(windows)]
    let Some(leftover_temp_file_id) = windows_file_id(leftover_temp) else {
        return;
    };
    let key = dest_key(destination);
    let record = UndeletableInPlaceRecord {
        path: key.clone(),
        leftover_temp: leftover_temp.to_path_buf(),
        leftover_dir,
        #[cfg(unix)]
        dev_ino: unix_dev_ino(&meta),
        #[cfg(unix)]
        leftover_temp_dev_ino: unix_dev_ino(&temp_meta),
        #[cfg(windows)]
        file_id,
        #[cfg(windows)]
        leftover_temp_file_id,
        leftover_temp_fingerprint,
    };
    if let Ok(mut paths) = IN_PLACE_UNDELETABLE_DESTS.lock() {
        paths.retain(|r| r.path != key);
        if paths.len() >= 64 {
            paths.remove(0);
        }
        paths.push(record);
    }
}

fn clear_undeletable_in_place_record(record: &UndeletableInPlaceRecord) {
    if let Ok(mut paths) = IN_PLACE_UNDELETABLE_DESTS.lock() {
        paths.retain(|r| !(r.path == record.path && r.leftover_temp == record.leftover_temp));
    }
}

fn clear_undeletable_in_place_dest(destination: &Path) {
    let key = dest_key(destination);
    if let Ok(mut paths) = IN_PLACE_UNDELETABLE_DESTS.lock() {
        paths.retain(|r| r.path != key);
    }
}

/// Checks whether `path` resides on a confirmed network volume so local disks are never written in
/// place (`docs/adr/0002-in-place-save-fallback.md`). Fails closed (`false`) when uncertain.
fn is_network_volume_real(path: &Path) -> bool {
    #[cfg(windows)]
    {
        is_windows_network_volume(path)
    }
    #[cfg(any(target_vendor = "apple", target_os = "linux", target_os = "freebsd", target_os = "openbsd", target_os = "dragonfly"))]
    {
        is_unix_network_volume(path)
    }
    #[cfg(not(any(windows, target_vendor = "apple", target_os = "linux", target_os = "freebsd", target_os = "openbsd", target_os = "dragonfly")))]
    {
        let _ = path;
        false
    }
}

#[cfg(any(windows, test))]
fn is_windows_network_path_str(p: &str) -> bool {
    let sep = |c: Option<&u8>| matches!(c, Some(b'\\' | b'/'));
    let b = p.as_bytes();
    let prefix = sep(b.first())
        && sep(b.get(3))
        && match (b.get(1), b.get(2)) {
            (Some(b'?'), Some(b'?')) => true,
            (c, Some(b'?' | b'.')) => sep(c),
            _ => false,
        };
    if prefix {
        return p.get(4..7).is_some_and(|s| s.eq_ignore_ascii_case("UNC")) && sep(b.get(7)) && b.get(8).is_some_and(|c| !sep(Some(c)));
    }
    sep(b.first()) && sep(b.get(1)) && b.get(2).is_some_and(|c| !matches!(c, b'?' | b'.' | b'\\' | b'/'))
}

#[cfg(windows)]
fn windows_drive_root(path: &Path) -> Option<String> {
    use std::path::{Component, Prefix};
    match path.components().next()? {
        Component::Prefix(prefix) => match prefix.kind() {
            Prefix::Disk(drive) | Prefix::VerbatimDisk(drive) => Some(format!("{}:\\", drive as char)),
            Prefix::Verbatim(name) => {
                let name = name.to_str()?;
                name.get(..7).is_some_and(|p| p.eq_ignore_ascii_case("Volume{")).then(|| format!(r"\\?\{name}\"))
            }
            _ => None,
        },
        _ => None,
    }
}

#[cfg(windows)]
fn is_windows_network_volume(path: &Path) -> bool {
    if is_windows_network_path_str(&path.to_string_lossy()) {
        return true;
    }
    let resolved = fs::canonicalize(path).or_else(|_| path.parent().map_or_else(|| Err(io::Error::other("no parent")), fs::canonicalize));
    let check_path = resolved.as_deref().unwrap_or(path);
    if is_windows_network_path_str(&check_path.to_string_lossy()) {
        return true;
    }
    let Some(root) = windows_drive_root(check_path) else {
        return false;
    };
    winsafe::GetDriveType(Some(&root)) == winsafe::co::DRIVE::REMOTE
}

#[cfg(any(target_vendor = "apple", target_os = "linux", target_os = "freebsd", target_os = "openbsd", target_os = "dragonfly"))]
fn open_volume_probe(path: &Path) -> Option<File> {
    use std::os::unix::fs::OpenOptionsExt;
    let try_open = |p: &Path| OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(p);
    try_open(path).ok().or_else(|| path.parent().and_then(|parent| try_open(parent).ok()))
}

#[cfg(target_os = "linux")]
fn is_unix_network_volume(path: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    const NFS_SUPER_MAGIC: u64 = 0x6969;
    const SMB_SUPER_MAGIC: u64 = 0x517b;
    const SMB2_SUPER_MAGIC: u64 = 0xfe53_4d42;
    const CIFS_SUPER_MAGIC: u64 = 0xff53_4d42;
    const V9FS_MAGIC: u64 = 0x0102_1997;
    const AFS_SUPER_MAGIC: u64 = 0x5346_414f;
    const CEPH_SUPER_MAGIC: u64 = 0x00c3_6400;
    const NCP_SUPER_MAGIC: u64 = 0x564c;
    const FUSE_SUPER_MAGIC: u64 = 0x6573_5546;

    let Some(file) = open_volume_probe(path) else {
        return false;
    };
    let Ok(stat) = rustix::fs::fstatfs(&file) else {
        return false;
    };
    let fs_type = stat.f_type as u32 as u64;
    if matches!(
        fs_type,
        NFS_SUPER_MAGIC | SMB_SUPER_MAGIC | SMB2_SUPER_MAGIC | CIFS_SUPER_MAGIC | V9FS_MAGIC | AFS_SUPER_MAGIC | CEPH_SUPER_MAGIC | NCP_SUPER_MAGIC
    ) {
        return true;
    }
    if fs_type == FUSE_SUPER_MAGIC
        && let Ok(meta) = file.metadata()
        && let Ok(mountinfo) = fs::read_to_string("/proc/self/mountinfo")
    {
        let dev = meta.dev();
        let major = ((dev >> 8) & 0xfff) | ((dev >> 32) & !0xfff);
        let minor = (dev & 0xff) | ((dev >> 12) & !0xff);
        return is_linux_network_fuse_mount(major, minor, &mountinfo);
    }
    false
}

#[cfg(any(target_os = "linux", test))]
fn is_linux_network_fuse_mount(dev_major: u64, dev_minor: u64, mountinfo: &str) -> bool {
    const NETWORK_FS_TYPES: &[&str] = &[
        "cifs",
        "smb3",
        "smbfs",
        "nfs",
        "nfs4",
        "9p",
        "davfs",
        "fuse.gvfsd-fuse",
        "fuse.kio-fuse",
        "fuse.sshfs",
        "fuse.davfs",
        "fuse.curlftpfs",
        "fuse.smbnetfs",
        "fuse.s3fs",
        "fuse.gcsfuse",
        "fuse.fuse-smb",
        "fuse.rclone",
    ];
    let target_dev = format!("{dev_major}:{dev_minor}");
    mountinfo.lines().any(|line| {
        let mut fields = line.split_whitespace();
        let Some(_id) = fields.next() else { return false };
        let Some(_parent) = fields.next() else { return false };
        let Some(dev) = fields.next() else { return false };
        if dev != target_dev {
            return false;
        }
        let Some((_, after)) = line.split_once(" - ") else { return false };
        let Some(fstype) = after.split_whitespace().next() else { return false };
        NETWORK_FS_TYPES.contains(&fstype)
    })
}

#[cfg(any(target_vendor = "apple", target_os = "freebsd", target_os = "openbsd", target_os = "dragonfly"))]
fn is_unix_network_volume(path: &Path) -> bool {
    let Some(file) = open_volume_probe(path) else {
        return false;
    };
    let Ok(stat) = rustix::fs::fstatfs(&file) else {
        return false;
    };
    (stat.f_flags as u64 & libc::MNT_LOCAL as u64) == 0
}

#[cfg(unix)]
fn sync_dir(path: &Path) -> io::Result<()> {
    File::open(path)?.sync_all()
}

#[cfg(not(unix))]
fn sync_dir(_path: &Path) -> io::Result<()> {
    Ok(())
}

#[cfg(unix)]
fn verify_unix_private_dir(record_dir: &Path, parent: &Path) -> io::Result<()> {
    use std::os::unix::fs::MetadataExt;
    let rec_meta = fs::symlink_metadata(record_dir)?;
    if !rec_meta.is_dir() || rec_meta.file_type().is_symlink() || (rec_meta.mode() & 0o077) != 0 {
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, "private backup folder has unsafe permissions"));
    }
    let p_meta = fs::symlink_metadata(parent)?;
    if !p_meta.is_dir() || p_meta.file_type().is_symlink() || p_meta.uid() != rec_meta.uid() || (p_meta.mode() & 0o077) != 0 {
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, "recovery backup parent folder has unsafe permissions"));
    }
    Ok(())
}

fn persistent_recovery_root() -> Option<PathBuf> {
    persistent_recovery_root_with(|k| std::env::var_os(k))
}

fn persistent_recovery_root_with(mut env: impl FnMut(&str) -> Option<std::ffi::OsString>) -> Option<PathBuf> {
    let non_empty_abs = |val: Option<std::ffi::OsString>| {
        let p = PathBuf::from(val?);
        (!p.as_os_str().is_empty() && p.is_absolute()).then_some(p)
    };
    if let Some(profile) = non_empty_abs(env("WORDCRAFT_PROFILE_DIR")) {
        return Some(profile.join("recovery"));
    }
    if cfg!(target_os = "macos") {
        return non_empty_abs(env("HOME")).map(|h| h.join("Library/Application Support/WordCraft/recovery"));
    }
    if cfg!(windows) {
        return non_empty_abs(env("APPDATA"))
            .or_else(|| non_empty_abs(env("LOCALAPPDATA")))
            .or_else(|| non_empty_abs(env("USERPROFILE")).map(|p| p.join("AppData").join("Local")))
            .map(|r| r.join("WordCraft").join("recovery"));
    }
    non_empty_abs(env("XDG_CONFIG_HOME"))
        .or_else(|| non_empty_abs(env("HOME")).map(|h| h.join(".config")))
        .map(|c| c.join("wordcraft").join("recovery"))
}

fn ensure_private_dir_tree(path: &Path) -> io::Result<()> {
    if !path.exists() {
        fs::DirBuilder::new().recursive(true).create(path)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
        }
    }
    if fs::symlink_metadata(path)?.file_type().is_symlink() {
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, "recovery backup folder is a symlink"));
    }
    Ok(())
}

fn resolve_private_backup_base(recovery_root: Option<&Path>) -> io::Result<PathBuf> {
    let owned_root;
    let root = match recovery_root {
        Some(r) => r,
        None => {
            owned_root = persistent_recovery_root()
                .ok_or_else(|| io::Error::new(io::ErrorKind::PermissionDenied, "cannot determine a persistent per-user backup folder"))?;
            &owned_root
        }
    };
    ensure_private_dir_tree(root)?;
    let base = in_place_dir(root);
    if !base.exists() {
        match create_private_dir_mode(&base) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
    }
    if fs::symlink_metadata(&base)?.file_type().is_symlink() {
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, "in-place backup folder is a symlink"));
    }
    Ok(base)
}

fn create_exclusive_backup_dir(base: &Path) -> io::Result<(String, PathBuf)> {
    for _ in 0..128 {
        let id = new_record_id().map_err(io::Error::other)?;
        let dir = base.join(&id);
        match create_private_dir_mode(&dir) {
            Ok(()) => return Ok((id, dir)),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(io::Error::new(io::ErrorKind::AlreadyExists, "could not create private backup folder"))
}

struct PrivateBackup {
    record_dir: PathBuf,
    backup_path: PathBuf,
    manifest_path: PathBuf,
    staged_path: PathBuf,
    lock_path: PathBuf,
    owner_lock: Option<File>,
}

impl PrivateBackup {
    fn create_from(dst: &mut File, destination: &Path, recovery_root: Option<&Path>) -> io::Result<Self> {
        let base = resolve_private_backup_base(recovery_root)?;
        let dst_len = dst.metadata()?.len();
        if dst_len > MAX_IN_PLACE_BACKUP_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("existing file exceeds {} MiB in-place recovery limit", MAX_IN_PLACE_BACKUP_BYTES >> 20),
            ));
        }
        let mut reg_lock = Some(lock_in_place_registration(&base)?);
        let (id, record_dir) = create_exclusive_backup_dir(&base)?;
        let result = (|| -> io::Result<Self> {
            #[cfg(unix)]
            verify_unix_private_dir(&record_dir, &base)?;
            let lock_path = record_dir.join("owner.lock");
            let owner_lock = open_private_file_rw(&lock_path, true)?;
            owner_lock.try_lock().map_err(|e| io::Error::other(format!("cannot lock in-place backup: {e}")))?;
            drop(reg_lock.take());

            let backup_path = record_dir.join("backup.bin");
            let mut backup_file = open_private_file_rw(&backup_path, true)?;
            dst.seek(io::SeekFrom::Start(0))?;
            let copied = io::copy(&mut io::Read::take(&mut *dst, MAX_IN_PLACE_BACKUP_BYTES + 1), &mut backup_file)?;
            if copied > MAX_IN_PLACE_BACKUP_BYTES {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("existing file exceeds {} MiB in-place recovery limit", MAX_IN_PLACE_BACKUP_BYTES >> 20),
                ));
            }
            backup_file.flush()?;
            sync_file(&backup_file)?;
            drop(backup_file);

            let manifest_path = record_dir.join("manifest.json");
            let name = destination.file_name().map_or_else(|| destination.to_string_lossy().into_owned(), |n| n.to_string_lossy().into_owned());
            let canonical_dest = fs::canonicalize(destination).unwrap_or_else(|_| destination.to_path_buf());
            let manifest = InPlaceBackupManifest {
                version: 1,
                id,
                destination: canonical_dest,
                name,
                saved_at: crate::cmd::now_iso(),
                external_backup: None,
                expires_at_unix_secs: None,
                routine_retention: false,
                backup_fingerprint: None,
            };
            // Temp file, fsync, rename (also syncs the folder): a crash never leaves a torn manifest.
            write_in_place_manifest(&record_dir, &manifest)?;

            let staged_path = record_dir.join("staged.bin");
            Ok(Self { record_dir: record_dir.clone(), backup_path, manifest_path, staged_path, lock_path, owner_lock: Some(owner_lock) })
        })();
        if result.is_err() {
            let _ = fs::remove_dir_all(&record_dir);
        } else {
            note_recovery_record_event();
        }
        result
    }

    fn persist_staged_bytes(&self, bytes: &[u8]) -> io::Result<PathBuf> {
        let mut file = open_private_file_rw(&self.staged_path, true)?;
        file.write_all(bytes)?;
        file.flush()?;
        sync_file(&file)?;
        drop(file);
        let _ = sync_dir(&self.record_dir);
        Ok(self.staged_path.clone())
    }

    fn cleanup(mut self, ops: &impl SaveOps) -> io::Result<()> {
        // The manifest goes first. If it cannot be deleted, move it out of the way (the record folder is
        // local, so plain `fs::rename`, not the destination's ops) as a pending
        // temp manifest (`manifest-<id>.tmp`) so the next recovery scan sweeps the record instead
        // of listing a finished save as interrupted. If that fails too, keep the whole record
        // intact (backup included) and report the error.
        let mut first_err: Option<io::Error> = None;
        if self.manifest_path.exists()
            && let Err(e) = ops.remove_file(&self.manifest_path)
        {
            let id = self.record_dir.file_name().and_then(|n| n.to_str()).unwrap_or_default();
            let pending = self.record_dir.join(format!("manifest-{id}.tmp"));
            if fs::rename(&self.manifest_path, &pending).is_err() {
                return Err(e);
            }
            first_err = Some(e);
        }
        for p in [&self.backup_path, &self.staged_path] {
            if p.exists()
                && let Err(e) = ops.remove_file(p)
            {
                first_err.get_or_insert(e);
            }
        }
        drop(self.owner_lock.take());
        if self.lock_path.exists()
            && let Err(e) = ops.remove_file(&self.lock_path)
        {
            first_err.get_or_insert(e);
        }
        match ops.remove_dir(&self.record_dir) {
            Ok(()) => first_err.map_or(Ok(()), Err),
            Err(e) => Err(first_err.unwrap_or(e)),
        }
    }

    fn preserve_for_recovery(mut self) -> PathBuf {
        drop(self.owner_lock.take());
        self.backup_path
    }
}

fn register_retained_move_aside_backup(
    recovery_root: Option<&Path>,
    destination: &Path,
    backup_file: &Path,
    routine_retention: bool,
    backup_fingerprint: Option<String>,
    ttl: std::time::Duration,
) -> bool {
    let Some(recovery_root) = recovery_root else {
        return true;
    };
    let res = (|| -> io::Result<()> {
        let base = resolve_private_backup_base(Some(recovery_root))?;
        let mut reg_lock = Some(lock_in_place_registration(&base)?);
        let (id, record_dir) = create_exclusive_backup_dir(&base)?;
        let result = (|| -> io::Result<()> {
            #[cfg(unix)]
            verify_unix_private_dir(&record_dir, &base)?;
            let lock_path = record_dir.join("owner.lock");
            let owner_lock = open_private_file_rw(&lock_path, true)?;
            owner_lock.try_lock().map_err(|e| io::Error::other(format!("cannot lock backup registration: {e}")))?;
            drop(reg_lock.take());

            let name = destination.file_name().map_or_else(|| destination.to_string_lossy().into_owned(), |n| n.to_string_lossy().into_owned());
            let canonical_dest = fs::canonicalize(destination).unwrap_or_else(|_| destination.to_path_buf());
            let canonical_backup = fs::canonicalize(backup_file).unwrap_or_else(|_| backup_file.to_path_buf());
            let now_secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
            let manifest = InPlaceBackupManifest {
                version: 1,
                id,
                destination: canonical_dest,
                name,
                saved_at: crate::cmd::now_iso(),
                external_backup: Some(canonical_backup),
                expires_at_unix_secs: Some(now_secs.saturating_add(ttl.as_secs())),
                routine_retention,
                backup_fingerprint,
            };
            // Temp file, fsync, rename (also syncs the folder): a crash never leaves a torn manifest.
            write_in_place_manifest(&record_dir, &manifest)?;
            let _ = sync_dir(&base);
            drop(owner_lock);
            Ok(())
        })();
        if result.is_err() {
            let _ = fs::remove_dir_all(&record_dir);
        }
        result
    })();
    if res.is_ok() {
        note_recovery_record_event();
    }
    if let Err(e) = &res {
        log::warn!(
            "saved to {}, and retained backup at {}, but registering it with recovery failed ({e})",
            destination.display(),
            backup_file.display()
        );
    }
    res.is_ok()
}

fn retain_move_aside_backup(
    recovery_root: Option<&Path>,
    destination: &Path,
    holder: &BackupHolder,
    verified_fp: Option<FileFingerprint>,
    ops: &impl SaveOps,
) {
    record_move_aside_backup(recovery_root, destination, holder, verified_fp);
    prune_retained_backup_dirs(destination, Some(&holder.dir), ops);
}

fn record_move_aside_backup(recovery_root: Option<&Path>, destination: &Path, holder: &BackupHolder, verified_fp: Option<FileFingerprint>) -> bool {
    let routine_retention = verified_fp.is_some();
    let encoded_fp = verified_fp.map(|fp| fp.encode());
    // An undiscoverable backup must never become eligible for routine pruning.
    if !register_retained_move_aside_backup(recovery_root, destination, holder.path(), routine_retention, encoded_fp.clone(), RETAINED_BACKUP_MAX_AGE)
    {
        return false;
    }
    if let Some(fp_str) = &encoded_fp
        && let Ok(mut marker) = OpenOptions::new().write(true).create_new(true).open(holder.dir.join("committed"))
    {
        let _ = marker.write_all(fp_str.as_bytes());
    }
    true
}

enum WriteNewError {
    /// Partial or failed I/O while writing the new bytes: restore the pre-save backup, unless the
    /// destination holds something this write cannot have left.
    Io(io::Error),
    /// Post-write content validation detected concurrent modification by another writer:
    /// do not restore over the external bytes; preserve destination, backup, and staged copy.
    ConcurrentChange(io::Error),
}

impl WriteNewError {
    fn into_io(self) -> io::Error {
        match self {
            Self::Io(e) | Self::ConcurrentChange(e) => e,
        }
    }
}

fn copy_and_sync(src: &mut File, dst: &mut File) -> io::Result<()> {
    let written = io::copy(src, dst)?;
    dst.set_len(written)?;
    sync_file(dst)
}

fn streams_equal(a: &mut File, b: &mut File) -> Result<(), WriteNewError> {
    a.seek(io::SeekFrom::Start(0)).map_err(WriteNewError::Io)?;
    b.seek(io::SeekFrom::Start(0)).map_err(WriteNewError::Io)?;
    let mut buf_a = [0u8; 16 * 1024];
    let mut buf_b = [0u8; 16 * 1024];
    loop {
        let na = read_full_or_eof(a, &mut buf_a).map_err(WriteNewError::Io)?;
        let nb = read_full_or_eof(b, &mut buf_b).map_err(WriteNewError::Io)?;
        if na != nb || buf_a[..na] != buf_b[..nb] {
            return Err(WriteNewError::ConcurrentChange(io::Error::other("destination was modified concurrently during save")));
        }
        if na == 0 {
            return Ok(());
        }
    }
}

fn file_equals_bytes(file: &mut File, expected: &[u8]) -> Result<(), WriteNewError> {
    file.seek(io::SeekFrom::Start(0)).map_err(WriteNewError::Io)?;
    let mut buf = [0u8; 16 * 1024];
    let mut offset = 0;
    loop {
        let n = read_full_or_eof(file, &mut buf).map_err(WriteNewError::Io)?;
        if n == 0 {
            if offset != expected.len() {
                return Err(WriteNewError::ConcurrentChange(io::Error::other("destination was modified concurrently during save")));
            }
            return Ok(());
        }
        let end = offset.saturating_add(n);
        if end > expected.len() || buf[..n] != expected[offset..end] {
            return Err(WriteNewError::ConcurrentChange(io::Error::other("destination was modified concurrently during save")));
        }
        offset = end;
    }
}

fn default_write_new(src_path: &Path, dst: &mut File) -> Result<(), WriteNewError> {
    let mut src = File::open(src_path).map_err(WriteNewError::Io)?;
    copy_and_sync(&mut src, dst).map_err(WriteNewError::Io)?;
    streams_equal(&mut src, dst)
}

fn default_write_new_bytes(bytes: &[u8], dst: &mut File) -> Result<(), WriteNewError> {
    dst.write_all(bytes).map_err(WriteNewError::Io)?;
    dst.set_len(bytes.len() as u64).map_err(WriteNewError::Io)?;
    sync_file(dst).map_err(WriteNewError::Io)?;
    file_equals_bytes(dst, bytes)
}

#[cfg(unix)]
fn try_lock_bounded(file: &File, delays_ms: &[u64]) -> io::Result<()> {
    let mut delays = delays_ms.iter().copied();
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(()),
            Err(fs::TryLockError::WouldBlock) => match delays.next() {
                Some(ms) => {
                    if ms > 0 {
                        std::thread::sleep(std::time::Duration::from_millis(ms));
                    }
                }
                None => return Err(io::Error::from(io::ErrorKind::WouldBlock)),
            },
            Err(fs::TryLockError::Error(e)) => return Err(e),
        }
    }
}

fn open_protected_destination_handle(destination: &Path) -> io::Result<(File, fs::Metadata)> {
    if !eligible_existing_regular_file(destination) {
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, "destination is not a writable regular file"));
    }
    let pre_meta = fs::symlink_metadata(destination)?;
    if pre_meta.permissions().readonly() {
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, "file is read-only"));
    }
    let mut options = OpenOptions::new();
    options.read(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_SHARE_READ: u32 = 1;
        // Exclude concurrent writers and deleters/renamers for the backup-write-restore cycle.
        options.share_mode(FILE_SHARE_READ);
    }
    let file = options.open(destination)?;
    #[cfg(unix)]
    try_lock_bounded(&file, &[15, 30, 60, 120])?;
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "destination is not a regular file"));
    }
    #[cfg(unix)]
    {
        let path_meta = fs::symlink_metadata(destination)?;
        if !same_unix_file(&meta, &path_meta) {
            return Err(io::Error::other("destination was replaced while acquiring lock"));
        }
    }
    #[cfg(windows)]
    {
        let path_meta = fs::symlink_metadata(destination)?;
        if !path_meta.is_file() || path_meta.file_type().is_symlink() || path_meta.permissions().readonly() {
            return Err(io::Error::new(io::ErrorKind::PermissionDenied, "destination is not a writable regular file"));
        }
    }
    if meta.permissions().readonly() {
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, "file is read-only"));
    }
    Ok((file, meta))
}

fn open_protected_destination(
    destination: &Path,
    check: &mut impl FnMut(Option<SaveFile<'_>>) -> io::Result<()>,
) -> io::Result<(File, fs::Metadata)> {
    let (file, meta) = open_protected_destination_handle(destination)?;
    check(Some(SaveFile { meta: &meta, handle: Some(&file), moved: false }))?;
    Ok((file, meta))
}

/// Refuses unless `dst` can be the result of our interrupted write of `new` over `old`: the Unix
/// lock is only advisory, so another program may have written the file since the backup. Each byte
/// is matched on its own because a network client can drop some of the written pages; past the end
/// of `old` a dropped page reads as zeros. The length changes only by writing past the old end or by
/// the final `set_len`, so a shrinking save never leaves a length between the two.
fn check_interrupted_write(dst: &mut File, old: &mut File, new: &mut impl Read) -> io::Result<()> {
    let modified = || io::Error::other("another program changed the file during the save, so it was left as it is");
    dst.seek(io::SeekFrom::Start(0))?;
    let (mut dst_buf, mut old_buf, mut new_buf) = ([0u8; 16 * 1024], [0u8; 16 * 1024], [0u8; 16 * 1024]);
    let (mut dst_len, mut old_len, mut new_len) = (0, 0, 0);
    loop {
        let d = read_full_or_eof(dst, &mut dst_buf)?;
        let o = read_full_or_eof(old, &mut old_buf)?;
        let n = read_full_or_eof(new, &mut new_buf)?;
        if d == 0 && o == 0 && n == 0 {
            break;
        }
        if dst_buf[..d].iter().enumerate().any(|(i, b)| old_buf[..o].get(i).unwrap_or(&0) != b && new_buf[..n].get(i) != Some(b)) {
            return Err(modified());
        }
        (dst_len, old_len, new_len) = (dst_len + d, old_len + o, new_len + n);
    }
    if !(dst_len == old_len || dst_len == new_len || (old_len..new_len).contains(&dst_len)) {
        return Err(modified());
    }
    Ok(())
}

fn restore_destination_from_backup(
    dst: &mut File,
    backup: &PrivateBackup,
    destination: &Path,
    original_modified: Option<std::time::SystemTime>,
    new: &mut impl Read,
) -> io::Result<()> {
    let mut bak = File::open(&backup.backup_path)?;
    check_interrupted_write(dst, &mut bak, new)?;
    bak.seek(io::SeekFrom::Start(0))?;
    dst.seek(io::SeekFrom::Start(0))?;
    copy_and_sync(&mut bak, dst)?;
    if let Some(modified) = original_modified
        && let Err(e) = dst.set_modified(modified)
    {
        log::warn!("restored {}, but preserving its modification time failed ({e})", destination.display());
    }
    #[cfg(unix)]
    {
        let dst_meta = dst.metadata()?;
        let path_meta = fs::symlink_metadata(destination)?;
        if !same_unix_file(&dst_meta, &path_meta) {
            return Err(io::Error::other("destination was replaced during restore"));
        }
    }
    streams_equal(&mut bak, dst).map_err(WriteNewError::into_io)?;
    Ok(())
}

fn capture_protected_stamp(
    dst: File,
    destination: &Path,
    verify_after_close: bool,
    verify_content: impl FnOnce(&mut File) -> io::Result<()>,
) -> io::Result<DocumentFile> {
    #[cfg(not(windows))]
    {
        let mut dst = dst;
        let meta = dst.metadata()?;
        if verify_after_close {
            verify_content(&mut dst)?;
        }
        let path_meta = fs::symlink_metadata(destination)?;
        if !same_unix_file(&meta, &path_meta) {
            return Err(io::Error::other("destination was replaced during in-place save"));
        }
        #[cfg(unix)]
        {
            dst.unlock()?;
            // A writer ignoring the lock may have edited an already verified
            // block. Never credit its later stamp to our save.
            Ok(DocumentFile::held(dst, &meta))
        }
        #[cfg(not(unix))]
        DocumentFile::written(dst, destination)
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_SHARE_READ: u32 = 1;
        const FILE_SHARE_WRITE: u32 = 2;
        // Pin the exact saved file against deletion/replacement across drop(dst) so Windows can
        // settle the last-write time without reopening an unprotected path.
        let mut guard = OpenOptions::new().read(true).share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE).open(destination)?;
        drop(dst);
        // Re-exclude external writers while verifying content and reading the settled metadata.
        let _write_lock = OpenOptions::new().read(true).share_mode(FILE_SHARE_READ).open(destination)?;
        if verify_after_close {
            verify_content(&mut guard)?;
        }
        DocumentFile::written(guard, destination)
    }
}

fn checked_bytes_stamp(file: File, path: &Path, bytes: &[u8], verify: bool) -> io::Result<DocumentFile> {
    capture_protected_stamp(file, path, verify, |guard| file_equals_bytes(guard, bytes).map_err(WriteNewError::into_io))
}

enum InPlaceBytesError {
    OpenFailed,
    Other(io::Error),
}

fn overwrite_in_place_from_bytes(
    destination: &Path,
    bytes: &[u8],
    save: SavePolicy<'_>,
    expected: &UndeletableInPlaceRecord,
    check: &mut impl FnMut(Option<SaveFile<'_>>) -> io::Result<()>,
    ops: &mut impl SaveOps,
) -> Result<DocumentFile, InPlaceBytesError> {
    if save.conditional && cfg!(not(windows)) {
        return Err(InPlaceBytesError::OpenFailed);
    }
    let (mut dst, original_meta) = match open_protected_destination_handle(destination) {
        Ok(pair) => pair,
        Err(e) if is_windows_sharing_violation(cfg!(windows), &e) => return Err(InPlaceBytesError::Other(e)),
        Err(_) => return Err(InPlaceBytesError::OpenFailed),
    };
    if !opened_destination_matches_record(&dst, destination, &original_meta, expected) {
        drop(dst);
        return Err(InPlaceBytesError::OpenFailed);
    }
    check(Some(SaveFile { meta: &original_meta, handle: Some(&dst), moved: false })).map_err(InPlaceBytesError::Other)?;
    let original_modified = original_meta.modified().ok();
    let backup = PrivateBackup::create_from(&mut dst, destination, save.recovery_root).map_err(InPlaceBytesError::Other)?;
    match dst.seek(io::SeekFrom::Start(0)).map_err(WriteNewError::Io).and_then(|_| ops.write_new_bytes(bytes, &mut dst)) {
        Ok(()) => {}
        Err(WriteNewError::Io(write_err)) => {
            let restore = restore_destination_from_backup(&mut dst, &backup, destination, original_modified, &mut &bytes[..]);
            drop(dst);
            return match restore {
                Ok(()) => Err(InPlaceBytesError::Other(match backup.cleanup(ops) {
                    Ok(()) => write_err,
                    Err(bak_err) => attach_cleanup_error(write_err, &format!("removing private backup also failed ({bak_err})")),
                })),
                Err(restore_err) => {
                    let staged = backup.persist_staged_bytes(bytes);
                    let kept_backup = backup.preserve_for_recovery();
                    Err(InPlaceBytesError::Other(match staged {
                        Ok(staged_path) => both_copies_left_error(write_err, restore_err, &kept_backup, &staged_path),
                        Err(stage_err) => io::Error::new(
                            write_err.kind(),
                            format!(
                                "{write_err}; restoring the previous file from {} also failed ({restore_err}); saving the new copy also failed ({stage_err})",
                                kept_backup.display()
                            ),
                        ),
                    }))
                }
            };
        }
        Err(WriteNewError::ConcurrentChange(conflict_err)) => {
            drop(dst);
            let staged = backup.persist_staged_bytes(bytes);
            let kept_backup = backup.preserve_for_recovery();
            return Err(InPlaceBytesError::Other(match staged {
                Ok(staged_path) => io::Error::new(
                    conflict_err.kind(),
                    format!(
                        "{conflict_err}; {} was left as written, the previous copy was kept at {}, and the new copy is at {}",
                        destination.display(),
                        kept_backup.display(),
                        staged_path.display()
                    ),
                ),
                Err(stage_err) => io::Error::new(
                    conflict_err.kind(),
                    format!(
                        "{conflict_err}; {} was left as written, the previous copy was kept at {}, and saving the new copy failed ({stage_err})",
                        destination.display(),
                        kept_backup.display()
                    ),
                ),
            }));
        }
    }
    let meta = match checked_bytes_stamp(dst, destination, bytes, ops.verify_after_close()) {
        Ok(meta) => meta,
        Err(stamp_err) => {
            let staged = backup.persist_staged_bytes(bytes);
            let kept_backup = backup.preserve_for_recovery();
            return Err(InPlaceBytesError::Other(match staged {
                Ok(staged_path) => io::Error::new(
                    stamp_err.kind(),
                    format!("{stamp_err}; the previous copy was kept at {} and the new copy is at {}", kept_backup.display(), staged_path.display()),
                ),
                Err(stage_err) => io::Error::new(
                    stamp_err.kind(),
                    format!("{stamp_err}; the previous copy was kept at {}, and saving the new copy failed ({stage_err})", kept_backup.display()),
                ),
            }));
        }
    };
    if let Err(b) = backup.cleanup(ops) {
        log::warn!("saved to {}, but removing private backup failed ({b})", destination.display());
    }
    Ok(meta)
}

fn retry_on_windows_sharing(mut op: impl FnMut() -> io::Result<()>) -> io::Result<()> {
    let delays_ms: &[u64] = if cfg!(windows) { &[15, 30, 60] } else { &[] };
    let mut delays = delays_ms.iter().copied();
    loop {
        match op() {
            Ok(()) => return Ok(()),
            Err(e) if is_windows_sharing_violation(cfg!(windows), &e) => match delays.next() {
                Some(ms) => std::thread::sleep(std::time::Duration::from_millis(ms)),
                None => return Err(e),
            },
            Err(e) => return Err(e),
        }
    }
}

fn no_replace_move_with(from: &Path, to: &Path, ops: &impl SaveOps) -> io::Result<()> {
    if let Some(res) = ops.os_noreplace_rename(from, to) {
        return res;
    }
    match ops.hard_link(from, to) {
        Ok(()) => {
            // The destination now points to the installed file; a cleanup failure on the source
            // must not roll back or report the install as failed.
            if let Err(rm_err) = ops.remove_file(from) {
                log::warn!("moved {} to {} via hard link, but removing the source failed ({rm_err})", from.display(), to.display());
            }
            Ok(())
        }
        Err(e) => Err(e),
    }
}

#[cfg(any(target_vendor = "apple", target_os = "linux"))]
fn try_os_noreplace_rename(from: &Path, to: &Path) -> Option<io::Result<()>> {
    use rustix::fs::{CWD, RenameFlags, renameat_with};
    use rustix::io::Errno;
    match renameat_with(CWD, from, CWD, to, RenameFlags::NOREPLACE) {
        Ok(()) => Some(Ok(())),
        Err(Errno::EXIST) => Some(Err(io::Error::from(io::ErrorKind::AlreadyExists))),
        #[cfg(target_vendor = "apple")]
        Err(Errno::NOSYS | Errno::INVAL | Errno::NOTSUP | Errno::OPNOTSUPP) => None,
        #[cfg(target_os = "linux")]
        Err(Errno::NOSYS | Errno::INVAL | Errno::OPNOTSUPP) => None,
        Err(e) => Some(Err(io::Error::from(e))),
    }
}

fn retry_no_replace_move(from: &Path, to: &Path, ops: &impl SaveOps) -> io::Result<()> {
    let mut delays = ops.rename_retry_delays_ms().iter().copied();
    loop {
        match ops.restore_no_replace(from, to) {
            Ok(()) => return Ok(()),
            Err(e) if ops.is_retryable_rename_error(&e) => match delays.next() {
                Some(ms) => {
                    if ms > 0 {
                        std::thread::sleep(std::time::Duration::from_millis(ms));
                    }
                }
                None => return Err(e),
            },
            Err(e) => return Err(e),
        }
    }
}

fn probe_no_replace_move(dir: &Path, ops: &impl SaveOps) -> Result<(), Option<PathBuf>> {
    let p1 = dir.join("probe-1");
    let p2 = dir.join("probe-2");
    if open_private_file_rw(&p1, true).is_err() {
        return Err(if ops.remove_dir(dir).is_err() { Some(dir.to_path_buf()) } else { None });
    }
    match ops.restore_no_replace(&p1, &p2) {
        Ok(()) => {
            let cleanup_ok = ops.remove_file(&p2).is_ok() && (!p1.exists() || ops.remove_file(&p1).is_ok());
            if cleanup_ok { Ok(()) } else { Err(if ops.remove_dir(dir).is_err() { Some(dir.to_path_buf()) } else { None }) }
        }
        Err(_) => {
            let _ = ops.remove_file(&p1);
            let _ = ops.remove_file(&p2);
            Err(if ops.remove_dir(dir).is_err() { Some(dir.to_path_buf()) } else { None })
        }
    }
}

enum BackupRename {
    Committed,
    DestinationUntouched { leftover_dir: Option<PathBuf> },
    Failed(io::Error),
}

enum MoveAside {
    Untouched(Option<PathBuf>),
    Failed(io::Error),
}

struct BackupHolder {
    dir: PathBuf,
    file: PathBuf,
}

impl BackupHolder {
    fn path(&self) -> &Path {
        &self.file
    }

    fn cleanup(&self, ops: &impl SaveOps) -> io::Result<()> {
        ops.remove_file(&self.file)?;
        ops.remove_dir(&self.dir)
    }

    fn cleanup_empty_dir(&self, ops: &impl SaveOps) -> io::Result<()> {
        ops.remove_dir(&self.dir)
    }
}

enum MovedBackupState {
    Protected { file: File, meta: fs::Metadata },
    Unprotected { meta: fs::Metadata },
}

impl MovedBackupState {
    fn meta(&self) -> &fs::Metadata {
        match self {
            Self::Protected { meta, .. } | Self::Unprotected { meta } => meta,
        }
    }
}

fn open_moved_backup_for_check(path: &Path) -> io::Result<MovedBackupState> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        let file = OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(path)?;
        match file.try_lock() {
            Ok(()) => {
                let meta = file.metadata()?;
                if !meta.is_file() {
                    return Err(io::Error::new(io::ErrorKind::InvalidInput, "moved backup is not a regular file"));
                }
                Ok(MovedBackupState::Protected { file, meta })
            }
            Err(_) => {
                let meta = file.metadata()?;
                if !meta.is_file() {
                    return Err(io::Error::new(io::ErrorKind::InvalidInput, "moved backup is not a regular file"));
                }
                drop(file);
                Ok(MovedBackupState::Unprotected { meta })
            }
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_SHARE_READ: u32 = 1;
        let sym_meta = fs::symlink_metadata(path)?;
        if !sym_meta.is_file() || sym_meta.file_type().is_symlink() {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "moved backup is not a regular file"));
        }
        match OpenOptions::new().read(true).share_mode(FILE_SHARE_READ).open(path) {
            Ok(file) => {
                let meta = file.metadata()?;
                Ok(MovedBackupState::Protected { file, meta })
            }
            Err(e) if is_windows_sharing_violation(true, &e) => Ok(MovedBackupState::Unprotected { meta: sym_meta }),
            Err(e) => Err(e),
        }
    }
    #[cfg(not(any(unix, windows)))]
    {
        let meta = fs::symlink_metadata(path)?;
        Ok(MovedBackupState::Unprotected { meta })
    }
}

struct RenameAttempt<'a> {
    from: &'a Path,
    to: &'a Path,
    stop_if_vacant: bool,
    delays_ms: &'a [u64],
}

#[derive(Debug)]
enum RenameFailure {
    Check { err: io::Error, attempted_rename: bool },
    DestinationVacant(io::Error),
    Rename(io::Error),
}

fn try_rename(
    from: &Path,
    to: &Path,
    stop_if_vacant: bool,
    check: &mut impl FnMut(Option<SaveFile<'_>>) -> io::Result<()>,
    ops: &impl SaveOps,
) -> Result<(), RenameFailure> {
    let attempt = RenameAttempt { from, to, stop_if_vacant, delays_ms: ops.rename_retry_delays_ms() };
    retry_rename_with(
        attempt,
        |e| ops.is_retryable_rename_error(e),
        |a, b| ops.rename(a, b),
        check,
        |ms| {
            if ms > 0 {
                std::thread::sleep(std::time::Duration::from_millis(ms));
            }
        },
    )
}

fn retry_rename_with(
    attempt: RenameAttempt<'_>,
    should_retry: impl Fn(&io::Error) -> bool,
    rename: impl Fn(&Path, &Path) -> io::Result<()>,
    mut check: impl FnMut(Option<SaveFile<'_>>) -> io::Result<()>,
    mut sleep_ms: impl FnMut(u64),
) -> Result<(), RenameFailure> {
    let mut delays = attempt.delays_ms.iter().copied();
    let mut attempted_rename = false;
    loop {
        check(None).map_err(|err| RenameFailure::Check { err, attempted_rename })?;
        attempted_rename = true;
        match rename(attempt.from, attempt.to) {
            Ok(()) => return Ok(()),
            Err(e) => {
                if attempt.stop_if_vacant && matches!(fs::symlink_metadata(attempt.to), Err(meta_err) if meta_err.kind() == io::ErrorKind::NotFound) {
                    return Err(RenameFailure::DestinationVacant(e));
                }
                if should_retry(&e)
                    && let Some(ms) = delays.next()
                {
                    sleep_ms(ms);
                    continue;
                }
                return Err(RenameFailure::Rename(e));
            }
        }
    }
}

struct Temporary {
    path: PathBuf,
    file: Option<File>,
    committed: bool,
}

impl Temporary {
    /// `private`: create the file readable by its owner only (0600) rather than with the default
    /// mode (0666 less the umask).
    #[cfg(test)]
    fn create(destination: &Path, private: bool) -> io::Result<Self> {
        Self::create_with_attributes(destination, private, 0)
    }

    fn create_with_attributes(destination: &Path, private: bool, windows_attrs: u32) -> io::Result<Self> {
        if destination.file_name().is_none() {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "save destination needs a file name"));
        }
        // A short name also works beside a destination already at the filename-length limit.
        pick_temp_path(destination, "", "could not create a save temporary file", |path| {
            let mut options = OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)]
            if private {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            #[cfg(windows)]
            if windows_attrs != 0 {
                use std::os::windows::fs::OpenOptionsExt;
                options.attributes(windows_attrs);
            }
            #[cfg(not(unix))]
            let _ = private;
            #[cfg(not(windows))]
            let _ = windows_attrs;
            match options.open(&path) {
                Ok(file) => Ok(Some(Self { path, file: Some(file), committed: false })),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Ok(None),
                Err(e) => Err(e),
            }
        })
    }

    fn file(&mut self) -> io::Result<&mut File> {
        self.file.as_mut().ok_or_else(|| io::Error::other("save temporary file is closed"))
    }

    fn cleanup_temp(&mut self, ops: &impl SaveOps) -> io::Result<()> {
        drop(self.file.take());
        self.committed = true;
        ops.remove_file(&self.path)
    }

    fn discard_reporting(mut self, err: io::Error, ops: &impl SaveOps) -> io::Error {
        if self.committed {
            return err;
        }
        match self.cleanup_temp(ops) {
            Ok(()) => err,
            Err(rm_err) => attach_cleanup_error(err, &format!("removing the temporary copy at {} also failed ({rm_err})", self.path.display())),
        }
    }

    fn prepared_file(&mut self) -> io::Result<DocumentFile> {
        let file = self.file.take().ok_or_else(|| io::Error::other("save temporary file is closed"))?;
        DocumentFile::written(file, &self.path)
    }

    #[cfg(test)]
    fn commit(self, destination: &Path, check: &mut impl FnMut(Option<SaveFile<'_>>) -> io::Result<()>) -> io::Result<DocumentFile> {
        let save = SavePolicy { fallback: FallbackPolicy::AllowInPlace, conditional: false, recovery_root: None };
        self.commit_with_ops(destination, save, check, &mut RealOps)
    }

    fn commit_with_ops(
        mut self,
        destination: &Path,
        save: SavePolicy<'_>,
        check: &mut impl FnMut(Option<SaveFile<'_>>) -> io::Result<()>,
        ops: &mut impl SaveOps,
    ) -> io::Result<DocumentFile> {
        let meta = self.prepared_file()?;
        let replacing = fs::symlink_metadata(destination).is_ok();
        let err = match try_rename(&self.path, destination, replacing, check, ops) {
            Ok(()) => {
                self.committed = true;
                clear_undeletable_in_place_dest(destination);
                return Ok(meta);
            }
            Err(RenameFailure::Check { err: check_err, attempted_rename }) => {
                if attempted_rename && replacing && matches!(fs::symlink_metadata(destination), Err(e) if e.kind() == io::ErrorKind::NotFound) {
                    // A prior retryable rename attempt may have removed `destination`, causing
                    // `check` on retry to refuse installation. Keep the staged copy rather than
                    // discarding the only complete copy on disk.
                    self.committed = true;
                    return Err(attach_cleanup_error(
                        check_err,
                        &format!("the file is no longer in its folder, and a complete copy was kept at {}", self.path.display()),
                    ));
                }
                return Err(self.discard_reporting(check_err, ops));
            }
            Err(RenameFailure::DestinationVacant(err)) => {
                if let Err(check_err) = check(None) {
                    self.committed = true;
                    return Err(attach_cleanup_error(
                        check_err,
                        &format!("the file is no longer in its folder, and a complete copy was kept at {}", self.path.display()),
                    ));
                }
                return self.finish_missing_destination(destination, err, meta, ops);
            }
            Err(RenameFailure::Rename(err)) => err,
        };
        if replacing && ops.is_gone(destination) {
            return match check(None) {
                Ok(()) if !save.conditional => self.finish_missing_destination(destination, err, meta, ops),
                // The check can still see the listed file; a file that is gone is not an unchanged one.
                checked => {
                    self.committed = true;
                    Err(attach_cleanup_error(
                        checked.err().unwrap_or(err),
                        &format!("the file is no longer in its folder, and a complete copy was kept at {}", self.path.display()),
                    ))
                }
            };
        }
        if save.fallback == FallbackPolicy::AtomicOnly || !replacing || !should_fallback_replace(&err) || !eligible_existing_regular_file(destination)
        {
            return Err(self.discard_reporting(err, ops));
        }
        let leftover_dir = match self.try_backup_rename(destination, save.recovery_root, check, ops) {
            BackupRename::Committed => {
                clear_undeletable_in_place_dest(destination);
                return Ok(meta);
            }
            BackupRename::Failed(e) => return Err(self.discard_reporting(e, ops)),
            BackupRename::DestinationUntouched { leftover_dir } => leftover_dir,
        };
        // A busy file can be open in another program, whose edit a write in place could undo (#4931).
        let busy = err.kind() == io::ErrorKind::ResourceBusy;
        if save.fallback != FallbackPolicy::AllowInPlace || busy || !ops.is_network_volume(destination) {
            let err = attach_leftover_dir(err, leftover_dir.as_deref());
            return Err(self.discard_reporting(err, ops));
        }
        let res = self.overwrite_in_place_with(destination, err, save, leftover_dir.clone(), check, ops);
        match (res, leftover_dir) {
            (Ok(meta), Some(dir)) => {
                log::warn!("saved to {}, but removing the temporary folder {} failed", destination.display(), dir.display());
                Ok(meta)
            }
            (Err(e), Some(dir)) => Err(attach_cleanup_error(e, &format!("removing temporary folder {} also failed", dir.display()))),
            (res, None) => res,
        }
    }

    fn finish_missing_destination(&mut self, destination: &Path, err: io::Error, meta: DocumentFile, ops: &impl SaveOps) -> io::Result<DocumentFile> {
        self.committed = true;
        match ops.restore_no_replace(&self.path, destination) {
            Ok(()) => Ok(meta),
            Err(install_err) if install_err.kind() == io::ErrorKind::AlreadyExists && !ops.is_gone(destination) => Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                format!(
                    "{err}; another file appeared at {} before the save could finish, so it was left unchanged and a complete copy was kept at {}",
                    destination.display(),
                    self.path.display()
                ),
            )),
            Err(_) => {
                let why = format!("The file is no longer in its folder, and a complete copy is at {}.", self.path.display());
                Err(guided(err, &why))
            }
        }
    }

    /// Move `destination` to an exclusive backup directory without overwriting any existing file,
    /// install `self.path` via a guaranteed non-replacing move, and remove the backup. Used when a
    /// network/virtual share refuses overwrite-in-rename (`ReplaceIfExists`) with access denied or
    /// `AlreadyExists` (#10034).
    fn try_backup_rename(
        &mut self,
        destination: &Path,
        recovery_root: Option<&Path>,
        check: &mut impl FnMut(Option<SaveFile<'_>>) -> io::Result<()>,
        ops: &impl SaveOps,
    ) -> BackupRename {
        let holder = match self.move_destination_aside(destination, check, ops) {
            Ok(holder) => holder,
            Err(MoveAside::Untouched(leftover_dir)) => return BackupRename::DestinationUntouched { leftover_dir },
            Err(MoveAside::Failed(e)) => return BackupRename::Failed(e),
        };
        let mut state = match open_moved_backup_for_check(holder.path()) {
            Ok(state) => state,
            Err(open_err) => return BackupRename::Failed(self.rollback_backup_rename(holder, destination, open_err, ops)),
        };
        if let Err(check_err) = check(Some(SaveFile {
            meta: state.meta(),
            handle: match &state {
                MovedBackupState::Protected { file, .. } => Some(file),
                _ => None,
            },
            moved: true,
        })) {
            drop(state);
            return BackupRename::Failed(self.rollback_backup_rename(holder, destination, check_err, ops));
        }
        let bak_fingerprint = match &mut state {
            MovedBackupState::Protected { file, .. } => match fingerprint_open_file(file) {
                Ok(fp) => match file.metadata() {
                    Ok(meta_after) => {
                        if let Err(check_err) = check(Some(SaveFile { meta: &meta_after, handle: Some(file), moved: true })) {
                            drop(state);
                            return BackupRename::Failed(self.rollback_backup_rename(holder, destination, check_err, ops));
                        }
                        Some(fp)
                    }
                    Err(meta_err) => {
                        drop(state);
                        return BackupRename::Failed(self.rollback_backup_rename(holder, destination, meta_err, ops));
                    }
                },
                Err(fp_err) => {
                    log::warn!("could not read backup {} for verification ({fp_err}); it will be kept after replacement", holder.path().display());
                    None
                }
            },
            MovedBackupState::Unprotected { .. } => None,
        };
        match retry_no_replace_move(&self.path, destination, ops) {
            Ok(()) => {
                self.committed = true;
                match (&mut state, bak_fingerprint) {
                    (MovedBackupState::Protected { file, .. }, Some(fp)) => {
                        let verified = fingerprint_open_file(file);
                        drop(state);
                        match verified {
                            Ok(now_fp) if now_fp == fp => {
                                if cfg!(windows) {
                                    if let Err(rm_err) = holder.cleanup(ops) {
                                        log::warn!(
                                            "saved to {}, but removing the backup at {} failed ({rm_err})",
                                            destination.display(),
                                            holder.path().display()
                                        );
                                    }
                                    prune_retained_backup_dirs(destination, None, ops);
                                } else {
                                    log::warn!(
                                        "saved to {}, and preserved the backup at {} for up to {}h because Unix locks cannot exclude writers that already opened the original",
                                        destination.display(),
                                        holder.path().display(),
                                        RETAINED_BACKUP_MAX_AGE.as_secs() / 3600
                                    );
                                    retain_move_aside_backup(recovery_root, destination, &holder, Some(now_fp), ops);
                                }
                            }
                            Ok(_) => {
                                log::warn!(
                                    "saved to {}, but the previous file at {} changed concurrently, so it was kept",
                                    destination.display(),
                                    holder.path().display()
                                );
                                retain_move_aside_backup(recovery_root, destination, &holder, None, ops);
                            }
                            Err(verify_err) => {
                                log::warn!(
                                    "saved to {}, but verifying the backup at {} failed ({verify_err}), so it was kept",
                                    destination.display(),
                                    holder.path().display()
                                );
                                retain_move_aside_backup(recovery_root, destination, &holder, None, ops);
                            }
                        }
                    }
                    (MovedBackupState::Unprotected { .. }, _) => {
                        drop(state);
                        log::warn!(
                            "saved to {}, and preserved the backup at {} because exclusive backup protection is unavailable",
                            destination.display(),
                            holder.path().display()
                        );
                        retain_move_aside_backup(recovery_root, destination, &holder, None, ops);
                    }
                    (_, None) => {
                        drop(state);
                        log::warn!("saved to {}, and preserved the unverified backup at {}", destination.display(), holder.path().display());
                        retain_move_aside_backup(recovery_root, destination, &holder, None, ops);
                    }
                }
                BackupRename::Committed
            }
            Err(install_err) => {
                drop(state);
                BackupRename::Failed(self.rollback_backup_rename(holder, destination, install_err, ops))
            }
        }
    }

    fn move_destination_aside(
        &self,
        destination: &Path,
        check: &mut impl FnMut(Option<SaveFile<'_>>) -> io::Result<()>,
        ops: &impl SaveOps,
    ) -> Result<BackupHolder, MoveAside> {
        // Move `destination` into an exclusively created private directory so no sibling file can
        // be overwritten at an unclaimed backup name and the original stays intact throughout.
        let Ok(dir) = pick_temp_path(destination, "backup-dir-", "could not create a save backup folder", |dir| match ops.create_dir(&dir) {
            Ok(()) => Ok(Some(dir)),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Ok(None),
            Err(e) => Err(e),
        }) else {
            return Err(MoveAside::Untouched(None));
        };
        // Verify that non-replacing move + cleanup work on this share before moving `destination`
        // aside, so shares refusing hard links (e.g. Windows SMB/FAT) never leave `destination` empty.
        if let Err(leftover) = probe_no_replace_move(&dir, ops) {
            return Err(MoveAside::Untouched(leftover));
        }
        let file = dir.join("backup.orig");
        match try_rename(destination, &file, false, check, ops) {
            Ok(()) => Ok(BackupHolder { dir, file }),
            Err(RenameFailure::Check { err: check_err, .. }) => {
                let _ = ops.remove_dir(&dir);
                Err(MoveAside::Failed(check_err))
            }
            Err(RenameFailure::Rename(_)) | Err(RenameFailure::DestinationVacant(_)) => {
                if ops.remove_dir(&dir).is_err() {
                    return Err(MoveAside::Untouched(Some(dir)));
                }
                Err(MoveAside::Untouched(None))
            }
        }
    }

    fn rollback_backup_rename(&mut self, holder: BackupHolder, destination: &Path, err: io::Error, ops: &impl SaveOps) -> io::Error {
        match ops.restore_no_replace(holder.path(), destination) {
            Ok(()) => {
                if let Err(rm_err) = holder.cleanup_empty_dir(ops) {
                    return attach_cleanup_error(err, &format!("removing backup folder failed ({rm_err})"));
                }
                err
            }
            Err(restore_err) => {
                self.committed = true;
                both_copies_left_error(err, restore_err, holder.path(), &self.path)
            }
        }
    }

    /// When a confirmed network share refuses both atomic replace and renaming the existing file
    /// (e.g. an ACL allowing Create + Write without Delete), back up `destination` from the same
    /// protected handle to the persistent per-user recovery folder, write from the already-synced
    /// temp file, capture the stamp while protected, and clean up (#10034).
    fn overwrite_in_place_with(
        mut self,
        destination: &Path,
        original_err: io::Error,
        save: SavePolicy<'_>,
        leftover_dir: Option<PathBuf>,
        check: &mut impl FnMut(Option<SaveFile<'_>>) -> io::Result<()>,
        ops: &mut impl SaveOps,
    ) -> io::Result<DocumentFile> {
        if save.conditional && cfg!(not(windows)) {
            return Err(self.discard_reporting(
                attach_cleanup_error(original_err, "conditional save cannot exclude concurrent writers for in-place write"),
                ops,
            ));
        }
        let (mut dst, original_meta) = match open_protected_destination(destination, check) {
            Ok(pair) => pair,
            Err(open_err) => return Err(self.discard_reporting(open_err, ops)),
        };
        let original_modified = original_meta.modified().ok();
        // Opened before anything is written: the share may lose or lock the staged copy later, and
        // the rollback needs it.
        let staged = match File::open(&self.path) {
            Ok(staged) => staged,
            Err(open_err) => {
                drop(dst);
                let err = attach_cleanup_error(original_err, &format!("opening the staged copy failed ({open_err})"));
                return Err(self.discard_reporting(err, ops));
            }
        };
        let backup = match PrivateBackup::create_from(&mut dst, destination, save.recovery_root) {
            Ok(backup) => backup,
            Err(bak_err) => {
                drop(dst);
                let err = attach_cleanup_error(original_err, &format!("creating private backup failed ({bak_err})"));
                return Err(self.discard_reporting(err, ops));
            }
        };
        match dst.seek(io::SeekFrom::Start(0)).map_err(WriteNewError::Io).and_then(|_| ops.write_new(&self.path, &mut dst)) {
            Ok(()) => {}
            Err(WriteNewError::Io(write_err)) => {
                return Err(self.restore_after_in_place_failure((dst, staged), backup, destination, original_modified, write_err, ops));
            }
            Err(WriteNewError::ConcurrentChange(conflict_err)) => {
                drop(dst);
                self.committed = true;
                let kept_backup = backup.preserve_for_recovery();
                return Err(io::Error::new(
                    conflict_err.kind(),
                    format!(
                        "{conflict_err}; {} was left as written, the previous copy was kept at {}, and the new copy is at {}",
                        destination.display(),
                        kept_backup.display(),
                        self.path.display()
                    ),
                ));
            }
        }
        let src_path = self.path.clone();
        let meta = match capture_protected_stamp(dst, destination, ops.verify_after_close(), |guard| {
            let mut src = File::open(&src_path)?;
            streams_equal(&mut src, guard).map_err(WriteNewError::into_io)
        }) {
            Ok(meta) => meta,
            Err(stamp_err) => {
                // Do not restore over a destination that may now belong to another writer, and
                // preserve both the original backup and the staged replacement.
                self.committed = true;
                let kept_backup = backup.preserve_for_recovery();
                return Err(io::Error::new(
                    stamp_err.kind(),
                    format!("{stamp_err}; the previous copy was kept at {} and the new copy is at {}", kept_backup.display(), self.path.display()),
                ));
            }
        };
        if let Err(b) = backup.cleanup(ops) {
            log::warn!("saved to {}, but removing private backup failed ({b})", destination.display());
        }
        drop(staged);
        if let Err(t) = self.cleanup_temp(ops) {
            if t.kind() == io::ErrorKind::PermissionDenied {
                record_undeletable_in_place_dest_with_dir(destination, &self.path, leftover_dir);
            }
            log::warn!("saved to {}, but removing temporary copy at {} failed ({t})", destination.display(), self.path.display());
        }
        Ok(meta)
    }

    fn restore_after_in_place_failure(
        mut self,
        (mut dst, mut staged): (File, File),
        backup: PrivateBackup,
        destination: &Path,
        original_modified: Option<std::time::SystemTime>,
        write_err: io::Error,
        ops: &impl SaveOps,
    ) -> io::Error {
        let restore = restore_destination_from_backup(&mut dst, &backup, destination, original_modified, &mut staged);
        drop((dst, staged));
        match restore {
            Ok(()) => {
                let err = match backup.cleanup(ops) {
                    Ok(()) => write_err,
                    Err(bak_err) => attach_cleanup_error(write_err, &format!("removing private backup also failed ({bak_err})")),
                };
                self.discard_reporting(err, ops)
            }
            Err(restore_err) => {
                self.committed = true;
                let kept_backup = backup.preserve_for_recovery();
                both_copies_left_error(write_err, restore_err, &kept_backup, &self.path)
            }
        }
    }
}

impl Drop for Temporary {
    fn drop(&mut self) {
        drop(self.file.take());
        if !self.committed {
            // If filesystem permissions change, cleanup can fail too. Never remove a neighbour
            // or the destination to compensate for a failed save.
            let _ = fs::remove_file(&self.path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Scratch(PathBuf);
    impl Scratch {
        fn new() -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let path =
                std::env::temp_dir().join(format!("wordcraft-save-owner-test-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
            fs::create_dir(&path).unwrap();
            Self(path)
        }
        fn target(&self) -> PathBuf {
            self.0.join("original.docx")
        }
    }
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[cfg(unix)]
    #[test]
    fn create_only_save_rejects_same_inode_edits_before_adoption() {
        let d = Scratch::new();
        let path = d.target();
        let mut file = OpenOptions::new().read(true).write(true).create_new(true).open(&path).unwrap();
        file.write_all(b"Document").unwrap();
        sync_file(&file).unwrap();
        let modified = file.metadata().unwrap().modified().unwrap();
        let mut writer = OpenOptions::new().write(true).open(&path).unwrap();
        writer.write_all(b"External").unwrap();
        writer.set_modified(modified).unwrap();
        assert!(checked_bytes_stamp(file, &path, b"Document", true).is_err());
        assert_eq!(fs::read(&path).unwrap(), b"External");
    }

    #[test]
    fn create_only_save_on_a_volume_without_links_never_replaces_a_competitor() {
        for competitor in [false, true] {
            let d = Scratch::new();
            let path = d.target();
            let result = save_new_document(
                &path,
                b"Document",
                || Ok(()),
                |_| {
                    if competitor {
                        fs::write(&path, b"Existing")?;
                    }
                    Err(io::ErrorKind::Unsupported.into())
                },
            );
            assert_eq!(result.is_ok(), !competitor);
            assert_eq!(fs::read(&path).unwrap(), if competitor { b"Existing" } else { b"Document" });
            assert_eq!(fs::read_dir(&d.0).unwrap().count(), 1);
        }
    }

    #[test]
    fn create_only_save_preserves_a_competing_file_created_during_preparation() {
        let d = Scratch::new();
        let path = d.target();
        let result = save_new_document(
            &path,
            b"Document",
            || Ok(()),
            |temp| {
                fs::write(&path, b"Other writer")?;
                RealOps.restore_no_replace(temp, &path)
            },
        );
        assert!(result.is_err());
        assert_eq!(fs::read(&path).unwrap(), b"Other writer");
        assert_eq!(fs::read_dir(&d.0).unwrap().count(), 1);
    }

    #[test]
    fn partial_and_complete_preparation_failures_leave_original_and_no_owned_temp() {
        for partial in [true, false] {
            let d = Scratch::new();
            let path = d.target();
            fs::write(&path, b"Original bytes.").unwrap();
            let err = replace_with(&path, true, FallbackPolicy::ReplaceOnly, &mut |_| Ok(()), |file| {
                file.write_all(if partial { b"Partial" } else { b"Complete replacement bytes." })?;
                Err(io::Error::other("injected preparation failure"))
            })
            .unwrap_err();
            assert!(err.to_string().contains("injected"));
            assert_eq!(fs::read(&path).unwrap(), b"Original bytes.");
            assert_eq!(fs::read_dir(&d.0).unwrap().count(), 1);
        }
    }

    #[test]
    fn overlapping_prepared_saves_keep_separate_bytes_and_commit_complete_files() {
        let d = Scratch::new();
        let path = d.target();
        fs::write(&path, b"Original bytes.").unwrap();
        let mut first = Temporary::create(&path, true).unwrap();
        let mut second = Temporary::create(&path, true).unwrap();
        assert_ne!(first.path, second.path);
        first.file().unwrap().write_all(b"First complete save.").unwrap();
        second.file().unwrap().write_all(b"Second complete save.").unwrap();
        first.file().unwrap().sync_all().unwrap();
        second.file().unwrap().sync_all().unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"Original bytes.");
        first.commit(&path, &mut |_| Ok(())).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"First complete save.");
        second.commit(&path, &mut |_| Ok(())).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"Second complete save.");
        assert_eq!(fs::read_dir(&d.0).unwrap().count(), 1);
    }

    /// Exports (`write_file`) replace the destination instead of truncating it in place: another
    /// hard link to the old file keeps the old bytes, and no temporary file is left behind.
    #[test]
    fn write_file_replaces_the_destination_instead_of_truncating_it() {
        let d = Scratch::new();
        let path = d.target();
        let alias = d.0.join("alias.docx");
        fs::write(&path, b"Original bytes.").unwrap();
        fs::hard_link(&path, &alias).unwrap();
        crate::io::write_file(&path.to_string_lossy(), b"Exported bytes.").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"Exported bytes.");
        assert_eq!(fs::read(&alias).unwrap(), b"Original bytes.");
        assert_eq!(fs::read_dir(&d.0).unwrap().count(), 2);
    }

    /// #3003: a folder that refuses mode changes (a GVFS-mounted NAS share) still takes the
    /// save; a refused mode change for any other reason still stops it and keeps the original.
    /// The refusal half pins the non-Windows path, since Windows tolerates PermissionDenied (see
    /// `windows_writable_destination_tolerates_permission_denied_from_set_permissions`).
    #[test]
    fn a_folder_without_unix_modes_still_takes_the_save() {
        let d = Scratch::new();
        let path = d.target();
        fs::write(&path, b"Original bytes.").unwrap();
        replace_with(&path, true, FallbackPolicy::ReplaceOnly, &mut |_| Ok(()), |file| {
            file.write_all(b"Saved on the share.")?;
            keep_permissions(Err(io::Error::from(io::ErrorKind::Unsupported)))?;
            file.sync_all()
        })
        .unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"Saved on the share.");
        assert_eq!(fs::read_dir(&d.0).unwrap().count(), 1);

        let err = replace_with(&path, true, FallbackPolicy::ReplaceOnly, &mut |_| Ok(()), |file| {
            file.write_all(b"Refused.")?;
            keep_permissions_on(false, Err(io::Error::from(io::ErrorKind::PermissionDenied)))
        })
        .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(fs::read(&path).unwrap(), b"Saved on the share.");
        assert_eq!(fs::read_dir(&d.0).unwrap().count(), 1);
    }

    /// GVFS reports a refused mode change as ENOTSUP, which std leaves uncategorized; other OS
    /// errors still stop the save.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn enotsup_from_the_os_is_an_unsupported_mode_change() {
        let enotsup = if cfg!(target_os = "linux") { 95 } else { 45 };
        assert!(keep_permissions(Err(io::Error::from_raw_os_error(enotsup))).is_ok());
        let eacces = 13;
        assert!(keep_permissions(Err(io::Error::from_raw_os_error(eacces))).is_err());
    }

    /// #6924: kio-fuse answers a chmod its WebDAV/SMB worker can't do with ENOTTY.
    #[cfg(target_os = "linux")]
    #[test]
    fn enotty_from_kio_fuse_is_an_unsupported_mode_change() {
        assert!(keep_permissions(Err(io::Error::from_raw_os_error(25))).is_ok());
        for other in [13, 5] {
            assert!(keep_permissions(Err(io::Error::from_raw_os_error(other))).is_err());
        }
    }

    /// Makes `dir` read-only while `f` runs. `None` when running as root, where the folder isn't
    /// read-only to us.
    #[cfg(unix)]
    fn in_read_only<T>(dir: &Path, f: impl FnOnce() -> T) -> Option<T> {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o555)).unwrap();
        let probe = fs::write(dir.join("probe"), b"");
        let out = f();
        fs::set_permissions(dir, fs::Permissions::from_mode(0o755)).unwrap();
        probe.is_err().then_some(out)
    }

    /// #2138 review: where no sibling temporary file may be created (macOS privacy protection,
    /// or a read-only folder), an existing document is left byte for byte as it was, and the
    /// error says to use Save As or get access to the folder.
    #[cfg(unix)]
    #[test]
    fn an_existing_file_in_a_folder_refusing_the_temporary_file_is_left_untouched() {
        let d = Scratch::new();
        let path = d.target();
        fs::write(&path, b"Original bytes.").unwrap();
        let Some(saved) = in_read_only(&d.0, || write(&path, b"Saved bytes.")) else { return };
        let err = saved.unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
        let message = err.to_string();
        assert!(message.contains("left unchanged") && message.contains("Save As") && message.contains("this folder"), "{message}");
        assert_eq!(message.matches("Privacy & Security").count(), usize::from(cfg!(target_os = "macos")), "{message}");
        assert_eq!(fs::read(&path).unwrap(), b"Original bytes.");
        assert_eq!(fs::read_dir(&d.0).unwrap().count(), 1);
    }

    /// FredApps' #2138 regression: a save that would fail partway through still leaves the
    /// previous document byte-identical when the folder refuses the temporary file.
    #[cfg(unix)]
    #[test]
    fn a_failed_save_in_a_folder_refusing_the_temporary_file_keeps_the_original() {
        let d = Scratch::new();
        let path = d.target();
        fs::write(&path, b"Original bytes.").unwrap();
        let Some(result) = in_read_only(&d.0, || {
            replace_with(&path, true, FallbackPolicy::ReplaceOnly, &mut |_| Ok(()), |file| {
                file.write_all(b"Partial")?;
                Err(io::Error::other("injected partial write failure"))
            })
        }) else {
            return;
        };
        assert!(result.is_err());
        assert_eq!(fs::read(&path).unwrap(), b"Original bytes.", "failed save must preserve the previous document");
        assert_eq!(fs::read_dir(&d.0).unwrap().count(), 1);
    }

    /// A folder that refuses new files altogether refuses a new document too, with the same
    /// guidance, and leaves nothing behind.
    #[cfg(unix)]
    #[test]
    fn a_new_file_in_a_read_only_folder_is_refused_with_guidance() {
        let d = Scratch::new();
        let path = d.target();
        let Some(saved) = in_read_only(&d.0, || write(&path, b"New document.")) else { return };
        let message = saved.unwrap_err().to_string();
        assert!(message.contains("Save As"), "{message}");
        assert!(!path.exists());
    }

    /// When only the temporary file is refused (macOS lets the app write the file picked in the
    /// Save panel), a file that doesn't exist yet is created directly; nothing is replaced.
    #[test]
    fn a_new_file_is_created_directly_when_only_the_temporary_file_is_refused() {
        let d = Scratch::new();
        let path = d.target();
        let refused = io::Error::from(io::ErrorKind::PermissionDenied);
        create_directly(&path, refused, |file| file.write_all(b"New document.")).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"New document.");
        assert_eq!(fs::read_dir(&d.0).unwrap().count(), 1);
    }

    #[test]
    fn a_failed_direct_save_of_a_new_file_leaves_nothing() {
        let d = Scratch::new();
        let path = d.target();
        let refused = io::Error::from(io::ErrorKind::PermissionDenied);
        let err = create_directly(&path, refused, |file| {
            file.write_all(b"Partial")?;
            Err(io::Error::other("injected"))
        })
        .unwrap_err();
        assert!(err.to_string().contains("injected"));
        assert!(!path.exists());
    }

    #[cfg(unix)]
    #[test]
    fn direct_save_cleanup_leaves_a_replacement_alone() {
        let d = Scratch::new();
        let path = d.target();
        let err = create_directly(&path, io::ErrorKind::PermissionDenied.into(), |_| {
            fs::remove_file(&path)?;
            fs::write(&path, b"another writer")?;
            Err(io::Error::other("injected"))
        })
        .unwrap_err();
        assert!(err.to_string().contains("injected"));
        assert_eq!(fs::read(&path).unwrap(), b"another writer");
    }

    /// The direct path never opens an existing file and never runs the save: the original is
    /// untouched and the error carries the Save As guidance.
    #[test]
    fn an_existing_file_is_never_written_directly() {
        let d = Scratch::new();
        let path = d.target();
        fs::write(&path, b"Original bytes.").unwrap();
        let refused = io::Error::from(io::ErrorKind::PermissionDenied);
        let mut ran = false;
        let err = create_directly(&path, refused, |file| {
            ran = true;
            file.write_all(b"New")
        })
        .unwrap_err();
        assert!(!ran);
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
        assert!(err.to_string().contains("Save As") && err.to_string().contains("left unchanged"), "{err}");
        assert_eq!(fs::read(&path).unwrap(), b"Original bytes.");
    }

    #[cfg(unix)]
    #[test]
    fn new_temporary_files_are_private_until_prepared() {
        use std::os::unix::fs::PermissionsExt;
        let d = Scratch::new();
        let temp = Temporary::create(&d.target(), true).unwrap();
        assert_eq!(fs::metadata(&temp.path).unwrap().permissions().mode() & 0o777, 0o600);
    }

    /// A new document gets the default mode, as `fs::write` would give it — not 0600; a replaced
    /// document keeps its own mode.
    #[cfg(unix)]
    #[test]
    fn new_documents_get_the_default_mode_and_replaced_ones_keep_theirs() {
        use std::os::unix::fs::PermissionsExt;
        let d = Scratch::new();
        let reference = d.0.join("reference.docx");
        fs::write(&reference, b"x").unwrap();
        let default_mode = fs::metadata(&reference).unwrap().permissions().mode() & 0o777;
        let path = d.target();
        write(&path, b"New document.").unwrap();
        assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o777, default_mode);
        fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();
        write(&path, b"Saved again.").unwrap();
        assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o640);
        assert_eq!(fs::read(&path).unwrap(), b"Saved again.");
    }

    /// A share that refuses the full flush (`F_FULLFSYNC`, #6155) still saves through a plain fsync
    /// on Apple platforms; every other sync error still fails the save.
    #[test]
    fn a_refused_full_flush_falls_back_to_a_plain_fsync_on_apple_only() {
        use std::cell::Cell;
        let refused = |errno| Err(io::Error::from_raw_os_error(errno));
        for (errno, name) in [(45, "ENOTSUP, SMB"), (22, "EINVAL"), (25, "ENOTTY")] {
            let fsynced = Cell::new(false);
            let r = or_plain_fsync(refused(errno), || {
                fsynced.set(true);
                Ok(())
            });
            let apple = cfg!(target_vendor = "apple");
            assert_eq!(r.is_ok(), apple, "{name}");
            assert_eq!(fsynced.get(), apple, "{name}: the plain fsync runs only on Apple platforms");
        }
        // The plain fsync's own failure is reported.
        if cfg!(target_vendor = "apple") {
            let r = or_plain_fsync(refused(45), || Err(io::Error::from_raw_os_error(5)));
            assert_eq!(r.map_err(|e| e.raw_os_error()), Err(Some(5)));
        }
        // Real errors (EIO, ENOSPC, EACCES) never fall back, and success needs no fallback.
        for errno in [5, 28, 13] {
            let r = or_plain_fsync(refused(errno), || panic!("no fallback for errno {errno}"));
            assert_eq!(r.map_err(|e| e.raw_os_error()), Err(Some(errno)));
        }
        assert!(or_plain_fsync(Ok(()), || panic!("no fallback after a full flush")).is_ok());
    }

    #[test]
    fn sync_file_flushes_a_local_file() {
        let d = Scratch::new();
        let path = d.0.join("f.bin");
        let file = OpenOptions::new().write(true).create_new(true).open(&path).unwrap();
        sync_file(&file).unwrap();
    }

    #[test]
    fn windows_readonly_precheck_refuses_without_creating_temp_or_clobbering() {
        let d = Scratch::new();
        let path = d.target();
        fs::write(&path, b"Readonly.").unwrap();
        let writable_perms = fs::metadata(&path).unwrap().permissions();
        let mut readonly_perms = writable_perms.clone();
        readonly_perms.set_readonly(true);

        let mut checked = false;
        let err = check_writable_destination(true, Some(&readonly_perms), &mut || {
            checked = true;
            Ok(())
        })
        .unwrap_err();
        assert!(checked);
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);

        let check_err = check_writable_destination(true, Some(&readonly_perms), &mut || Err(io::Error::other("changed on disk"))).unwrap_err();
        assert!(check_err.to_string().contains("changed on disk"));

        // Non-Windows platforms ignore the Windows read-only flag here (mode checks run on set_permissions).
        assert!(check_writable_destination(false, Some(&readonly_perms), &mut || Ok(())).is_ok());
        // Writable files pass on Windows too.
        assert!(check_writable_destination(true, Some(&writable_perms), &mut || Ok(())).is_ok());
    }

    #[cfg(windows)]
    #[test]
    fn windows_readonly_destination_is_refused_before_creating_temp() {
        let d = Scratch::new();
        let path = d.target();
        fs::write(&path, b"Original bytes.").unwrap();
        let orig_perms = fs::metadata(&path).unwrap().permissions();
        let mut perms = orig_perms.clone();
        perms.set_readonly(true);
        fs::set_permissions(&path, perms).unwrap();

        let err = write(&path, b"Attempted overwrite.").unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(fs::read(&path).unwrap(), b"Original bytes.");
        assert_eq!(fs::read_dir(&d.0).unwrap().count(), 1);

        let _ = fs::set_permissions(&path, orig_perms);
    }

    #[test]
    fn windows_writable_destination_tolerates_permission_denied_from_set_permissions() {
        assert!(keep_permissions_on(true, Err(io::Error::from(io::ErrorKind::PermissionDenied))).is_ok());
        assert!(keep_permissions_on(true, Err(io::Error::from(io::ErrorKind::Unsupported))).is_ok());
        assert!(keep_permissions_on(true, Err(io::Error::other("io failure"))).is_err());
        assert!(keep_permissions_on(false, Err(io::Error::from(io::ErrorKind::PermissionDenied))).is_err());
        assert_eq!(filter_kept_windows_attributes(0x2 | 0x4 | 0x20 | 0x1), 0x2 | 0x4);
    }

    #[test]
    fn rename_retry_recovers_after_transient_windows_errors_and_rechecks_unchanged() {
        use std::cell::Cell;
        let d = Scratch::new();
        let from = d.0.join("staged.tmp");
        let to = d.target();
        fs::write(&from, b"New bytes.").unwrap();
        fs::write(&to, b"Old bytes.").unwrap();

        // Succeeds on the 3rd attempt after two transient Windows errors.
        let attempts = Cell::new(0usize);
        let checks = Cell::new(0usize);
        let mut sleeps = Vec::new();
        retry_rename_with(
            RenameAttempt { from: &from, to: &to, stop_if_vacant: true, delays_ms: &[15, 30, 60] },
            |e| is_transient_rename_error(true, e),
            |src, dst| {
                let n = attempts.get();
                attempts.set(n + 1);
                if n == 0 {
                    Err(io::Error::from(io::ErrorKind::PermissionDenied))
                } else if n == 1 {
                    Err(io::Error::from_raw_os_error(32)) // ERROR_SHARING_VIOLATION
                } else {
                    fs::rename(src, dst)
                }
            },
            |_| {
                checks.set(checks.get() + 1);
                Ok(())
            },
            |ms| sleeps.push(ms),
        )
        .unwrap();
        assert_eq!(attempts.get(), 3);
        assert_eq!(checks.get(), 3);
        assert_eq!(sleeps, [15, 30]);
        assert_eq!(fs::read(&to).unwrap(), b"New bytes.");

        // Aborts retry if check detects concurrent change between attempts.
        fs::write(&from, b"Newest.").unwrap();
        let checks = Cell::new(0usize);
        let err = retry_rename_with(
            RenameAttempt { from: &from, to: &to, stop_if_vacant: true, delays_ms: &[15, 30, 60] },
            |e| is_transient_rename_error(true, e),
            |_, _| Err(io::Error::from_raw_os_error(33)), // ERROR_LOCK_VIOLATION
            |_| {
                let c = checks.get();
                checks.set(c + 1);
                if c == 0 { Ok(()) } else { Err(io::Error::other("changed on disk")) }
            },
            |_| {},
        )
        .unwrap_err();
        assert!(matches!(err, RenameFailure::Check { attempted_rename: true, .. }));
        assert_eq!(fs::read(&to).unwrap(), b"New bytes.");

        // Non-Windows platforms do not treat Windows sharing/permission errors as transient.
        assert!(!is_transient_rename_error(false, &io::Error::from(io::ErrorKind::PermissionDenied)));
        assert!(!is_transient_rename_error(false, &io::Error::from_raw_os_error(32)));
        assert!(is_transient_rename_error(true, &io::Error::from_raw_os_error(32)));
        assert!(is_transient_rename_error(true, &io::Error::from_raw_os_error(33)));
        assert!(!is_transient_rename_error(true, &io::Error::other("other")));
    }

    #[test]
    fn vacant_destination_recovery_keeps_staged_copy_when_check_refuses() {
        struct VanishingRetryOps;
        impl SaveOps for VanishingRetryOps {
            fn rename(&self, _from: &Path, to: &Path) -> io::Result<()> {
                let _ = fs::remove_file(to);
                Err(io::Error::from(io::ErrorKind::PermissionDenied))
            }
            fn create_dir(&self, path: &Path) -> io::Result<()> {
                RealOps.create_dir(path)
            }
            fn remove_file(&self, path: &Path) -> io::Result<()> {
                RealOps.remove_file(path)
            }
            fn remove_dir(&self, path: &Path) -> io::Result<()> {
                RealOps.remove_dir(path)
            }
            fn hard_link(&self, from: &Path, to: &Path) -> io::Result<()> {
                RealOps.hard_link(from, to)
            }
            fn restore_no_replace(&self, from: &Path, to: &Path) -> io::Result<()> {
                RealOps.restore_no_replace(from, to)
            }
            fn rename_retry_delays_ms(&self) -> &'static [u64] {
                &[0]
            }
            fn is_retryable_rename_error(&self, e: &io::Error) -> bool {
                e.kind() == io::ErrorKind::PermissionDenied
            }
        }

        let d = Scratch::new();
        let path = d.target();
        fs::write(&path, b"Original.").unwrap();
        let initial_stamp = crate::io::file_stamp(&path).unwrap();
        let mut temp = Temporary::create(&path, true).unwrap();
        temp.file().unwrap().write_all(b"Complete staged copy.").unwrap();
        let staged_path = temp.path.clone();

        let err = temp
            .commit_with_ops(
                &path,
                SavePolicy { fallback: FallbackPolicy::ReplaceOnly, conditional: false, recovery_root: None },
                &mut |meta| {
                    let current = match meta {
                        Some(m) if m.meta.is_file() => Some(super::super::FileStamp::of(m.meta)),
                        Some(_) => None,
                        None => crate::io::file_stamp(&path),
                    };
                    if current != Some(initial_stamp) {
                        return Err(io::Error::other("changed on disk"));
                    }
                    Ok(())
                },
                &mut VanishingRetryOps,
            )
            .unwrap_err();
        assert!(err.to_string().contains("no longer in its folder"));
        assert!(staged_path.exists(), "staged copy must not be discarded when check refuses installation");
        assert_eq!(fs::read(&staged_path).unwrap(), b"Complete staged copy.");

        // When check passes, non-replacing install places the staged copy and removes the temp name.
        let mut temp2 = Temporary::create(&path, true).unwrap();
        temp2.file().unwrap().write_all(b"Recovered copy.").unwrap();
        let staged_path2 = temp2.path.clone();
        let prepared = temp2.prepared_file().unwrap();
        temp2.finish_missing_destination(&path, io::Error::from(io::ErrorKind::PermissionDenied), prepared, &RealOps).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"Recovered copy.");
        assert!(!staged_path2.exists());
    }

    fn prepared(path: &Path, bytes: &[u8]) -> Temporary {
        let mut temp = Temporary::create(path, true).unwrap();
        temp.file().unwrap().write_all(bytes).unwrap();
        temp.file().unwrap().sync_all().unwrap();
        temp
    }

    #[test]
    fn move_aside_fallback_replaces_existing_when_overwrite_rename_is_refused() {
        struct NoReplaceRenameOps {
            destination: PathBuf,
        }
        impl SaveOps for NoReplaceRenameOps {
            fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
                if to == self.destination && to.exists() {
                    return Err(io::Error::from(io::ErrorKind::PermissionDenied));
                }
                fs::rename(from, to)
            }
            fn create_dir(&self, path: &Path) -> io::Result<()> {
                RealOps.create_dir(path)
            }
            fn remove_file(&self, path: &Path) -> io::Result<()> {
                RealOps.remove_file(path)
            }
            fn remove_dir(&self, path: &Path) -> io::Result<()> {
                RealOps.remove_dir(path)
            }
            fn hard_link(&self, from: &Path, to: &Path) -> io::Result<()> {
                RealOps.hard_link(from, to)
            }
            fn restore_no_replace(&self, from: &Path, to: &Path) -> io::Result<()> {
                RealOps.restore_no_replace(from, to)
            }
        }

        let d = Scratch::new();
        let path = d.target();
        let alias = d.0.join("alias.docx");
        fs::write(&path, b"Original bytes.").unwrap();
        fs::hard_link(&path, &alias).unwrap();

        let mut ops = NoReplaceRenameOps { destination: path.clone() };
        let meta = write_checked_with_ops(
            &path,
            b"Moved replacement.",
            SavePolicy { fallback: FallbackPolicy::ReplaceOnly, conditional: false, recovery_root: None },
            |_| Ok(()),
            &mut ops,
        )
        .unwrap();
        assert_eq!(meta.stamp.len, b"Moved replacement.".len() as u64);
        assert_eq!(fs::read(&path).unwrap(), b"Moved replacement.");
        assert_eq!(fs::read(&alias).unwrap(), b"Original bytes.", "move-aside must preserve hard-link isolation");
        #[cfg(windows)]
        let expected_entries = 2;
        #[cfg(not(windows))]
        let expected_entries = {
            let backup_dir =
                fs::read_dir(&d.0).unwrap().map(|e| e.unwrap().path()).find(|p| p.is_dir()).expect("backup dir should be preserved on Unix");
            assert_eq!(fs::read(backup_dir.join("backup.orig")).unwrap(), b"Original bytes.");
            3
        };
        assert_eq!(fs::read_dir(&d.0).unwrap().count(), expected_entries);

        // AtomicOnly (encrypted saves) must not move the destination aside.
        let err = write_checked_with_ops(
            &path,
            b"Encrypted attempt.",
            SavePolicy { fallback: FallbackPolicy::AtomicOnly, conditional: false, recovery_root: None },
            |_| Ok(()),
            &mut ops,
        )
        .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(fs::read(&path).unwrap(), b"Moved replacement.");
        assert_eq!(fs::read_dir(&d.0).unwrap().count(), expected_entries);
    }

    #[test]
    fn move_aside_validates_moved_backup_for_conditional_save_and_rolls_back_on_mismatch() {
        struct AlreadyExistsReplaceOps {
            destination: PathBuf,
        }
        impl SaveOps for AlreadyExistsReplaceOps {
            fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
                if to == self.destination && to.exists() {
                    return Err(io::Error::from(io::ErrorKind::AlreadyExists));
                }
                fs::rename(from, to)
            }
            fn create_dir(&self, path: &Path) -> io::Result<()> {
                RealOps.create_dir(path)
            }
            fn remove_file(&self, path: &Path) -> io::Result<()> {
                RealOps.remove_file(path)
            }
            fn remove_dir(&self, path: &Path) -> io::Result<()> {
                RealOps.remove_dir(path)
            }
            fn hard_link(&self, from: &Path, to: &Path) -> io::Result<()> {
                RealOps.hard_link(from, to)
            }
            fn restore_no_replace(&self, from: &Path, to: &Path) -> io::Result<()> {
                RealOps.restore_no_replace(from, to)
            }
        }

        let d = Scratch::new();
        let path = d.target();
        fs::write(&path, b"Original.").unwrap();
        let mut ops = AlreadyExistsReplaceOps { destination: path.clone() };
        let mut saw_backup_meta = false;
        let err = prepared(&path, b"Stale overwrite.")
            .commit_with_ops(
                &path,
                SavePolicy { fallback: FallbackPolicy::ReplaceOnly, conditional: false, recovery_root: None },
                &mut |meta| {
                    if let Some(m) = meta {
                        saw_backup_meta = true;
                        assert_eq!(m.meta.len(), b"Original.".len() as u64);
                        return Err(io::Error::other("changed on disk"));
                    }
                    Ok(())
                },
                &mut ops,
            )
            .unwrap_err();
        assert!(saw_backup_meta);
        assert!(err.to_string().contains("changed on disk"), "{err}");
        assert_eq!(fs::read(&path).unwrap(), b"Original.");
        assert_eq!(fs::read_dir(&d.0).unwrap().count(), 1);

        let data = crate::cmd::insert::base64_encode(b"Original.");
        let stamp = crate::io::verify_native_data(&path, &data).unwrap().stamp();
        let mut check = |held: Option<SaveFile<'_>>| {
            if stamp.matches_save(&path, held) { Ok(()) } else { Err(io::Error::other("changed on disk")) }
        };
        // Windows excludes another verification open while this writable handle is held.
        drop(open_protected_destination(&path, &mut check).unwrap());
        prepared(&path, b"Updated.")
            .commit_with_ops(
                &path,
                SavePolicy { fallback: FallbackPolicy::ReplaceOnly, conditional: true, recovery_root: None },
                &mut check,
                &mut ops,
            )
            .unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"Updated.");
    }

    #[test]
    fn move_aside_rolls_back_when_install_fails_and_keeps_both_if_rollback_fails() {
        struct FailInstallOps {
            destination: PathBuf,
            fail_rollback: bool,
        }
        impl SaveOps for FailInstallOps {
            fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
                if to == self.destination && to.exists() {
                    return Err(io::Error::from(io::ErrorKind::PermissionDenied));
                }
                fs::rename(from, to)
            }
            fn create_dir(&self, path: &Path) -> io::Result<()> {
                RealOps.create_dir(path)
            }
            fn remove_file(&self, path: &Path) -> io::Result<()> {
                RealOps.remove_file(path)
            }
            fn remove_dir(&self, path: &Path) -> io::Result<()> {
                RealOps.remove_dir(path)
            }
            fn hard_link(&self, from: &Path, to: &Path) -> io::Result<()> {
                RealOps.hard_link(from, to)
            }
            fn restore_no_replace(&self, from: &Path, to: &Path) -> io::Result<()> {
                if to == self.destination && from.file_name().is_some_and(|n| n.to_string_lossy().starts_with(".wordcraft-save-")) {
                    return Err(io::Error::from(io::ErrorKind::AlreadyExists));
                }
                if self.fail_rollback && to == self.destination {
                    return Err(io::Error::from(io::ErrorKind::PermissionDenied));
                }
                RealOps.restore_no_replace(from, to)
            }
        }

        let d = Scratch::new();
        let path = d.target();
        fs::write(&path, b"Original intact.").unwrap();
        let mut ops = FailInstallOps { destination: path.clone(), fail_rollback: false };
        let save = SavePolicy { fallback: FallbackPolicy::ReplaceOnly, conditional: false, recovery_root: None };
        let err = prepared(&path, b"New content.").commit_with_ops(&path, save, &mut |_| Ok(()), &mut ops).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(&path).unwrap(), b"Original intact.");
        assert_eq!(fs::read_dir(&d.0).unwrap().count(), 1);

        let mut ops_fail_rb = FailInstallOps { destination: path.clone(), fail_rollback: true };
        let err_rb = prepared(&path, b"New content.").commit_with_ops(&path, save, &mut |_| Ok(()), &mut ops_fail_rb).unwrap_err();
        assert!(err_rb.to_string().contains("restoring the previous file"), "{err_rb}");
        assert!(!path.exists());
    }

    #[test]
    fn move_aside_preserves_backup_if_moved_original_was_modified_concurrently() {
        use std::sync::Mutex;
        struct ConcurrentHandleWriteOps {
            destination: PathBuf,
            open_handle: Mutex<Option<File>>,
        }
        impl SaveOps for ConcurrentHandleWriteOps {
            fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
                if to == self.destination && to.exists() {
                    return Err(io::Error::from(io::ErrorKind::PermissionDenied));
                }
                fs::rename(from, to)
            }
            fn create_dir(&self, path: &Path) -> io::Result<()> {
                RealOps.create_dir(path)
            }
            fn remove_file(&self, path: &Path) -> io::Result<()> {
                RealOps.remove_file(path)
            }
            fn remove_dir(&self, path: &Path) -> io::Result<()> {
                RealOps.remove_dir(path)
            }
            fn hard_link(&self, from: &Path, to: &Path) -> io::Result<()> {
                RealOps.hard_link(from, to)
            }
            fn restore_no_replace(&self, from: &Path, to: &Path) -> io::Result<()> {
                RealOps.restore_no_replace(from, to)?;
                if to == self.destination
                    && let Some(mut handle) = self.open_handle.lock().unwrap().take()
                {
                    handle.seek(io::SeekFrom::Start(0))?;
                    handle.write_all(b"External edit on old inode.")?;
                    handle.flush()?;
                }
                Ok(())
            }
        }

        let d = Scratch::new();
        let path = d.target();
        fs::write(&path, b"Original 27 bytes content..").unwrap();
        let handle = OpenOptions::new().write(true).open(&path).unwrap();
        let mut ops = ConcurrentHandleWriteOps { destination: path.clone(), open_handle: Mutex::new(Some(handle)) };
        let save = SavePolicy { fallback: FallbackPolicy::ReplaceOnly, conditional: false, recovery_root: None };
        let meta = prepared(&path, b"New document.").commit_with_ops(&path, save, &mut |_| Ok(()), &mut ops).unwrap();
        assert_eq!(meta.stamp.len, b"New document.".len() as u64);
        assert_eq!(fs::read(&path).unwrap(), b"New document.");
        let backup_dir = fs::read_dir(&d.0).unwrap().map(|e| e.unwrap().path()).find(|p| p.is_dir()).expect("backup dir should be retained");
        assert_eq!(fs::read(backup_dir.join("backup.orig")).unwrap(), b"External edit on old inode.");
    }

    #[cfg(any(target_vendor = "apple", target_os = "linux"))]
    #[test]
    fn no_replace_move_uses_os_noreplace_rename_without_hard_linking() {
        use std::sync::atomic::AtomicUsize;
        struct CountHardLinkOps {
            hard_link_calls: AtomicUsize,
        }
        impl SaveOps for CountHardLinkOps {
            fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
                RealOps.rename(from, to)
            }
            fn create_dir(&self, path: &Path) -> io::Result<()> {
                RealOps.create_dir(path)
            }
            fn remove_file(&self, path: &Path) -> io::Result<()> {
                RealOps.remove_file(path)
            }
            fn remove_dir(&self, path: &Path) -> io::Result<()> {
                RealOps.remove_dir(path)
            }
            fn hard_link(&self, from: &Path, to: &Path) -> io::Result<()> {
                self.hard_link_calls.fetch_add(1, Ordering::SeqCst);
                RealOps.hard_link(from, to)
            }
            fn restore_no_replace(&self, from: &Path, to: &Path) -> io::Result<()> {
                no_replace_move_with(from, to, self)
            }
        }

        let d = Scratch::new();
        let src = d.0.join("src.tmp");
        let dst = d.target();
        fs::write(&src, b"Moved atomically.").unwrap();
        let ops = CountHardLinkOps { hard_link_calls: AtomicUsize::new(0) };
        no_replace_move_with(&src, &dst, &ops).unwrap();
        assert!(!src.exists(), "source must be moved, not left hard-linked");
        assert_eq!(fs::read(&dst).unwrap(), b"Moved atomically.");
        assert_eq!(ops.hard_link_calls.load(Ordering::SeqCst), 0);
    }

    struct NetworkShareInPlaceOps {
        destination: PathBuf,
        fail_writes: bool,
        verify_after_close: bool,
    }

    impl SaveOps for NetworkShareInPlaceOps {
        fn rename(&self, _from: &Path, _to: &Path) -> io::Result<()> {
            Err(io::Error::from(io::ErrorKind::PermissionDenied))
        }
        fn create_dir(&self, _path: &Path) -> io::Result<()> {
            Err(io::Error::from(io::ErrorKind::PermissionDenied))
        }
        fn remove_file(&self, path: &Path) -> io::Result<()> {
            RealOps.remove_file(path)
        }
        fn remove_dir(&self, path: &Path) -> io::Result<()> {
            RealOps.remove_dir(path)
        }
        fn hard_link(&self, from: &Path, to: &Path) -> io::Result<()> {
            RealOps.hard_link(from, to)
        }
        fn restore_no_replace(&self, from: &Path, to: &Path) -> io::Result<()> {
            RealOps.restore_no_replace(from, to)
        }
        fn write_new(&mut self, src_path: &Path, dst: &mut File) -> Result<(), WriteNewError> {
            if self.fail_writes {
                let new = fs::read(src_path).map_err(WriteNewError::Io)?;
                dst.write_all(&new[..new.len() / 2]).map_err(WriteNewError::Io)?;
                return Err(WriteNewError::Io(io::Error::other("injected network drop")));
            }
            default_write_new(src_path, dst)
        }
        fn verify_after_close(&self) -> bool {
            self.verify_after_close
        }
        fn is_network_volume(&self, path: &Path) -> bool {
            path == self.destination
        }
    }

    /// #4931: replacing the file fails with EBUSY. `movable`: the share still lets the file be moved away.
    #[test]
    fn a_share_that_is_busy_when_the_file_is_replaced_takes_the_save() {
        struct BusyOps {
            destination: PathBuf,
            movable: bool,
            network: bool,
            gone: bool,
        }
        impl SaveOps for BusyOps {
            fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
                if to == self.destination || !self.movable {
                    return Err(io::Error::from(io::ErrorKind::ResourceBusy));
                }
                fs::rename(from, to)
            }
            fn create_dir(&self, path: &Path) -> io::Result<()> {
                RealOps.create_dir(path)
            }
            fn remove_file(&self, path: &Path) -> io::Result<()> {
                RealOps.remove_file(path)
            }
            fn remove_dir(&self, path: &Path) -> io::Result<()> {
                RealOps.remove_dir(path)
            }
            fn hard_link(&self, from: &Path, to: &Path) -> io::Result<()> {
                RealOps.hard_link(from, to)
            }
            fn restore_no_replace(&self, from: &Path, to: &Path) -> io::Result<()> {
                RealOps.restore_no_replace(from, to)
            }
            fn is_network_volume(&self, _path: &Path) -> bool {
                self.network
            }
            fn is_gone(&self, path: &Path) -> bool {
                self.gone || is_gone(path)
            }
        }
        let save = |movable, network, fallback| {
            let (d, rec) = (Scratch::new(), Scratch::new());
            let path = d.target();
            fs::write(&path, b"Original.").unwrap();
            let policy = SavePolicy { fallback, conditional: false, recovery_root: Some(&rec.0) };
            let mut ops = BusyOps { destination: path.clone(), movable, network, gone: false };
            let saved = write_checked_with_ops(&path, b"Edited.", policy, |_| Ok(()), &mut ops);
            let staged = fs::read_dir(&d.0).unwrap().filter(|e| e.as_ref().unwrap().path() != path && e.as_ref().unwrap().path().is_file()).count();
            assert_eq!(staged, 0, "the temporary file is removed");
            (saved.map(|_| ()).map_err(|e| e.kind()), fs::read(&path).unwrap())
        };
        let (edited, original) = (b"Edited.".to_vec(), b"Original.".to_vec());
        assert_eq!(save(true, false, FallbackPolicy::ReplaceOnly), (Ok(()), edited), "the old file is moved aside");
        // A file that can't be moved is never written in place, on a network either; an encrypted save only replaces.
        let busy = Err(io::ErrorKind::ResourceBusy);
        assert_eq!(save(false, true, FallbackPolicy::AllowInPlace), (busy, original.clone()));
        assert_eq!(save(false, false, FallbackPolicy::AllowInPlace), (busy, original.clone()));
        assert_eq!(save(true, true, FallbackPolicy::AtomicOnly), (busy, original));

        // The share deleted the file before it failed, and the system still lists it: the new copy is the only one.
        // An AutoSave that asks for an unchanged file never puts it back.
        for (conditional, removed) in [(false, false), (true, false), (true, true)] {
            let d = Scratch::new();
            let path = d.target();
            fs::write(&path, b"Still listed.").unwrap();
            let mut ops = BusyOps { destination: path.clone(), movable: true, network: true, gone: true };
            let policy = SavePolicy { fallback: FallbackPolicy::AllowInPlace, conditional, recovery_root: None };
            let mut checks = 0;
            let check = |_: Option<SaveFile<'_>>| {
                checks += 1;
                if removed && checks == 2 { fs::remove_file(&path) } else { Ok(()) }
            };
            let err = write_checked_with_ops(&path, b"Edited.", policy, check, &mut ops).unwrap_err();
            let kept = fs::read_dir(&d.0).unwrap().map(|e| e.unwrap().path()).find(|p| *p != path).expect("the new copy is kept");
            assert_eq!(fs::read(&kept).unwrap(), b"Edited.");
            assert!(err.to_string().contains(&*kept.to_string_lossy()), "{err}");
        }
    }

    #[test]
    fn only_a_missing_file_is_gone() {
        let d = Scratch::new();
        assert!(is_gone(&d.target()));
        assert!(!is_gone(&d.0));
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink("nowhere", d.target()).unwrap();
            assert!(!is_gone(&d.target()), "a link to nothing is still there");
            fs::remove_file(d.target()).unwrap();
        }
        fs::write(d.target(), b"Here.").unwrap();
        assert!(!is_gone(&d.target()));
        // Listed, but opening it finds nothing; any other error says nothing about that.
        assert!(is_gone_with(&d.target(), || Err(io::Error::from(io::ErrorKind::NotFound))));
        assert!(!is_gone_with(&d.target(), || Err(io::Error::from(io::ErrorKind::PermissionDenied))));
    }

    #[test]
    fn local_disk_never_falls_back_to_in_place_even_with_allow_in_place() {
        struct LocalDiskBlockedRenameOps;
        impl SaveOps for LocalDiskBlockedRenameOps {
            fn rename(&self, _from: &Path, _to: &Path) -> io::Result<()> {
                Err(io::Error::from(io::ErrorKind::PermissionDenied))
            }
            fn create_dir(&self, _path: &Path) -> io::Result<()> {
                Err(io::Error::from(io::ErrorKind::PermissionDenied))
            }
            fn remove_file(&self, path: &Path) -> io::Result<()> {
                RealOps.remove_file(path)
            }
            fn remove_dir(&self, path: &Path) -> io::Result<()> {
                RealOps.remove_dir(path)
            }
            fn hard_link(&self, from: &Path, to: &Path) -> io::Result<()> {
                RealOps.hard_link(from, to)
            }
            fn restore_no_replace(&self, from: &Path, to: &Path) -> io::Result<()> {
                RealOps.restore_no_replace(from, to)
            }
            fn is_network_volume(&self, path: &Path) -> bool {
                RealOps.is_network_volume(path)
            }
        }

        let d = Scratch::new();
        let path = d.target();
        let alias = d.0.join("alias.docx");
        fs::write(&path, b"Local original.").unwrap();
        fs::hard_link(&path, &alias).unwrap();

        let save = SavePolicy { fallback: FallbackPolicy::AllowInPlace, conditional: false, recovery_root: None };
        let err = write_checked_with_ops(&path, b"Should fail safely.", save, |_| Ok(()), &mut LocalDiskBlockedRenameOps).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(fs::read(&path).unwrap(), b"Local original.");
        assert_eq!(fs::read(&alias).unwrap(), b"Local original.");
        assert_eq!(fs::read_dir(&d.0).unwrap().count(), 2);
    }

    #[test]
    fn network_volume_guard_recognizes_unc_and_linux_network_fuse_mounts() {
        assert!(is_windows_network_path_str(r"\\nas\share\doc.docx"));
        assert!(is_windows_network_path_str(r"//nas/share/doc.docx"));
        assert!(is_windows_network_path_str(r"\\?\UNC\nas\share\doc.docx"));
        assert!(is_windows_network_path_str(r"\\?\unc\nas\share\doc.docx"));
        assert!(is_windows_network_path_str(r"\??\UNC\nas\share\doc.docx"));
        assert!(is_windows_network_path_str(r"\\.\UNC\nas\share\doc.docx"));
        assert!(!is_windows_network_path_str(r"\\?\C:\Users\doc.docx"));
        assert!(!is_windows_network_path_str(r"\\?\Volume{12345678-1234-1234-1234-1234567890ab}\doc.docx"));
        assert!(!is_windows_network_path_str(r"\\?\GLOBALROOT\Device\HarddiskVolume1\doc.docx"));
        assert!(!is_windows_network_path_str(r"\\.\PhysicalDrive0"));
        assert!(!is_windows_network_path_str(r"\??\C:\Users\doc.docx"));
        assert!(!is_windows_network_path_str(r"\\?"));

        let mountinfo = "\
22 1 8:1 / / rw,relatime shared:1 - ext4 /dev/sda1 rw\n\
88 22 0:45 / /mnt/local-ntfs rw,relatime - fuseblk /dev/sdb1 rw\n\
89 22 0:46 / /mnt/rclone-local rw,relatime - fuse.rclone /mnt/local rw\n\
91 22 0:52 / /run/user/1000/gvfs rw,nosuid,nodev - fuse.gvfsd-fuse gvfsd-fuse rw\n\
95 22 0:58 / /mnt/nas rw,relatime - cifs //nas/share rw\n";
        assert!(!is_linux_network_fuse_mount(8, 1, mountinfo));
        assert!(!is_linux_network_fuse_mount(0, 45, mountinfo));
        assert!(is_linux_network_fuse_mount(0, 46, mountinfo));
        assert!(is_linux_network_fuse_mount(0, 52, mountinfo));
        assert!(is_linux_network_fuse_mount(0, 58, mountinfo));
    }

    #[test]
    fn persistent_recovery_root_never_uses_temp_dir() {
        let tmp = std::env::temp_dir();
        let profile_dir = if cfg!(windows) { r"C:\var\tmp\wc-profile" } else { "/var/tmp/wc-profile" };
        let profile = persistent_recovery_root_with(|k| (k == "WORDCRAFT_PROFILE_DIR").then(|| profile_dir.into())).unwrap();
        assert_eq!(profile, PathBuf::from(profile_dir).join("recovery"));

        let none = persistent_recovery_root_with(|_| None);
        assert!(none.is_none(), "missing env must fail closed instead of falling back to temp_dir");

        #[cfg(all(unix, not(target_os = "macos")))]
        {
            let xdg = persistent_recovery_root_with(|k| (k == "XDG_CONFIG_HOME").then(|| "/home/alice/.config".into())).unwrap();
            assert_eq!(xdg, PathBuf::from("/home/alice/.config/wordcraft/recovery"));
            assert_ne!(xdg, tmp);
        }
        let _ = tmp;
    }

    #[test]
    fn network_in_place_fallback_writes_into_recovery_and_restores_original_on_failure() {
        let d = Scratch::new();
        let rec = d.0.join("recovery");
        let path = d.target();
        fs::write(&path, b"Original intact bytes.").unwrap();
        let stamp_before = crate::io::file_stamp(&path).unwrap();

        let save = SavePolicy { fallback: FallbackPolicy::AllowInPlace, conditional: false, recovery_root: Some(&rec) };
        let mut fail_ops = NetworkShareInPlaceOps { destination: path.clone(), fail_writes: true, verify_after_close: false };
        let err = write_checked_with_ops(&path, b"Replacement bytes.", save, |_| Ok(()), &mut fail_ops).unwrap_err();
        assert!(err.to_string().contains("injected network drop"), "{err}");
        assert_eq!(fs::read(&path).unwrap(), b"Original intact bytes.");
        assert_eq!(crate::io::file_stamp(&path), Some(stamp_before));

        // Successful in-place write cleans up manifest and backup directory.
        let mut ok_ops = NetworkShareInPlaceOps { destination: path.clone(), fail_writes: false, verify_after_close: false };
        let meta = write_checked_with_ops(&path, b"Saved on NAS.", save, |_| Ok(()), &mut ok_ops).unwrap();
        assert_eq!(meta.stamp.len, b"Saved on NAS.".len() as u64);
        assert_eq!(fs::read(&path).unwrap(), b"Saved on NAS.");
        let ip_root = in_place_dir(&rec);
        assert!(fs::read_dir(&ip_root).unwrap().count() == 0);
    }

    /// The write fails with an I/O error and leaves `left` in the destination.
    struct LeavingOps {
        inner: NetworkShareInPlaceOps,
        left: Vec<u8>,
        remove_staged: bool,
    }

    impl LeavingOps {
        fn leave(&self, dst: &mut File) -> Result<(), WriteNewError> {
            dst.set_len(0).and_then(|()| dst.write_all(&self.left)).map_err(WriteNewError::Io)?;
            Err(WriteNewError::Io(io::Error::other("injected network drop")))
        }
    }

    impl SaveOps for LeavingOps {
        fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
            self.inner.rename(from, to)
        }
        fn create_dir(&self, path: &Path) -> io::Result<()> {
            self.inner.create_dir(path)
        }
        fn remove_file(&self, path: &Path) -> io::Result<()> {
            self.inner.remove_file(path)
        }
        fn remove_dir(&self, path: &Path) -> io::Result<()> {
            self.inner.remove_dir(path)
        }
        fn hard_link(&self, from: &Path, to: &Path) -> io::Result<()> {
            self.inner.hard_link(from, to)
        }
        fn restore_no_replace(&self, from: &Path, to: &Path) -> io::Result<()> {
            self.inner.restore_no_replace(from, to)
        }
        fn write_new(&mut self, src: &Path, dst: &mut File) -> Result<(), WriteNewError> {
            if self.remove_staged {
                fs::remove_file(src).map_err(WriteNewError::Io)?;
            }
            self.leave(dst)
        }
        fn write_new_bytes(&mut self, _bytes: &[u8], dst: &mut File) -> Result<(), WriteNewError> {
            self.leave(dst)
        }
        fn is_network_volume(&self, path: &Path) -> bool {
            self.inner.is_network_volume(path)
        }
    }

    /// Saves `new` over `old` through each in-place caller while the failing write leaves `left`.
    fn check_failed_in_place_save(old: &[u8], new: &[u8], left: &[u8], rolled_back: bool) {
        for from_bytes in [false, true] {
            let d = Scratch::new();
            let rec = d.0.join("recovery");
            let path = d.target();
            fs::write(&path, old).unwrap();
            let save = SavePolicy { fallback: FallbackPolicy::AllowInPlace, conditional: false, recovery_root: Some(&rec) };
            let inner = NetworkShareInPlaceOps { destination: path.clone(), fail_writes: false, verify_after_close: false };
            let mut ops = LeavingOps { inner, left: left.to_vec(), remove_staged: false };
            let err = if from_bytes {
                let temp = d.0.join(".wordcraft-save-old.tmp");
                fs::write(&temp, b"Leftover.").unwrap();
                let record = UndeletableInPlaceRecord {
                    path: dest_key(&path),
                    leftover_temp: temp.clone(),
                    leftover_dir: None,
                    #[cfg(unix)]
                    dev_ino: unix_dev_ino(&fs::metadata(&path).unwrap()),
                    #[cfg(unix)]
                    leftover_temp_dev_ino: unix_dev_ino(&fs::metadata(&temp).unwrap()),
                    #[cfg(windows)]
                    file_id: windows_file_id(&path).unwrap(),
                    #[cfg(windows)]
                    leftover_temp_file_id: windows_file_id(&temp).unwrap(),
                    leftover_temp_fingerprint: fingerprint_file(&temp).unwrap(),
                };
                match overwrite_in_place_from_bytes(&path, new, save, &record, &mut |_| Ok(()), &mut ops) {
                    Err(InPlaceBytesError::Other(e)) => e,
                    _ => panic!("expected the injected write failure"),
                }
            } else {
                write_checked_with_ops(&path, new, save, |_| Ok(()), &mut ops).unwrap_err()
            };
            let message = err.to_string();
            assert!(message.contains("injected network drop"), "{message}");
            if rolled_back {
                assert!(fs::read(&path).unwrap() == old, "not rolled back (from_bytes: {from_bytes}): {message}");
                continue;
            }
            assert!(fs::read(&path).unwrap() == left, "other program's bytes lost (from_bytes: {from_bytes}): {message}");
            assert!(message.contains("left as it is"), "{message}");
            let (_, rest) = message.split_once("previous file from ").unwrap();
            let (old_copy, rest) = rest.split_once(" also failed").unwrap();
            let (_, new_copy) = rest.split_once("the new copy is at ").unwrap();
            assert!(fs::read(old_copy).unwrap() == old);
            assert!(fs::read(new_copy).unwrap() == new);
        }
    }

    #[test]
    fn network_in_place_failure_keeps_another_programs_edit() {
        let old = vec![b'o'; 40_000];
        let new = vec![b'n'; 50_000];
        let mut same_length = old.clone();
        same_length[30_000] = b'x';
        check_failed_in_place_save(&old, &new, &same_length, false);
        check_failed_in_place_save(&old, &new, b"Shorter edit by another program.", false);
        // Truncated: every byte left matches, only the length gives it away.
        check_failed_in_place_save(&old, &new, &old[..100], false);
        // A cut between the two lengths: a shrinking save cannot have left it.
        let (old, new) = (vec![b'o'; 50_000], vec![b'n'; 40_000]);
        check_failed_in_place_save(&old, &new, &old[..45_000], false);
    }

    // Unix only: whether an open file can be removed on Windows depends on the file system.
    #[cfg(unix)]
    #[test]
    fn network_in_place_failure_rolls_back_after_the_staged_copy_is_gone() {
        let d = Scratch::new();
        let rec = d.0.join("recovery");
        let path = d.target();
        let (old, new) = (b"Original intact bytes.", b"Replacement bytes.");
        fs::write(&path, old).unwrap();
        let save = SavePolicy { fallback: FallbackPolicy::AllowInPlace, conditional: false, recovery_root: Some(&rec) };
        let inner = NetworkShareInPlaceOps { destination: path.clone(), fail_writes: false, verify_after_close: false };
        let mut ops = LeavingOps { inner, left: [&new[..9], &old[9..]].concat(), remove_staged: true };
        let err = write_checked_with_ops(&path, new, save, |_| Ok(()), &mut ops).unwrap_err();
        assert!(err.to_string().contains("injected network drop"), "{err}");
        assert_eq!(fs::read(&path).unwrap(), old, "{err}");
    }

    #[test]
    fn network_in_place_failure_rolls_back_a_partly_written_longer_or_shorter_file() {
        for (old_len, new_len) in [(40_000, 50_000), (50_000, 40_000)] {
            let (old, new) = (vec![b'o'; old_len], vec![b'n'; new_len]);
            // New pages around a dropped one, which still holds the old bytes.
            let mut left = vec![b'n'; 40_000];
            left[16_384..32_768].fill(b'o');
            // Shrinking keeps the old tail until the final `set_len`; past the old end a dropped page is a hole.
            if new_len < old_len {
                left.resize(old_len, b'o');
            } else {
                left.resize(45_000, 0);
            }
            check_failed_in_place_save(&old, &new, &left, true);
        }
    }

    #[test]
    fn network_in_place_failure_cleanup_removes_manifest_before_orphaned_backup() {
        struct KeepBackupFileOps {
            inner: NetworkShareInPlaceOps,
        }
        impl SaveOps for KeepBackupFileOps {
            fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
                self.inner.rename(from, to)
            }
            fn create_dir(&self, path: &Path) -> io::Result<()> {
                self.inner.create_dir(path)
            }
            fn remove_file(&self, path: &Path) -> io::Result<()> {
                if path.file_name().is_some_and(|n| n == "backup.bin") {
                    return Err(io::Error::from(io::ErrorKind::PermissionDenied));
                }
                self.inner.remove_file(path)
            }
            fn remove_dir(&self, path: &Path) -> io::Result<()> {
                self.inner.remove_dir(path)
            }
            fn hard_link(&self, from: &Path, to: &Path) -> io::Result<()> {
                self.inner.hard_link(from, to)
            }
            fn restore_no_replace(&self, from: &Path, to: &Path) -> io::Result<()> {
                self.inner.restore_no_replace(from, to)
            }
            fn is_network_volume(&self, path: &Path) -> bool {
                self.inner.is_network_volume(path)
            }
            fn verify_after_close(&self) -> bool {
                false
            }
        }

        let d = Scratch::new();
        let rec = d.0.join("recovery");
        let path = d.target();
        fs::write(&path, b"Before save.").unwrap();
        let save = SavePolicy { fallback: FallbackPolicy::AllowInPlace, conditional: false, recovery_root: Some(&rec) };
        let mut ops =
            KeepBackupFileOps { inner: NetworkShareInPlaceOps { destination: path.clone(), fail_writes: false, verify_after_close: false } };
        write_checked_with_ops(&path, b"After save.", save, |_| Ok(()), &mut ops).unwrap();
        let ip_entries: Vec<PathBuf> = fs::read_dir(in_place_dir(&rec)).unwrap().map(|e| e.unwrap().path()).collect();
        assert_eq!(ip_entries.len(), 1);
        assert!(
            !ip_entries[0].join("manifest.json").exists(),
            "manifest.json must be removed first so orphaned backup.bin is swept on recovery scan"
        );
        assert!(ip_entries[0].join("backup.bin").exists());
    }

    #[test]
    fn failed_manifest_delete_moves_the_manifest_aside_so_the_record_is_swept() {
        struct KeepManifestOps {
            inner: NetworkShareInPlaceOps,
        }
        impl SaveOps for KeepManifestOps {
            fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
                self.inner.rename(from, to)
            }
            fn create_dir(&self, path: &Path) -> io::Result<()> {
                self.inner.create_dir(path)
            }
            fn remove_file(&self, path: &Path) -> io::Result<()> {
                if path.file_name().is_some_and(|n| n == "manifest.json") {
                    return Err(io::Error::from(io::ErrorKind::PermissionDenied));
                }
                self.inner.remove_file(path)
            }
            fn remove_dir(&self, path: &Path) -> io::Result<()> {
                self.inner.remove_dir(path)
            }
            fn hard_link(&self, from: &Path, to: &Path) -> io::Result<()> {
                self.inner.hard_link(from, to)
            }
            fn restore_no_replace(&self, from: &Path, to: &Path) -> io::Result<()> {
                self.inner.restore_no_replace(from, to)
            }
            fn is_network_volume(&self, path: &Path) -> bool {
                self.inner.is_network_volume(path)
            }
            fn verify_after_close(&self) -> bool {
                false
            }
        }

        let d = Scratch::new();
        let rec = d.0.join("recovery");
        let path = d.target();
        fs::write(&path, b"Before save.").unwrap();
        let save = SavePolicy { fallback: FallbackPolicy::AllowInPlace, conditional: false, recovery_root: Some(&rec) };
        let mut ops = KeepManifestOps { inner: NetworkShareInPlaceOps { destination: path.clone(), fail_writes: false, verify_after_close: false } };
        write_checked_with_ops(&path, b"After save.", save, |_| Ok(()), &mut ops).unwrap();
        let ip_entries: Vec<PathBuf> = fs::read_dir(in_place_dir(&rec)).unwrap().map(|e| e.unwrap().path()).collect();
        assert_eq!(ip_entries.len(), 1);
        assert!(!ip_entries[0].join("manifest.json").exists(), "a manifest that cannot be deleted must not stay listed as a record");
        let pending =
            fs::read_dir(&ip_entries[0]).unwrap().filter(|e| e.as_ref().unwrap().file_name().to_string_lossy().starts_with("manifest-")).count();
        assert_eq!(pending, 1, "the manifest is moved to a pending name the recovery scan sweeps");
        assert!(!ip_entries[0].join("backup.bin").exists(), "the remaining files are still deleted");
    }

    #[cfg(unix)]
    #[test]
    fn unix_conditional_in_place_refusal_preserves_original_os_error() {
        let d = Scratch::new();
        let rec = d.0.join("recovery");
        let path = d.target();
        fs::write(&path, b"Original.").unwrap();
        let save = SavePolicy { fallback: FallbackPolicy::AllowInPlace, conditional: true, recovery_root: Some(&rec) };
        let mut ops = NetworkShareInPlaceOps { destination: path.clone(), fail_writes: false, verify_after_close: false };
        let err = prepared(&path, b"AutoSave.").commit_with_ops(&path, save, &mut |_| Ok(()), &mut ops).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied, "must preserve original OS error kind: {err}");
        assert!(err.to_string().contains("cannot exclude concurrent writers"), "{err}");
    }

    #[cfg(unix)]
    #[test]
    fn bounded_lock_returns_would_block_instead_of_hanging() {
        let d = Scratch::new();
        let path = d.target();
        fs::write(&path, b"Locked.").unwrap();
        let holder = OpenOptions::new().read(true).write(true).open(&path).unwrap();
        holder.lock().unwrap();
        let contender = OpenOptions::new().read(true).write(true).open(&path).unwrap();
        let err = try_lock_bounded(&contender, &[0, 0]).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::WouldBlock);
    }

    #[test]
    fn repeated_network_in_place_saves_reuse_undeletable_dest_and_recover_when_deletable() {
        use std::sync::atomic::AtomicBool;
        struct ToggleDeleteNetworkOps {
            destination: PathBuf,
            allow_delete: AtomicBool,
        }
        impl SaveOps for ToggleDeleteNetworkOps {
            fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
                if to == self.destination && !self.allow_delete.load(Ordering::SeqCst) {
                    return Err(io::Error::from(io::ErrorKind::PermissionDenied));
                }
                fs::rename(from, to)
            }
            fn create_dir(&self, _path: &Path) -> io::Result<()> {
                Err(io::Error::from(io::ErrorKind::PermissionDenied))
            }
            fn remove_file(&self, path: &Path) -> io::Result<()> {
                if !self.allow_delete.load(Ordering::SeqCst) && path.file_name().is_some_and(|n| n.to_string_lossy().starts_with(".wordcraft-save-"))
                {
                    return Err(io::Error::from(io::ErrorKind::PermissionDenied));
                }
                RealOps.remove_file(path)
            }
            fn remove_dir(&self, path: &Path) -> io::Result<()> {
                RealOps.remove_dir(path)
            }
            fn hard_link(&self, from: &Path, to: &Path) -> io::Result<()> {
                RealOps.hard_link(from, to)
            }
            fn restore_no_replace(&self, from: &Path, to: &Path) -> io::Result<()> {
                RealOps.restore_no_replace(from, to)
            }
            fn is_network_volume(&self, path: &Path) -> bool {
                path == self.destination
            }
            fn verify_after_close(&self) -> bool {
                false
            }
        }

        let d = Scratch::new();
        let rec = d.0.join("recovery");
        let path = d.target();
        let alias = d.0.join("alias.docx");
        fs::write(&path, b"Original.").unwrap();
        let save = SavePolicy { fallback: FallbackPolicy::AllowInPlace, conditional: false, recovery_root: Some(&rec) };
        let mut ops = ToggleDeleteNetworkOps { destination: path.clone(), allow_delete: AtomicBool::new(false) };

        write_checked_with_ops(&path, b"In-place 1.", save, |_| Ok(()), &mut ops).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"In-place 1.");
        assert_eq!(fs::read_dir(&d.0).unwrap().filter(|e| e.as_ref().unwrap().path() != rec).count(), 2);

        // Second save reuses direct in-place path without creating another undeletable temp file.
        write_checked_with_ops(&path, b"In-place 2.", save, |_| Ok(()), &mut ops).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"In-place 2.");
        assert_eq!(fs::read_dir(&d.0).unwrap().filter(|e| e.as_ref().unwrap().path() != rec).count(), 2);

        // Once deletion becomes available, recheck cleans up old temp and resumes atomic rename.
        ops.allow_delete.store(true, Ordering::SeqCst);
        fs::hard_link(&path, &alias).unwrap();
        write_checked_with_ops(&path, b"Replaced 3.", save, |_| Ok(()), &mut ops).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"Replaced 3.");
        assert_eq!(fs::read(&alias).unwrap(), b"In-place 2.");
        clear_undeletable_in_place_dest(&path);
    }

    #[test]
    fn undeletable_probe_dir_cleaned_up_when_leftover_temp_removed_externally() {
        let d = Scratch::new();
        let path = d.target();
        fs::write(&path, b"Destination.").unwrap();
        let temp = d.0.join(".wordcraft-save-ext.tmp");
        fs::write(&temp, b"Leftover temp.").unwrap();
        let probe_dir = d.0.join(".wordcraft-save-backup-dir-ext-1.tmp");
        fs::create_dir(&probe_dir).unwrap();
        fs::write(probe_dir.join("probe-1"), b"1").unwrap();
        fs::write(probe_dir.join("probe-2"), b"2").unwrap();

        record_undeletable_in_place_dest_with_dir(&path, &temp, Some(probe_dir.clone()));
        fs::remove_file(&temp).unwrap();

        assert!(!should_reuse_undeletable_in_place(&path, &RealOps));
        assert!(!probe_dir.exists(), "probe dir must be cleaned up even when leftover_temp is already gone");
        clear_undeletable_in_place_dest(&path);
    }

    #[test]
    fn private_backup_refuses_file_exceeding_300_mib_limit() {
        let d = Scratch::new();
        let rec = d.0.join("recovery");
        let path = d.target();
        let mut f = OpenOptions::new().read(true).write(true).create(true).truncate(true).open(&path).unwrap();
        f.set_len(MAX_IN_PLACE_BACKUP_BYTES + 1).unwrap();
        let err = match PrivateBackup::create_from(&mut f, &path, Some(&rec)) {
            Ok(_) => panic!("expected oversized file to be rejected"),
            Err(err) => err,
        };
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        assert!(err.to_string().contains("300 MiB"), "{err}");
    }

    #[cfg(unix)]
    #[test]
    fn unix_capture_protected_stamp_does_not_adopt_a_late_edit() {
        let d = Scratch::new();
        let path = d.target();
        fs::write(&path, b"saved").unwrap();
        let f = OpenOptions::new().read(true).write(true).open(&path).unwrap();
        let saved = capture_protected_stamp(f, &path, true, |guard| {
            file_equals_bytes(guard, b"saved").map_err(WriteNewError::into_io)?;
            fs::write(&path, b"later edit")
        })
        .unwrap();
        assert_eq!(saved.stamp.len, 5);
        assert!(!saved.stamp.matches_path(&path));
    }

    #[cfg(unix)]
    #[test]
    fn unix_capture_protected_stamp_verifies_after_capturing_stamp() {
        let d = Scratch::new();
        let path = d.target();
        fs::write(&path, b"Expected bytes.").unwrap();
        let f = OpenOptions::new().read(true).write(true).open(&path).unwrap();
        let mut saw_same_stamp = false;
        let meta = capture_protected_stamp(f, &path, true, |guard| {
            let expected = fs::metadata(&path)?;
            saw_same_stamp = same_unix_file(&guard.metadata()?, &expected);
            file_equals_bytes(guard, b"Expected bytes.").map_err(WriteNewError::into_io)
        })
        .unwrap();
        assert!(saw_same_stamp);
        assert_eq!(meta.stamp.len, b"Expected bytes.".len() as u64);

        let f2 = OpenOptions::new().read(true).write(true).open(&path).unwrap();
        let err = capture_protected_stamp(f2, &path, true, |guard| file_equals_bytes(guard, b"Different bytes.").map_err(WriteNewError::into_io))
            .unwrap_err();
        assert!(err.to_string().contains("modified concurrently"), "{err}");

        let f3 = OpenOptions::new().read(true).write(true).open(&path).unwrap();
        let err_replaced = capture_protected_stamp(f3, &path, true, |guard| {
            file_equals_bytes(guard, b"Expected bytes.").map_err(WriteNewError::into_io)?;
            fs::remove_file(&path)?;
            fs::write(&path, b"Replaced during verify.")?;
            Ok(())
        })
        .unwrap_err();
        assert!(err_replaced.to_string().contains("replaced during in-place save"), "{err_replaced}");
    }

    #[cfg(unix)]
    #[test]
    fn repeated_in_place_save_refuses_when_opened_handle_identity_differs() {
        let d = Scratch::new();
        let rec = d.0.join("recovery");
        let path = d.target();
        fs::write(&path, b"Original.").unwrap();
        let temp = d.0.join(".wordcraft-save-old.tmp");
        fs::write(&temp, b"Leftover.").unwrap();

        let original_meta = fs::symlink_metadata(&path).unwrap();
        let temp_meta = fs::symlink_metadata(&temp).unwrap();
        let mut stale_record = UndeletableInPlaceRecord {
            path: dest_key(&path),
            leftover_temp: temp.clone(),
            leftover_dir: None,
            dev_ino: unix_dev_ino(&original_meta),
            leftover_temp_dev_ino: unix_dev_ino(&temp_meta),
            leftover_temp_fingerprint: fingerprint_file(&temp).unwrap(),
        };
        // Swap the destination to a new inode so the opened handle no longer matches `stale_record`.
        fs::remove_file(&path).unwrap();
        fs::write(&path, b"Swapped file.").unwrap();
        let swapped_meta = fs::symlink_metadata(&path).unwrap();
        if unix_dev_ino(&swapped_meta) == stale_record.dev_ino {
            stale_record.dev_ino.1 = stale_record.dev_ino.1.wrapping_add(1);
        }

        let save = SavePolicy { fallback: FallbackPolicy::AllowInPlace, conditional: false, recovery_root: Some(&rec) };
        let mut ops = NetworkShareInPlaceOps { destination: path.clone(), fail_writes: false, verify_after_close: false };
        let err = match overwrite_in_place_from_bytes(&path, b"Should not overwrite.", save, &stale_record, &mut |_| Ok(()), &mut ops) {
            Ok(_) => panic!("expected mismatched handle identity to be rejected"),
            Err(err) => err,
        };
        assert!(matches!(err, InPlaceBytesError::OpenFailed));
        assert_eq!(fs::read(&path).unwrap(), b"Swapped file.");
        assert!(!in_place_dir(&rec).exists(), "no backup or write should occur on identity mismatch");
    }

    #[cfg(unix)]
    #[test]
    fn move_aside_retains_backup_when_lock_protection_is_unavailable() {
        struct MoveAsideOnlyOps {
            destination: PathBuf,
        }
        impl SaveOps for MoveAsideOnlyOps {
            fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
                if to == self.destination && to.exists() {
                    return Err(io::Error::from(io::ErrorKind::PermissionDenied));
                }
                fs::rename(from, to)
            }
            fn create_dir(&self, path: &Path) -> io::Result<()> {
                RealOps.create_dir(path)
            }
            fn remove_file(&self, path: &Path) -> io::Result<()> {
                RealOps.remove_file(path)
            }
            fn remove_dir(&self, path: &Path) -> io::Result<()> {
                RealOps.remove_dir(path)
            }
            fn hard_link(&self, from: &Path, to: &Path) -> io::Result<()> {
                RealOps.hard_link(from, to)
            }
            fn restore_no_replace(&self, from: &Path, to: &Path) -> io::Result<()> {
                RealOps.restore_no_replace(from, to)
            }
        }

        let d = Scratch::new();
        let path = d.target();
        fs::write(&path, b"Original locked.").unwrap();
        let lock_holder = OpenOptions::new().read(true).open(&path).unwrap();
        lock_holder.lock().unwrap();

        let mut ops = MoveAsideOnlyOps { destination: path.clone() };
        let save = SavePolicy { fallback: FallbackPolicy::ReplaceOnly, conditional: true, recovery_root: None };
        let meta = prepared(&path, b"Replacement.").commit_with_ops(&path, save, &mut |_| Ok(()), &mut ops).unwrap();
        assert_eq!(meta.stamp.len, b"Replacement.".len() as u64);
        assert_eq!(fs::read(&path).unwrap(), b"Replacement.");
        let backup_dir = fs::read_dir(&d.0).unwrap().map(|e| e.unwrap().path()).find(|p| p.is_dir()).expect("backup dir should be kept");
        assert_eq!(fs::read(backup_dir.join("backup.orig")).unwrap(), b"Original locked.");
    }

    #[cfg(unix)]
    #[test]
    fn unix_open_protected_destination_handle_rejects_readonly_while_move_aside_allows_it() {
        let d = Scratch::new();
        let path = d.target();
        fs::write(&path, b"Read-only on Unix.").unwrap();
        let mut perms = fs::metadata(&path).unwrap().permissions();
        perms.set_readonly(true);
        fs::set_permissions(&path, perms).unwrap();

        assert!(eligible_existing_regular_file(&path), "move-aside must remain eligible for read-only files on Unix");
        let err = open_protected_destination_handle(&path).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
        assert!(err.to_string().contains("read-only"), "{err}");

        let writable = std::os::unix::fs::PermissionsExt::from_mode(0o644);
        let _ = fs::set_permissions(&path, writable);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn retirement_does_not_unlink_a_substituted_backup() {
        let d = Scratch::new();
        let path = d.0.join("backup.orig");
        fs::write(&path, b"original").unwrap();
        let mut guard = lock_backup_file_if_present(&path).unwrap().unwrap();
        let fp = fingerprint_open_file(&mut guard).unwrap();
        fs::rename(&path, d.0.join("other")).unwrap();
        fs::write(&path, b"successor").unwrap();
        assert!(!retire_verified_backup(&d.0, &mut guard, fp));
        assert_eq!(fs::read(path).unwrap(), b"successor");
    }

    #[cfg(unix)]
    #[test]
    fn move_aside_bounds_retained_unix_backups_by_count_and_age_and_cleans_backup_orig() {
        struct NoReplaceRenameOps {
            destination: PathBuf,
        }
        impl SaveOps for NoReplaceRenameOps {
            fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
                if to == self.destination && to.exists() {
                    return Err(io::Error::from(io::ErrorKind::PermissionDenied));
                }
                fs::rename(from, to)
            }
            fn create_dir(&self, path: &Path) -> io::Result<()> {
                RealOps.create_dir(path)
            }
            fn remove_file(&self, path: &Path) -> io::Result<()> {
                RealOps.remove_file(path)
            }
            fn remove_dir(&self, path: &Path) -> io::Result<()> {
                RealOps.remove_dir(path)
            }
            fn hard_link(&self, from: &Path, to: &Path) -> io::Result<()> {
                RealOps.hard_link(from, to)
            }
            fn restore_no_replace(&self, from: &Path, to: &Path) -> io::Result<()> {
                RealOps.restore_no_replace(from, to)
            }
        }

        let d = Scratch::new();
        let path = d.target();
        fs::write(&path, b"Version 0.").unwrap();

        let expired_dir = d.0.join(".wordcraft-save-backup-dir-old-0.tmp");
        fs::create_dir(&expired_dir).unwrap();
        let expired_file = expired_dir.join("backup.orig");
        fs::write(&expired_file, b"Expired original.").unwrap();
        let old_time = std::time::SystemTime::now() - RETAINED_BACKUP_MAX_AGE - std::time::Duration::from_secs(60);
        File::options().write(true).open(&expired_file).unwrap().set_modified(old_time).unwrap();
        fs::write(expired_dir.join("committed"), fingerprint_file(&expired_file).unwrap().encode()).unwrap();
        File::open(&expired_dir).unwrap().set_modified(old_time).unwrap();

        let uncommitted_dir = d.0.join(".wordcraft-save-backup-dir-rollback-0.tmp");
        fs::create_dir(&uncommitted_dir).unwrap();
        let uncommitted_file = uncommitted_dir.join("backup.orig");
        fs::write(&uncommitted_file, b"Failed rollback original.").unwrap();
        File::options().write(true).open(&uncommitted_file).unwrap().set_modified(old_time).unwrap();
        File::open(&uncommitted_dir).unwrap().set_modified(old_time).unwrap();

        let changed_dir = d.0.join(".wordcraft-save-backup-dir-changed-0.tmp");
        fs::create_dir(&changed_dir).unwrap();
        let changed_file = changed_dir.join("backup.orig");
        fs::write(&changed_file, b"Original before late write.").unwrap();
        let before_fp = fingerprint_file(&changed_file).unwrap().encode();
        fs::write(changed_dir.join("committed"), before_fp).unwrap();
        fs::write(&changed_file, b"Original with late write.").unwrap();
        File::options().write(true).open(&changed_file).unwrap().set_modified(old_time).unwrap();
        File::open(&changed_dir).unwrap().set_modified(old_time).unwrap();

        let mut ops = NoReplaceRenameOps { destination: path.clone() };
        let save = SavePolicy { fallback: FallbackPolicy::ReplaceOnly, conditional: false, recovery_root: None };
        for i in 1..=5 {
            let content = format!("Version {i}.");
            write_checked_with_ops(&path, content.as_bytes(), save, |_| Ok(()), &mut ops).unwrap();
        }
        assert!(!expired_dir.exists(), "expired backup dir and backup.orig must be cleaned up");
        assert!(uncommitted_file.exists(), "uncommitted failed-rollback backup.orig must not be pruned");
        assert!(changed_file.exists(), "backup.orig modified after verification must not be pruned");
        let backup_dirs: Vec<PathBuf> =
            fs::read_dir(&d.0).unwrap().map(|e| e.unwrap().path()).filter(|p| p.is_dir() && p != &uncommitted_dir && p != &changed_dir).collect();
        assert_eq!(backup_dirs.len(), MAX_RETAINED_BACKUP_DIRS_PER_FOLDER);
        let retained_contents: Vec<Vec<u8>> = backup_dirs.iter().map(|dir| fs::read(dir.join("backup.orig")).unwrap()).collect();
        assert!(retained_contents.iter().any(|b| b == b"Version 4."), "latest overwritten version should remain protected");

        let probe_and_orig = d.0.join(".wordcraft-save-backup-dir-mix-9.tmp");
        fs::create_dir(&probe_and_orig).unwrap();
        fs::write(probe_and_orig.join("backup.orig"), b"orig").unwrap();
        fs::write(probe_and_orig.join("probe-1"), b"1").unwrap();
        fs::write(probe_and_orig.join("probe-2"), b"2").unwrap();
        assert!(cleanup_backup_dir(&probe_and_orig, &RealOps));
        assert!(!probe_and_orig.exists());
    }

    #[test]
    fn orphan_cleanup_leaves_a_stage_that_resumed_after_the_scan() {
        let scratch = Scratch::new();
        let dir = scratch.0.join(".wordcraft-save-backup-dir-1-3.tmp");
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("backup.orig"), b"resumed").unwrap();
        cleanup_orphan_probes(&dir, &RealOps);
        assert_eq!(fs::read(dir.join("backup.orig")).unwrap(), b"resumed");
    }

    #[test]
    fn retention_rechecks_the_backup_after_a_late_write() {
        let scratch = Scratch::new();
        let dir = scratch.0.join(".wordcraft-save-backup-dir-1-2.tmp");
        fs::create_dir(&dir).unwrap();
        let original = dir.join("backup.orig");
        fs::write(&original, b"before").unwrap();
        let scanned = fingerprint_file(&original).unwrap();
        fs::write(dir.join("committed"), scanned.encode()).unwrap();
        fs::write(&original, b"edited").unwrap();
        assert!(!cleanup_checked(&dir, &RealOps, Some(scanned)));
        assert_eq!(fs::read(original).unwrap(), b"edited");
    }

    #[test]
    fn file_fingerprint_decode_rejects_malformed_timestamps_without_panicking() {
        let valid_time = std::time::UNIX_EPOCH + std::time::Duration::new(1_700_000_000, 123_456_789);
        let valid_fp = FileFingerprint { len: 42, modified: Some(valid_time), h1: 0xdead_beef, h2: 0xcafe_babe };
        assert_eq!(FileFingerprint::decode(&valid_fp.encode()), Some(valid_fp));

        let none_fp = FileFingerprint { len: 7, modified: None, h1: 1, h2: 2 };
        assert_eq!(FileFingerprint::decode(&none_fp.encode()), Some(none_fp));

        assert!(FileFingerprint::decode("10:0000000000000001:0000000000000002:100:1000000000").is_none());
        assert!(FileFingerprint::decode("10:0000000000000001:0000000000000002:18446744073709551615:1000000000").is_none());
        assert!(FileFingerprint::decode("10:0000000000000001:0000000000000002:18446744073709551615:0").is_none());

        let d = Scratch::new();
        let target = d.target();
        fs::write(&target, b"Current.").unwrap();
        let malformed_dir = d.0.join(".wordcraft-save-backup-dir-badts-0.tmp");
        fs::create_dir(&malformed_dir).unwrap();
        let malformed_orig = malformed_dir.join("backup.orig");
        fs::write(&malformed_orig, b"Malformed timestamp backup.").unwrap();
        fs::write(malformed_dir.join("committed"), "10:0000000000000001:0000000000000002:18446744073709551615:1000000000").unwrap();

        prune_retained_backup_dirs(&target, None, &RealOps);
        assert!(malformed_orig.exists(), "malformed committed record must be skipped without panicking or deleting backup.orig");
    }
}
