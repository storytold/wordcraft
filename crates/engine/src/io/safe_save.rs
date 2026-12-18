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
    write_with_metadata(path, bytes).map(|_| ())
}

/// [`write`], returning the new file's metadata as it was put in place (a rename keeps its size
/// and modified time). Transient Windows rename errors retry with short backoff.
pub(super) fn write_with_metadata(path: &Path, bytes: &[u8]) -> io::Result<fs::Metadata> {
    write_maybe_checked(path, bytes, None::<fn() -> io::Result<()>>)
}

/// [`write_with_metadata`] for a conditional save, calling `check` once the new bytes are ready,
/// just before they replace (or create) the destination: an error from it leaves the destination
/// as it was. Conditional saves make only one replacing attempt and do not retry transient
/// Windows rename errors, so retries cannot widen the window between `check` and replacement.
pub(super) fn write_checked(path: &Path, bytes: &[u8], check: impl FnMut() -> io::Result<()>) -> io::Result<fs::Metadata> {
    write_maybe_checked(path, bytes, Some(check))
}

fn write_maybe_checked(path: &Path, bytes: &[u8], mut check: Option<impl FnMut() -> io::Result<()>>) -> io::Result<fs::Metadata> {
    let existing = match fs::metadata(path) {
        Ok(meta) if meta.is_file() => Some(meta),
        Ok(_) => None,
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        Err(e) => return Err(e),
    };
    let permissions = existing.as_ref().map(fs::Metadata::permissions);
    check_writable_destination(cfg!(windows), permissions.as_ref(), check.as_mut())?;
    // A new document gets the usual mode (0666 less the umask); a replaced one keeps its own,
    // and its temporary file stays private until that mode is applied.
    let private = permissions.is_some();
    let windows_attrs = kept_windows_attributes(existing.as_ref());
    let written = replace_with_attributes(path, private, windows_attrs, check, |file| {
        file.write_all(bytes)?;
        if let Some(permissions) = permissions {
            preserve_permissions(file, permissions)?;
        }
        // Synchronize the prepared file before replacing the destination. Directory durability
        // and network-filesystem/power-loss guarantees are outside this operation's contract.
        sync_file(file)
    });
    written.map_err(explain)
}

/// Stage the Windows hidden and system attributes at creation, since a writable SMB share
/// may refuse the later permission update (#10034).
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

/// On Windows, stop before creating a temporary file if the destination is read-only,
/// so tolerating a permission-update failure on a writable share does not bypass the
/// destination's read-only flag (#10034).
fn check_writable_destination<F: FnMut() -> io::Result<()>>(
    windows: bool,
    permissions: Option<&fs::Permissions>,
    check: Option<&mut F>,
) -> io::Result<()> {
    if windows && permissions.is_some_and(fs::Permissions::readonly) {
        if let Some(check) = check {
            check()?;
        }
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, "file is read-only"));
    }
    Ok(())
}

