//! Sibling temporary files owned by one save. The destination changes only after preparation
//! succeeds; concurrent saves have separate files and the last successful replacement wins.
//!
//! When the folder refuses the temporary file (macOS privacy protection, #2138, or a read-only
//! folder), an existing destination is never written in place: it is left exactly as it was and
//! the error says to use Save As to another folder or to give WordCraft access to this one. Only
//! a destination that doesn't exist yet, so has no previous version to lose, is created directly;
//! a failed direct write removes it again.
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// Writes `bytes` safely to `path`, replacing an existing destination atomically via a
/// temporary file. If the destination's folder refuses the temporary file, a new file
/// is created directly and removed on failure; an existing file is left untouched.
pub(super) fn write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    write_checked(path, bytes, || Ok(())).map(|_| ())
}

/// [`write`], calling `check` once the new bytes are ready, just before they replace (or create)
/// the destination: an error from it leaves the destination as it was. Returns the new file's
/// metadata as it was put in place (a rename keeps its size and modified time).
pub(super) fn write_checked(path: &Path, bytes: &[u8], check: impl FnOnce() -> io::Result<()>) -> io::Result<fs::Metadata> {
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
        check()?;
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, "file is read-only"));
    }
    // A new document gets the usual mode (0666 less the umask); a replaced one keeps its own,
    // and its temporary file stays private until that mode is applied.
    let private = permissions.is_some();
    let written = replace_with(path, private, check, |file| {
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
    check: impl FnOnce() -> io::Result<()>,
    prepare: impl FnOnce(&mut File) -> io::Result<()>,
) -> io::Result<fs::Metadata> {
    let mut temp = match Temporary::create(path, private) {
        Ok(temp) => temp,
        // macOS only lets an app write the file picked in the Save panel inside a protected
        // folder (Desktop, Documents, Downloads, iCloud Drive), not a sibling temporary file
        // (#2138); a read-only folder refuses it too.
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
            check()?;
            return create_directly(path, e, prepare);
        }
        Err(e) => return Err(e),
    };
    prepare(temp.file()?)?;
    check()?;
    temp.commit(path)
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

fn unused_backup_path(destination: &Path) -> io::Result<PathBuf> {
    pick_temp_path(destination, "backup-", "could not pick a save backup name", |path| match fs::symlink_metadata(&path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Some(path)),
        Err(e) => Err(e),
        Ok(_) => Ok(None),
    })
}

fn create_exclusive_backup(destination: &Path) -> io::Result<(PathBuf, File)> {
    pick_temp_path(destination, "backup-", "could not create a save backup file", |path| {
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(file) => Ok(Some((path, file))),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Ok(None),
            Err(e) => Err(e),
        }
    })
}

fn both_copies_left_error(err: io::Error, restore_err: io::Error, backup: &Path, temp: &Path) -> io::Error {
    io::Error::new(
        err.kind(),
        format!("{err}; restoring the previous file from {} also failed ({restore_err}); the new copy is at {}", backup.display(), temp.display()),
    )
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

fn open_regular_for(path: &Path, write: bool) -> io::Result<File> {
    if !eligible_existing_regular_file(path) {
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, "destination is not a writable regular file"));
    }
    let mut options = OpenOptions::new();
    if write {
        options.write(true);
    } else {
        options.read(true);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = options.open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "destination is not a regular file"));
    }
    Ok(file)
}

fn copy_and_sync(src: &mut File, dst: &mut File) -> io::Result<()> {
    let written = io::copy(src, dst)?;
    dst.set_len(written)?;
    sync_file(dst)
}

fn backup_destination(destination: &Path) -> io::Result<PathBuf> {
    let mut orig = open_regular_for(destination, false)?;
    let (backup_path, mut backup_file) = create_exclusive_backup(destination)?;
    let copied = io::copy(&mut orig, &mut backup_file).and_then(|_| backup_file.flush());
    drop(backup_file);
    drop(orig);
    if let Err(e) = copied {
        let _ = fs::remove_file(&backup_path);
        return Err(e);
    }
    Ok(backup_path)
}

