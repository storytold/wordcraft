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

use crate::recovery::{InPlaceBackupManifest, in_place_dir, new_record_id};

/// Folders where deleting a sibling file or folder was denied (e.g. a Windows share granting
/// Create + Write without Delete). Once observed, saves over existing files in that folder stage
/// privately rather than leaving undeletable sibling files on the share (#10034).
static NO_DELETE_DIRS: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

/// Whether an operation may fall back to a backed-up in-place overwrite when both atomic rename
/// and backup-and-rename are refused. Replacement-only exports (`write`) forbid this so hard
/// links and shared inodes are never modified in place.
#[derive(Clone, Copy)]
enum InPlaceFallback<'a> {
    Forbid,
    Allow { recovery_root: Option<&'a Path> },
}

/// Writes `bytes` safely to `path`, replacing an existing destination atomically via a
/// temporary file. If the destination's folder refuses the temporary file, a new file
/// is created directly and removed on failure; an existing file is left untouched.
pub(super) fn write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    write_checked_with(path, bytes, InPlaceFallback::Forbid, |_| Ok(())).map(|_| ())
}

/// [`write`], calling `check` once the new bytes are ready, just before they replace (or create)
/// the destination (and again before retries or fallbacks): an error from it leaves the
/// destination as it was. Returns the new file's metadata as it was put in place (a rename keeps
/// its size and modified time).
pub(super) fn write_checked(
    path: &Path,
    bytes: &[u8],
    recovery_root: Option<&Path>,
    check: impl FnMut(Option<&fs::Metadata>) -> io::Result<()>,
) -> io::Result<fs::Metadata> {
    write_checked_with(path, bytes, InPlaceFallback::Allow { recovery_root }, check)
}

fn write_checked_with(
    path: &Path,
    bytes: &[u8],
    in_place: InPlaceFallback<'_>,
    mut check: impl FnMut(Option<&fs::Metadata>) -> io::Result<()>,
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
    // A new document gets the usual mode (0666 less the umask); a replaced one keeps its own,
    // and its temporary file stays private until that mode is applied.
    let private = permissions.is_some();
    let written = replace_with(path, private, in_place, &mut check, |file| {
        file.write_all(bytes)?;
        if cfg!(unix)
            && let Some(permissions) = permissions
        {
            keep_permissions(file.set_permissions(permissions))?;
        }
        // Synchronize the prepared file before replacing the destination. Directory durability
        // and network-filesystem/power-loss guarantees are outside this operation's contract.
        sync_file(file)
    });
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

fn replace_with(
    path: &Path,
    private: bool,
    in_place: InPlaceFallback<'_>,
    check: &mut impl FnMut(Option<&fs::Metadata>) -> io::Result<()>,
    prepare: impl FnOnce(&mut File) -> io::Result<()>,
) -> io::Result<fs::Metadata> {
    let use_private_staging = match in_place {
        InPlaceFallback::Allow { .. } => fs::symlink_metadata(path).is_ok() && is_no_delete_dir(path),
        InPlaceFallback::Forbid => false,
    };
    let mut temp = if use_private_staging {
        let recovery_root = match in_place {
            InPlaceFallback::Allow { recovery_root } => recovery_root,
            InPlaceFallback::Forbid => None,
        };
        Temporary::create_private_staging(path, recovery_root)?
    } else {
        match Temporary::create(path, private) {
            Ok(temp) => temp,
            // macOS only lets an app write the file picked in the Save panel inside a protected
            // folder (Desktop, Documents, Downloads, iCloud Drive), not a sibling temporary file
            // (#2138); a read-only folder refuses it too.
            Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
                check(None)?;
                return create_directly(path, e, prepare);
            }
            Err(e) => return Err(e),
        }
    };
    if let Err(err) = prepare(temp.file()?).and_then(|()| check(None)) {
        return Err(temp.discard_reporting(err, path, &RealOps));
    }
    temp.commit_with_ops(path, in_place, check, &mut RealOps)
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
    let worded = e.get_ref().is_some_and(|inner| inner.is::<Guided>());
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

fn dir_key(destination: &Path) -> PathBuf {
    let parent = destination.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or_else(|| Path::new("."));
    fs::canonicalize(parent).unwrap_or_else(|_| parent.to_path_buf())
}

fn is_no_delete_dir(destination: &Path) -> bool {
    let key = dir_key(destination);
    NO_DELETE_DIRS.lock().is_ok_and(|dirs| dirs.iter().any(|d| d == &key))
}

fn record_no_delete_dir(destination: &Path) {
    let key = dir_key(destination);
    if let Ok(mut dirs) = NO_DELETE_DIRS.lock()
        && !dirs.contains(&key)
    {
        if dirs.len() >= 128 {
            dirs.remove(0);
        }
        dirs.push(key);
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
fn verify_unix_private_dir(record_dir: &Path, parent_to_check: Option<&Path>) -> io::Result<()> {
    use std::os::unix::fs::MetadataExt;
    let rec_meta = fs::symlink_metadata(record_dir)?;
    if !rec_meta.is_dir() || rec_meta.file_type().is_symlink() || (rec_meta.mode() & 0o077) != 0 {
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, "private backup folder has unsafe permissions"));
    }
    if let Some(parent) = parent_to_check {
        let p_meta = fs::symlink_metadata(parent)?;
        if !p_meta.is_dir() || p_meta.file_type().is_symlink() || p_meta.uid() != rec_meta.uid() || (p_meta.mode() & 0o077) != 0 {
            return Err(io::Error::new(io::ErrorKind::PermissionDenied, "recovery backup parent folder has unsafe permissions"));
        }
    }
    Ok(())
}

fn resolve_private_base(recovery_root: Option<&Path>) -> io::Result<(PathBuf, bool)> {
    if let Some(root) = recovery_root {
        if !root.exists() {
            fs::DirBuilder::new().recursive(true).create(root)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(root, fs::Permissions::from_mode(0o700))?;
            }
        }
        let base = in_place_dir(root);
        if !base.exists() {
            match create_private_dir_mode(&base) {
                Ok(()) => {}
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(e),
            }
        }
        return Ok((base, true));
    }
    #[cfg(windows)]
    {
        let base = windows_private_staging_root()
            .ok_or_else(|| io::Error::new(io::ErrorKind::PermissionDenied, "cannot guarantee a private local staging folder on Windows"))?;
        fs::create_dir_all(&base)?;
        if fs::symlink_metadata(&base)?.file_type().is_symlink() {
            return Err(io::Error::new(io::ErrorKind::PermissionDenied, "private staging folder is a symlink"));
        }
        return Ok((base, false));
    }
    #[cfg(not(windows))]
    {
        Ok((std::env::temp_dir(), false))
    }
}