fn preserve_permissions(file: &File, permissions: fs::Permissions) -> io::Result<()> {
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
/// There is no mode to keep there, so the save goes on.
/// On Windows, some SMB/NAS shares refuse `SetFileInformationByHandle` on the fresh temp file
/// with `PermissionDenied` even though the destination is writable (#10034); read-only files
/// were already rejected by [`check_writable_destination`]. Any other failure still stops the save.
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
/// On Linux also ENOTTY, which kio-fuse returns for a mode change its worker can't do (#6924).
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
fn replace_with<F: FnMut() -> io::Result<()>>(
    path: &Path,
    private: bool,
    check: Option<F>,
    prepare: impl FnOnce(&mut File) -> io::Result<()>,
) -> io::Result<fs::Metadata> {
    replace_with_attributes(path, private, 0, check, prepare)
}

fn replace_with_attributes<F: FnMut() -> io::Result<()>>(
    path: &Path,
    private: bool,
    windows_attrs: u32,
    mut check: Option<F>,
    prepare: impl FnOnce(&mut File) -> io::Result<()>,
) -> io::Result<fs::Metadata> {
    let mut temp = match Temporary::create_with_attributes(path, private, windows_attrs) {
        Ok(temp) => temp,
        // macOS only lets an app write the file picked in the Save panel inside a protected
        // folder (Desktop, Documents, Downloads, iCloud Drive), not a sibling temporary file
        // (#2138); a read-only folder refuses it too.
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
            if let Some(check) = check.as_mut() {
                check()?;
            }
            return create_directly(path, e, prepare);
        }
        Err(e) => return Err(e),
    };
    prepare(temp.file()?)?;
    temp.commit(path, check.as_mut())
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

fn is_windows_sharing_violation(windows: bool, e: &io::Error) -> bool {
    const ERROR_SHARING_VIOLATION: i32 = 32;
    const ERROR_LOCK_VIOLATION: i32 = 33;
    windows && matches!(e.raw_os_error(), Some(ERROR_SHARING_VIOLATION | ERROR_LOCK_VIOLATION))
}

fn is_transient_rename_error(windows: bool, e: &io::Error) -> bool {
    windows && (e.kind() == io::ErrorKind::PermissionDenied || is_windows_sharing_violation(windows, e))
}

/// Conditional saves (`ifUnchanged`) run at most one replacing rename so retries cannot reopen
/// the window between the unchanged check and replacement; ordinary saves retry transient
/// Windows sharing/permission errors with short backoff.
fn rename_delays(windows: bool, conditional: bool) -> &'static [u64] {
    if windows && !conditional { &[15, 30, 60] } else { &[] }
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

fn retry_rename_with(
    attempt: RenameAttempt<'_>,
    should_retry: impl Fn(&io::Error) -> bool,
    rename: impl Fn(&Path, &Path) -> io::Result<()>,
    mut check: impl FnMut() -> io::Result<()>,
    mut sleep_ms: impl FnMut(u64),
) -> Result<(), RenameFailure> {
    let mut delays = attempt.delays_ms.iter().copied();
    let mut attempted_rename = false;
    loop {
        check().map_err(|err| RenameFailure::Check { err, attempted_rename })?;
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
        static NEXT: AtomicU64 = AtomicU64::new(0);
        if destination.file_name().is_none() {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "save destination needs a file name"));
        }
        // A short name also works beside a destination already at the filename-length limit.
        for _ in 0..128 {
            let id = NEXT.fetch_add(1, Ordering::Relaxed);
            let path = destination.with_file_name(format!(".wordcraft-save-{}-{id}.tmp", std::process::id()));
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
                Ok(file) => return Ok(Self { path, file: Some(file), committed: false }),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        }
        Err(io::Error::new(io::ErrorKind::AlreadyExists, "could not create a save temporary file"))
    }

    fn file(&mut self) -> io::Result<&mut File> {
        self.file.as_mut().ok_or_else(|| io::Error::other("save temporary file is closed"))
    }

    /// Put the file in place of `destination`; returns its metadata as it went in. It is closed
    /// first, before replacement and before the metadata is read: Windows settles a file's
    /// last-write time only once its writing handles close, and a rename keeps it.
    fn commit<F: FnMut() -> io::Result<()>>(self, destination: &Path, check: Option<&mut F>) -> io::Result<fs::Metadata> {
        self.commit_with(
            destination,
            cfg!(windows),
            check,
            |from, to| fs::rename(from, to),
            |ms| std::thread::sleep(std::time::Duration::from_millis(ms)),
        )
    }

    fn commit_with<F: FnMut() -> io::Result<()>>(
        mut self,
        destination: &Path,
        windows: bool,
        mut check: Option<&mut F>,
        rename: impl Fn(&Path, &Path) -> io::Result<()>,
        sleep_ms: impl FnMut(u64),
    ) -> io::Result<fs::Metadata> {
        drop(self.file.take());
        let meta = fs::metadata(&self.path)?;
        let replacing = fs::symlink_metadata(destination).is_ok();
        let delays_ms = rename_delays(windows, check.is_some());
        let attempt = RenameAttempt { from: &self.path, to: destination, stop_if_vacant: replacing, delays_ms };
        let err = match retry_rename_with(
            attempt,
            |e| is_transient_rename_error(windows, e),
            rename,
            || match check.as_deref_mut() {
                Some(check) => check(),
                None => Ok(()),
            },
            sleep_ms,
        ) {
            Ok(()) => {
                self.committed = true;
                return Ok(meta);
            }
            Err(RenameFailure::Check { err: check_err, attempted_rename }) => {
                if attempted_rename && replacing && matches!(fs::symlink_metadata(destination), Err(e) if e.kind() == io::ErrorKind::NotFound) {
                    // A prior retryable rename attempt may have removed `destination`, causing
                    // `check` on retry to refuse installation. Keep the staged copy rather than
                    // discarding the only complete copy on disk.
                    self.committed = true;
                    return Err(io::Error::new(
                        check_err.kind(),
                        format!("{check_err}; the file is no longer in its folder, and a complete copy was kept at {}", self.path.display()),
                    ));
                }
                return Err(check_err);
            }
            Err(RenameFailure::DestinationVacant(err)) => return self.finish_missing_destination(destination, err, meta, check),
            Err(RenameFailure::Rename(err)) => err,
        };
        if replacing && matches!(fs::symlink_metadata(destination), Err(e) if e.kind() == io::ErrorKind::NotFound) {
            return self.finish_missing_destination(destination, err, meta, check);
        }
        Err(err)
    }

    fn finish_missing_destination<F: FnMut() -> io::Result<()>>(
        &mut self,
        destination: &Path,
        err: io::Error,
        meta: fs::Metadata,
        check: Option<&mut F>,
    ) -> io::Result<fs::Metadata> {
        self.committed = true;
        if let Some(check) = check
            && let Err(check_err) = check()
        {
            return Err(io::Error::new(
                check_err.kind(),
                format!("{check_err}; the file is no longer in its folder, and a complete copy was kept at {}", self.path.display()),
            ));
        }
        match fs::hard_link(&self.path, destination) {
            Ok(()) => {
                let _ = fs::remove_file(&self.path);
                Ok(meta)
            }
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
            let err = replace_with(&path, true, None::<fn() -> io::Result<()>>, |file| {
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
        first.commit(&path, None::<&mut fn() -> io::Result<()>>).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"First complete save.");
        second.commit(&path, None::<&mut fn() -> io::Result<()>>).unwrap();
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
        replace_with(&path, true, None::<fn() -> io::Result<()>>, |file| {
            file.write_all(b"Saved on the share.")?;
            keep_permissions(Err(io::Error::from(io::ErrorKind::Unsupported)))?;
            file.sync_all()
        })
        .unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"Saved on the share.");
        assert_eq!(fs::read_dir(&d.0).unwrap().count(), 1);

        let err = replace_with(&path, true, None::<fn() -> io::Result<()>>, |file| {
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
            replace_with(&path, true, None::<fn() -> io::Result<()>>, |file| {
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

    #[test]
    fn windows_readonly_precheck_refuses_without_creating_temp_or_clobbering() {
        let d = Scratch::new();
        let path = d.target();
        fs::write(&path, b"Readonly.").unwrap();
        let writable_perms = fs::metadata(&path).unwrap().permissions();
        let mut readonly_perms = writable_perms.clone();
        readonly_perms.set_readonly(true);

        let mut checked = false;
        let err = check_writable_destination(
            true,
            Some(&readonly_perms),
            Some(&mut || {
                checked = true;
                Ok(())
            }),
        )
        .unwrap_err();
        assert!(checked);
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);

        let err_no_check = check_writable_destination(true, Some(&readonly_perms), None::<&mut fn() -> io::Result<()>>).unwrap_err();
        assert_eq!(err_no_check.kind(), io::ErrorKind::PermissionDenied);

        let check_err = check_writable_destination(true, Some(&readonly_perms), Some(&mut || Err(io::Error::other("changed on disk")))).unwrap_err();
        assert!(check_err.to_string().contains("changed on disk"));

        // Non-Windows platforms ignore the Windows read-only flag here (mode checks run on set_permissions).
        assert!(check_writable_destination(false, Some(&readonly_perms), Some(&mut || Ok(()))).is_ok());
        // Writable files pass on Windows too.
        assert!(check_writable_destination(true, Some(&writable_perms), Some(&mut || Ok(()))).is_ok());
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

    #[cfg(windows)]
    #[test]
    fn windows_save_preserves_hidden_and_system_attributes() {
        use std::os::windows::fs::{MetadataExt, OpenOptionsExt};

        const HIDDEN_AND_SYSTEM: u32 = 0x2 | 0x4;
        let d = Scratch::new();
        let path = d.target();
        let mut file = OpenOptions::new().write(true).create_new(true).attributes(HIDDEN_AND_SYSTEM).open(&path).unwrap();
        file.write_all(b"Original bytes.").unwrap();
        drop(file);
        let before = fs::metadata(&path).unwrap();
        assert_eq!(before.file_attributes() & HIDDEN_AND_SYSTEM, HIDDEN_AND_SYSTEM);
        assert!(!before.permissions().readonly());

        write_checked(&path, b"Replacement bytes.", || Ok(())).unwrap();

        let after = fs::metadata(&path).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"Replacement bytes.");
        assert_eq!(after.file_attributes() & HIDDEN_AND_SYSTEM, HIDDEN_AND_SYSTEM);
        assert!(!after.permissions().readonly());
        assert_eq!(fs::read_dir(&d.0).unwrap().count(), 1);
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
    fn conditional_save_stops_after_one_attempt_on_sharing_error_while_ordinary_save_retries() {
        use std::cell::Cell;
        let d = Scratch::new();
        let to = d.target();
        fs::write(&to, b"Original bytes.").unwrap();

        // Conditional save: a temporary sharing error stops after 1 replacing attempt with no backoff.
        let mut conditional_temp = Temporary::create(&to, true).unwrap();
        conditional_temp.file().unwrap().write_all(b"Conditional edit.").unwrap();
        let staged_path = conditional_temp.path.clone();
        let attempts = Cell::new(0usize);
        let checks = Cell::new(0usize);
        let mut sleeps = Vec::new();
        let err = conditional_temp
            .commit_with(
                &to,
                true,
                Some(&mut || {
                    checks.set(checks.get() + 1);
                    Ok(())
                }),
                |src, dst| {
                    let n = attempts.get();
                    attempts.set(n + 1);
                    if n == 0 {
                        Err(io::Error::from_raw_os_error(32)) // ERROR_SHARING_VIOLATION
                    } else {
                        fs::rename(src, dst)
                    }
                },
                |ms| sleeps.push(ms),
            )
            .unwrap_err();
        assert_eq!(err.raw_os_error(), Some(32));
        assert_eq!(attempts.get(), 1);
        assert_eq!(checks.get(), 1);
        assert!(sleeps.is_empty());
        assert_eq!(fs::read(&to).unwrap(), b"Original bytes.");
        assert!(!staged_path.exists());
        assert_eq!(fs::read_dir(&d.0).unwrap().count(), 1);

        // Ordinary save: the same temporary sharing error retries and completes replacement.
        let mut ordinary_temp = Temporary::create(&to, true).unwrap();
        ordinary_temp.file().unwrap().write_all(b"Ordinary edit.").unwrap();
        let attempts = Cell::new(0usize);
        let mut sleeps = Vec::new();
        ordinary_temp
            .commit_with(
                &to,
                true,
                None::<&mut fn() -> io::Result<()>>,
                |src, dst| {
                    let n = attempts.get();
                    attempts.set(n + 1);
                    if n == 0 {
                        Err(io::Error::from_raw_os_error(32)) // ERROR_SHARING_VIOLATION
                    } else {
                        fs::rename(src, dst)
                    }
                },
                |ms| sleeps.push(ms),
            )
            .unwrap();
        assert_eq!(attempts.get(), 2);
        assert_eq!(sleeps, [15]);
        assert_eq!(fs::read(&to).unwrap(), b"Ordinary edit.");
        assert_eq!(fs::read_dir(&d.0).unwrap().count(), 1);
    }

    #[test]
    fn rename_retry_recovers_after_transient_windows_errors_and_respects_conditional_policy() {
        use std::cell::Cell;
        assert_eq!(rename_delays(true, false), [15, 30, 60]);
        assert!(rename_delays(true, true).is_empty());
        assert!(rename_delays(false, false).is_empty());
        assert!(rename_delays(false, true).is_empty());

        let d = Scratch::new();
        let from = d.0.join("staged.tmp");
        let to = d.target();
        fs::write(&from, b"New bytes.").unwrap();
        fs::write(&to, b"Old bytes.").unwrap();

        // Ordinary save retries: succeeds on the 3rd attempt after two transient Windows errors.
        let attempts = Cell::new(0usize);
        let mut sleeps = Vec::new();
        retry_rename_with(
            RenameAttempt { from: &from, to: &to, stop_if_vacant: true, delays_ms: rename_delays(true, false) },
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
            || Ok(()),
            |ms| sleeps.push(ms),
        )
        .unwrap();
        assert_eq!(attempts.get(), 3);
        assert_eq!(sleeps, [15, 30]);
        assert_eq!(fs::read(&to).unwrap(), b"New bytes.");

        // Conditional policy has no retry delays: stops after 1 attempt on ERROR_LOCK_VIOLATION.
        fs::write(&from, b"Newest.").unwrap();
        let attempts = Cell::new(0usize);
        let mut sleeps = Vec::new();
        let err = retry_rename_with(
            RenameAttempt { from: &from, to: &to, stop_if_vacant: true, delays_ms: rename_delays(true, true) },
            |e| is_transient_rename_error(true, e),
            |_, _| {
                attempts.set(attempts.get() + 1);
                Err(io::Error::from_raw_os_error(33)) // ERROR_LOCK_VIOLATION
            },
            || Ok(()),
            |ms| sleeps.push(ms),
        )
        .unwrap_err();
        assert!(matches!(err, RenameFailure::Rename(ref e) if e.raw_os_error() == Some(33)));
        assert_eq!(attempts.get(), 1);
        assert!(sleeps.is_empty());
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
        let d = Scratch::new();
        let path = d.target();
        let mut temp = Temporary::create(&path, true).unwrap();
        temp.file().unwrap().write_all(b"Complete staged copy.").unwrap();
        let staged_path = temp.path.clone();

        let err = temp
            .finish_missing_destination(
                &path,
                io::Error::from(io::ErrorKind::PermissionDenied),
                fs::metadata(&staged_path).unwrap(),
                Some(&mut || Err(io::Error::other("changed on disk"))),
            )
            .unwrap_err();
        assert!(err.to_string().contains("no longer in its folder"));
        assert!(staged_path.exists(), "staged copy must not be discarded when check refuses installation");
        assert_eq!(fs::read(&staged_path).unwrap(), b"Complete staged copy.");

        // When check passes, hard-linking installs the staged copy and removes the temp name.
        let mut temp2 = Temporary::create(&path, true).unwrap();
        temp2.file().unwrap().write_all(b"Recovered copy.").unwrap();
        let staged_path2 = temp2.path.clone();
        temp2
            .finish_missing_destination(
                &path,
                io::Error::from(io::ErrorKind::PermissionDenied),
                fs::metadata(&staged_path2).unwrap(),
                Some(&mut || Ok(())),
            )
            .unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"Recovered copy.");
        assert!(!staged_path2.exists());
    }
}