fn try_rename(from: &Path, to: &Path, rename: &impl Fn(&Path, &Path) -> io::Result<()>) -> io::Result<()> {
    let delays_ms: &[u64] = if cfg!(windows) { &[15, 30, 60] } else { &[] };
    retry_rename_with(from, to, delays_ms, is_transient_rename_error, rename, |ms| {
        std::thread::sleep(std::time::Duration::from_millis(ms));
    })
}

fn retry_rename_with(
    from: &Path,
    to: &Path,
    delays_ms: &[u64],
    should_retry: impl Fn(&io::Error) -> bool,
    rename: impl Fn(&Path, &Path) -> io::Result<()>,
    mut sleep_ms: impl FnMut(u64),
) -> io::Result<()> {
    let mut delays = delays_ms.iter().copied();
    loop {
        match rename(from, to) {
            Ok(()) => return Ok(()),
            Err(e) if should_retry(&e) => match delays.next() {
                Some(ms) => sleep_ms(ms),
                None => return Err(e),
            },
            Err(e) => return Err(e),
        }
    }
}

enum BackupRename {
    Committed,
    DestinationUntouched,
    Failed(io::Error),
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

    /// Put the file in place of `destination`; returns its metadata as it went in. It is closed
    /// first, before replacement and before the metadata is read: Windows settles a file's
    /// last-write time only once its writing handles close, and a rename keeps it.
    fn commit(self, destination: &Path) -> io::Result<fs::Metadata> {
        self.commit_with(
            destination,
            |from, to| fs::rename(from, to),
            |src_path, dst| {
                let mut src = File::open(src_path)?;
                copy_and_sync(&mut src, dst)
            },
        )
    }

    fn commit_with(
        mut self,
        destination: &Path,
        rename: impl Fn(&Path, &Path) -> io::Result<()>,
        write_new: impl FnOnce(&Path, &mut File) -> io::Result<()>,
    ) -> io::Result<fs::Metadata> {
        drop(self.file.take());
        let meta = fs::metadata(&self.path)?;
        let replacing = fs::symlink_metadata(destination).is_ok();
        let err = match try_rename(&self.path, destination, &rename) {
            Ok(()) => {
                self.committed = true;
                return Ok(meta);
            }
            Err(err) => err,
        };
        if replacing && matches!(fs::symlink_metadata(destination), Err(e) if e.kind() == io::ErrorKind::NotFound) {
            return self.finish_missing_destination(destination, err, meta, &rename);
        }
        if !replacing || !should_fallback_replace(&err) || !eligible_existing_regular_file(destination) {
            return Err(err);
        }
        match self.try_backup_rename(destination, &rename) {
            BackupRename::Committed => Ok(meta),
            BackupRename::Failed(e) => Err(e),
            BackupRename::DestinationUntouched => {
                if err.kind() == io::ErrorKind::PermissionDenied || is_windows_sharing_violation(&err) {
                    self.overwrite_in_place_with(destination, err, write_new)
                } else {
                    Err(err)
                }
            }
        }
    }

    fn finish_missing_destination(
        &mut self,
        destination: &Path,
        err: io::Error,
        meta: fs::Metadata,
        rename: &impl Fn(&Path, &Path) -> io::Result<()>,
    ) -> io::Result<fs::Metadata> {
        self.committed = true;
        if rename(&self.path, destination).is_ok() {
            return Ok(meta);
        }
        let why = format!("The file is no longer in its folder, and a complete copy is at {}.", self.path.display());
        Err(guided(err, &why))
    }

