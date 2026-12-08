//! Sibling temporary files owned by one save. The destination changes only after preparation
//! succeeds; concurrent saves have separate files and the last successful replacement wins.
//!
//! When the folder refuses the temporary file (macOS privacy protection, #2138, or a read-only
//! folder), an existing destination is never written in place: it is left exactly as it was and
//! the error says to use Save As to another folder or to give WordCraft access to this one. Only
//! a destination that doesn't exist yet, so has no previous version to lose, is created directly;
//! a failed direct write removes it again.
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

/// Specific destination files where replacement already failed and deleting the sibling staged
/// temporary file after an in-place commit was denied (`PermissionDenied`, e.g. a Create+Write
/// without Delete share). Tracked per-destination with the leftover temp path (plus any leftover
/// backup probe folder) and leftover temp identity/fingerprint—and destination `(dev, ino)` on
/// Unix—so subsequent in-place saves can recheck delete support, permissions, and identity before
/// skipping sibling staging (#10034).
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
    leftover_temp_fingerprint: FileFingerprint,
}

/// Fallback strategy when atomic rename replacement is refused by a share or filesystem (#10034).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum FallbackPolicy {
    /// Atomic rename replacement only (no sibling backup move, no in-place copy): used when
    /// encrypting with a password so a failed cleanup or interruption cannot leave plaintext behind.
    AtomicOnly,
    /// Replacement only (atomic rename or exclusive-folder backup-and-rename, never in-place):
    /// used for exports, `copy: true`, PDFs, and public checked writers so hard links are preserved.
    ///
    /// When atomic replacement is refused, conditional (`ifUnchanged`) saves still validate the
    /// moved backup before installing the replacement and never fall back to an in-place write.
    ReplaceOnly,
    /// Full fallback chain including backed-up in-place overwrite: enabled only for ordinary
    /// unencrypted document saves.
    AllowInPlace,
}

/// Writes `bytes` safely to `path`, replacing an existing destination atomically via a
/// temporary file. If the destination's folder refuses the temporary file, a new file
/// is created directly and removed on failure; an existing file is left untouched.
pub(super) fn write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    write_checked(path, bytes, FallbackPolicy::ReplaceOnly, false, |_| Ok(())).map(|_| ())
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
    check: impl FnMut(Option<&fs::Metadata>) -> io::Result<()>,
) -> io::Result<fs::Metadata> {
    write_checked_with_ops(path, bytes, policy, conditional, check, &mut RealOps)
}

fn write_checked_with_ops(
    path: &Path,
    bytes: &[u8],
    policy: FallbackPolicy,
    conditional: bool,
    mut check: impl FnMut(Option<&fs::Metadata>) -> io::Result<()>,
    ops: &mut impl SaveOps,
) -> io::Result<fs::Metadata> {
    let permissions = match fs::metadata(path) {
        Ok(meta) if meta.is_file() => Some(meta.permissions()),
        Ok(_) => None,
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        Err(e) => return Err(e),
    };
    // On Windows, `Permissions` only tracks `FILE_ATTRIBUTE_READONLY`. Stop before creating a
    // temporary file if the destination is read-only; if it isn't, a fresh temporary file is
    // already writable, so skip `set_permissions` (which issues `SetFileInformationByHandle` and
    // fails with `ERROR_ACCESS_DENIED` on some SMB/NAS shares, #10034).
    if cfg!(windows) && permissions.as_ref().is_some_and(fs::Permissions::readonly) {
        check(None)?;
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, "file is read-only"));
    }
    if policy == FallbackPolicy::AllowInPlace && (!conditional || cfg!(windows)) && should_reuse_undeletable_in_place(path, ops) {
        match overwrite_in_place_from_bytes(path, bytes, conditional, &mut check, ops) {
            Ok(meta) => return Ok(meta),
            Err(InPlaceBytesError::OpenFailed) => {
                // Destination may no longer accept a writable open; clear the stale record and
                // fall back to normal replacement.
                clear_undeletable_in_place_dest(path);
            }
            Err(InPlaceBytesError::Other(e)) => return Err(explain(e)),
        }
    }
    // A new document gets the usual mode (0666 less the umask); a replaced one keeps its own,
    // and its temporary file stays private until that mode is applied.
    let private = permissions.is_some();
    let written = replace_with_ops(
        path,
        private,
        policy,
        conditional,
        &mut check,
        |file| {
            file.write_all(bytes)?;
            if cfg!(unix)
                && let Some(permissions) = permissions
            {
                keep_permissions(file.set_permissions(permissions))?;
            }
            // Synchronize the prepared file before replacing the destination. Directory durability
            // and network-filesystem/power-loss guarantees are outside this operation's contract.
            sync_file(file)
        },
        ops,
    );
    written.map_err(explain)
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
/// There is no mode to keep there, so the save goes on; any other failure still stops it.
fn keep_permissions(set: io::Result<()>) -> io::Result<()> {
    match set {
        Err(e) if not_supported(&e) => Ok(()),
        set => set,
    }
}