#[cfg(windows)]
fn windows_private_staging_root() -> Option<PathBuf> {
    let abs = |key: &str| {
        let val = std::env::var_os(key)?;
        if val.is_empty() {
            return None;
        }
        let p = PathBuf::from(val);
        p.is_absolute().then_some(p)
    };
    let root = abs("LOCALAPPDATA").or_else(|| abs("USERPROFILE").map(|p| p.join("AppData").join("Local"))).or_else(|| abs("APPDATA"))?;
    Some(root.join("WordCraft").join("in-place-staging"))
}

fn both_copies_left_error(err: io::Error, restore_err: io::Error, backup: &Path, temp: &Path) -> io::Error {
    io::Error::new(
        err.kind(),
        format!("{err}; restoring the previous file from {} also failed ({restore_err}); the new copy is at {}", backup.display(), temp.display()),
    )
}

fn attach_cleanup_error(err: io::Error, context: &str) -> io::Error {
    io::Error::new(err.kind(), format!("{err}; {context}"))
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

fn open_protected_destination(
    destination: &Path,
    check: &mut impl FnMut(Option<&fs::Metadata>) -> io::Result<()>,
) -> io::Result<(File, fs::Metadata)> {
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
    if cfg!(windows) && meta.permissions().readonly() {
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, "file is read-only"));
    }
    check(Some(&meta))?;
    Ok((file, meta))
}

fn copy_and_sync(src: &mut File, dst: &mut File) -> io::Result<()> {
    let written = io::copy(src, dst)?;
    dst.set_len(written)?;
    sync_file(dst)
}