    /// Move `destination` to a backup name, install `self.path`, and remove the backup. Used when
    /// a network/virtual share refuses overwrite-in-rename (`ReplaceIfExists`) with access denied or
    /// `AlreadyExists` (#10034).
    fn try_backup_rename(&mut self, destination: &Path, rename: &impl Fn(&Path, &Path) -> io::Result<()>) -> BackupRename {
        let Ok(backup) = unused_backup_path(destination) else {
            return BackupRename::DestinationUntouched;
        };
        if try_rename(destination, &backup, rename).is_err() {
            return BackupRename::DestinationUntouched;
        }
        match try_rename(&self.path, destination, rename) {
            Ok(()) => {
                self.committed = true;
                let _ = fs::remove_file(&backup);
                BackupRename::Committed
            }
            Err(install_err) => match try_rename(&backup, destination, rename) {
                Ok(()) => BackupRename::Failed(install_err),
                Err(restore_err) => {
                    self.committed = true;
                    BackupRename::Failed(both_copies_left_error(install_err, restore_err, &backup, &self.path))
                }
            },
        }
    }

    /// When a network share refuses both atomic replace and renaming the existing file (e.g. an
    /// ACL allowing Create + Write without Delete, or an Explorer/indexer handle without
    /// `FILE_SHARE_DELETE`), back up `destination` first, write from the already-synced temp file,
    /// and restore from the backup on failure (#10034).
    fn overwrite_in_place_with(
        &mut self,
        destination: &Path,
        original_err: io::Error,
        write_new: impl FnOnce(&Path, &mut File) -> io::Result<()>,
    ) -> io::Result<fs::Metadata> {
        let Ok(backup_path) = backup_destination(destination) else {
            return Err(original_err);
        };
        let mut dst = match open_regular_for(destination, true) {
            Ok(dst) => dst,
            Err(open_err) => {
                let _ = fs::remove_file(&backup_path);
                return Err(open_err);
            }
        };
        if let Err(write_err) = write_new(&self.path, &mut dst) {
            return Err(self.restore_after_in_place_failure(dst, &backup_path, write_err));
        }
        drop(dst);
        let meta = fs::metadata(destination);
        let _ = fs::remove_file(&backup_path);
        meta
    }