/// ENOTSUP and EOPNOTSUPP, which std doesn't count as `Unsupported` (only ENOSYS), plus that kind
/// and `ENOTTY` on Linux/Android (`kio-fuse` reports unsupported `fchmod` that way, #6924).
fn not_supported(e: &io::Error) -> bool {
    const CODES: &[i32] = if cfg!(any(target_os = "linux", target_os = "android")) {
        &[25, 95]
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

#[cfg_attr(not(test), allow(dead_code))]
fn replace_with(
    path: &Path,
    private: bool,
    policy: FallbackPolicy,
    check: &mut impl FnMut(Option<&fs::Metadata>) -> io::Result<()>,
    prepare: impl FnOnce(&mut File) -> io::Result<()>,
) -> io::Result<fs::Metadata> {
    replace_with_ops(path, private, policy, false, check, prepare, &mut RealOps)
}

fn replace_with_ops(
    path: &Path,
    private: bool,
    policy: FallbackPolicy,
    conditional: bool,
    check: &mut impl FnMut(Option<&fs::Metadata>) -> io::Result<()>,
    prepare: impl FnOnce(&mut File) -> io::Result<()>,
    ops: &mut impl SaveOps,
) -> io::Result<fs::Metadata> {
    let mut temp = match Temporary::create(path, private) {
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
    if let Err(err) = prepare(temp.file()?).and_then(|()| check(None)) {
        return Err(temp.discard_reporting(err, ops));
    }
    temp.commit_with_ops(path, policy, conditional, check, ops)
}

/// No temporary file may be created beside `path` (`refused` says why). A file that doesn't exist
/// yet is created directly (there is no previous version to lose) and removed again if the save
/// fails. Anything already at `path` is left untouched: overwriting it in place could destroy the
/// only copy, so the error says how to save safely instead.
fn create_directly(path: &Path, refused: io::Error, prepare: impl FnOnce(&mut File) -> io::Result<()>) -> io::Result<fs::Metadata> {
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
    // Closed before its metadata is read: Windows settles a file's last-write time only then.
    let failed = match prepare(&mut file) {
        Ok(()) => {
            drop(file);
            return fs::metadata(path);
        }
        Err(failed) => failed,
    };
    drop(file);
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

fn dest_key(destination: &Path) -> PathBuf {
    fs::canonicalize(destination).unwrap_or_else(|_| destination.to_path_buf())
}

#[cfg(unix)]
fn unix_dev_ino(meta: &fs::Metadata) -> (u64, u64) {
    use std::os::unix::fs::MetadataExt;
    (meta.dev(), meta.ino())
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
    fingerprint_file(&record.leftover_temp).is_ok_and(|fp| fp == record.leftover_temp_fingerprint)
}

fn should_reuse_undeletable_in_place(destination: &Path, ops: &impl SaveOps) -> bool {
    let key = dest_key(destination);
    let record = IN_PLACE_UNDELETABLE_DESTS.lock().ok().and_then(|paths| paths.iter().find(|r| r.path == key).cloned());
    let Some(record) = record else {
        return false;
    };
    // Verify current file eligibility and identity before relying on a recorded cleanup denial.
    let Ok(meta) = fs::symlink_metadata(destination) else {
        clear_undeletable_in_place_record(&record);
        return false;
    };
    if !meta.is_file() || meta.file_type().is_symlink() || (cfg!(windows) && meta.permissions().readonly()) {
        clear_undeletable_in_place_record(&record);
        return false;
    }
    #[cfg(unix)]
    if unix_dev_ino(&meta) != record.dev_ino {
        clear_undeletable_in_place_record(&record);
        return false;
    }
    // Confirm the leftover temp still matches the file created by this process before attempting
    // deletion; if it was already removed externally, still clean up any leftover probe folder.
    if matches!(fs::symlink_metadata(&record.leftover_temp), Err(e) if e.kind() == io::ErrorKind::NotFound) {
        if let Some(dir) = &record.leftover_dir {
            cleanup_probe_dir(dir, ops);
        }
        clear_undeletable_in_place_record(&record);
        return false;
    }
    if !confirm_leftover_temp_identity(&record) {
        clear_undeletable_in_place_record(&record);
        return false;
    }
    // Recheck whether deletion is still denied by attempting to clean up the prior leftover temp
    // file (creates zero new files on the share). If it succeeds or is already gone, clear the
    // stale record and attempt normal replacement.
    match ops.remove_file(&record.leftover_temp) {
        Ok(()) => {
            if let Some(dir) = &record.leftover_dir {
                cleanup_probe_dir(dir, ops);
            }
            clear_undeletable_in_place_record(&record);
            false
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            if let Some(dir) = &record.leftover_dir {
                cleanup_probe_dir(dir, ops);
            }
            clear_undeletable_in_place_record(&record);
            false
        }
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => true,
        Err(_) => {
            clear_undeletable_in_place_record(&record);
            false
        }
    }
}

fn cleanup_probe_dir(dir: &Path, ops: &impl SaveOps) {
    let Some(name) = dir.file_name().and_then(|n| n.to_str()) else {
        return;
    };
    if !name.starts_with(".wordcraft-save-backup-dir-") {
        return;
    }
    let _ = ops.remove_file(&dir.join("probe-1"));
    let _ = ops.remove_file(&dir.join("probe-2"));
    let _ = ops.remove_dir(dir);
}

#[cfg_attr(not(test), allow(dead_code))]
fn record_undeletable_in_place_dest(destination: &Path, leftover_temp: &Path) {
    record_undeletable_in_place_dest_with_dir(destination, leftover_temp, None);
}

fn record_undeletable_in_place_dest_with_dir(destination: &Path, leftover_temp: &Path, leftover_dir: Option<PathBuf>) {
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
    let key = dest_key(destination);
    let record = UndeletableInPlaceRecord {
        path: key.clone(),
        leftover_temp: leftover_temp.to_path_buf(),
        leftover_dir,
        #[cfg(unix)]
        dev_ino: unix_dev_ino(&meta),
        #[cfg(unix)]
        leftover_temp_dev_ino: unix_dev_ino(&temp_meta),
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

fn next_temp_path(destination: &Path, kind: &str) -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    destination.with_file_name(format!(".wordcraft-save-{kind}{}-{id}.tmp", std::process::id()))
}

fn pick_temp_path<T>(destination: &Path, kind: &str, exhausted: &str, mut try_path: impl FnMut(PathBuf) -> io::Result<Option<T>>) -> io::Result<T> {
    for _ in 0..128 {
        if let Some(found) = try_path(next_temp_path(destination, kind))? {
            return Ok(found);
        }
    }
    Err(io::Error::new(io::ErrorKind::AlreadyExists, exhausted))
}

fn create_private_dir_mode(path: &Path) -> io::Result<()> {
    let mut b = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        b.mode(0o700);
    }
    b.create(path)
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

fn sync_dir(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        File::open(path)?.sync_all()?;
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
    Ok(())
}

#[cfg(unix)]
fn verify_unix_private_dir(dir: &Path) -> io::Result<()> {
    use std::os::unix::fs::MetadataExt;
    let meta = fs::symlink_metadata(dir)?;
    if !meta.is_dir() || meta.file_type().is_symlink() || (meta.mode() & 0o077) != 0 {
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, "private backup folder has unsafe permissions"));
    }
    Ok(())
}

fn resolve_private_backup_base() -> io::Result<PathBuf> {
    #[cfg(windows)]
    {
        let base = windows_private_backup_root()
            .ok_or_else(|| io::Error::new(io::ErrorKind::PermissionDenied, "cannot guarantee a private local backup folder on Windows"))?;
        fs::create_dir_all(&base)?;
        if fs::symlink_metadata(&base)?.file_type().is_symlink() {
            return Err(io::Error::new(io::ErrorKind::PermissionDenied, "private backup folder is a symlink"));
        }
        Ok(base)
    }
    #[cfg(not(windows))]
    {
        Ok(std::env::temp_dir())
    }
}

#[cfg(windows)]
fn windows_private_backup_root() -> Option<PathBuf> {
    let abs = |key: &str| {
        let val = std::env::var_os(key)?;
        if val.is_empty() {
            return None;
        }
        let p = PathBuf::from(val);
        p.is_absolute().then_some(p)
    };
    let root = abs("LOCALAPPDATA").or_else(|| abs("USERPROFILE").map(|p| p.join("AppData").join("Local"))).or_else(|| abs("APPDATA"))?;
    Some(root.join("WordCraft").join("in-place-backups"))
}

fn random_backup_suffix() -> io::Result<String> {
    let mut buf = [0u8; 16];
    getrandom::fill(&mut buf).map_err(|e| io::Error::other(format!("random bytes unavailable: {e}")))?;
    let mut out = String::with_capacity(32);
    for byte in buf {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{byte:02x}");
    }
    Ok(out)
}

fn both_copies_left_error(err: io::Error, restore_err: io::Error, backup: &Path, temp: &Path) -> io::Error {
    io::Error::new(
        err.kind(),
        format!("{err}; restoring the previous file from {} also failed ({restore_err}); the new copy is at {}", backup.display(), temp.display()),
    )
}

fn attach_cleanup_error(err: io::Error, context: &str) -> io::Error {
    io::Error::new(err.kind(), ErrorWithContext { source: err, context: context.to_string() })
}

fn is_windows_sharing_violation(e: &io::Error) -> bool {
    const ERROR_SHARING_VIOLATION: i32 = 32;
    const ERROR_LOCK_VIOLATION: i32 = 33;
    cfg!(windows) && matches!(e.raw_os_error(), Some(ERROR_SHARING_VIOLATION | ERROR_LOCK_VIOLATION))
}

fn is_transient_rename_error(e: &io::Error) -> bool {
    cfg!(windows) && (e.kind() == io::ErrorKind::PermissionDenied || is_windows_sharing_violation(e))
}

fn should_fallback_replace(e: &io::Error) -> bool {
    e.kind() == io::ErrorKind::PermissionDenied || e.kind() == io::ErrorKind::AlreadyExists || is_windows_sharing_violation(e)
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

#[cfg(unix)]
fn same_unix_file(a: &fs::Metadata, b: &fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    a.dev() == b.dev() && a.ino() == b.ino()
}

fn open_protected_destination_handle(destination: &Path) -> io::Result<(File, fs::Metadata)> {
    if !eligible_existing_regular_file(destination) {
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, "destination is not a writable regular file"));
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
    if let Err(e) = file.lock()
        && !not_supported(&e)
    {
        return Err(e);
    }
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
    if cfg!(windows) && meta.permissions().readonly() {
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, "file is read-only"));
    }
    Ok((file, meta))
}

fn open_protected_destination(
    destination: &Path,
    check: &mut impl FnMut(Option<&fs::Metadata>) -> io::Result<()>,
) -> io::Result<(File, fs::Metadata)> {
    let (file, meta) = open_protected_destination_handle(destination)?;
    check(Some(&meta))?;
    Ok((file, meta))
}

fn copy_and_sync(src: &mut File, dst: &mut File) -> io::Result<()> {
    let written = io::copy(src, dst)?;
    dst.set_len(written)?;
    sync_file(dst)
}

enum WriteNewError {
    /// Partial or failed I/O while writing the new bytes: safe to restore the pre-save backup.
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

#[derive(Clone, Copy, PartialEq, Eq)]
struct FileFingerprint {
    len: u64,
    modified: Option<std::time::SystemTime>,
    h1: u64,
    h2: u64,
}

fn fingerprint_open_file(file: &mut File) -> io::Result<FileFingerprint> {
    let meta = file.metadata()?;
    file.seek(io::SeekFrom::Start(0))?;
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

fn fingerprint_file(path: &Path) -> io::Result<FileFingerprint> {
    let mut file = File::open(path)?;
    fingerprint_open_file(&mut file)
}

fn verify_backup_unchanged(path: &Path, expected: FileFingerprint) -> io::Result<bool> {
    let mut file = File::open(path)?;
    #[cfg(unix)]
    match file.try_lock() {
        Ok(()) => {}
        Err(fs::TryLockError::WouldBlock) => return Ok(false),
        Err(fs::TryLockError::Error(e)) if not_supported(&e) => {}
        Err(fs::TryLockError::Error(e)) => return Err(e),
    }
    Ok(fingerprint_open_file(&mut file)? == expected)
}

fn read_full_or_eof(file: &mut File, buf: &mut [u8]) -> io::Result<usize> {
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

struct PrivateBackup {
    dir: PathBuf,
    backup_path: PathBuf,
}

impl PrivateBackup {
    fn create_from(dst: &mut File) -> io::Result<Self> {
        let base = resolve_private_backup_base()?;
        let dir = create_exclusive_backup_dir(&base)?;
        let result = (|| -> io::Result<Self> {
            #[cfg(unix)]
            verify_unix_private_dir(&dir)?;

            let backup_path = dir.join("backup.bin");
            let mut backup_file = open_private_file_rw(&backup_path, true)?;
            dst.seek(io::SeekFrom::Start(0))?;
            io::copy(dst, &mut backup_file)?;
            backup_file.flush()?;
            sync_file(&backup_file)?;
            drop(backup_file);
            let _ = sync_dir(&dir);

            Ok(Self { dir: dir.clone(), backup_path })
        })();
        if result.is_err() {
            let _ = fs::remove_dir_all(&dir);
        }
        result
    }

    fn persist_staged_bytes(&self, bytes: &[u8]) -> io::Result<PathBuf> {
        let staged_path = self.dir.join("staged.bin");
        let mut file = open_private_file_rw(&staged_path, true)?;
        file.write_all(bytes)?;
        file.flush()?;
        sync_file(&file)?;
        drop(file);
        let _ = sync_dir(&self.dir);
        Ok(staged_path)
    }

    fn cleanup(self, ops: &impl SaveOps) -> io::Result<()> {
        if self.backup_path.exists() {
            ops.remove_file(&self.backup_path)?;
        }
        ops.remove_dir(&self.dir)
    }

    fn preserve_for_recovery(self) -> PathBuf {
        self.backup_path
    }
}

fn create_exclusive_backup_dir(base: &Path) -> io::Result<PathBuf> {
    for _ in 0..128 {
        let suffix = random_backup_suffix()?;
        let dir = base.join(format!("wordcraft-save-bak-{}-{suffix}", std::process::id()));
        match create_private_dir_mode(&dir) {
            Ok(()) => return Ok(dir),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(io::Error::new(io::ErrorKind::AlreadyExists, "could not create private backup folder"))
}

#[derive(Debug)]
enum RenameFailure {
    Check { err: io::Error, attempted_rename: bool },
    DestinationVacant(io::Error),
    Rename(io::Error),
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
    fn write_new(&mut self, src_path: &Path, dst: &mut File) -> Result<(), WriteNewError>;
    fn write_new_bytes(&mut self, bytes: &[u8], dst: &mut File) -> Result<(), WriteNewError> {
        default_write_new_bytes(bytes, dst)
    }
    fn verify_after_close(&self) -> bool;
    fn rename_retry_delays_ms(&self) -> &'static [u64] {
        if cfg!(windows) { &[15, 30, 60] } else { &[] }
    }
    fn is_retryable_rename_error(&self, e: &io::Error) -> bool {
        is_transient_rename_error(e)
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

    fn write_new(&mut self, src_path: &Path, dst: &mut File) -> Result<(), WriteNewError> {
        default_write_new(src_path, dst)
    }

    fn verify_after_close(&self) -> bool {
        true
    }
}

fn retry_on_windows_sharing(mut op: impl FnMut() -> io::Result<()>) -> io::Result<()> {
    let delays_ms: &[u64] = if cfg!(windows) { &[15, 30, 60] } else { &[] };
    let mut delays = delays_ms.iter().copied();
    loop {
        match op() {
            Ok(()) => return Ok(()),
            Err(e) if is_windows_sharing_violation(&e) => match delays.next() {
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

fn try_rename(
    from: &Path,
    to: &Path,
    stop_if_vacant: bool,
    check: &mut impl FnMut(Option<&fs::Metadata>) -> io::Result<()>,
    ops: &impl SaveOps,
) -> Result<(), RenameFailure> {
    retry_rename_with(
        from,
        to,
        stop_if_vacant,
        ops.rename_retry_delays_ms(),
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

#[allow(clippy::too_many_arguments)]
fn retry_rename_with(
    from: &Path,
    to: &Path,
    stop_if_vacant: bool,
    delays_ms: &[u64],
    should_retry: impl Fn(&io::Error) -> bool,
    rename: impl Fn(&Path, &Path) -> io::Result<()>,
    mut check: impl FnMut(Option<&fs::Metadata>) -> io::Result<()>,
    mut sleep_ms: impl FnMut(u64),
) -> Result<(), RenameFailure> {
    let mut delays = delays_ms.iter().copied();
    let mut attempted_rename = false;
    loop {
        check(None).map_err(|err| RenameFailure::Check { err, attempted_rename })?;
        attempted_rename = true;
        match rename(from, to) {
            Ok(()) => return Ok(()),
            Err(e) => {
                if stop_if_vacant && matches!(fs::symlink_metadata(to), Err(meta_err) if meta_err.kind() == io::ErrorKind::NotFound) {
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

struct Temporary {
    path: PathBuf,
    file: Option<File>,
    committed: bool,
}

impl Temporary {
    /// `private`: create the file readable by its owner only (0600) rather than with the default
    /// mode (0666 less the umask).
    fn create(destination: &Path, private: bool) -> io::Result<Self> {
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
            #[cfg(not(unix))]
            let _ = private;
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

    /// Put the file in place of `destination`; returns its metadata as it went in. It is closed
    /// first, before replacement and before the metadata is read: Windows settles a file's
    /// last-write time only once its writing handles close, and a rename keeps it.
    #[cfg_attr(not(test), allow(dead_code))]
    fn commit(self, destination: &Path) -> io::Result<fs::Metadata> {
        self.commit_with_ops(destination, FallbackPolicy::AllowInPlace, false, &mut |_| Ok(()), &mut RealOps)
    }

    fn commit_with_ops(
        mut self,
        destination: &Path,
        policy: FallbackPolicy,
        conditional: bool,
        check: &mut impl FnMut(Option<&fs::Metadata>) -> io::Result<()>,
        ops: &mut impl SaveOps,
    ) -> io::Result<fs::Metadata> {
        drop(self.file.take());
        let meta = fs::metadata(&self.path)?;
        let replacing = fs::symlink_metadata(destination).is_ok();
        let err = match try_rename(&self.path, destination, replacing, check, ops) {
            Ok(()) => {
                self.committed = true;
                clear_undeletable_in_place_dest(destination);
                return Ok(meta);
            }
            Err(RenameFailure::Check { err: check_err, attempted_rename }) => {
                if attempted_rename && replacing && matches!(fs::symlink_metadata(destination), Err(e) if e.kind() == io::ErrorKind::NotFound) {
                    // A prior retryable rename attempt may have removed `destination`, causing the
                    // `ifUnchanged` check on retry to refuse installation. Keep the staged copy
                    // rather than discarding the only complete copy on disk.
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
                    // Conditional save (`ifUnchanged`) refused installing over the vacant
                    // destination: retain the staged copy and include its path in the error.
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
        if replacing && matches!(fs::symlink_metadata(destination), Err(e) if e.kind() == io::ErrorKind::NotFound) {
            if let Err(check_err) = check(None) {
                self.committed = true;
                return Err(attach_cleanup_error(
                    check_err,
                    &format!("the file is no longer in its folder, and a complete copy was kept at {}", self.path.display()),
                ));
            }
            return self.finish_missing_destination(destination, err, meta, ops);
        }
        if policy == FallbackPolicy::AtomicOnly || !replacing || !should_fallback_replace(&err) || !eligible_existing_regular_file(destination) {
            return Err(self.discard_reporting(err, ops));
        }
        let leftover_dir = match self.try_backup_rename(destination, check, ops) {
            BackupRename::Committed => {
                clear_undeletable_in_place_dest(destination);
                return Ok(meta);
            }
            BackupRename::Failed(e) => return Err(self.discard_reporting(e, ops)),
            BackupRename::DestinationUntouched { leftover_dir } => leftover_dir,
        };
        if policy != FallbackPolicy::AllowInPlace || !should_fallback_replace(&err) {
            let err = attach_leftover_dir(err, leftover_dir.as_deref());
            return Err(self.discard_reporting(err, ops));
        }
        let res = self.overwrite_in_place_with(destination, err, conditional, leftover_dir.clone(), check, ops);
        match (res, leftover_dir) {
            (Ok(meta), Some(dir)) => {
                log::warn!("saved to {}, but removing the temporary folder {} failed", destination.display(), dir.display());
                Ok(meta)
            }
            (Err(e), Some(dir)) => Err(attach_cleanup_error(e, &format!("removing temporary folder {} also failed", dir.display()))),
            (res, None) => res,
        }
    }

    fn finish_missing_destination(&mut self, destination: &Path, err: io::Error, meta: fs::Metadata, ops: &impl SaveOps) -> io::Result<fs::Metadata> {
        self.committed = true;
        match ops.restore_no_replace(&self.path, destination) {
            Ok(()) => Ok(meta),
            Err(install_err) if install_err.kind() == io::ErrorKind::AlreadyExists => Err(io::Error::new(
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
        check: &mut impl FnMut(Option<&fs::Metadata>) -> io::Result<()>,
        ops: &impl SaveOps,
    ) -> BackupRename {
        let holder = match self.move_destination_aside(destination, check, ops) {
            Ok(holder) => holder,
            Err(MoveAside::Untouched(leftover_dir)) => return BackupRename::DestinationUntouched { leftover_dir },
            Err(MoveAside::Failed(e)) => return BackupRename::Failed(e),
        };
        let bak_meta = match fs::symlink_metadata(holder.path()) {
            Ok(meta) => meta,
            Err(meta_err) => return BackupRename::Failed(self.rollback_backup_rename(holder, destination, meta_err, ops)),
        };
        if let Err(check_err) = check(Some(&bak_meta)) {
            return BackupRename::Failed(self.rollback_backup_rename(holder, destination, check_err, ops));
        }
        let bak_fingerprint = match fingerprint_file(holder.path()) {
            Ok(fp) => Some(fp),
            Err(fp_err) => {
                log::warn!("could not read backup {} for verification ({fp_err}); it will be kept after replacement", holder.path().display());
                None
            }
        };
        match retry_no_replace_move(&self.path, destination, ops) {
            Ok(()) => {
                self.committed = true;
                match bak_fingerprint {
                    Some(fp) => match verify_backup_unchanged(holder.path(), fp) {
                        Ok(true) => {
                            if let Err(rm_err) = holder.cleanup(ops) {
                                log::warn!(
                                    "saved to {}, but removing the backup at {} failed ({rm_err})",
                                    destination.display(),
                                    holder.path().display()
                                );
                            }
                        }
                        Ok(false) => {
                            log::warn!(
                                "saved to {}, but the previous file at {} changed concurrently, so it was kept",
                                destination.display(),
                                holder.path().display()
                            );
                        }
                        Err(verify_err) => {
                            log::warn!(
                                "saved to {}, but verifying the backup at {} failed ({verify_err}), so it was kept",
                                destination.display(),
                                holder.path().display()
                            );
                        }
                    },
                    None => {
                        log::warn!("saved to {}, and preserved the unverified backup at {}", destination.display(), holder.path().display());
                    }
                }
                BackupRename::Committed
            }
            Err(install_err) => BackupRename::Failed(self.rollback_backup_rename(holder, destination, install_err, ops)),
        }
    }

    fn move_destination_aside(
        &self,
        destination: &Path,
        check: &mut impl FnMut(Option<&fs::Metadata>) -> io::Result<()>,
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

    /// When a network share refuses both atomic replace and renaming the existing file (e.g. an
    /// ACL allowing Create + Write without Delete, or an Explorer/indexer handle without
    /// `FILE_SHARE_DELETE`), back up `destination` from the same protected handle to a private
    /// local folder, write from the already-synced temp file, capture the stamp while protected,
    /// and clean up (#10034).
    fn overwrite_in_place_with(
        mut self,
        destination: &Path,
        original_err: io::Error,
        conditional: bool,
        leftover_dir: Option<PathBuf>,
        check: &mut impl FnMut(Option<&fs::Metadata>) -> io::Result<()>,
        ops: &mut impl SaveOps,
    ) -> io::Result<fs::Metadata> {
        if conditional && cfg!(not(windows)) {
            return Err(self.discard_reporting(io::Error::other("conditional save cannot exclude concurrent writers for in-place write"), ops));
        }
        let (mut dst, original_meta) = match open_protected_destination(destination, check) {
            Ok(pair) => pair,
            Err(open_err) => return Err(self.discard_reporting(open_err, ops)),
        };
        let original_modified = original_meta.modified().ok();
        let backup = match PrivateBackup::create_from(&mut dst) {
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
                return Err(self.restore_after_in_place_failure(dst, backup, destination, original_modified, write_err, ops));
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
        let meta = match capture_protected_stamp(dst, destination, ExpectedContent::File(&self.path), ops.verify_after_close()) {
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
        mut dst: File,
        backup: PrivateBackup,
        destination: &Path,
        original_modified: Option<std::time::SystemTime>,
        write_err: io::Error,
        ops: &impl SaveOps,
    ) -> io::Error {
        let restore = restore_destination_from_backup(&mut dst, &backup, destination, original_modified);
        drop(dst);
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

fn restore_destination_from_backup(
    dst: &mut File,
    backup: &PrivateBackup,
    destination: &Path,
    original_modified: Option<std::time::SystemTime>,
) -> io::Result<()> {
    dst.seek(io::SeekFrom::Start(0))?;
    let mut bak = File::open(&backup.backup_path)?;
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

enum InPlaceBytesError {
    OpenFailed,
    Other(io::Error),
}

/// Direct backed-up in-place save used on subsequent saves to a specific destination whose share
/// already refused replacement and denied deleting the sibling staged copy, avoiding accumulating
/// additional undeletable sibling files on the share (#10034).
fn overwrite_in_place_from_bytes(
    destination: &Path,
    bytes: &[u8],
    conditional: bool,
    check: &mut impl FnMut(Option<&fs::Metadata>) -> io::Result<()>,
    ops: &mut impl SaveOps,
) -> Result<fs::Metadata, InPlaceBytesError> {
    if conditional && cfg!(not(windows)) {
        return Err(InPlaceBytesError::Other(io::Error::other("conditional save cannot exclude concurrent writers for in-place write")));
    }
    let (mut dst, original_meta) = match open_protected_destination_handle(destination) {
        Ok(pair) => pair,
        Err(e) if is_windows_sharing_violation(&e) => return Err(InPlaceBytesError::Other(e)),
        Err(_) => return Err(InPlaceBytesError::OpenFailed),
    };
    check(Some(&original_meta)).map_err(InPlaceBytesError::Other)?;
    let original_modified = original_meta.modified().ok();
    let backup = PrivateBackup::create_from(&mut dst).map_err(InPlaceBytesError::Other)?;
    match dst.seek(io::SeekFrom::Start(0)).map_err(WriteNewError::Io).and_then(|_| ops.write_new_bytes(bytes, &mut dst)) {
        Ok(()) => {}
        Err(WriteNewError::Io(write_err)) => {
            let restore = restore_destination_from_backup(&mut dst, &backup, destination, original_modified);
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
    let meta = match capture_protected_stamp(dst, destination, ExpectedContent::Bytes(bytes), ops.verify_after_close()) {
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

enum MoveAside {
    Untouched(Option<PathBuf>),
    Failed(io::Error),
}

fn attach_leftover_dir(err: io::Error, leftover_dir: Option<&Path>) -> io::Error {
    match leftover_dir {
        Some(dir) => attach_cleanup_error(err, &format!("removing temporary folder {} also failed", dir.display())),
        None => err,
    }
}

#[cfg_attr(not(windows), allow(dead_code))]
enum ExpectedContent<'a> {
    File(&'a Path),
    Bytes(&'a [u8]),
}

fn capture_protected_stamp(dst: File, destination: &Path, expected: ExpectedContent<'_>, verify_after_close: bool) -> io::Result<fs::Metadata> {
    #[cfg(not(windows))]
    {
        let _ = (expected, verify_after_close);
        let meta = dst.metadata()?;
        let path_meta = fs::symlink_metadata(destination)?;
        if !same_unix_file(&meta, &path_meta) {
            return Err(io::Error::other("destination was replaced during in-place save"));
        }
        drop(dst);
        Ok(meta)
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
            match expected {
                ExpectedContent::File(src_path) => {
                    let mut src = File::open(src_path)?;
                    streams_equal(&mut src, &mut guard).map_err(WriteNewError::into_io)?;
                }
                ExpectedContent::Bytes(bytes) => {
                    file_equals_bytes(&mut guard, bytes).map_err(WriteNewError::into_io)?;
                }
            }
        }
        guard.metadata()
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

    fn commit_for_test(
        temp: Temporary,
        destination: &Path,
        rename: impl Fn(&Path, &Path) -> io::Result<()>,
        write_new: impl FnOnce(&Path, &mut File) -> Result<(), WriteNewError>,
    ) -> io::Result<fs::Metadata> {
        commit_for_test_checked(temp, destination, FallbackPolicy::AllowInPlace, &mut |_| Ok(()), rename, write_new)
    }

    fn commit_for_test_checked(
        temp: Temporary,
        destination: &Path,
        policy: FallbackPolicy,
        check: &mut impl FnMut(Option<&fs::Metadata>) -> io::Result<()>,
        rename: impl Fn(&Path, &Path) -> io::Result<()>,
        write_new: impl FnOnce(&Path, &mut File) -> Result<(), WriteNewError>,
    ) -> io::Result<fs::Metadata> {
        struct ClosureOps<R, W> {
            rename: R,
            write_new: Option<W>,
        }
        impl<R, W> SaveOps for ClosureOps<R, W>
        where
            R: Fn(&Path, &Path) -> io::Result<()>,
            W: FnOnce(&Path, &mut File) -> Result<(), WriteNewError>,
        {
            fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
                (self.rename)(from, to)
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
                if fs::symlink_metadata(to).is_ok() {
                    return Err(io::Error::from(io::ErrorKind::AlreadyExists));
                }
                (self.rename)(from, to)
            }
            fn write_new(&mut self, src_path: &Path, dst: &mut File) -> Result<(), WriteNewError> {
                match self.write_new.take() {
                    Some(w) => w(src_path, dst),
                    None => RealOps.write_new(src_path, dst),
                }
            }
            fn verify_after_close(&self) -> bool {
                false
            }
        }
        let mut ops = ClosureOps { rename, write_new: Some(write_new) };
        temp.commit_with_ops(destination, policy, false, check, &mut ops)
    }

    #[test]
    fn partial_and_complete_preparation_failures_leave_original_and_no_owned_temp() {
        for partial in [true, false] {
            let d = Scratch::new();
            let path = d.target();
            fs::write(&path, b"Original bytes.").unwrap();
            let err = replace_with(&path, true, FallbackPolicy::AllowInPlace, &mut |_| Ok(()), |file| {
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
        first.commit(&path).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"First complete save.");
        second.commit(&path).unwrap();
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
    #[test]
    fn a_folder_without_unix_modes_still_takes_the_save() {
        let d = Scratch::new();
        let path = d.target();
        fs::write(&path, b"Original bytes.").unwrap();
        replace_with(&path, true, FallbackPolicy::AllowInPlace, &mut |_| Ok(()), |file| {
            file.write_all(b"Saved on the share.")?;
            keep_permissions(Err(io::Error::from(io::ErrorKind::Unsupported)))?;
            file.sync_all()
        })
        .unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"Saved on the share.");
        assert_eq!(fs::read_dir(&d.0).unwrap().count(), 1);

        let err = replace_with(&path, true, FallbackPolicy::AllowInPlace, &mut |_| Ok(()), |file| {
            file.write_all(b"Refused.")?;
            keep_permissions(Err(io::Error::from(io::ErrorKind::PermissionDenied)))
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
            replace_with(&path, true, FallbackPolicy::AllowInPlace, &mut |_| Ok(()), |file| {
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

    fn prepared(path: &Path, bytes: &[u8]) -> Temporary {
        let mut temp = Temporary::create(path, true).unwrap();
        temp.file().unwrap().write_all(bytes).unwrap();
        temp
    }

    fn test_write_new(src_path: &Path, dst: &mut File) -> Result<(), WriteNewError> {
        default_write_new(src_path, dst)
    }

    /// #6924: `kio-fuse` reports an unsupported `fchmod` as `ENOTTY` (25) on Linux.
    #[cfg(any(target_os = "linux", target_os = "android"))]
    #[test]
    fn enotty_on_linux_is_an_unsupported_mode_change() {
        assert!(keep_permissions(Err(io::Error::from_raw_os_error(25))).is_ok());
        assert!(keep_permissions(Err(io::Error::from_raw_os_error(13))).is_err());
    }

    #[test]
    fn retry_rename_with_retries_only_transient_errors_until_success() {
        use std::cell::Cell;
        let d = Scratch::new();
        let from = d.0.join("a.tmp");
        let to = d.target();
        fs::write(&to, b"existing").unwrap();
        let attempts = Cell::new(0);
        let mut slept = Vec::new();
        retry_rename_with(
            &from,
            &to,
            true,
            &[15, 30, 60],
            |e| e.kind() == io::ErrorKind::PermissionDenied,
            |_, _| {
                let n = attempts.get();
                attempts.set(n + 1);
                if n < 2 { Err(io::Error::from(io::ErrorKind::PermissionDenied)) } else { Ok(()) }
            },
            |_| Ok(()),
            |ms| slept.push(ms),
        )
        .unwrap();
        assert_eq!(attempts.get(), 3);
        assert_eq!(slept, [15, 30]);

        let err_attempts = Cell::new(0);
        let mut err_slept = Vec::new();
        let Err(RenameFailure::Rename(err)) = retry_rename_with(
            &from,
            &to,
            true,
            &[15, 30, 60],
            |e| e.kind() == io::ErrorKind::PermissionDenied,
            |_, _| {
                err_attempts.set(err_attempts.get() + 1);
                Err(io::Error::from(io::ErrorKind::NotFound))
            },
            |_| Ok(()),
            |ms| err_slept.push(ms),
        ) else {
            panic!("expected rename failure");
        };
        assert_eq!(err.kind(), io::ErrorKind::NotFound);
        assert_eq!(err_attempts.get(), 1);
        assert!(err_slept.is_empty());
    }

    /// #10034: when a network share refuses overwrite-in-rename (`ReplaceIfExists`) with
    /// `PermissionDenied`, moving the existing file to a backup name and renaming the temp file
    /// into place succeeds without losing data or leaving leftovers.
    #[test]
    fn backup_rename_succeeds_when_overwrite_rename_returns_permission_denied() {
        let d = Scratch::new();
        let path = d.target();
        fs::write(&path, b"Original bytes.").unwrap();
        let meta = commit_for_test(
            prepared(&path, b"Saved over NAS."),
            &path,
            |from, to| {
                if to == path && to.exists() {
                    return Err(io::Error::from(io::ErrorKind::PermissionDenied));
                }
                fs::rename(from, to)
            },
            test_write_new,
        )
        .unwrap();
        assert_eq!(meta.len(), b"Saved over NAS.".len() as u64);
        assert_eq!(fs::read(&path).unwrap(), b"Saved over NAS.");
        assert_eq!(fs::read_dir(&d.0).unwrap().count(), 1);
    }

    /// If moving the destination aside works but installing the new file still fails, the backup
    /// is moved right back so the original document stays intact.
    #[test]
    fn backup_rename_restores_original_when_install_rename_fails() {
        let d = Scratch::new();
        let path = d.target();
        fs::write(&path, b"Original bytes.").unwrap();
        let err = commit_for_test(
            prepared(&path, b"New bytes."),
            &path,
            |from, to| {
                if to == path && from.file_name().is_some_and(|n| !n.to_string_lossy().contains("backup")) {
                    return Err(io::Error::from(io::ErrorKind::PermissionDenied));
                }
                fs::rename(from, to)
            },
            test_write_new,
        )
        .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(fs::read(&path).unwrap(), b"Original bytes.");
        assert_eq!(fs::read_dir(&d.0).unwrap().count(), 1);
    }

    /// If moving the destination aside succeeded and both installing and restoring fail, both
    /// copies remain on disk and are named in the error.
    #[test]
    fn backup_rename_keeps_both_copies_if_restore_fails() {
        let d = Scratch::new();
        let path = d.target();
        fs::write(&path, b"Original bytes.").unwrap();
        let err = commit_for_test(
            prepared(&path, b"New bytes."),
            &path,
            |from, to| {
                if to == path { Err(io::Error::from(io::ErrorKind::PermissionDenied)) } else { fs::rename(from, to) }
            },
            test_write_new,
        )
        .unwrap_err();
        assert!(!path.exists());
        let mut entries: Vec<_> = fs::read_dir(&d.0).unwrap().map(|e| e.unwrap().path()).collect();
        entries.sort();
        assert_eq!(entries.len(), 2, "both backup dir and temp remain: {entries:?}");
        let backup_file = entries.iter().find(|p| p.is_dir()).unwrap().join("backup.orig");
        let temp_file = entries.iter().find(|p| p.is_file()).unwrap().clone();
        let msg = err.to_string();
        assert!(msg.contains(&backup_file.display().to_string()), "{msg}");
        assert!(msg.contains(&temp_file.display().to_string()), "{msg}");
    }

    /// #10034: when a NAS ACL or open preview handle denies every rename on the existing file
    /// (`os error 5` / `PermissionDenied`) while writing to the existing file is allowed, safe
    /// in-place replacement backs up the original, writes and truncates cleanly, and cleans up.
    #[test]
    fn in_place_fallback_saves_both_shorter_and_longer_files_when_renames_are_denied() {
        for (initial, updated) in [
            (b"Original much longer document bytes.".as_slice(), b"Shorter.".as_slice()),
            (b"".as_slice(), b"Written into an empty document.".as_slice()),
        ] {
            let d = Scratch::new();
            let path = d.target();
            fs::write(&path, initial).unwrap();
            let meta = commit_for_test(prepared(&path, updated), &path, |_, _| Err(io::Error::from(io::ErrorKind::PermissionDenied)), test_write_new)
                .unwrap();
            assert_eq!(meta.len(), updated.len() as u64);
            assert_eq!(fs::read(&path).unwrap(), updated);
            assert_eq!(fs::read_dir(&d.0).unwrap().count(), 1);
        }
    }

    /// A failed in-place write restores the original bytes from the backup before returning the
    /// error, and leaves no temporary or backup files behind.
    #[test]
    fn in_place_fallback_restores_original_on_partial_write_failure() {
        let d = Scratch::new();
        let path = d.target();
        fs::write(&path, b"Original intact bytes.").unwrap();
        let err = commit_for_test(
            prepared(&path, b"Replacement bytes."),
            &path,
            |_, _| Err(io::Error::from(io::ErrorKind::PermissionDenied)),
            |_, dst| {
                dst.write_all(b"CORRUPT").map_err(WriteNewError::Io)?;
                Err(WriteNewError::Io(io::Error::other("injected network drop")))
            },
        )
        .unwrap_err();
        assert!(err.to_string().contains("injected network drop"), "{err}");
        assert_eq!(fs::read(&path).unwrap(), b"Original intact bytes.");
        assert_eq!(fs::read_dir(&d.0).unwrap().count(), 1);
    }

    /// A non-writable file or symlink is never overwritten by the fallback; the original stays
    /// byte-identical and no temporary or backup file is left behind.
    #[cfg(unix)]
    #[test]
    fn fallback_never_overwrites_a_symlink_or_read_only_file() {
        use std::os::unix::fs::PermissionsExt;
        // Symlink case.
        let d = Scratch::new();
        let real = d.0.join("real.docx");
        let link = d.target();
        fs::write(&real, b"Target bytes.").unwrap();
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let err =
            commit_for_test(prepared(&link, b"New bytes."), &link, |_, _| Err(io::Error::from(io::ErrorKind::PermissionDenied)), test_write_new)
                .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(fs::read(&real).unwrap(), b"Target bytes.");
        assert_eq!(fs::read_dir(&d.0).unwrap().count(), 2);

        // Read-only regular file case (skip when running as root, which bypasses 0444 writes).
        let ro = d.0.join("readonly.docx");
        fs::write(&ro, b"Read only.").unwrap();
        fs::set_permissions(&ro, fs::Permissions::from_mode(0o444)).unwrap();
        if OpenOptions::new().write(true).open(&ro).is_err() {
            let err =
                commit_for_test(prepared(&ro, b"New bytes."), &ro, |_, _| Err(io::Error::from(io::ErrorKind::PermissionDenied)), test_write_new)
                    .unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
            assert_eq!(fs::read(&ro).unwrap(), b"Read only.");
        }
        fs::set_permissions(&ro, fs::Permissions::from_mode(0o644)).unwrap();
    }

    /// #4931: if a replace deletes the destination and fails, retry as a move or preserve the temp
    /// copy and name it in the error.
    #[test]
    fn missing_destination_after_failed_replace_retries_or_keeps_only_copy() {
        let d = Scratch::new();
        let path = d.target();
        fs::write(&path, b"Original.").unwrap();
        commit_for_test(
            prepared(&path, b"Retried."),
            &path,
            |from, to| {
                if to.exists() {
                    let _ = fs::remove_file(to);
                    return Err(io::Error::from_raw_os_error(16));
                }
                fs::rename(from, to)
            },
            test_write_new,
        )
        .unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"Retried.");
        assert_eq!(fs::read_dir(&d.0).unwrap().count(), 1);

        let d2 = Scratch::new();
        let path2 = d2.target();
        fs::write(&path2, b"Original.").unwrap();
        let err = commit_for_test(
            prepared(&path2, b"Only copy."),
            &path2,
            |_, to| {
                let _ = fs::remove_file(to);
                Err(io::Error::from_raw_os_error(16))
            },
            test_write_new,
        )
        .unwrap_err();
        assert!(!path2.exists());
        let [kept]: [PathBuf; 1] = fs::read_dir(&d2.0).unwrap().map(|e| e.unwrap().path()).collect::<Vec<_>>().try_into().unwrap();
        assert_eq!(fs::read(&kept).unwrap(), b"Only copy.");
        assert!(err.to_string().contains(&kept.display().to_string()), "{err}");
    }

    #[test]
    fn replacement_only_write_never_modifies_destination_in_place() {
        let d = Scratch::new();
        let path = d.target();
        let alias = d.0.join("alias.docx");
        fs::write(&path, b"Original bytes.").unwrap();
        fs::hard_link(&path, &alias).unwrap();
        let err = commit_for_test_checked(
            prepared(&path, b"Exported bytes."),
            &path,
            FallbackPolicy::ReplaceOnly,
            &mut |_| Ok(()),
            |_, _| Err(io::Error::from(io::ErrorKind::PermissionDenied)),
            test_write_new,
        )
        .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(fs::read(&path).unwrap(), b"Original bytes.");
        assert_eq!(fs::read(&alias).unwrap(), b"Original bytes.");
        assert_eq!(fs::read_dir(&d.0).unwrap().count(), 2);
    }

    #[test]
    fn atomic_only_policy_skips_backup_and_in_place_fallbacks() {
        let d = Scratch::new();
        let path = d.target();
        fs::write(&path, b"Plaintext document.").unwrap();
        let err = commit_for_test_checked(
            prepared(&path, b"Encrypted document."),
            &path,
            FallbackPolicy::AtomicOnly,
            &mut |_| Ok(()),
            |from, to| {
                if to == path && to.exists() {
                    return Err(io::Error::from(io::ErrorKind::PermissionDenied));
                }
                fs::rename(from, to)
            },
            test_write_new,
        )
        .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(fs::read(&path).unwrap(), b"Plaintext document.");
        assert_eq!(fs::read_dir(&d.0).unwrap().count(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn private_backup_uses_0600_file_and_0700_dir() {
        use std::os::unix::fs::PermissionsExt;
        let d = Scratch::new();
        let path = d.target();
        fs::write(&path, b"Secret content.").unwrap();
        let mut src = OpenOptions::new().read(true).open(&path).unwrap();
        let backup = PrivateBackup::create_from(&mut src).unwrap();
        let dir = backup.dir.clone();
        assert_eq!(fs::symlink_metadata(&backup.dir).unwrap().permissions().mode() & 0o777, 0o700);
        assert_eq!(fs::symlink_metadata(&backup.backup_path).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(fs::read(&backup.backup_path).unwrap(), b"Secret content.");
        backup.cleanup(&RealOps).unwrap();
        assert!(!dir.exists());
    }

    #[test]
    fn backup_rename_never_overwrites_new_destination_on_rollback() {
        let d = Scratch::new();
        let path = d.target();
        fs::write(&path, b"Original bytes.").unwrap();
        let err = commit_for_test(
            prepared(&path, b"Staged bytes."),
            &path,
            |from, to| {
                if to == path && from.file_name().is_some_and(|n| !n.to_string_lossy().contains("backup")) {
                    if !to.exists() {
                        // Another client saves to the vacant path before install/rollback.
                        fs::write(to, b"Concurrent winner.").unwrap();
                    }
                    return Err(io::Error::from(io::ErrorKind::PermissionDenied));
                }
                fs::rename(from, to)
            },
            test_write_new,
        )
        .unwrap_err();
        assert_eq!(fs::read(&path).unwrap(), b"Concurrent winner.");
        let msg = err.to_string();
        assert!(msg.contains("restoring the previous file"), "{msg}");
        assert!(msg.contains("the new copy is at"), "{msg}");
    }

    #[test]
    fn install_paths_never_replace_concurrent_occupant_and_report_retained_copies() {
        // 1. Collision during `try_backup_rename` install: another writer occupies the vacant
        // destination right after `move_destination_aside`. Both the new occupant and the two
        // retained copies (backup + staged temp) must remain intact.
        struct BackupInstallCollisionOps {
            destination: PathBuf,
        }
        impl SaveOps for BackupInstallCollisionOps {
            fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
                if to == self.destination && to.exists() {
                    return Err(io::Error::from(io::ErrorKind::PermissionDenied));
                }
                fs::rename(from, to)?;
                if from == self.destination {
                    // Another program writes to the newly vacant destination before install runs.
                    fs::write(&self.destination, b"Concurrent occupant.")?;
                }
                Ok(())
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
            fn write_new(&mut self, src_path: &Path, dst: &mut File) -> Result<(), WriteNewError> {
                RealOps.write_new(src_path, dst)
            }
            fn verify_after_close(&self) -> bool {
                false
            }
        }

        let d = Scratch::new();
        let path = d.target();
        fs::write(&path, b"Original bytes.").unwrap();
        let temp = prepared(&path, b"Our staged bytes.");
        let temp_path = temp.path.clone();
        let mut ops = BackupInstallCollisionOps { destination: path.clone() };
        let err = temp.commit_with_ops(&path, FallbackPolicy::AllowInPlace, false, &mut |_| Ok(()), &mut ops).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(&path).unwrap(), b"Concurrent occupant.");
        assert_eq!(fs::read(&temp_path).unwrap(), b"Our staged bytes.");
        let msg = err.to_string();
        assert!(msg.contains(&temp_path.display().to_string()), "{msg}");
        assert!(msg.contains("backup.orig"), "{msg}");

        // 2. Collision during `finish_missing_destination`: replace deletes destination and fails,
        // then another program creates a file at destination before non-replacing retry runs.
        struct MissingDestCollisionOps {
            destination: PathBuf,
        }
        impl SaveOps for MissingDestCollisionOps {
            fn rename(&self, _from: &Path, to: &Path) -> io::Result<()> {
                let _ = fs::remove_file(to);
                Err(io::Error::from_raw_os_error(16))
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
                fs::write(&self.destination, b"New occupant after vanish.")?;
                RealOps.restore_no_replace(from, to)
            }
            fn write_new(&mut self, src_path: &Path, dst: &mut File) -> Result<(), WriteNewError> {
                RealOps.write_new(src_path, dst)
            }
            fn verify_after_close(&self) -> bool {
                false
            }
        }

        let d2 = Scratch::new();
        let path2 = d2.target();
        fs::write(&path2, b"Original.").unwrap();
        let temp2 = prepared(&path2, b"Our replacement.");
        let temp2_path = temp2.path.clone();
        let mut ops2 = MissingDestCollisionOps { destination: path2.clone() };
        let err2 = temp2.commit_with_ops(&path2, FallbackPolicy::AllowInPlace, false, &mut |_| Ok(()), &mut ops2).unwrap_err();
        assert_eq!(err2.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(&path2).unwrap(), b"New occupant after vanish.");
        assert_eq!(fs::read(&temp2_path).unwrap(), b"Our replacement.");
        assert!(err2.to_string().contains(&temp2_path.display().to_string()), "{err2}");
    }

    #[test]
    fn retry_rename_and_in_place_fallback_recheck_if_unchanged() {
        use std::cell::Cell;
        let d = Scratch::new();
        let from = d.0.join("a.tmp");
        let to = d.target();
        fs::write(&to, b"existing").unwrap();
        let checks = Cell::new(0);
        let renames = Cell::new(0);
        let Err(RenameFailure::Check { err, attempted_rename }) = retry_rename_with(
            &from,
            &to,
            true,
            &[15, 30],
            |e| e.kind() == io::ErrorKind::PermissionDenied,
            |_, _| {
                renames.set(renames.get() + 1);
                Err(io::Error::from(io::ErrorKind::PermissionDenied))
            },
            |_| {
                let n = checks.get();
                checks.set(n + 1);
                if n == 0 { Ok(()) } else { Err(io::Error::other("changed on disk")) }
            },
            |_| {},
        ) else {
            panic!("expected check failure on retry");
        };
        assert!(attempted_rename);
        assert!(err.to_string().contains("changed on disk"));
        assert_eq!(renames.get(), 1);
        assert_eq!(checks.get(), 2);

        // If external writer changes destination right before fallback acquires protected handle,
        // fallback stops without writing or backing up.
        let path = d.target();
        fs::write(&path, b"Initial.").unwrap();
        let seen_handle_check = Cell::new(false);
        let err = commit_for_test_checked(
            prepared(&path, b"Ours."),
            &path,
            FallbackPolicy::AllowInPlace,
            &mut |meta| {
                if meta.is_some() {
                    seen_handle_check.set(true);
                    return Err(io::Error::other("changed before fallback"));
                }
                Ok(())
            },
            |_, _| Err(io::Error::from(io::ErrorKind::PermissionDenied)),
            test_write_new,
        )
        .unwrap_err();
        assert!(seen_handle_check.get());
        assert!(err.to_string().contains("changed before fallback"));
        assert_eq!(fs::read(&path).unwrap(), b"Initial.");
    }

    #[test]
    fn retryable_rename_deleting_destination_retains_staged_copy_on_real_stamp_check() {
        struct VanishingRetryOps;
        impl SaveOps for VanishingRetryOps {
            fn rename(&self, _from: &Path, to: &Path) -> io::Result<()> {
                // Simulate a replace that deletes `to` and returns a retryable error.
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
            fn write_new(&mut self, src_path: &Path, dst: &mut File) -> Result<(), WriteNewError> {
                RealOps.write_new(src_path, dst)
            }
            fn verify_after_close(&self) -> bool {
                false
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
        fs::write(&path, b"Original document.").unwrap();
        let initial_stamp = crate::io::file_stamp(&path).unwrap();
        let temp = prepared(&path, b"New staged document.");
        let temp_path = temp.path.clone();
        let mut ops = VanishingRetryOps;
        let err = temp
            .commit_with_ops(
                &path,
                FallbackPolicy::AllowInPlace,
                false,
                &mut |meta| {
                    let current = match meta {
                        Some(m) if m.is_file() => Some(super::super::FileStamp::of(m)),
                        Some(_) => None,
                        None => crate::io::file_stamp(&path),
                    };
                    if current != Some(initial_stamp) {
                        return Err(io::Error::other("changed or removed by another program"));
                    }
                    Ok(())
                },
                &mut ops,
            )
            .unwrap_err();
        assert!(!path.exists(), "ifUnchanged refusal must not install over the missing destination");
        assert_eq!(fs::read(&temp_path).unwrap(), b"New staged document.");
        let msg = err.to_string();
        assert!(msg.contains("changed or removed"), "{msg}");
        assert!(msg.contains(&temp_path.display().to_string()), "{msg}");
    }

    #[test]
    fn move_destination_aside_never_unlinks_destination_when_dir_creation_fails() {
        use std::sync::atomic::AtomicBool;
        struct NoDirOps {
            unlinked_dest: AtomicBool,
            destination: PathBuf,
        }
        impl SaveOps for NoDirOps {
            fn rename(&self, _: &Path, _: &Path) -> io::Result<()> {
                Err(io::Error::from(io::ErrorKind::PermissionDenied))
            }
            fn create_dir(&self, _: &Path) -> io::Result<()> {
                Err(io::Error::from(io::ErrorKind::PermissionDenied))
            }
            fn remove_file(&self, path: &Path) -> io::Result<()> {
                if path == self.destination {
                    self.unlinked_dest.store(true, Ordering::SeqCst);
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
            fn write_new(&mut self, src_path: &Path, dst: &mut File) -> Result<(), WriteNewError> {
                RealOps.write_new(src_path, dst)
            }
            fn verify_after_close(&self) -> bool {
                false
            }
        }

        let d = Scratch::new();
        let path = d.target();
        fs::write(&path, b"Original.").unwrap();
        let mut ops = NoDirOps { unlinked_dest: AtomicBool::new(false), destination: path.clone() };
        let err = prepared(&path, b"Replacement.").commit_with_ops(&path, FallbackPolicy::ReplaceOnly, false, &mut |_| Ok(()), &mut ops).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
        assert!(!ops.unlinked_dest.load(Ordering::SeqCst), "must never unlink destination by pathname without exclusive dir");
        assert_eq!(fs::read(&path).unwrap(), b"Original.");
    }

    #[test]
    fn concurrent_in_place_saves_leave_one_complete_document() {
        let d = Scratch::new();
        let path = d.target();
        let payload_a = vec![b'A'; 64 * 1024];
        let payload_b = vec![b'B'; 64 * 1024];
        fs::write(&path, vec![b'0'; 64 * 1024]).unwrap();

        let temp_a = prepared(&path, &payload_a);
        let temp_b = prepared(&path, &payload_b);
        let p_a = path.clone();
        let p_b = path.clone();

        let t1 =
            std::thread::spawn(move || commit_for_test(temp_a, &p_a, |_, _| Err(io::Error::from(io::ErrorKind::PermissionDenied)), test_write_new));
        let t2 =
            std::thread::spawn(move || commit_for_test(temp_b, &p_b, |_, _| Err(io::Error::from(io::ErrorKind::PermissionDenied)), test_write_new));
        let r1 = t1.join().unwrap();
        let r2 = t2.join().unwrap();
        assert!(r1.is_ok() || r2.is_ok());

        let final_bytes = fs::read(&path).unwrap();
        assert_eq!(final_bytes.len(), 64 * 1024);
        assert!(final_bytes == payload_a || final_bytes == payload_b, "concurrent in-place saves must never produce interleaved bytes");
    }

    #[test]
    fn committed_fallback_returns_new_metadata_even_when_cleanup_fails() {
        // 1. In-place save commits, but removing both the temporary dir and temp file fails.
        struct NoDeleteInPlaceOps;
        impl SaveOps for NoDeleteInPlaceOps {
            fn rename(&self, _: &Path, _: &Path) -> io::Result<()> {
                Err(io::Error::from(io::ErrorKind::PermissionDenied))
            }
            fn create_dir(&self, path: &Path) -> io::Result<()> {
                RealOps.create_dir(path)
            }
            fn remove_file(&self, path: &Path) -> io::Result<()> {
                if path.file_name().is_some_and(|n| n.to_string_lossy().starts_with(".wordcraft-save-")) {
                    return Err(io::Error::from(io::ErrorKind::PermissionDenied));
                }
                RealOps.remove_file(path)
            }
            fn remove_dir(&self, path: &Path) -> io::Result<()> {
                if path.file_name().is_some_and(|n| n.to_string_lossy().starts_with(".wordcraft-save-")) {
                    return Err(io::Error::from(io::ErrorKind::PermissionDenied));
                }
                RealOps.remove_dir(path)
            }
            fn hard_link(&self, _: &Path, _: &Path) -> io::Result<()> {
                Err(io::Error::from(io::ErrorKind::PermissionDenied))
            }
            fn restore_no_replace(&self, _: &Path, _: &Path) -> io::Result<()> {
                Err(io::Error::from(io::ErrorKind::PermissionDenied))
            }
            fn write_new(&mut self, src_path: &Path, dst: &mut File) -> Result<(), WriteNewError> {
                default_write_new(src_path, dst)
            }
            fn verify_after_close(&self) -> bool {
                false
            }
        }

        let d = Scratch::new();
        let path = d.target();
        fs::write(&path, b"Original share doc.").unwrap();
        let mut ops = NoDeleteInPlaceOps;
        let meta = prepared(&path, b"Saved 1.").commit_with_ops(&path, FallbackPolicy::AllowInPlace, false, &mut |_| Ok(()), &mut ops).unwrap();
        assert_eq!(meta.len(), b"Saved 1.".len() as u64);
        assert_eq!(fs::read(&path).unwrap(), b"Saved 1.");

        // 2. Backup-rename commits, but deleting backup.orig fails: still returns committed metadata.
        struct NoDeleteBackupOps {
            destination: PathBuf,
        }
        impl SaveOps for NoDeleteBackupOps {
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
                if path.file_name().is_some_and(|n| n == "backup.orig") {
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
            fn write_new(&mut self, src_path: &Path, dst: &mut File) -> Result<(), WriteNewError> {
                RealOps.write_new(src_path, dst)
            }
            fn verify_after_close(&self) -> bool {
                false
            }
        }

        let d2 = Scratch::new();
        let path2 = d2.target();
        fs::write(&path2, b"Original.").unwrap();
        let mut ops2 = NoDeleteBackupOps { destination: path2.clone() };
        let meta2 =
            prepared(&path2, b"Saved via backup.").commit_with_ops(&path2, FallbackPolicy::ReplaceOnly, false, &mut |_| Ok(()), &mut ops2).unwrap();
        assert_eq!(meta2.len(), b"Saved via backup.".len() as u64);
        assert_eq!(fs::read(&path2).unwrap(), b"Saved via backup.");
    }

    #[cfg(unix)]
    #[test]
    fn post_write_validation_failure_preserves_both_backup_and_staged_copy() {
        let d = Scratch::new();
        let path = d.target();
        fs::write(&path, b"Original bytes.").unwrap();
        let temp = prepared(&path, b"Our new bytes.");
        let temp_path = temp.path.clone();
        let err = commit_for_test(
            temp,
            &path,
            |_, _| Err(io::Error::from(io::ErrorKind::PermissionDenied)),
            |src_path, dst| {
                default_write_new(src_path, dst)?;
                // Another program atomically replaces `destination` with a different inode while
                // `dst` still holds the old inode open.
                let replacement = d.0.join("concurrent.tmp");
                fs::write(&replacement, b"Concurrent replacement.").map_err(WriteNewError::Io)?;
                fs::rename(&replacement, &path).map_err(WriteNewError::Io)?;
                Ok(())
            },
        )
        .unwrap_err();
        assert_eq!(fs::read(&path).unwrap(), b"Concurrent replacement.", "must not restore over concurrent replacement");
        assert_eq!(fs::read(&temp_path).unwrap(), b"Our new bytes.", "staged replacement must be preserved");
        let msg = err.to_string();
        assert!(msg.contains("replaced during in-place save"), "{msg}");
        assert!(msg.contains(&temp_path.display().to_string()), "{msg}");
        let backup_prefix = "the previous copy was kept at ";
        let start = msg.find(backup_prefix).expect("error must name backup path") + backup_prefix.len();
        let end = msg[start..].find(" and the new copy is at ").unwrap() + start;
        let backup_path = PathBuf::from(&msg[start..end]);
        assert_eq!(fs::read(&backup_path).unwrap(), b"Original bytes.");
        let _ = fs::remove_dir_all(backup_path.parent().unwrap());
    }

    #[test]
    fn failed_in_place_write_restore_preserves_stamp_for_conditional_saves() {
        let d = Scratch::new();
        let path = d.target();
        fs::write(&path, b"Original intact bytes.").unwrap();
        let past = std::time::SystemTime::now() - std::time::Duration::from_secs(10);
        OpenOptions::new().write(true).open(&path).unwrap().set_modified(past).unwrap();
        let stamp_before = crate::io::file_stamp(&path).unwrap();

        let err = commit_for_test(
            prepared(&path, b"Replacement bytes."),
            &path,
            |_, _| Err(io::Error::from(io::ErrorKind::PermissionDenied)),
            |_, dst| {
                dst.write_all(b"CORRUPT").map_err(WriteNewError::Io)?;
                Err(WriteNewError::Io(io::Error::other("injected network drop")))
            },
        )
        .unwrap_err();
        assert!(err.to_string().contains("injected network drop"), "{err}");
        assert_eq!(fs::read(&path).unwrap(), b"Original intact bytes.");
        assert_eq!(crate::io::file_stamp(&path), Some(stamp_before), "restored file should keep its pre-save stamp for conditional saves");
    }

    #[cfg(unix)]
    #[test]
    fn in_place_save_detects_equal_length_concurrent_tampering_and_preserves_all_copies() {
        let d = Scratch::new();
        let path = d.target();
        fs::write(&path, b"Original 16 byte").unwrap();
        let temp = prepared(&path, b"Updated 16 bytes");
        let temp_path = temp.path.clone();
        let err = commit_for_test(
            temp,
            &path,
            |_, _| Err(io::Error::from(io::ErrorKind::PermissionDenied)),
            |src_path, dst| {
                default_write_new(src_path, dst)?;
                // Simulate an external non-locking writer overwriting the same length mid-save.
                let mut ext = OpenOptions::new().write(true).open(&path).map_err(WriteNewError::Io)?;
                ext.seek(io::SeekFrom::Start(0)).map_err(WriteNewError::Io)?;
                ext.write_all(b"Mixed!! 16 bytes").map_err(WriteNewError::Io)?;
                ext.flush().map_err(WriteNewError::Io)?;
                let mut src = File::open(src_path).map_err(WriteNewError::Io)?;
                streams_equal(&mut src, dst)
            },
        )
        .unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("modified concurrently"), "{msg}");
        assert!(msg.contains(&temp_path.display().to_string()), "{msg}");
        // Must NOT overwrite the external writer's bytes with the pre-save backup.
        assert_eq!(fs::read(&path).unwrap(), b"Mixed!! 16 bytes");
        assert_eq!(fs::read(&temp_path).unwrap(), b"Updated 16 bytes");
        let backup_prefix = "the previous copy was kept at ";
        let start = msg.find(backup_prefix).expect("error must name backup path") + backup_prefix.len();
        let end = msg[start..].find(", and the new copy is at ").unwrap() + start;
        let backup_path = PathBuf::from(&msg[start..end]);
        assert_eq!(fs::read(&backup_path).unwrap(), b"Original 16 byte");
        let _ = fs::remove_dir_all(backup_path.parent().unwrap());
    }

    #[cfg(windows)]
    #[test]
    fn in_place_save_excludes_concurrent_writers_on_windows() {
        let d = Scratch::new();
        let path = d.target();
        fs::write(&path, b"Original 16 byte").unwrap();
        let meta = commit_for_test(
            prepared(&path, b"Updated 16 bytes"),
            &path,
            |_, _| Err(io::Error::from(io::ErrorKind::PermissionDenied)),
            |src_path, dst| {
                let open_err = OpenOptions::new().write(true).open(&path).unwrap_err();
                assert!(
                    is_windows_sharing_violation(&open_err) || open_err.kind() == io::ErrorKind::PermissionDenied,
                    "protected destination handle must exclude concurrent writers on Windows: {open_err}"
                );
                default_write_new(src_path, dst)
            },
        )
        .unwrap();
        assert_eq!(meta.len(), b"Updated 16 bytes".len() as u64);
        assert_eq!(fs::read(&path).unwrap(), b"Updated 16 bytes");
    }

    #[test]
    fn no_replace_move_commits_if_hard_link_cleanup_fails_and_never_replaces_existing() {
        struct UnremovableSourceOps;
        impl SaveOps for UnremovableSourceOps {
            fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
                RealOps.rename(from, to)
            }
            fn create_dir(&self, path: &Path) -> io::Result<()> {
                RealOps.create_dir(path)
            }
            fn remove_file(&self, _path: &Path) -> io::Result<()> {
                Err(io::Error::from(io::ErrorKind::PermissionDenied))
            }
            fn remove_dir(&self, path: &Path) -> io::Result<()> {
                RealOps.remove_dir(path)
            }
            fn hard_link(&self, from: &Path, to: &Path) -> io::Result<()> {
                RealOps.hard_link(from, to)
            }
            fn os_noreplace_rename(&self, _from: &Path, _to: &Path) -> Option<io::Result<()>> {
                None
            }
            fn restore_no_replace(&self, from: &Path, to: &Path) -> io::Result<()> {
                no_replace_move_with(from, to, self)
            }
            fn write_new(&mut self, src_path: &Path, dst: &mut File) -> Result<(), WriteNewError> {
                RealOps.write_new(src_path, dst)
            }
            fn verify_after_close(&self) -> bool {
                false
            }
        }

        let d = Scratch::new();
        let src = d.0.join("src.tmp");
        let dst = d.target();
        fs::write(&src, b"Installed bytes.").unwrap();
        // Hard-link succeeds, source unlink fails -> still reports Ok so caller doesn't roll back.
        no_replace_move_with(&src, &dst, &UnremovableSourceOps).unwrap();
        assert_eq!(fs::read(&dst).unwrap(), b"Installed bytes.");

        // Existing destination is never replaced.
        let src2 = d.0.join("src2.tmp");
        fs::write(&src2, b"Must not overwrite.").unwrap();
        let err = no_replace_move_with(&src2, &dst, &RealOps).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(&dst).unwrap(), b"Installed bytes.");
    }

    #[test]
    fn ordinary_save_stops_replacing_when_failed_retry_vacates_destination() {
        use std::sync::atomic::AtomicUsize;
        struct VanishingOrdinaryOps {
            destination: PathBuf,
            rename_calls: AtomicUsize,
        }
        impl SaveOps for VanishingOrdinaryOps {
            fn rename(&self, _from: &Path, to: &Path) -> io::Result<()> {
                self.rename_calls.fetch_add(1, Ordering::SeqCst);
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
                // Another writer creates a file before the non-replacing install runs.
                fs::write(&self.destination, b"Concurrent file.")?;
                RealOps.restore_no_replace(from, to)
            }
            fn write_new(&mut self, src_path: &Path, dst: &mut File) -> Result<(), WriteNewError> {
                RealOps.write_new(src_path, dst)
            }
            fn verify_after_close(&self) -> bool {
                false
            }
            fn rename_retry_delays_ms(&self) -> &'static [u64] {
                &[0, 0]
            }
            fn is_retryable_rename_error(&self, e: &io::Error) -> bool {
                e.kind() == io::ErrorKind::PermissionDenied
            }
        }

        let d = Scratch::new();
        let path = d.target();
        fs::write(&path, b"Original.").unwrap();
        let temp = prepared(&path, b"Our save.");
        let temp_path = temp.path.clone();
        let mut ops = VanishingOrdinaryOps { destination: path.clone(), rename_calls: AtomicUsize::new(0) };
        let err = temp.commit_with_ops(&path, FallbackPolicy::AllowInPlace, false, &mut |_| Ok(()), &mut ops).unwrap_err();
        assert_eq!(ops.rename_calls.load(Ordering::SeqCst), 1, "must stop replacing immediately once destination becomes vacant");
        assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(&path).unwrap(), b"Concurrent file.");
        assert_eq!(fs::read(&temp_path).unwrap(), b"Our save.");
    }

    #[test]
    fn backup_rename_rolls_back_when_backup_metadata_is_missing() {
        struct MissingBackupMetaOps {
            destination: PathBuf,
        }
        impl SaveOps for MissingBackupMetaOps {
            fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
                if to == self.destination && to.exists() {
                    return Err(io::Error::from(io::ErrorKind::PermissionDenied));
                }
                if from == self.destination {
                    // Simulate a move-aside whose backup file disappears before metadata validation.
                    fs::rename(from, to)?;
                    fs::remove_file(to)?;
                    return Ok(());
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
            fn write_new(&mut self, src_path: &Path, dst: &mut File) -> Result<(), WriteNewError> {
                RealOps.write_new(src_path, dst)
            }
            fn verify_after_close(&self) -> bool {
                false
            }
        }

        let d = Scratch::new();
        let path = d.target();
        fs::write(&path, b"Original.").unwrap();
        let temp = prepared(&path, b"Staged.");
        let temp_path = temp.path.clone();
        let mut ops = MissingBackupMetaOps { destination: path.clone() };
        let err = temp.commit_with_ops(&path, FallbackPolicy::AllowInPlace, false, &mut |_| Ok(()), &mut ops).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::NotFound);
        assert!(!path.exists(), "must not install staged file when backup metadata cannot be read");
        assert_eq!(fs::read(&temp_path).unwrap(), b"Staged.");
    }

    #[test]
    fn backup_rename_declines_without_moving_destination_when_hard_link_refused() {
        use std::sync::atomic::AtomicBool;
        // Exercises the real `no_replace_move_with` path with hard links refused and no OS
        // noreplace rename fallback (matching Windows SMB/FAT shares).
        struct HardLinkRefusedOps {
            destination: PathBuf,
            moved_dest: AtomicBool,
        }
        impl SaveOps for HardLinkRefusedOps {
            fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
                if to == self.destination && to.exists() {
                    return Err(io::Error::from(io::ErrorKind::PermissionDenied));
                }
                if from == self.destination {
                    self.moved_dest.store(true, Ordering::SeqCst);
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
            fn hard_link(&self, _from: &Path, _to: &Path) -> io::Result<()> {
                Err(io::Error::from(io::ErrorKind::Unsupported))
            }
            fn os_noreplace_rename(&self, _from: &Path, _to: &Path) -> Option<io::Result<()>> {
                None
            }
            fn restore_no_replace(&self, from: &Path, to: &Path) -> io::Result<()> {
                no_replace_move_with(from, to, self)
            }
            fn write_new(&mut self, src_path: &Path, dst: &mut File) -> Result<(), WriteNewError> {
                RealOps.write_new(src_path, dst)
            }
            fn verify_after_close(&self) -> bool {
                false
            }
        }

        // 1. ReplaceOnly: declines backup-rename without ever moving destination aside.
        let d = Scratch::new();
        let path = d.target();
        fs::write(&path, b"Original intact.").unwrap();
        let mut ops = HardLinkRefusedOps { destination: path.clone(), moved_dest: AtomicBool::new(false) };
        let err = prepared(&path, b"New.").commit_with_ops(&path, FallbackPolicy::ReplaceOnly, false, &mut |_| Ok(()), &mut ops).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
        assert!(!ops.moved_dest.load(Ordering::SeqCst), "must not move destination aside when no-replace install cannot complete");
        assert_eq!(fs::read(&path).unwrap(), b"Original intact.");
        assert_eq!(fs::read_dir(&d.0).unwrap().count(), 1);

        // 2. AllowInPlace: skips backup-rename cleanly without stranding destination, then saves in place.
        let mut ops2 = HardLinkRefusedOps { destination: path.clone(), moved_dest: AtomicBool::new(false) };
        let meta =
            prepared(&path, b"Saved in place.").commit_with_ops(&path, FallbackPolicy::AllowInPlace, false, &mut |_| Ok(()), &mut ops2).unwrap();
        assert!(!ops2.moved_dest.load(Ordering::SeqCst));
        assert_eq!(meta.len(), b"Saved in place.".len() as u64);
        assert_eq!(fs::read(&path).unwrap(), b"Saved in place.");
        assert_eq!(fs::read_dir(&d.0).unwrap().count(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn backup_rename_retains_moved_original_if_written_concurrently_before_cleanup() {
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
                // Right after install, an earlier writable handle modifies the moved original inode
                // before `holder.cleanup` runs.
                if to == self.destination
                    && let Some(mut handle) = self.open_handle.lock().unwrap().take()
                {
                    handle.seek(io::SeekFrom::Start(0))?;
                    handle.write_all(b"External edit on old inode.")?;
                    handle.flush()?;
                }
                Ok(())
            }
            fn write_new(&mut self, src_path: &Path, dst: &mut File) -> Result<(), WriteNewError> {
                RealOps.write_new(src_path, dst)
            }
            fn verify_after_close(&self) -> bool {
                false
            }
        }

        let d = Scratch::new();
        let path = d.target();
        fs::write(&path, b"Original 27 bytes content..").unwrap();
        let handle = OpenOptions::new().write(true).open(&path).unwrap();
        let mut ops = ConcurrentHandleWriteOps { destination: path.clone(), open_handle: Mutex::new(Some(handle)) };
        let meta = prepared(&path, b"New document.").commit_with_ops(&path, FallbackPolicy::ReplaceOnly, false, &mut |_| Ok(()), &mut ops).unwrap();
        assert_eq!(meta.len(), b"New document.".len() as u64);
        assert_eq!(fs::read(&path).unwrap(), b"New document.");
        // The moved original in backup-dir-.../backup.orig must be retained with the external edit.
        let backup_dir = fs::read_dir(&d.0).unwrap().map(|e| e.unwrap().path()).find(|p| p.is_dir()).expect("backup dir should be retained");
        assert_eq!(fs::read(backup_dir.join("backup.orig")).unwrap(), b"External edit on old inode.");
    }

    #[test]
    fn repeated_in_place_saves_on_no_delete_share_do_not_accumulate_staged_copies() {
        struct PerFileNoDeleteOps {
            no_delete_dest: PathBuf,
        }
        impl SaveOps for PerFileNoDeleteOps {
            fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
                if to == self.no_delete_dest {
                    return Err(io::Error::from(io::ErrorKind::PermissionDenied));
                }
                fs::rename(from, to)
            }
            fn create_dir(&self, _path: &Path) -> io::Result<()> {
                Err(io::Error::from(io::ErrorKind::PermissionDenied))
            }
            fn remove_file(&self, path: &Path) -> io::Result<()> {
                if path.parent() == self.no_delete_dest.parent()
                    && path.file_name().is_some_and(|n| n.to_string_lossy().starts_with(".wordcraft-save-"))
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
            fn write_new(&mut self, src_path: &Path, dst: &mut File) -> Result<(), WriteNewError> {
                RealOps.write_new(src_path, dst)
            }
            fn verify_after_close(&self) -> bool {
                false
            }
        }

        let d = Scratch::new();
        let doc_a = d.0.join("doc_a.docx");
        let doc_b = d.0.join("doc_b.docx");
        let alias_b = d.0.join("alias_b.docx");
        fs::write(&doc_a, b"Original A.").unwrap();
        fs::write(&doc_b, b"Original B.").unwrap();
        fs::hard_link(&doc_b, &alias_b).unwrap();

        let mut ops = PerFileNoDeleteOps { no_delete_dest: doc_a.clone() };
        // 1st save to doc_a: tries replacement, falls back to in-place, leaves 1 undeletable temp.
        let m1 = write_checked_with_ops(&doc_a, b"Saved A 1.", FallbackPolicy::AllowInPlace, false, |_| Ok(()), &mut ops).unwrap();
        assert_eq!(m1.len(), b"Saved A 1.".len() as u64);
        assert_eq!(fs::read(&doc_a).unwrap(), b"Saved A 1.");
        let count_after_first = fs::read_dir(&d.0).unwrap().count();
        assert_eq!(count_after_first, 4, "doc_a + doc_b + alias_b + 1 leftover temp from first save");

        // 2nd and 3rd saves to doc_a: succeed and create ZERO additional sibling temp files.
        let m2 = write_checked_with_ops(&doc_a, b"Saved A 2 longer.", FallbackPolicy::AllowInPlace, false, |_| Ok(()), &mut ops).unwrap();
        assert_eq!(m2.len(), b"Saved A 2 longer.".len() as u64);
        assert_eq!(fs::read(&doc_a).unwrap(), b"Saved A 2 longer.");
        let m3 = write_checked_with_ops(&doc_a, b"A3.", FallbackPolicy::AllowInPlace, false, |_| Ok(()), &mut ops).unwrap();
        assert_eq!(m3.len(), b"A3.".len() as u64);
        assert_eq!(fs::read(&doc_a).unwrap(), b"A3.");
        assert_eq!(fs::read_dir(&d.0).unwrap().count(), count_after_first, "later saves must not add more undeletable staged copies");

        // Sibling file doc_b in the SAME folder still uses atomic replacement (hard-link alias preserved).
        write_checked_with_ops(&doc_b, b"Replaced B.", FallbackPolicy::AllowInPlace, false, |_| Ok(()), &mut ops).unwrap();
        assert_eq!(fs::read(&doc_b).unwrap(), b"Replaced B.");
        assert_eq!(fs::read(&alias_b).unwrap(), b"Original B.", "cleanup failure on doc_a must not skip replacement for doc_b");

        clear_undeletable_in_place_dest(&doc_a);
    }

    #[test]
    fn conditional_save_guards_replacement_against_concurrent_write_between_check_and_install() {
        use std::cell::Cell;
        struct FallbackBackupOps {
            destination: PathBuf,
        }
        impl SaveOps for FallbackBackupOps {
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
            fn write_new(&mut self, src_path: &Path, dst: &mut File) -> Result<(), WriteNewError> {
                RealOps.write_new(src_path, dst)
            }
            fn verify_after_close(&self) -> bool {
                false
            }
        }

        let d = Scratch::new();
        let path = d.target();
        fs::write(&path, b"Initial version.").unwrap();
        let initial_stamp = crate::io::file_stamp(&path).unwrap();
        let temp = prepared(&path, b"Our conditional save.");
        let mut ops = FallbackBackupOps { destination: path.clone() };
        let injected = Cell::new(false);
        let err = temp
            .commit_with_ops(
                &path,
                FallbackPolicy::AllowInPlace,
                true,
                &mut |meta| {
                    if meta.is_none() && !injected.replace(true) {
                        // Simulate another writer modifying `destination` right after `check(None)`
                        // and before backup-and-rename installs the replacement.
                        fs::write(&path, b"Concurrent edit after check(None)!").unwrap();
                        return Ok(());
                    }
                    let current = match meta {
                        Some(m) if m.is_file() => Some(super::super::FileStamp::of(m)),
                        Some(_) => None,
                        None => crate::io::file_stamp(&path),
                    };
                    if current != Some(initial_stamp) {
                        return Err(io::Error::other("changed on disk"));
                    }
                    Ok(())
                },
                &mut ops,
            )
            .unwrap_err();
        assert!(err.to_string().contains("changed on disk"), "{err}");
        assert_eq!(fs::read(&path).unwrap(), b"Concurrent edit after check(None)!");
        assert_eq!(fs::read_dir(&d.0).unwrap().count(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn conditional_in_place_fallback_is_declined_on_unix_when_writers_cannot_be_excluded() {
        let d = Scratch::new();
        let path = d.target();
        fs::write(&path, b"Original content.").unwrap();
        let temp = prepared(&path, b"New content.");
        // Refuse backup-rename (no create_dir) so conditional save would have to fall back to in-place.
        struct NoBackupRenameOps;
        impl SaveOps for NoBackupRenameOps {
            fn rename(&self, _: &Path, _: &Path) -> io::Result<()> {
                Err(io::Error::from(io::ErrorKind::PermissionDenied))
            }
            fn create_dir(&self, _: &Path) -> io::Result<()> {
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
                RealOps.write_new(src_path, dst)
            }
            fn verify_after_close(&self) -> bool {
                false
            }
        }
        let mut ops = NoBackupRenameOps;
        let err = temp.commit_with_ops(&path, FallbackPolicy::AllowInPlace, true, &mut |_| Ok(()), &mut ops).unwrap_err();
        assert!(err.to_string().contains("cannot exclude concurrent writers"), "{err}");
        assert_eq!(fs::read(&path).unwrap(), b"Original content.");
        assert_eq!(fs::read_dir(&d.0).unwrap().count(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn backup_rename_preserves_unreadable_backup_and_succeeds() {
        use std::os::unix::fs::PermissionsExt;
        // Skip when running as root (root bypasses 0o000 read permissions).
        let d = Scratch::new();
        let probe = d.0.join("probe");
        fs::write(&probe, b"x").unwrap();
        fs::set_permissions(&probe, fs::Permissions::from_mode(0o000)).unwrap();
        let unreadable = File::open(&probe).is_err();
        fs::set_permissions(&probe, fs::Permissions::from_mode(0o644)).unwrap();
        if !unreadable {
            return;
        }

        struct UnreadableBackupOps {
            destination: PathBuf,
        }
        impl SaveOps for UnreadableBackupOps {
            fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
                if to == self.destination && to.exists() {
                    return Err(io::Error::from(io::ErrorKind::PermissionDenied));
                }
                fs::rename(from, to)?;
                if from == self.destination {
                    fs::set_permissions(to, fs::Permissions::from_mode(0o000))?;
                }
                Ok(())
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
            fn write_new(&mut self, src_path: &Path, dst: &mut File) -> Result<(), WriteNewError> {
                RealOps.write_new(src_path, dst)
            }
            fn verify_after_close(&self) -> bool {
                false
            }
        }

        let path = d.target();
        fs::write(&path, b"Original unreadable.").unwrap();
        let mut ops = UnreadableBackupOps { destination: path.clone() };
        let meta =
            prepared(&path, b"New replacement.").commit_with_ops(&path, FallbackPolicy::ReplaceOnly, false, &mut |_| Ok(()), &mut ops).unwrap();
        assert_eq!(meta.len(), b"New replacement.".len() as u64);
        assert_eq!(fs::read(&path).unwrap(), b"New replacement.");
        let backup_dir =
            fs::read_dir(&d.0).unwrap().map(|e| e.unwrap().path()).find(|p| p.is_dir()).expect("unverified backup dir must be preserved");
        let backup_file = backup_dir.join("backup.orig");
        assert!(backup_file.exists());
        fs::set_permissions(&backup_file, fs::Permissions::from_mode(0o644)).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn failed_in_place_restore_retains_copies_when_destination_inode_changed() {
        let d = Scratch::new();
        let path = d.target();
        fs::write(&path, b"Original bytes.").unwrap();
        let temp = prepared(&path, b"Our new bytes.");
        let temp_path = temp.path.clone();
        let err = commit_for_test(
            temp,
            &path,
            |_, _| Err(io::Error::from(io::ErrorKind::PermissionDenied)),
            |_, dst| {
                dst.write_all(b"PARTIAL").map_err(WriteNewError::Io)?;
                // Another writer atomically replaces `destination` before write failure / restore.
                let replacement = d.0.join("other.tmp");
                fs::write(&replacement, b"Concurrent replacement.").map_err(WriteNewError::Io)?;
                fs::rename(&replacement, &path).map_err(WriteNewError::Io)?;
                Err(WriteNewError::Io(io::Error::other("injected write error")))
            },
        )
        .unwrap_err();
        assert_eq!(fs::read(&path).unwrap(), b"Concurrent replacement.", "must leave new occupant untouched");
        assert_eq!(fs::read(&temp_path).unwrap(), b"Our new bytes.", "must preserve staged copy");
        let msg = err.to_string();
        assert!(msg.contains("destination was replaced during restore"), "{msg}");
        assert!(msg.contains(&temp_path.display().to_string()), "{msg}");
        let prefix = "restoring the previous file from ";
        let start = msg.find(prefix).expect("error must name backup path") + prefix.len();
        let end = msg[start..].find(" also failed").unwrap() + start;
        let backup_path = PathBuf::from(&msg[start..end]);
        assert_eq!(fs::read(&backup_path).unwrap(), b"Original bytes.");
        let _ = fs::remove_dir_all(backup_path.parent().unwrap());
    }

    #[test]
    fn stale_undeletable_record_is_cleared_when_deletion_becomes_available() {
        use std::sync::atomic::AtomicBool;
        struct ToggleDeleteOps {
            destination: PathBuf,
            allow_delete: AtomicBool,
        }
        impl SaveOps for ToggleDeleteOps {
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
            fn write_new(&mut self, src_path: &Path, dst: &mut File) -> Result<(), WriteNewError> {
                RealOps.write_new(src_path, dst)
            }
            fn verify_after_close(&self) -> bool {
                false
            }
        }

        let d = Scratch::new();
        let path = d.target();
        let alias = d.0.join("alias.docx");
        fs::write(&path, b"Original.").unwrap();
        let mut ops = ToggleDeleteOps { destination: path.clone(), allow_delete: AtomicBool::new(false) };
        write_checked_with_ops(&path, b"In-place 1.", FallbackPolicy::AllowInPlace, false, |_| Ok(()), &mut ops).unwrap();

        // Once deletion/replacement becomes available, recheck cleans up the old temp, clears the
        // stale record, and uses atomic replacement again (hard-link alias preserved).
        ops.allow_delete.store(true, Ordering::SeqCst);
        fs::hard_link(&path, &alias).unwrap();
        write_checked_with_ops(&path, b"Replaced 2.", FallbackPolicy::AllowInPlace, false, |_| Ok(()), &mut ops).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"Replaced 2.");
        assert_eq!(fs::read(&alias).unwrap(), b"In-place 1.");
        assert_eq!(fs::read_dir(&d.0).unwrap().count(), 2);
        clear_undeletable_in_place_dest(&path);
    }

    #[test]
    fn conditional_replace_only_fails_closed_when_backup_guard_is_unavailable() {
        use std::cell::Cell;
        struct NoGuardOps {
            destination: PathBuf,
            rename_calls: Cell<usize>,
        }
        impl SaveOps for NoGuardOps {
            fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
                self.rename_calls.set(self.rename_calls.get() + 1);
                if to == self.destination && to.exists() {
                    return Err(io::Error::from(io::ErrorKind::PermissionDenied));
                }
                fs::rename(from, to)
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
                RealOps.write_new(src_path, dst)
            }
            fn verify_after_close(&self) -> bool {
                false
            }
        }

        let d = Scratch::new();
        let path = d.target();
        let alias = d.0.join("alias.docx");
        fs::write(&path, b"Original content.").unwrap();
        fs::hard_link(&path, &alias).unwrap();

        let mut ops = NoGuardOps { destination: path.clone(), rename_calls: Cell::new(0) };
        let err = prepared(&path, b"New content.").commit_with_ops(&path, FallbackPolicy::ReplaceOnly, true, &mut |_| Ok(()), &mut ops).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(ops.rename_calls.get(), 1, "conditional ReplaceOnly tries atomic rename once and never falls back to in-place");
        assert_eq!(fs::read(&path).unwrap(), b"Original content.");
        assert_eq!(fs::read(&alias).unwrap(), b"Original content.");
        assert_eq!(fs::read_dir(&d.0).unwrap().count(), 2);
    }

    #[test]
    fn undeletable_cleanup_leaves_mismatched_temp_and_preserves_newer_record() {
        use std::sync::Mutex;
        struct ProbeOps {
            removed: Mutex<Vec<PathBuf>>,
            on_remove: Option<Box<dyn Fn(&Path) + Send + Sync>>,
        }
        impl SaveOps for ProbeOps {
            fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
                RealOps.rename(from, to)
            }
            fn create_dir(&self, path: &Path) -> io::Result<()> {
                RealOps.create_dir(path)
            }
            fn remove_file(&self, path: &Path) -> io::Result<()> {
                self.removed.lock().unwrap().push(path.to_path_buf());
                if let Some(cb) = &self.on_remove {
                    cb(path);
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
            fn write_new(&mut self, src_path: &Path, dst: &mut File) -> Result<(), WriteNewError> {
                RealOps.write_new(src_path, dst)
            }
            fn verify_after_close(&self) -> bool {
                false
            }
        }

        let d = Scratch::new();
        let path = d.target();
        fs::write(&path, b"Destination.").unwrap();

        // Part 1: mismatched temp content is left in place and never passed to ops.remove_file.
        let temp_a = d.0.join(".wordcraft-save-a.tmp");
        fs::write(&temp_a, b"Original leftover.").unwrap();
        record_undeletable_in_place_dest(&path, &temp_a);
        fs::write(&temp_a, b"Replaced by another process!").unwrap();

        let ops_mismatch = ProbeOps { removed: Mutex::new(Vec::new()), on_remove: None };
        assert!(!should_reuse_undeletable_in_place(&path, &ops_mismatch));
        assert!(ops_mismatch.removed.lock().unwrap().is_empty(), "mismatched temp must not be removed");
        assert_eq!(fs::read(&temp_a).unwrap(), b"Replaced by another process!");

        // Part 2: clearing a probed record preserves a newer record registered for the same destination.
        let temp_1 = d.0.join(".wordcraft-save-1.tmp");
        let temp_2 = d.0.join(".wordcraft-save-2.tmp");
        fs::write(&temp_1, b"Leftover 1.").unwrap();
        fs::write(&temp_2, b"Leftover 2.").unwrap();
        record_undeletable_in_place_dest(&path, &temp_1);

        let path_for_cb = path.clone();
        let temp_2_for_cb = temp_2.clone();
        let ops_race = ProbeOps {
            removed: Mutex::new(Vec::new()),
            on_remove: Some(Box::new(move |_| {
                record_undeletable_in_place_dest(&path_for_cb, &temp_2_for_cb);
            })),
        };
        assert!(!should_reuse_undeletable_in_place(&path, &ops_race));
        let key = dest_key(&path);
        let remaining = IN_PLACE_UNDELETABLE_DESTS.lock().unwrap().iter().find(|r| r.path == key).map(|r| r.leftover_temp.clone());
        assert_eq!(remaining, Some(temp_2), "newer record for the same destination must be preserved");

        clear_undeletable_in_place_dest(&path);
    }

    #[test]
    fn conditional_save_uses_atomic_rename_first_without_backup_dir_or_hard_link() {
        use std::sync::atomic::AtomicUsize;
        struct RenameOnlyFsOps {
            create_dir_calls: AtomicUsize,
            hard_link_calls: AtomicUsize,
            noreplace_calls: AtomicUsize,
        }
        impl SaveOps for RenameOnlyFsOps {
            fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
                fs::rename(from, to)
            }
            fn create_dir(&self, _path: &Path) -> io::Result<()> {
                self.create_dir_calls.fetch_add(1, Ordering::SeqCst);
                Err(io::Error::from(io::ErrorKind::Unsupported))
            }
            fn remove_file(&self, path: &Path) -> io::Result<()> {
                RealOps.remove_file(path)
            }
            fn remove_dir(&self, path: &Path) -> io::Result<()> {
                RealOps.remove_dir(path)
            }
            fn hard_link(&self, _from: &Path, _to: &Path) -> io::Result<()> {
                self.hard_link_calls.fetch_add(1, Ordering::SeqCst);
                Err(io::Error::from(io::ErrorKind::Unsupported))
            }
            fn os_noreplace_rename(&self, _from: &Path, _to: &Path) -> Option<io::Result<()>> {
                self.noreplace_calls.fetch_add(1, Ordering::SeqCst);
                None
            }
            fn restore_no_replace(&self, from: &Path, to: &Path) -> io::Result<()> {
                no_replace_move_with(from, to, self)
            }
            fn write_new(&mut self, src_path: &Path, dst: &mut File) -> Result<(), WriteNewError> {
                RealOps.write_new(src_path, dst)
            }
            fn verify_after_close(&self) -> bool {
                false
            }
        }

        let d = Scratch::new();
        let path = d.target();
        fs::write(&path, b"Original.").unwrap();
        let mut ops =
            RenameOnlyFsOps { create_dir_calls: AtomicUsize::new(0), hard_link_calls: AtomicUsize::new(0), noreplace_calls: AtomicUsize::new(0) };
        let meta = write_checked_with_ops(&path, b"AutoSaved.", FallbackPolicy::AllowInPlace, true, |_| Ok(()), &mut ops).unwrap();
        assert_eq!(meta.len(), b"AutoSaved.".len() as u64);
        assert_eq!(fs::read(&path).unwrap(), b"AutoSaved.");
        assert_eq!(ops.create_dir_calls.load(Ordering::SeqCst), 0);
        assert_eq!(ops.hard_link_calls.load(Ordering::SeqCst), 0);
        assert_eq!(ops.noreplace_calls.load(Ordering::SeqCst), 0);
        assert_eq!(fs::read_dir(&d.0).unwrap().count(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn conditional_save_succeeds_over_symlink_like_manual_save() {
        let d = Scratch::new();
        let target = d.0.join("real.docx");
        let link = d.0.join("link.docx");
        fs::write(&target, b"Original target.").unwrap();
        std::os::unix::fs::symlink(&target, &link).unwrap();

        let meta = write_checked(&link, b"Conditional over symlink.", FallbackPolicy::AllowInPlace, true, |_| Ok(())).unwrap();
        assert_eq!(meta.len(), b"Conditional over symlink.".len() as u64);
        assert_eq!(fs::read(&link).unwrap(), b"Conditional over symlink.");
        assert!(!fs::symlink_metadata(&link).unwrap().file_type().is_symlink());
        assert_eq!(fs::read(&target).unwrap(), b"Original target.");
    }

    #[test]
    fn already_exists_on_rename_falls_back_to_in_place_when_no_replace_unavailable() {
        struct AlreadyExistsOps {
            destination: PathBuf,
        }
        impl SaveOps for AlreadyExistsOps {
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
            fn hard_link(&self, _from: &Path, _to: &Path) -> io::Result<()> {
                Err(io::Error::from(io::ErrorKind::Unsupported))
            }
            fn os_noreplace_rename(&self, _from: &Path, _to: &Path) -> Option<io::Result<()>> {
                None
            }
            fn restore_no_replace(&self, from: &Path, to: &Path) -> io::Result<()> {
                no_replace_move_with(from, to, self)
            }
            fn write_new(&mut self, src_path: &Path, dst: &mut File) -> Result<(), WriteNewError> {
                RealOps.write_new(src_path, dst)
            }
            fn verify_after_close(&self) -> bool {
                false
            }
        }

        let d = Scratch::new();
        let path = d.target();
        fs::write(&path, b"Original.").unwrap();
        let mut ops = AlreadyExistsOps { destination: path.clone() };
        let meta = write_checked_with_ops(&path, b"Saved in place.", FallbackPolicy::AllowInPlace, false, |_| Ok(()), &mut ops).unwrap();
        assert_eq!(meta.len(), b"Saved in place.".len() as u64);
        assert_eq!(fs::read(&path).unwrap(), b"Saved in place.");
        assert_eq!(fs::read_dir(&d.0).unwrap().count(), 1);
    }

    #[test]
    fn undeletable_in_place_preserves_record_and_skips_temp_creation_on_check_error() {
        struct NoDeleteOps {
            destination: PathBuf,
        }
        impl SaveOps for NoDeleteOps {
            fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
                if to == self.destination {
                    return Err(io::Error::from(io::ErrorKind::PermissionDenied));
                }
                fs::rename(from, to)
            }
            fn create_dir(&self, _path: &Path) -> io::Result<()> {
                Err(io::Error::from(io::ErrorKind::PermissionDenied))
            }
            fn remove_file(&self, path: &Path) -> io::Result<()> {
                if path.parent() == self.destination.parent() && path.file_name().is_some_and(|n| n.to_string_lossy().starts_with(".wordcraft-save-"))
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
            fn write_new(&mut self, src_path: &Path, dst: &mut File) -> Result<(), WriteNewError> {
                RealOps.write_new(src_path, dst)
            }
            fn verify_after_close(&self) -> bool {
                false
            }
        }

        #[derive(Debug)]
        struct StaleStamp;
        impl std::fmt::Display for StaleStamp {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("changed on disk")
            }
        }
        impl std::error::Error for StaleStamp {}

        let d = Scratch::new();
        let path = d.target();
        fs::write(&path, b"Original.").unwrap();
        let mut ops = NoDeleteOps { destination: path.clone() };
        write_checked_with_ops(&path, b"Saved 1.", FallbackPolicy::AllowInPlace, false, |_| Ok(()), &mut ops).unwrap();
        let entries_after_first = fs::read_dir(&d.0).unwrap().count();
        assert_eq!(entries_after_first, 2);

        // A check failure during direct in-place reuse must return the check error without
        // clearing the undeletable record or falling back to Temporary::create.
        let err = write_checked_with_ops(
            &path,
            b"Stale save.",
            FallbackPolicy::AllowInPlace,
            false,
            |meta| {
                if meta.is_some() { Err(io::Error::other(StaleStamp)) } else { Ok(()) }
            },
            &mut ops,
        )
        .unwrap_err();
        assert!(has_error::<StaleStamp>(&err), "inner error must be preserved: {err}");
        assert_eq!(fs::read(&path).unwrap(), b"Saved 1.");
        assert_eq!(fs::read_dir(&d.0).unwrap().count(), entries_after_first, "must not leak another temp file");
        let key = dest_key(&path);
        assert!(IN_PLACE_UNDELETABLE_DESTS.lock().unwrap().iter().any(|r| r.path == key), "record must stay intact");

        clear_undeletable_in_place_dest(&path);
    }

    #[test]
    fn undeletable_probe_dir_cleaned_up_when_deletion_becomes_available() {
        use std::sync::atomic::AtomicBool;
        struct MkdirAllowedNoDeleteOps {
            destination: PathBuf,
            allow_delete: AtomicBool,
        }
        impl SaveOps for MkdirAllowedNoDeleteOps {
            fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
                if to == self.destination && !self.allow_delete.load(Ordering::SeqCst) {
                    return Err(io::Error::from(io::ErrorKind::PermissionDenied));
                }
                fs::rename(from, to)
            }
            fn create_dir(&self, path: &Path) -> io::Result<()> {
                RealOps.create_dir(path)
            }
            fn remove_file(&self, path: &Path) -> io::Result<()> {
                if !self.allow_delete.load(Ordering::SeqCst) && path.to_string_lossy().contains(".wordcraft-save-") {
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
                no_replace_move_with(from, to, self)
            }
            fn write_new(&mut self, src_path: &Path, dst: &mut File) -> Result<(), WriteNewError> {
                RealOps.write_new(src_path, dst)
            }
            fn verify_after_close(&self) -> bool {
                false
            }
        }

        let d = Scratch::new();
        let path = d.target();
        fs::write(&path, b"Original.").unwrap();
        let mut ops = MkdirAllowedNoDeleteOps { destination: path.clone(), allow_delete: AtomicBool::new(false) };
        write_checked_with_ops(&path, b"In-place 1.", FallbackPolicy::AllowInPlace, false, |_| Ok(()), &mut ops).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"In-place 1.");

        // Once deletion becomes available again, the next save cleans up both the leftover temp
        // and the leftover probe backup folder.
        ops.allow_delete.store(true, Ordering::SeqCst);
        write_checked_with_ops(&path, b"Replaced 2.", FallbackPolicy::AllowInPlace, false, |_| Ok(()), &mut ops).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"Replaced 2.");
        assert_eq!(fs::read_dir(&d.0).unwrap().count(), 1);
        clear_undeletable_in_place_dest(&path);
    }

    #[test]
    fn attach_cleanup_error_preserves_inner_error_chain() {
        #[derive(Debug)]
        struct Marker;
        impl std::fmt::Display for Marker {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("marker")
            }
        }
        impl std::error::Error for Marker {}

        let err = io::Error::other(Marker);
        let wrapped = attach_cleanup_error(err, "cleanup failed");
        let wrapped_twice = attach_cleanup_error(wrapped, "outer cleanup failed");
        assert!(has_error::<Marker>(&wrapped_twice));
        assert!(wrapped_twice.to_string().contains("marker; cleanup failed; outer cleanup failed"));
    }

    #[cfg(any(target_vendor = "apple", target_os = "linux"))]
    #[test]
    fn no_replace_move_prefers_os_noreplace_rename_over_hard_link() {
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
            fn write_new(&mut self, src_path: &Path, dst: &mut File) -> Result<(), WriteNewError> {
                RealOps.write_new(src_path, dst)
            }
            fn verify_after_close(&self) -> bool {
                false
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

    #[cfg(unix)]
    #[test]
    fn conditional_save_with_undeletable_record_refuses_unguarded_in_place_reuse() {
        struct NoDeleteOps {
            destination: PathBuf,
        }
        impl SaveOps for NoDeleteOps {
            fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
                if to == self.destination {
                    return Err(io::Error::from(io::ErrorKind::PermissionDenied));
                }
                fs::rename(from, to)
            }
            fn create_dir(&self, _path: &Path) -> io::Result<()> {
                Err(io::Error::from(io::ErrorKind::PermissionDenied))
            }
            fn remove_file(&self, path: &Path) -> io::Result<()> {
                if path.parent() == self.destination.parent() && path.file_name().is_some_and(|n| n.to_string_lossy().starts_with(".wordcraft-save-"))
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
            fn write_new(&mut self, src_path: &Path, dst: &mut File) -> Result<(), WriteNewError> {
                RealOps.write_new(src_path, dst)
            }
            fn verify_after_close(&self) -> bool {
                false
            }
        }

        let d = Scratch::new();
        let path = d.target();
        fs::write(&path, b"Original.").unwrap();
        let mut ops = NoDeleteOps { destination: path.clone() };
        write_checked_with_ops(&path, b"Manual 1.", FallbackPolicy::AllowInPlace, false, |_| Ok(()), &mut ops).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"Manual 1.");

        let err = write_checked_with_ops(&path, b"AutoSave 2.", FallbackPolicy::AllowInPlace, true, |_| Ok(()), &mut ops).unwrap_err();
        assert!(err.to_string().contains("cannot exclude concurrent writers"), "{err}");
        assert_eq!(fs::read(&path).unwrap(), b"Manual 1.");
        clear_undeletable_in_place_dest(&path);
    }

    #[test]
    fn restore_destination_from_backup_verifies_restored_bytes() {
        let d = Scratch::new();
        let path = d.target();
        fs::write(&path, b"Original backup.").unwrap();
        let mut src = OpenOptions::new().read(true).open(&path).unwrap();
        let backup = PrivateBackup::create_from(&mut src).unwrap();
        drop(src);

        // Simulate corrupted/interleaved destination bytes after `copy_and_sync` by opening with
        // `append(true)` so writes go to EOF before `set_len` truncates, leaving mismatched bytes.
        fs::write(&path, b"Corrupted prefix").unwrap();
        let mut dst = OpenOptions::new().read(true).append(true).open(&path).unwrap();
        let err = restore_destination_from_backup(&mut dst, &backup, &path, None).unwrap_err();
        assert!(err.to_string().contains("modified concurrently"), "{err}");
        assert!(backup.backup_path.exists(), "backup must remain intact when restore verification fails");
        let _ = backup.cleanup(&RealOps);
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
}