fn streams_equal(a: &mut File, b: &mut File) -> io::Result<()> {
    a.seek(io::SeekFrom::Start(0))?;
    b.seek(io::SeekFrom::Start(0))?;
    let mut buf_a = [0u8; 16 * 1024];
    let mut buf_b = [0u8; 16 * 1024];
    loop {
        let na = read_full_or_eof(a, &mut buf_a)?;
        let nb = read_full_or_eof(b, &mut buf_b)?;
        if na != nb || buf_a[..na] != buf_b[..nb] {
            return Err(io::Error::other("destination was modified concurrently during save"));
        }
        if na == 0 {
            return Ok(());
        }
    }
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

fn default_write_new(src_path: &Path, dst: &mut File) -> io::Result<()> {
    let mut src = File::open(src_path)?;
    copy_and_sync(&mut src, dst)?;
    streams_equal(&mut src, dst)
}

struct PrivateBackup {
    record_dir: PathBuf,
    backup_path: PathBuf,
    manifest_path: PathBuf,
    lock_path: PathBuf,
    owner_lock: Option<File>,
}

impl PrivateBackup {
    fn create_from(dst: &mut File, destination: &Path, recovery_root: Option<&Path>) -> io::Result<Self> {
        let (base, check_parent) = resolve_private_base(recovery_root)?;
        let (id, record_dir) = create_exclusive_record_dir(&base, check_parent)?;
        let result = (|| -> io::Result<Self> {
            #[cfg(unix)]
            verify_unix_private_dir(&record_dir, check_parent.then_some(base.as_path()))?;
            let lock_path = record_dir.join("owner.lock");
            let owner_lock = open_private_file_rw(&lock_path, true)?;
            owner_lock.try_lock().map_err(|e| io::Error::other(format!("cannot lock in-place backup: {e}")))?;

            let backup_path = record_dir.join("backup.bin");
            let mut backup_file = open_private_file_rw(&backup_path, true)?;
            dst.seek(io::SeekFrom::Start(0))?;
            io::copy(dst, &mut backup_file)?;
            backup_file.flush()?;
            sync_file(&backup_file)?;
            drop(backup_file);

            let manifest_path = record_dir.join("manifest.json");
            let mut manifest_file = open_private_file_rw(&manifest_path, true)?;
            let name = destination.file_name().map_or_else(|| destination.to_string_lossy().into_owned(), |n| n.to_string_lossy().into_owned());
            let canonical_dest = fs::canonicalize(destination).unwrap_or_else(|_| destination.to_path_buf());
            let manifest = InPlaceBackupManifest { version: 1, id, destination: canonical_dest, name, saved_at: crate::cmd::now_iso() };
            let encoded = serde_json::to_vec(&manifest).map_err(io::Error::other)?;
            manifest_file.write_all(&encoded)?;
            manifest_file.flush()?;
            sync_file(&manifest_file)?;
            drop(manifest_file);
            let _ = sync_dir(&record_dir);

            Ok(Self { record_dir: record_dir.clone(), backup_path, manifest_path, lock_path, owner_lock: Some(owner_lock) })
        })();
        if result.is_err() {
            let _ = fs::remove_dir_all(&record_dir);
        }
        result
    }

    fn cleanup(mut self, ops: &impl SaveOps) -> io::Result<()> {
        for p in [&self.backup_path, &self.manifest_path] {
            if p.exists() {
                ops.remove_file(p)?;
            }
        }
        drop(self.owner_lock.take());
        if self.lock_path.exists() {
            ops.remove_file(&self.lock_path)?;
        }
        ops.remove_dir(&self.record_dir)
    }

    fn preserve_for_recovery(mut self) -> PathBuf {
        drop(self.owner_lock.take());
        self.backup_path
    }
}

fn create_exclusive_record_dir(base: &Path, bare_id: bool) -> io::Result<(String, PathBuf)> {
    for _ in 0..128 {
        let id = new_record_id().map_err(io::Error::other)?;
        let dir = if bare_id { base.join(&id) } else { base.join(format!("wordcraft-save-bak-{}-{id}", std::process::id())) };
        match create_private_dir_mode(&dir) {
            Ok(()) => return Ok((id, dir)),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(io::Error::new(io::ErrorKind::AlreadyExists, "could not create private backup folder"))
}

#[derive(Debug)]
enum RenameFailure {
    Check(io::Error),
    Rename(io::Error),
}

trait SaveOps {
    fn rename(&self, from: &Path, to: &Path) -> io::Result<()>;
    fn create_dir(&self, path: &Path) -> io::Result<()>;
    fn remove_file(&self, path: &Path) -> io::Result<()>;
    fn remove_dir(&self, path: &Path) -> io::Result<()>;
    fn hard_link(&self, from: &Path, to: &Path) -> io::Result<()>;
    fn restore_no_replace(&self, from: &Path, to: &Path) -> io::Result<()>;
    fn write_new(&mut self, src_path: &Path, dst: &mut File) -> io::Result<()>;
    fn verify_after_close(&self) -> bool;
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

    fn write_new(&mut self, src_path: &Path, dst: &mut File) -> io::Result<()> {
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
    match ops.hard_link(from, to) {
        Ok(()) => ops.remove_file(from),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Err(e),
        Err(link_err) => {
            #[cfg(any(target_vendor = "apple", target_os = "linux"))]
            if let Some(res) = try_os_noreplace_rename(from, to) {
                return res;
            }
            Err(link_err)
        }
    }
}

#[cfg(any(target_vendor = "apple", target_os = "linux"))]
fn try_os_noreplace_rename(from: &Path, to: &Path) -> Option<io::Result<()>> {
    use rustix::fs::{CWD, RenameFlags, renameat_with};
    use rustix::io::Errno;
    #[cfg(target_vendor = "apple")]
    let flags = RenameFlags::EXCL;
    #[cfg(target_os = "linux")]
    let flags = RenameFlags::NOREPLACE;
    match renameat_with(CWD, from, CWD, to, flags) {
        Ok(()) => Some(Ok(())),
        Err(Errno::EXIST) => Some(Err(io::Error::from(io::ErrorKind::AlreadyExists))),
        Err(Errno::NOSYS | Errno::INVAL | Errno::OPNOTSUPP) => None,
        Err(e) => Some(Err(io::Error::from(e))),
    }
}

fn try_rename(
    from: &Path,
    to: &Path,
    check: &mut impl FnMut(Option<&fs::Metadata>) -> io::Result<()>,
    rename: &impl Fn(&Path, &Path) -> io::Result<()>,
) -> Result<(), RenameFailure> {
    let delays_ms: &[u64] = if cfg!(windows) { &[15, 30, 60] } else { &[] };
    retry_rename_with(from, to, delays_ms, is_transient_rename_error, rename, check, |ms| {
        std::thread::sleep(std::time::Duration::from_millis(ms));
    })
}

fn retry_rename_with(
    from: &Path,
    to: &Path,
    delays_ms: &[u64],
    should_retry: impl Fn(&io::Error) -> bool,
    rename: impl Fn(&Path, &Path) -> io::Result<()>,
    mut check: impl FnMut(Option<&fs::Metadata>) -> io::Result<()>,
    mut sleep_ms: impl FnMut(u64),
) -> Result<(), RenameFailure> {
    let mut delays = delays_ms.iter().copied();
    loop {
        check(None).map_err(RenameFailure::Check)?;
        match rename(from, to) {
            Ok(()) => return Ok(()),
            Err(e) if should_retry(&e) => match delays.next() {
                Some(ms) => sleep_ms(ms),
                None => return Err(RenameFailure::Rename(e)),
            },
            Err(e) => return Err(RenameFailure::Rename(e)),
        }
    }
}

enum BackupRename {
    Committed,
    DestinationUntouched { leftover_dir: Option<PathBuf> },
    Failed(io::Error),
}

enum BackupHolder {
    ExclusiveDir { dir: PathBuf, file: PathBuf },
    HardLinked { file: PathBuf },
}

impl BackupHolder {
    fn path(&self) -> &Path {
        match self {
            Self::ExclusiveDir { file, .. } | Self::HardLinked { file } => file,
        }
    }

    fn cleanup(&self, ops: &impl SaveOps) -> io::Result<()> {
        ops.remove_file(self.path())?;
        if let Self::ExclusiveDir { dir, .. } = self {
            ops.remove_dir(dir)?;
        }
        Ok(())
    }

    fn cleanup_empty_dir(&self, ops: &impl SaveOps) -> io::Result<()> {
        if let Self::ExclusiveDir { dir, .. } = self {
            ops.remove_dir(dir)?;
        }
        Ok(())
    }
}

struct Temporary {
    path: PathBuf,
    staging_dir: Option<PathBuf>,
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
                Ok(file) => Ok(Some(Self { path, staging_dir: None, file: Some(file), committed: false })),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Ok(None),
                Err(e) => Err(e),
            }
        })
    }

    fn create_private_staging(destination: &Path, recovery_root: Option<&Path>) -> io::Result<Self> {
        if destination.file_name().is_none() {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "save destination needs a file name"));
        }
        let (base, check_parent) = resolve_private_base(recovery_root)?;
        let (_, staging_dir) = create_exclusive_record_dir(&base, check_parent)?;
        let result = (|| -> io::Result<Self> {
            #[cfg(unix)]
            verify_unix_private_dir(&staging_dir, check_parent.then_some(base.as_path()))?;
            let path = staging_dir.join("staged.tmp");
            let mut options = OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            let file = options.open(&path)?;
            Ok(Self { path, staging_dir: Some(staging_dir.clone()), file: Some(file), committed: false })
        })();
        if result.is_err() {
            let _ = fs::remove_dir_all(&staging_dir);
        }
        result
    }

    fn file(&mut self) -> io::Result<&mut File> {
        self.file.as_mut().ok_or_else(|| io::Error::other("save temporary file is closed"))
    }

    fn cleanup_temp(&mut self, destination: &Path, ops: &impl SaveOps) -> io::Result<()> {
        drop(self.file.take());
        self.committed = true;
        if let Err(e) = ops.remove_file(&self.path) {
            if self.staging_dir.is_none() && e.kind() == io::ErrorKind::PermissionDenied {
                record_no_delete_dir(destination);
            }
            return Err(e);
        }
        if let Some(dir) = self.staging_dir.take() {
            ops.remove_dir(&dir)?;
        }
        Ok(())
    }

    fn discard_reporting(mut self, err: io::Error, destination: &Path, ops: &impl SaveOps) -> io::Error {
        if self.committed {
            return err;
        }
        match self.cleanup_temp(destination, ops) {
            Ok(()) => err,
            Err(rm_err) => attach_cleanup_error(err, &format!("removing the temporary copy at {} also failed ({rm_err})", self.path.display())),
        }
    }

    /// Put the file in place of `destination`; returns its metadata as it went in. It is closed
    /// first, before replacement and before the metadata is read: Windows settles a file's
    /// last-write time only once its writing handles close, and a rename keeps it.
    #[cfg_attr(not(test), allow(dead_code))]
    fn commit(self, destination: &Path) -> io::Result<fs::Metadata> {
        self.commit_with_ops(destination, InPlaceFallback::Allow { recovery_root: None }, &mut |_| Ok(()), &mut RealOps)
    }

    fn commit_with_ops(
        mut self,
        destination: &Path,
        in_place: InPlaceFallback<'_>,
        check: &mut impl FnMut(Option<&fs::Metadata>) -> io::Result<()>,
        ops: &mut impl SaveOps,
    ) -> io::Result<fs::Metadata> {
        drop(self.file.take());
        let meta = fs::metadata(&self.path)?;
        if self.staging_dir.is_some() {
            let InPlaceFallback::Allow { recovery_root } = in_place else {
                return Err(self.discard_reporting(
                    io::Error::new(io::ErrorKind::PermissionDenied, "private staging requires in-place fallback"),
                    destination,
                    ops,
                ));
            };
            return self.overwrite_in_place_with(destination, io::Error::from(io::ErrorKind::PermissionDenied), recovery_root, check, ops);
        }
        let replacing = fs::symlink_metadata(destination).is_ok();
        let err = match try_rename(&self.path, destination, check, &|from, to| ops.rename(from, to)) {
            Ok(()) => {
                self.committed = true;
                return Ok(meta);
            }
            Err(RenameFailure::Check(check_err)) => return Err(self.discard_reporting(check_err, destination, ops)),
            Err(RenameFailure::Rename(err)) => err,
        };
        if replacing && matches!(fs::symlink_metadata(destination), Err(e) if e.kind() == io::ErrorKind::NotFound) {
            return self.finish_missing_destination(destination, err, meta, ops);
        }
        if !replacing || !should_fallback_replace(&err) || !eligible_existing_regular_file(destination) {
            return Err(self.discard_reporting(err, destination, ops));
        }
        let leftover_dir = match self.try_backup_rename(destination, check, ops) {
            BackupRename::Committed => return Ok(meta),
            BackupRename::Failed(e) => return Err(self.discard_reporting(e, destination, ops)),
            BackupRename::DestinationUntouched { leftover_dir } => leftover_dir,
        };
        let recovery_root = match in_place {
            InPlaceFallback::Allow { recovery_root } if err.kind() == io::ErrorKind::PermissionDenied || is_windows_sharing_violation(&err) => {
                recovery_root
            }
            _ => {
                let err = attach_leftover_dir(err, leftover_dir.as_deref());
                return Err(self.discard_reporting(err, destination, ops));
            }
        };
        let res = self.overwrite_in_place_with(destination, err, recovery_root, check, ops);
        match (res, leftover_dir) {
            (Ok(_), Some(dir)) => Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("saved to {}, but removing the temporary folder {} failed", destination.display(), dir.display()),
            )),
            (Err(e), Some(dir)) => Err(attach_cleanup_error(e, &format!("removing temporary folder {} also failed", dir.display()))),
            (res, None) => res,
        }
    }

    fn finish_missing_destination(&mut self, destination: &Path, err: io::Error, meta: fs::Metadata, ops: &impl SaveOps) -> io::Result<fs::Metadata> {
        self.committed = true;
        if ops.rename(&self.path, destination).is_ok() {
            return Ok(meta);
        }
        let why = format!("The file is no longer in its folder, and a complete copy is at {}.", self.path.display());
        Err(guided(err, &why))
    }

    /// Move `destination` to a backup location without overwriting any existing file, install
    /// `self.path`, and remove the backup. Used when a network/virtual share refuses
    /// overwrite-in-rename (`ReplaceIfExists`) with access denied or `AlreadyExists` (#10034).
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
        if let Ok(bak_meta) = fs::symlink_metadata(holder.path())
            && let Err(check_err) = check(Some(&bak_meta))
        {
            return BackupRename::Failed(self.rollback_backup_rename(holder, destination, check_err, ops));
        }
        match try_rename(&self.path, destination, &mut |_| Ok(()), &|from, to| ops.rename(from, to)) {
            Ok(()) => {
                self.committed = true;
                if let Err(rm_err) = holder.cleanup(ops) {
                    if rm_err.kind() == io::ErrorKind::PermissionDenied {
                        record_no_delete_dir(destination);
                    }
                    return BackupRename::Failed(io::Error::new(
                        rm_err.kind(),
                        format!("saved to {}, but removing the backup at {} failed ({rm_err})", destination.display(), holder.path().display()),
                    ));
                }
                BackupRename::Committed
            }
            Err(RenameFailure::Rename(install_err)) | Err(RenameFailure::Check(install_err)) => {
                BackupRename::Failed(self.rollback_backup_rename(holder, destination, install_err, ops))
            }
        }
    }

    fn move_destination_aside(
        &self,
        destination: &Path,
        check: &mut impl FnMut(Option<&fs::Metadata>) -> io::Result<()>,
        ops: &impl SaveOps,
    ) -> Result<BackupHolder, MoveAside> {
        // First try moving into an exclusively created private directory so no sibling file can be
        // overwritten at an unclaimed backup name.
        if let Ok(dir) = pick_temp_path(destination, "backup-dir-", "could not create a save backup folder", |dir| match ops.create_dir(&dir) {
            Ok(()) => Ok(Some(dir)),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Ok(None),
            Err(e) => Err(e),
        }) {
            let file = dir.join("backup.orig");
            return match try_rename(destination, &file, check, &|from, to| ops.rename(from, to)) {
                Ok(()) => Ok(BackupHolder::ExclusiveDir { dir, file }),
                Err(RenameFailure::Check(check_err)) => {
                    let _ = ops.remove_dir(&dir);
                    Err(MoveAside::Failed(check_err))
                }
                Err(RenameFailure::Rename(_)) => {
                    if let Err(rm_err) = ops.remove_dir(&dir) {
                        if rm_err.kind() == io::ErrorKind::PermissionDenied {
                            record_no_delete_dir(destination);
                        }
                        return Err(MoveAside::Untouched(Some(dir)));
                    }
                    Err(MoveAside::Untouched(None))
                }
            };
        }
        // Fallback when creating a directory is refused: atomic hard_link (never replaces) + remove.
        let Ok(file) = pick_temp_path(destination, "backup-", "could not pick a save backup name", |path| match ops.hard_link(destination, &path) {
            Ok(()) => Ok(Some(path)),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Ok(None),
            Err(e) => Err(e),
        }) else {
            return Err(MoveAside::Untouched(None));
        };
        if let Err(check_err) = check(None) {
            let _ = ops.remove_file(&file);
            return Err(MoveAside::Failed(check_err));
        }
        if ops.remove_file(destination).is_err() {
            let _ = ops.remove_file(&file);
            return Err(MoveAside::Untouched(None));
        }
        Ok(BackupHolder::HardLinked { file })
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
    /// local folder with a durable recovery manifest, write from the already-synced temp file,
    /// capture the stamp while protected, and clean up (#10034).
    fn overwrite_in_place_with(
        mut self,
        destination: &Path,
        original_err: io::Error,
        recovery_root: Option<&Path>,
        check: &mut impl FnMut(Option<&fs::Metadata>) -> io::Result<()>,
        ops: &mut impl SaveOps,
    ) -> io::Result<fs::Metadata> {
        let (mut dst, _) = match open_protected_destination(destination, check) {
            Ok(pair) => pair,
            Err(open_err) => return Err(self.discard_reporting(open_err, destination, ops)),
        };
        let backup = match PrivateBackup::create_from(&mut dst, destination, recovery_root) {
            Ok(backup) => backup,
            Err(bak_err) => {
                drop(dst);
                let err = attach_cleanup_error(original_err, &format!("creating private backup failed ({bak_err})"));
                return Err(self.discard_reporting(err, destination, ops));
            }
        };
        if let Err(write_err) = dst.seek(io::SeekFrom::Start(0)).and_then(|_| ops.write_new(&self.path, &mut dst)) {
            return Err(self.restore_after_in_place_failure(dst, backup, destination, write_err, ops));
        }
        let meta = match capture_protected_stamp(dst, destination, &self.path, ops.verify_after_close()) {
            Ok(meta) => meta,
            Err(stamp_err) => {
                // Saved bytes are on disk; clean up staging/backup cleanly and report stamp failure.
                let mut err = stamp_err;
                if let Err(bak_err) = backup.cleanup(ops) {
                    err = attach_cleanup_error(err, &format!("backup cleanup also failed ({bak_err})"));
                }
                return Err(self.discard_reporting(err, destination, ops));
            }
        };
        let bak_cleanup = backup.cleanup(ops);
        let temp_cleanup = self.cleanup_temp(destination, ops);
        match (bak_cleanup, temp_cleanup) {
            (Ok(()), Ok(())) => Ok(meta),
            (Err(b), Ok(())) => {
                Err(io::Error::new(b.kind(), format!("saved to {}, but removing private backup failed ({b})", destination.display())))
            }
            (Ok(()), Err(t)) => Err(io::Error::new(
                t.kind(),
                format!("saved to {}, but removing temporary copy at {} failed ({t})", destination.display(), self.path.display()),
            )),
            (Err(b), Err(t)) => Err(io::Error::new(
                t.kind(),
                format!("saved to {}, but cleanup failed (backup: {b}; temporary copy at {}: {t})", destination.display(), self.path.display()),
            )),
        }
    }

    fn restore_after_in_place_failure(
        mut self,
        mut dst: File,
        backup: PrivateBackup,
        destination: &Path,
        write_err: io::Error,
        ops: &impl SaveOps,
    ) -> io::Error {
        let restore = dst.seek(io::SeekFrom::Start(0)).and_then(|_| {
            let mut bak = File::open(&backup.backup_path)?;
            copy_and_sync(&mut bak, &mut dst)
        });
        drop(dst);
        match restore {
            Ok(()) => {
                let err = match backup.cleanup(ops) {
                    Ok(()) => write_err,
                    Err(bak_err) => attach_cleanup_error(write_err, &format!("removing private backup also failed ({bak_err})")),
                };
                self.discard_reporting(err, destination, ops)
            }
            Err(restore_err) => {
                self.committed = true;
                let kept_backup = backup.preserve_for_recovery();
                both_copies_left_error(write_err, restore_err, &kept_backup, &self.path)
            }
        }
    }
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

fn capture_protected_stamp(dst: File, destination: &Path, src_path: &Path, verify_after_close: bool) -> io::Result<fs::Metadata> {
    #[cfg(not(windows))]
    {
        let _ = (src_path, verify_after_close);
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
            let mut src = File::open(src_path)?;
            streams_equal(&mut src, &mut guard)?;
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
            if let Some(dir) = self.staging_dir.take() {
                let _ = fs::remove_dir(&dir);
            }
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
        write_new: impl FnOnce(&Path, &mut File) -> io::Result<()>,
    ) -> io::Result<fs::Metadata> {
        commit_for_test_checked(temp, destination, InPlaceFallback::Allow { recovery_root: None }, &mut |_| Ok(()), rename, write_new)
    }

    fn commit_for_test_checked(
        temp: Temporary,
        destination: &Path,
        in_place: InPlaceFallback<'_>,
        check: &mut impl FnMut(Option<&fs::Metadata>) -> io::Result<()>,
        rename: impl Fn(&Path, &Path) -> io::Result<()>,
        write_new: impl FnOnce(&Path, &mut File) -> io::Result<()>,
    ) -> io::Result<fs::Metadata> {
        struct ClosureOps<R, W> {
            rename: R,
            write_new: Option<W>,
        }
        impl<R, W> SaveOps for ClosureOps<R, W>
        where
            R: Fn(&Path, &Path) -> io::Result<()>,
            W: FnOnce(&Path, &mut File) -> io::Result<()>,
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
            fn write_new(&mut self, src_path: &Path, dst: &mut File) -> io::Result<()> {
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
        temp.commit_with_ops(destination, in_place, check, &mut ops)
    }

    #[test]
    fn partial_and_complete_preparation_failures_leave_original_and_no_owned_temp() {
        for partial in [true, false] {
            let d = Scratch::new();
            let path = d.target();
            fs::write(&path, b"Original bytes.").unwrap();
            let err = replace_with(&path, true, InPlaceFallback::Allow { recovery_root: None }, &mut |_| Ok(()), |file| {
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
        replace_with(&path, true, InPlaceFallback::Allow { recovery_root: None }, &mut |_| Ok(()), |file| {
            file.write_all(b"Saved on the share.")?;
            keep_permissions(Err(io::Error::from(io::ErrorKind::Unsupported)))?;
            file.sync_all()
        })
        .unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"Saved on the share.");
        assert_eq!(fs::read_dir(&d.0).unwrap().count(), 1);

        let err = replace_with(&path, true, InPlaceFallback::Allow { recovery_root: None }, &mut |_| Ok(()), |file| {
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
            replace_with(&path, true, InPlaceFallback::Allow { recovery_root: None }, &mut |_| Ok(()), |file| {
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

    fn test_write_new(src_path: &Path, dst: &mut File) -> io::Result<()> {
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
        let attempts = Cell::new(0);
        let mut slept = Vec::new();
        retry_rename_with(
            &from,
            &to,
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
                if from == path { fs::rename(from, to) } else { Err(io::Error::from(io::ErrorKind::PermissionDenied)) }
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
                dst.write_all(b"CORRUPT")?;
                Err(io::Error::other("injected network drop"))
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
            InPlaceFallback::Forbid,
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

    #[cfg(unix)]
    #[test]
    fn private_backup_uses_0600_file_and_0700_dir_and_rejects_broad_recovery_root() {
        use std::os::unix::fs::PermissionsExt;
        let d = Scratch::new();
        let rec = d.0.join("recovery");
        let path = d.target();
        fs::write(&path, b"Secret content.").unwrap();
        let mut src = OpenOptions::new().read(true).open(&path).unwrap();
        let backup = PrivateBackup::create_from(&mut src, &path, Some(&rec)).unwrap();
        assert_eq!(fs::symlink_metadata(&backup.record_dir).unwrap().permissions().mode() & 0o777, 0o700);
        for f in [&backup.backup_path, &backup.manifest_path, &backup.lock_path] {
            assert_eq!(fs::symlink_metadata(f).unwrap().permissions().mode() & 0o777, 0o600);
        }
        backup.cleanup(&RealOps).unwrap();

        // A recovery folder with world/group permissions refuses in-place fallback rather than
        // exposing private backup bytes.
        let broad = d.0.join("broad_recovery");
        let ip = in_place_dir(&broad);
        fs::create_dir_all(&ip).unwrap();
        fs::set_permissions(&ip, fs::Permissions::from_mode(0o755)).unwrap();
        let err = commit_for_test_checked(
            prepared(&path, b"New."),
            &path,
            InPlaceFallback::Allow { recovery_root: Some(&broad) },
            &mut |_| Ok(()),
            |_, _| Err(io::Error::from(io::ErrorKind::PermissionDenied)),
            test_write_new,
        )
        .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(fs::read(&path).unwrap(), b"Secret content.");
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
    fn retry_rename_and_in_place_fallback_recheck_if_unchanged() {
        use std::cell::Cell;
        let d = Scratch::new();
        let from = d.0.join("a.tmp");
        let to = d.target();
        let checks = Cell::new(0);
        let renames = Cell::new(0);
        let Err(RenameFailure::Check(err)) = retry_rename_with(
            &from,
            &to,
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
        assert!(err.to_string().contains("changed on disk"));
        assert_eq!(renames.get(), 1);
        assert_eq!(checks.get(), 2);

        // If external writer changes destination right before fallback acquires protected handle,
        // fallback stops without writing or backing up.
        let path = d.target();
        fs::write(&path, b"Initial.").unwrap();
        let rec = d.0.join("rec");
        let seen_handle_check = Cell::new(false);
        let err = commit_for_test_checked(
            prepared(&path, b"Ours."),
            &path,
            InPlaceFallback::Allow { recovery_root: Some(&rec) },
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
    fn no_delete_folder_reports_cleanup_failure_and_subsequent_saves_stage_privately() {
        struct NoDeleteOps;
        impl SaveOps for NoDeleteOps {
            fn rename(&self, _: &Path, _: &Path) -> io::Result<()> {
                Err(io::Error::from(io::ErrorKind::PermissionDenied))
            }
            fn create_dir(&self, _: &Path) -> io::Result<()> {
                Err(io::Error::from(io::ErrorKind::PermissionDenied))
            }
            fn remove_file(&self, path: &Path) -> io::Result<()> {
                // Only the share directory denies delete; private backup folder allows delete.
                if path.file_name().is_some_and(|n| n.to_string_lossy().starts_with(".wordcraft-save-")) {
                    return Err(io::Error::from(io::ErrorKind::PermissionDenied));
                }
                RealOps.remove_file(path)
            }
            fn remove_dir(&self, path: &Path) -> io::Result<()> {
                RealOps.remove_dir(path)
            }
            fn hard_link(&self, _: &Path, _: &Path) -> io::Result<()> {
                Err(io::Error::from(io::ErrorKind::PermissionDenied))
            }
            fn restore_no_replace(&self, _: &Path, _: &Path) -> io::Result<()> {
                Err(io::Error::from(io::ErrorKind::PermissionDenied))
            }
            fn write_new(&mut self, src_path: &Path, dst: &mut File) -> io::Result<()> {
                default_write_new(src_path, dst)
            }
            fn verify_after_close(&self) -> bool {
                false
            }
        }

        let d = Scratch::new();
        let path = d.target();
        let rec = d.0.join("recovery");
        let share = d.0.join("share");
        fs::create_dir(&share).unwrap();
        let share_doc = share.join("doc.docx");
        fs::write(&share_doc, b"Original share doc.").unwrap();

        // First save creates sibling temp and cannot delete it: must report cleanup failure,
        // must NOT leave any backup file in `share`, and records `share` as no-delete.
        let mut ops = NoDeleteOps;
        let temp1 = prepared(&share_doc, b"Saved 1.");
        let temp1_path = temp1.path.clone();
        let err = temp1.commit_with_ops(&share_doc, InPlaceFallback::Allow { recovery_root: Some(&rec) }, &mut |_| Ok(()), &mut ops).unwrap_err();
        assert!(err.to_string().contains(&temp1_path.display().to_string()), "{err}");
        assert_eq!(fs::read(&share_doc).unwrap(), b"Saved 1.");
        // Only doc.docx + the unremovable temp1_path exist in share (no backup file on share!).
        assert_eq!(fs::read_dir(&share).unwrap().count(), 2);
        assert!(is_no_delete_dir(&share_doc));

        // Second save via `Temporary::create_private_staging` (as `replace_with` picks for
        // `is_no_delete_dir`) leaves ZERO new files on the share!
        let temp2 = Temporary::create_private_staging(&share_doc, Some(&rec)).unwrap();
        let mut temp2 = temp2;
        temp2.file().unwrap().write_all(b"Saved 2.").unwrap();
        temp2.file().unwrap().sync_all().unwrap();
        let meta = temp2.commit_with_ops(&share_doc, InPlaceFallback::Allow { recovery_root: Some(&rec) }, &mut |_| Ok(()), &mut ops).unwrap();
        assert_eq!(meta.len(), b"Saved 2.".len() as u64);
        assert_eq!(fs::read(&share_doc).unwrap(), b"Saved 2.");
        assert_eq!(fs::read_dir(&share).unwrap().count(), 2);
        let _ = path;
    }

    #[test]
    fn in_place_save_detects_equal_length_concurrent_tampering_and_restores_original() {
        let d = Scratch::new();
        let path = d.target();
        fs::write(&path, b"Original 16 byte").unwrap();
        let err = commit_for_test(
            prepared(&path, b"Updated 16 bytes"),
            &path,
            |_, _| Err(io::Error::from(io::ErrorKind::PermissionDenied)),
            |src_path, dst| {
                default_write_new(src_path, dst)?;
                // Simulate an external non-locking writer overwriting the same length mid-save.
                let mut ext = OpenOptions::new().write(true).open(&path)?;
                ext.seek(io::SeekFrom::Start(0))?;
                ext.write_all(b"Mixed!! 16 bytes")?;
                ext.flush()?;
                let mut src = File::open(src_path)?;
                streams_equal(&mut src, dst)
            },
        )
        .unwrap_err();
        assert!(err.to_string().contains("modified concurrently"), "{err}");
        assert_eq!(fs::read(&path).unwrap(), b"Original 16 byte");
    }
}