    fn restore_after_in_place_failure(&mut self, mut dst: File, backup_path: &Path, write_err: io::Error) -> io::Error {
        use std::io::Seek;
        let restore = dst.seek(io::SeekFrom::Start(0)).and_then(|_| {
            let mut bak = File::open(backup_path)?;
            copy_and_sync(&mut bak, &mut dst)
        });
        drop(dst);
        match restore {
            Ok(()) => {
                let _ = fs::remove_file(backup_path);
                write_err
            }
            Err(restore_err) => {
                self.committed = true;
                both_copies_left_error(write_err, restore_err, backup_path, &self.path)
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

    #[test]
    fn partial_and_complete_preparation_failures_leave_original_and_no_owned_temp() {
        for partial in [true, false] {
            let d = Scratch::new();
            let path = d.target();
            fs::write(&path, b"Original bytes.").unwrap();
            let err = replace_with(
                &path,
                true,
                || Ok(()),
                |file| {
                    file.write_all(if partial { b"Partial" } else { b"Complete replacement bytes." })?;
                    Err(io::Error::other("injected preparation failure"))
                },
            )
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
        replace_with(
            &path,
            true,
            || Ok(()),
            |file| {
                file.write_all(b"Saved on the share.")?;
                keep_permissions(Err(io::Error::from(io::ErrorKind::Unsupported)))?;
                file.sync_all()
            },
        )
        .unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"Saved on the share.");
        assert_eq!(fs::read_dir(&d.0).unwrap().count(), 1);

        let err = replace_with(
            &path,
            true,
            || Ok(()),
            |file| {
                file.write_all(b"Refused.")?;
                keep_permissions(Err(io::Error::from(io::ErrorKind::PermissionDenied)))
            },
        )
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
            replace_with(
                &path,
                true,
                || Ok(()),
                |file| {
                    file.write_all(b"Partial")?;
                    Err(io::Error::other("injected partial write failure"))
                },
            )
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

    fn default_write_new(src_path: &Path, dst: &mut File) -> io::Result<()> {
        let mut src = File::open(src_path)?;
        copy_and_sync(&mut src, dst)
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
            |ms| slept.push(ms),
        )
        .unwrap();
        assert_eq!(attempts.get(), 3);
        assert_eq!(slept, [15, 30]);

        let err_attempts = Cell::new(0);
        let mut err_slept = Vec::new();
        let err = retry_rename_with(
            &from,
            &to,
            &[15, 30, 60],
            |e| e.kind() == io::ErrorKind::PermissionDenied,
            |_, _| {
                err_attempts.set(err_attempts.get() + 1);
                Err(io::Error::from(io::ErrorKind::NotFound))
            },
            |ms| err_slept.push(ms),
        )
        .unwrap_err();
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
        let meta = prepared(&path, b"Saved over NAS.")
            .commit_with(
                &path,
                |from, to| {
                    if to == path && to.exists() {
                        return Err(io::Error::from(io::ErrorKind::PermissionDenied));
                    }
                    fs::rename(from, to)
                },
                default_write_new,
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
        let err = prepared(&path, b"New bytes.")
            .commit_with(
                &path,
                |from, to| {
                    if to == path && from.file_name().is_some_and(|n| !n.to_string_lossy().contains("backup")) {
                        return Err(io::Error::from(io::ErrorKind::PermissionDenied));
                    }
                    fs::rename(from, to)
                },
                default_write_new,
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
        let err = prepared(&path, b"New bytes.")
            .commit_with(
                &path,
                |from, to| {
                    if from == path { fs::rename(from, to) } else { Err(io::Error::from(io::ErrorKind::PermissionDenied)) }
                },
                default_write_new,
            )
            .unwrap_err();
        assert!(!path.exists());
        let mut files: Vec<_> = fs::read_dir(&d.0).unwrap().map(|e| e.unwrap().path()).collect();
        files.sort();
        assert_eq!(files.len(), 2, "both backup and temp remain: {files:?}");
        let msg = err.to_string();
        for f in &files {
            assert!(msg.contains(&f.display().to_string()), "{msg}");
        }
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
            let meta =
                prepared(&path, updated).commit_with(&path, |_, _| Err(io::Error::from(io::ErrorKind::PermissionDenied)), default_write_new).unwrap();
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
        let err = prepared(&path, b"Replacement bytes.")
            .commit_with(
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
        let err = prepared(&link, b"New bytes.")
            .commit_with(&link, |_, _| Err(io::Error::from(io::ErrorKind::PermissionDenied)), default_write_new)
            .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(fs::read(&real).unwrap(), b"Target bytes.");
        assert_eq!(fs::read_dir(&d.0).unwrap().count(), 2);

        // Read-only regular file case (skip when running as root, which bypasses 0444 writes).
        let ro = d.0.join("readonly.docx");
        fs::write(&ro, b"Read only.").unwrap();
        fs::set_permissions(&ro, fs::Permissions::from_mode(0o444)).unwrap();
        if OpenOptions::new().write(true).open(&ro).is_err() {
            let err = prepared(&ro, b"New bytes.")
                .commit_with(&ro, |_, _| Err(io::Error::from(io::ErrorKind::PermissionDenied)), default_write_new)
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
        prepared(&path, b"Retried.")
            .commit_with(
                &path,
                |from, to| {
                    if to.exists() {
                        let _ = fs::remove_file(to);
                        return Err(io::Error::from_raw_os_error(16));
                    }
                    fs::rename(from, to)
                },
                default_write_new,
            )
            .unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"Retried.");
        assert_eq!(fs::read_dir(&d.0).unwrap().count(), 1);

        let d2 = Scratch::new();
        let path2 = d2.target();
        fs::write(&path2, b"Original.").unwrap();
        let err = prepared(&path2, b"Only copy.")
            .commit_with(
                &path2,
                |_, to| {
                    let _ = fs::remove_file(to);
                    Err(io::Error::from_raw_os_error(16))
                },
                default_write_new,
            )
            .unwrap_err();
        assert!(!path2.exists());
        let [kept]: [PathBuf; 1] = fs::read_dir(&d2.0).unwrap().map(|e| e.unwrap().path()).collect::<Vec<_>>().try_into().unwrap();
        assert_eq!(fs::read(&kept).unwrap(), b"Only copy.");
        assert!(err.to_string().contains(&kept.display().to_string()), "{err}");
    }
}
