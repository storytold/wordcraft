//! Exclusive descriptor-anchored publication for Linux document providers.
#[cfg(target_os = "linux")]
mod native {
    use super::super::{DocumentFile, safe_save};
    use std::fs::{self, File, OpenOptions};
    use std::io::{self, Write};
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    fn identity(info: &fs::Metadata) -> (u64, u64) {
        (info.dev(), info.ino())
    }
    #[derive(PartialEq)]
    struct EntryFacts {
        identity: (u64, u64),
        size: u64,
        modified: (i64, i64),
        changed: (i64, i64),
        mode: u32,
        owner: (u32, u32),
    }
    impl EntryFacts {
        fn from(info: &fs::Metadata) -> Self {
            Self {
                identity: identity(info),
                size: info.len(),
                modified: (info.mtime(), info.mtime_nsec()),
                changed: (info.ctime(), info.ctime_nsec()),
                mode: info.mode(),
                owner: (info.uid(), info.gid()),
            }
        }
    }
    struct CapturedEntry {
        handle: File,
        facts: EntryFacts,
        content: Option<[u8; 32]>,
        marker: Option<safe_save::FileFingerprint>,
    }
    // Exchange changes ctime. Compare the pinned regular file's contents as well,
    // so a same-length edit with a restored mtime cannot pass as the old version.
    // Never read through a selected symlink or reopen a mutable public name.
    fn fingerprint(handle: &File, info: &fs::Metadata, marker: Option<&mut Option<safe_save::FileFingerprint>>) -> io::Result<Option<[u8; 32]>> {
        use sha2::{Digest, Sha256};
        use std::io::Read;
        if !info.is_file() {
            return Ok(None);
        }
        if info.len() > crate::recovery::MAX_IN_PLACE_BACKUP_BYTES {
            return Err(io::Error::other("The existing file is too large to verify for replacement. Choose a new name."));
        }
        // Hash the very same bytes used for the recovery marker. A second
        // open could otherwise mark an intervening edit as safe to prune.
        struct Reader {
            input: io::Take<File>,
            hash: Sha256,
        }
        impl Read for Reader {
            fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
                let count = self.input.read(buffer)?;
                self.hash.update(&buffer[..count]);
                Ok(count)
            }
        }
        let input = File::open(format!("/proc/self/fd/{}", handle.as_raw_fd()))?.take(info.len() + 1);
        let mut reader = Reader { input, hash: Sha256::new() };
        if let Some(marker) = marker {
            *marker = Some(safe_save::confirmed_backup_marker(&mut reader, info)?);
        } else {
            io::copy(&mut reader, &mut io::sink())?;
        }
        if reader.input.limit() != 1 {
            return Err(io::Error::other("The confirmed output file changed"));
        }
        Ok(Some(reader.hash.finalize().into()))
    }
    impl Captured {
        pub(super) fn replaces_entry(&self) -> bool {
            self.entry.is_some()
        }
    }
    pub(super) struct Captured {
        directory: File,
        entry: Option<CapturedEntry>,
        pub(super) password_loss_confirmed: bool,
        pub(super) recovery_root: Option<PathBuf>,
        pub(super) unregistered: std::sync::OnceLock<PathBuf>,
    }
    fn entry(path: &Path) -> io::Result<Option<EntryFacts>> {
        match fs::symlink_metadata(path) {
            Ok(info) => Ok(Some(EntryFacts::from(&info))),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }
    fn open_parent(path: &Path) -> io::Result<File> {
        OpenOptions::new().read(true).custom_flags(libc::O_PATH | libc::O_DIRECTORY).open(path)
    }
    pub(super) fn capture(path: &Path) -> io::Result<Captured> {
        pin(path)?.verify()
    }

    pub(super) fn pin(path: &Path) -> io::Result<Captured> {
        let parent = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
        let name = path.file_name().ok_or_else(|| io::Error::other("A document filename is required"))?;
        let directory = open_parent(parent)?;
        let target = PathBuf::from(format!("/proc/self/fd/{}", directory.as_raw_fd())).join(name);
        // O_PATH|O_NOFOLLOW retains an entry identity without read-opening a FIFO or device.
        let entry = match OpenOptions::new().read(true).custom_flags(libc::O_PATH | libc::O_NOFOLLOW).open(&target) {
            Ok(handle) => {
                let info = handle.metadata()?;
                if !info.is_file() && !info.file_type().is_symlink() {
                    return Err(io::Error::other("A confirmed output must be a regular file or a file link"));
                }
                if info.is_file() {
                    crate::file_access::check_read(&path.to_string_lossy()).map_err(io::Error::other)?;
                }
                Some(CapturedEntry { facts: EntryFacts::from(&info), handle, content: None, marker: None })
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => return Err(error),
        };
        if identity(&fs::metadata(parent)?) != identity(&directory.metadata()?) {
            return Err(io::Error::other("The output directory changed"));
        }
        Ok(Captured { directory, entry, password_loss_confirmed: false, recovery_root: None, unregistered: Default::default() })
    }
    impl Captured {
        pub(super) fn verify(mut self) -> io::Result<Self> {
            if let Some(entry) = &mut self.entry {
                let info = entry.handle.metadata()?;
                if EntryFacts::from(&info) != entry.facts {
                    return Err(io::Error::other("The selected file changed before verification"));
                }
                entry.content = fingerprint(&entry.handle, &info, Some(&mut entry.marker))?;
                if EntryFacts::from(&entry.handle.metadata()?) != entry.facts {
                    return Err(io::Error::other("The selected file changed during verification"));
                }
            }
            Ok(self)
        }

        fn selected_parent(&self, parent: &Path) -> io::Result<bool> {
            Ok(identity(&fs::metadata(parent)?) == identity(&self.directory.metadata()?))
        }

        fn validate(&self, parent: &Path, target: &Path) -> io::Result<()> {
            if !self.selected_parent(parent)? {
                return Err(io::Error::other("The confirmed output directory changed"));
            }
            let expected = self.entry.as_ref().map(|value| &value.facts);
            if let Some(value) = &self.entry
                && EntryFacts::from(&value.handle.metadata()?) != value.facts
            {
                return Err(io::Error::other("The confirmed output file changed"));
            }
            if entry(target)?.as_ref() != expected {
                return Err(io::Error::other("The confirmed output file changed"));
            }
            Ok(())
        }
    }
    fn owns(path: &Path, expected: (u64, u64)) -> bool {
        fs::symlink_metadata(path).is_ok_and(|info| info.is_file() && identity(&info) == expected)
    }
    // Keep the stage in a private, pinned directory. Never recursively delete a directory
    // or a file substituted by another writer. A failed recovery leaves the displaced entry.
    struct Stage {
        path: PathBuf,
        dir: File,
    }
    impl Stage {
        fn create(parent: &Path, backup: bool) -> io::Result<Self> {
            let stamp = SystemTime::now().duration_since(UNIX_EPOCH).map_err(io::Error::other)?.as_nanos();
            for _ in 0..32 {
                let seq = NEXT.fetch_add(1, Ordering::Relaxed);
                let path = if backup {
                    parent.join(format!(".wordcraft-save-backup-dir-{}-{seq}.tmp", std::process::id()))
                } else {
                    parent.join(format!(".lumen-save-{}-{stamp}-{seq}", std::process::id()))
                };
                match fs::DirBuilder::new().mode(0o700).create(&path) {
                    Ok(()) => {
                        let dir = OpenOptions::new().read(true).custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW).open(&path)?;
                        let meta = dir.metadata()?;
                        if meta.mode() & 0o077 != 0 || meta.uid() != fs::metadata("/proc/self")?.uid() {
                            return Err(io::Error::other("Unable to reserve a private output directory"));
                        }
                        return Ok(Self { path, dir });
                    }
                    Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                    Err(e) => return Err(e),
                }
            }
            Err(io::Error::other("Unable to reserve an exclusive output directory"))
        }
    }
    impl Drop for Stage {
        fn drop(&mut self) {
            if let (Ok(a), Ok(b)) = (fs::symlink_metadata(&self.path), self.dir.metadata())
                && identity(&a) == identity(&b)
            {
                let _ = fs::remove_dir(&self.path);
            }
        }
    }

    // The staging path uses a pinned directory descriptor which closes on
    // return. Report the directory's current name while it is still open.
    fn recovery_path(stage: &Path) -> PathBuf {
        match (stage.parent().and_then(|p| fs::read_link(p).ok()), stage.file_name()) {
            (Some(dir), Some(name)) => dir.join(name),
            _ => stage.to_owned(),
        }
    }

    // EXCHANGE keeps the displaced entry available for inspection and rollback. The
    // exchange itself updates ctime, so compare all other captured facts afterwards.
    fn exchange_checked(
        stage: &Path,
        target: &Path,
        owned: (u64, u64),
        old: &CapturedEntry,
        mut selected: impl FnMut() -> bool,
        cleanup: impl FnOnce(&Path) -> io::Result<()>,
    ) -> io::Result<()> {
        use rustix::fs::{CWD, RenameFlags, renameat_with};
        let exchange = || renameat_with(CWD, stage, CWD, target, RenameFlags::EXCHANGE).map_err(io::Error::from);
        exchange()?;
        let matches = || {
            fs::symlink_metadata(stage).is_ok_and(|meta| {
                let mut displaced = EntryFacts::from(&meta);
                let after_exchange = displaced.changed;
                displaced.changed = old.facts.changed;
                displaced == old.facts
                    && fingerprint(&old.handle, &meta, None).is_ok_and(|content| content == old.content)
                    && fs::symlink_metadata(stage).is_ok_and(|current| {
                        displaced.changed = after_exchange;
                        EntryFacts::from(&current) == displaced
                    })
            })
        };
        if !owns(target, owned) {
            return Err(io::Error::other(format!(
                "The output changed during publication. The displaced file was retained at {}",
                recovery_path(stage).display()
            )));
        }
        // A writer can keep the original descriptor across the exchange. An edit
        // during selection is a conflict, not an ordinary cleanup failure.
        // Verify the displaced content once, after selection, then recheck
        // the public entry in case it changed during that potentially long read.
        if !selected() || !matches() || !owns(target, owned) || !selected() {
            // Selection checks may have raced a replacement. Do not move
            // a known successor out of the public name during rollback.
            if !owns(target, owned) {
                return Err(io::Error::other(format!(
                    "The output changed before rollback. The displaced file was retained at {}",
                    recovery_path(stage).display()
                )));
            }
            exchange().map_err(|err| {
                io::Error::other(format!(
                    "Rollback failed. The new file may still be installed. Check the destination and {} before saving again. {err}",
                    recovery_path(stage).display()
                ))
            })?;
            return Err(io::Error::other(format!(
                "The confirmed output changed during publication. A changed entry may be retained at {}",
                recovery_path(stage).display()
            )));
        }
        // The exchange committed the new document. A cleanup failure must not
        // tell the caller to restore the old save stamp.
        if let Err(error) = cleanup(stage) {
            let location = recovery_path(stage);
            log::warn!("Saved document but could not remove displaced entry at {}: {error}", location.display());
        }
        Ok(())
    }

    fn move_exclusive(from: &Path, to: &Path) -> io::Result<()> {
        use rustix::fs::{CWD, RenameFlags, renameat_with};
        renameat_with(CWD, from, CWD, to, RenameFlags::NOREPLACE).map_err(io::Error::from)
    }

    // Never unlink the public name after a separate identity check. Move
    // the entry into the pinned private directory and inspect what moved.
    fn withdraw_new(target: &Path, stage: &Path, owned: (u64, u64)) -> io::Result<()> {
        let linked = owns(stage, owned);
        let rollback = stage.with_file_name("rollback");
        let private = if linked { rollback.as_path() } else { stage };
        if !owns(target, owned) {
            return Ok(());
        }
        move_exclusive(target, private)?;
        if owns(private, owned) {
            // A rename consumed the staging name. Keep the withdrawn file
            // there, including late writes. Only discard a redundant link.
            return if linked && owns(stage, owned) { fs::remove_file(private) } else { Ok(()) };
        }
        // A successor won the race. Restore it without replacing a newer
        // arrival. If that fails, leave it intact for recovery.
        move_exclusive(private, target).map_err(|error| {
            let location = recovery_path(private);
            io::Error::other(format!("Could not restore changed output. Retained rollback entry in {}: {error}", location.display()))
        })
    }

    // On a filesystem without hard links, a successor may have removed
    // the only name after publication. Snapshot through the held descriptor,
    // never through the successor. Bound the copy even if a writer appends.
    fn snapshot_displaced(mut file: &File, stage: &Path) -> io::Result<()> {
        use std::io::{Read, Seek};
        let length = file.metadata()?.len();
        file.rewind()?;
        let mut snapshot = OpenOptions::new().write(true).create_new(true).mode(0o600).open(stage)?;
        if snapshot.metadata()?.mode() & 0o077 != 0 {
            return Err(io::Error::other("Cannot keep the recovery copy private"));
        }
        if io::copy(&mut file.take(length), &mut snapshot)? != length {
            return Err(io::Error::other("The provisional file changed during recovery"));
        }
        snapshot.sync_all()
    }

    fn report_snapshot(file: &File, stage: &Path, withdrawal: io::Result<()>) -> io::Error {
        let snapshot = stage.with_file_name("provisional");
        let location = recovery_path(&snapshot);
        let reason = match withdrawal {
            Ok(()) => "The output changed".to_owned(),
            Err(error) => error.to_string(),
        };
        match snapshot_displaced(file, &snapshot) {
            Ok(()) => io::Error::other(format!("{reason}. A provisional snapshot was kept at {}", location.display())),
            Err(error) => io::Error::other(format!("{reason}. Could not finish recovery at {}: {error}", location.display())),
        }
    }

    pub(super) fn publish_captured(path: &Path, bytes: &[u8], captured: &Captured) -> io::Result<DocumentFile> {
        publish_checked(path, bytes, captured, |_| Ok(()), || Ok(()))
    }
    #[cfg(test)]
    fn publish(path: &Path, bytes: &[u8]) -> io::Result<()> {
        publish_with(path, bytes, |_| Ok(()))
    }

    #[cfg(test)]
    fn publish_with(path: &Path, bytes: &[u8], before_commit: impl FnOnce(&Path) -> io::Result<()>) -> io::Result<()> {
        publish_checked(path, bytes, &capture(path)?, before_commit, || Ok(())).map(|_| ())
    }
    fn publish_checked(
        path: &Path,
        bytes: &[u8],
        captured: &Captured,
        before_commit: impl FnOnce(&Path) -> io::Result<()>,
        before_publish: impl FnOnce() -> io::Result<()>,
    ) -> io::Result<DocumentFile> {
        publish_with_hooks(path, bytes, captured, before_commit, before_publish, || {})
    }

    fn publish_with_hooks(
        path: &Path,
        bytes: &[u8],
        captured: &Captured,
        before_commit: impl FnOnce(&Path) -> io::Result<()>,
        before_publish: impl FnOnce() -> io::Result<()>,
        after_publish: impl FnOnce(),
    ) -> io::Result<DocumentFile> {
        let parent = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
        let name = path.file_name().ok_or_else(|| io::Error::other("A document filename is required"))?;
        // Use the directory pinned at confirmation for every operation.
        let directory = &captured.directory;
        let anchored = PathBuf::from(format!("/proc/self/fd/{}", directory.as_raw_fd()));
        let target = anchored.join(name);
        captured.validate(parent, &target)?;
        // A link's own mode does not describe the privacy of its target.
        // Replace the entry without following it and keep the new file private.
        let private_output = captured.password_loss_confirmed;
        let permissions = match fs::symlink_metadata(&target) {
            Ok(info) if info.is_symlink() || private_output => {
                use std::os::unix::fs::PermissionsExt;
                Some(fs::Permissions::from_mode(0o600))
            }
            Ok(info) => Some(info.permissions()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(e) => return Err(e),
        };
        let backup = captured.entry.as_ref().is_some_and(|entry| entry.marker.is_some());
        let stage = Stage::create(&anchored, backup)?;
        let leaf = if backup { "backup.orig" } else { "document" };
        let temporary = PathBuf::from(format!("/proc/self/fd/{}/{}", stage.dir.as_raw_fd(), leaf));
        // New documents inherit the normal creation mode, umask and default ACL.
        // The directory keeps the contents private throughout preparation.
        let mode = if private_output || permissions.is_some() { 0o600 } else { 0o666 };
        let mut file = OpenOptions::new().read(captured.entry.is_none()).write(true).create_new(true).mode(mode).open(&temporary)?;
        let owned = identity(&file.metadata()?);
        // Once published, the inode can have other writers even after a
        // rollback. Never unlink its last private name on a failed save.
        let mut exposed = false;
        let mut after_publish = Some(after_publish);
        let result = (|| {
            if private_output && file.metadata()?.mode() & 0o077 != 0 {
                return Err(io::Error::other("This folder cannot keep an unencrypted output private"));
            }
            file.write_all(bytes)?;
            if let Some(permissions) = permissions {
                super::super::safe_save::preserve_permissions(&file, permissions)?;
            }
            file.sync_all()?;
            before_commit(&temporary)?;
            before_publish()?;
            if !owns(&temporary, owned) {
                return Err(io::Error::other("The reserved output file changed"));
            }
            // linkat checks absence atomically. Only an existing destination
            // needs a second comparison with the captured entry.
            if captured.entry.is_some() {
                captured.validate(parent, &target)?;
            } else if !captured.selected_parent(parent)? {
                return Err(io::Error::other("The output directory changed"));
            }
            let mut selected = || {
                exposed = true;
                if let Some(hook) = after_publish.take() {
                    hook();
                }
                owns(path, owned) && captured.selected_parent(parent).unwrap_or(false)
            };
            let prepared = file.metadata()?;
            if private_output && prepared.mode() & 0o077 != 0 {
                return Err(io::Error::other("The unencrypted output is no longer private"));
            }
            // Acquire the document reference before publication can succeed.
            // Keep the original descriptor for linkat below.
            let prepared = DocumentFile::after_write(file.try_clone()?, &prepared, &temporary)?;
            if let Some(old) = &captured.entry {
                exchange_checked(&temporary, &target, owned, old, selected, |p| {
                    // An open writer may still change the old inode even after
                    // our last check. Keep that inode linked for recovery.
                    if let Some(marker) = old.marker {
                        if !safe_save::retain_confirmed_backup(captured.recovery_root.as_deref(), &target, p, &stage.path, marker) {
                            let _ = captured.unregistered.set(recovery_path(p));
                        }
                        Ok(())
                    } else {
                        // A displaced symlink has no writable file contents.
                        fs::remove_file(p)
                    }
                })?;
            } else {
                // Prefer publishing the descriptor. Filesystems such as FAT
                // refuse hard links but support an exclusive rename from the
                // private stage. Neither operation replaces a late arrival.
                use rustix::fs::{AtFlags, CWD, linkat};
                let descriptor = format!("/proc/self/fd/{}", file.as_raw_fd());
                if let Err(err) = linkat(CWD, descriptor.as_str(), directory, name, AtFlags::SYMLINK_FOLLOW) {
                    if !matches!(err, rustix::io::Errno::PERM | rustix::io::Errno::OPNOTSUPP | rustix::io::Errno::NOSYS) || !owns(&temporary, owned) {
                        return Err(err.into());
                    }
                    move_exclusive(&temporary, &target)?;
                }
                if !selected() {
                    let withdrawal = withdraw_new(&target, &temporary, owned);
                    if !owns(&temporary, owned) && !owns(&target, owned) {
                        return Err(report_snapshot(&file, &temporary, withdrawal));
                    }
                    withdrawal?;
                    return Err(io::Error::other("The selected output changed during publication"));
                }
            }
            // An in-place edit after publication belongs to another writer.
            // AutoSave must compare against the bytes we prepared.
            Ok(prepared)
        })();
        if owns(&temporary, owned) {
            if exposed && let Err(error) = result {
                return Err(io::Error::other(format!("{error}. The provisional file was kept at {}", recovery_path(&temporary).display())));
            }
            let _ = fs::remove_file(&temporary);
        }
        result
    }
    #[cfg(test)]
    mod tests {
        use super::*;
        use std::os::unix::fs::{FileTypeExt, PermissionsExt, symlink};
        struct Fixture(PathBuf);
        impl Fixture {
            fn new() -> Self {
                let path = std::env::temp_dir().join(format!("lumen-output-test-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
                fs::create_dir(&path).unwrap();
                Self(path)
            }
            fn path(&self, name: &str) -> PathBuf {
                self.0.join(name)
            }
        }
        impl Drop for Fixture {
            fn drop(&mut self) {
                fs::remove_dir_all(&self.0).unwrap();
            }
        }
        #[test]
        fn fifo_parent_probe() {
            if let Some(parent) = std::env::var_os("LUMEN_ATOMIC_FIFO_PROBE") {
                assert!(fs::symlink_metadata(&parent).unwrap().file_type().is_fifo());
                assert!(publish(&PathBuf::from(parent).join("copy"), b"copy").is_err());
            }
            if let Some(path) = std::env::var_os("LUMEN_CAPTURE_FIFO_PROBE") {
                assert!(fs::symlink_metadata(&path).unwrap().file_type().is_fifo());
                assert!(super::super::capture_output(&PathBuf::from(path)).is_err());
            }
        }
        #[test]
        fn fifo_parent_is_rejected_without_blocking() {
            use std::process::{Command, Stdio};
            use std::time::{Duration, Instant};
            let root = Fixture::new();
            let fifo = root.path("fifo");
            assert!(Command::new("mkfifo").arg(&fifo).status().unwrap().success());
            let name = format!("{}::fifo_parent_probe", module_path!().split_once("::").unwrap().1);
            for variable in ["LUMEN_ATOMIC_FIFO_PROBE", "LUMEN_CAPTURE_FIFO_PROBE"] {
                let mut child = Command::new(std::env::current_exe().unwrap())
                    .args(["--exact", &name])
                    .env(variable, &fifo)
                    .stdout(Stdio::null())
                    .spawn()
                    .unwrap();
                let deadline = Instant::now() + Duration::from_secs(2);
                loop {
                    if let Some(status) = child.try_wait().unwrap() {
                        assert!(status.success());
                        break;
                    }
                    if Instant::now() >= deadline {
                        child.kill().unwrap();
                        child.wait().unwrap();
                        assert!(Instant::now() < deadline, "Opening an unsupported output path blocked");
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
            }
        }
        #[test]
        fn old_staging_hardlinks_and_symlinks_remain_untouched() {
            let root = Fixture::new();
            let original = root.path("original");
            fs::write(&original, b"original").unwrap();
            for (index, suffix) in [".tmp", ".sctmp", ".saving"].iter().enumerate() {
                let target = root.path(&format!("copy-{index}.doc"));
                let alias = root.path(&format!("copy-{index}.doc{suffix}"));
                fs::hard_link(&original, &alias).unwrap();
                publish(&target, b"copy").unwrap();
                assert_eq!(fs::read(&original).unwrap(), b"original");
                assert_eq!(fs::read(&alias).unwrap(), b"original");
                assert_eq!(fs::read(&target).unwrap(), b"copy");
            }
            let target = root.path("symlink-copy");
            let alias = root.path("symlink-copy.tmp");
            symlink(&original, &alias).unwrap();
            publish(&target, b"copy").unwrap();
            assert_eq!(fs::read(&original).unwrap(), b"original");
            assert!(fs::symlink_metadata(alias).unwrap().file_type().is_symlink());
        }
        #[test]
        fn destination_hardlink_replacement_does_not_modify_original() {
            let root = Fixture::new();
            let original = root.path("original");
            let target = root.path("copy");
            fs::write(&original, b"original").unwrap();
            fs::hard_link(&original, &target).unwrap();
            publish(&target, b"copy").unwrap();
            assert_eq!(fs::read(&original).unwrap(), b"original");
            assert_eq!(fs::read(&target).unwrap(), b"copy");
        }
        #[test]
        fn parent_retarget_is_refused_and_owned_staging_is_cleaned() {
            let root = Fixture::new();
            let first = root.path("first");
            let second = root.path("second");
            let alias = root.path("alias");
            fs::create_dir(&first).unwrap();
            fs::create_dir(&second).unwrap();
            symlink(&first, &alias).unwrap();
            let result = publish_with(&alias.join("copy"), b"copy", |_| {
                fs::remove_file(&alias)?;
                symlink(&second, &alias)
            });
            assert!(result.is_err());
            assert_eq!(fs::read_dir(&first).unwrap().count(), 0);
            assert_eq!(fs::read_dir(&second).unwrap().count(), 0);
        }
        #[test]
        fn replaced_staging_is_refused_without_removing_foreign_alias() {
            let root = Fixture::new();
            let original = root.path("original");
            let target = root.path("copy");
            fs::write(&original, b"original").unwrap();
            let mut foreign = None;
            let result = publish_with(&target, b"copy", |stage| {
                fs::remove_file(stage)?;
                fs::hard_link(&original, stage)?;
                foreign = Some(fs::canonicalize(stage)?);
                Ok(())
            });
            assert!(result.is_err());
            assert!(!target.exists());
            assert_eq!(fs::read(&original).unwrap(), b"original");
            assert_eq!(fs::read(foreign.unwrap()).unwrap(), b"original");
        }
        #[test]
        fn publication_failure_cleans_owned_staging_and_preserves_existing_target() {
            let root = Fixture::new();
            let target = root.path("directory");
            fs::create_dir(&target).unwrap();
            assert!(publish(&target, b"copy").is_err());
            assert!(target.is_dir());
            assert_eq!(fs::read_dir(&root.0).unwrap().count(), 1);
        }
        #[test]
        fn replacement_preserves_existing_file_permissions() {
            let root = Fixture::new();
            let target = root.path("copy");
            fs::write(&target, b"old").unwrap();
            fs::set_permissions(&target, fs::Permissions::from_mode(0o640)).unwrap();
            publish(&target, b"new").unwrap();
            assert_eq!(fs::read(&target).unwrap(), b"new");
            assert_eq!(fs::metadata(target).unwrap().permissions().mode() & 0o777, 0o640);
        }
        #[test]
        fn confirmed_parent_retarget_refuses_without_creating_staging() {
            let root = Fixture::new();
            let first = root.path("first");
            let second = root.path("second");
            let alias = root.path("alias");
            fs::create_dir(&first).unwrap();
            fs::create_dir(&second).unwrap();
            symlink(&first, &alias).unwrap();
            let path = alias.join("copy");
            let captured = super::super::capture_output(&path).unwrap();
            fs::remove_file(&alias).unwrap();
            symlink(&second, &alias).unwrap();
            assert!(super::super::write_captured(&captured, b"copy").is_err());
            assert_eq!(fs::read_dir(first).unwrap().count(), 0);
            assert_eq!(fs::read_dir(second).unwrap().count(), 0);
        }
        #[test]
        fn confirmed_replacement_and_in_place_edit_are_not_overwritten() {
            let root = Fixture::new();
            let path = root.path("copy");
            for replace in [false, true] {
                fs::write(&path, b"old").unwrap();
                let captured = super::super::capture_output(&path).unwrap();
                if replace {
                    fs::remove_file(&path).unwrap();
                }
                fs::write(&path, b"Newer destination contents").unwrap();
                let facts = EntryFacts::from(&fs::symlink_metadata(&path).unwrap());
                assert!(super::super::write_captured(&captured, b"copy").is_err());
                assert_eq!(fs::read(&path).unwrap(), b"Newer destination contents");
                assert!(EntryFacts::from(&fs::symlink_metadata(&path).unwrap()) == facts);
                assert_eq!(fs::read_dir(&root.0).unwrap().count(), 1);
            }
        }
        #[test]
        fn confirmed_absent_entry_becoming_present_is_preserved() {
            let root = Fixture::new();
            let path = root.path("copy");
            let captured = super::super::capture_output(&path).unwrap();
            fs::write(&path, b"Another producer").unwrap();
            let facts = EntryFacts::from(&fs::symlink_metadata(&path).unwrap());
            assert!(super::super::write_captured(&captured, b"copy").is_err());
            assert_eq!(fs::read(&path).unwrap(), b"Another producer");
            assert!(EntryFacts::from(&fs::symlink_metadata(&path).unwrap()) == facts);
            assert_eq!(fs::read_dir(&root.0).unwrap().count(), 1);
        }
        #[test]
        fn confirmed_absent_entry_created_after_validation_is_preserved() {
            let root = Fixture::new();
            let path = root.path("copy");
            let captured = capture(&path).unwrap();
            let mut competing_facts = None;
            let result = publish_checked(
                &path,
                b"copy",
                &captured,
                |_| Ok(()),
                || {
                    OpenOptions::new().write(true).create_new(true).open(&path)?.write_all(b"Another producer")?;
                    competing_facts = Some(EntryFacts::from(&fs::symlink_metadata(&path)?));
                    Ok(())
                },
            );
            assert_eq!(result.unwrap_err().kind(), io::ErrorKind::AlreadyExists);
            assert_eq!(fs::read(&path).unwrap(), b"Another producer");
            assert!(Some(EntryFacts::from(&fs::symlink_metadata(&path).unwrap())) == competing_facts);
            assert_eq!(fs::read_dir(&root.0).unwrap().count(), 1);
        }
        #[test]
        fn confirmed_absent_entry_is_published_and_staging_is_removed() {
            let root = Fixture::new();
            let path = root.path("copy");
            let captured = super::super::capture_output(&path).unwrap();
            let stamp = super::super::write_captured(&captured, b"copy").unwrap();
            assert_eq!(super::super::super::file_stamp(&path), Some(stamp));
            assert_eq!(fs::read(&path).unwrap(), b"copy");
            assert_eq!(fs::read_dir(&root.0).unwrap().count(), 1);
        }
        #[test]
        fn confirmed_change_during_staging_cleans_only_owned_output() {
            let root = Fixture::new();
            let path = root.path("copy");
            fs::write(&path, b"old").unwrap();
            let captured = capture(&path).unwrap();
            assert!(publish_checked(&path, b"copy", &captured, |_| fs::write(&path, b"Concurrent edit"), || Ok(())).is_err());
            assert_eq!(fs::read(&path).unwrap(), b"Concurrent edit");
            assert_eq!(fs::read_dir(&root.0).unwrap().count(), 1);
        }
        #[test]
        fn new_output_inherits_normal_creation_permissions() {
            let root = Fixture::new();
            let path = root.path("new");
            let reference = root.path("ordinary");
            fs::write(&reference, b"ordinary").unwrap();
            let captured = capture(&path).unwrap();
            publish_captured(&path, b"new", &captured).unwrap();
            assert_eq!(fs::metadata(path).unwrap().permissions(), fs::metadata(reference).unwrap().permissions());
        }

        #[test]
        fn late_existing_edits_and_replacements_survive() {
            for replace in [false, true] {
                let root = Fixture::new();
                let path = root.path("copy");
                fs::write(&path, b"old").unwrap();
                let captured = capture(&path).unwrap();
                let result = publish_checked(
                    &path,
                    b"new",
                    &captured,
                    |_| Ok(()),
                    || {
                        if replace {
                            fs::remove_file(&path)?;
                        }
                        fs::write(&path, b"other writer")
                    },
                );
                assert!(result.is_err());
                assert_eq!(fs::read(&path).unwrap(), b"other writer");
                assert_eq!(fs::read_dir(&root.0).unwrap().count(), 1);
            }
        }

        #[test]
        fn exchange_rolls_back_a_moved_selection_but_cleanup_errors_are_nonfatal() {
            for selected in [false, true] {
                let root = Fixture::new();
                let path = root.path("copy");
                fs::write(&path, b"old").unwrap();
                let captured = capture(&path).unwrap();
                let stage = root.path("staging");
                fs::write(&stage, b"new").unwrap();
                let id = identity(&fs::metadata(&stage).unwrap());
                let result = exchange_checked(
                    &stage,
                    &path,
                    id,
                    captured.entry.as_ref().unwrap(),
                    || selected,
                    |_| Err(io::ErrorKind::PermissionDenied.into()),
                );
                assert_eq!(result.is_ok(), selected);
                assert_eq!(fs::read(path).unwrap(), if selected { b"new" } else { b"old" });
                assert_eq!(fs::read(stage).unwrap(), if selected { b"old" } else { b"new" });
            }
        }

        #[test]
        fn exchange_rechecks_selection_after_verification() {
            let root = Fixture::new();
            let path = root.path("copy");
            let stage = root.path("staging");
            fs::write(&path, b"old").unwrap();
            let captured = capture(&path).unwrap();
            fs::write(&stage, b"new").unwrap();
            let id = identity(&fs::metadata(&stage).unwrap());
            let mut still_selected = true;
            exchange_checked(
                &stage,
                &path,
                id,
                captured.entry.as_ref().unwrap(),
                || std::mem::take(&mut still_selected),
                |_| panic!("must not commit after the selected directory changes"),
            )
            .unwrap_err();
            assert_eq!(fs::read(path).unwrap(), b"old");
            assert_eq!(fs::read(stage).unwrap(), b"new");
        }

        #[test]
        fn encrypted_confirmed_save_requires_a_new_filename() {
            let root = Fixture::new();
            let path = root.path("existing.odt");
            fs::write(&path, b"original").unwrap();
            let mut session = crate::Session::new(wordcraft_doc::Document::from_text("revised"));
            session.confirmed_output = Some(super::super::capture_output(&path).unwrap());
            let result = session.run("file.saveAs", &serde_json::json!({"path": path, "password": "sesame"}));
            assert!(result.unwrap_err().to_string().contains("new filename"));
            assert_eq!(fs::read(&path).unwrap(), b"original");
            assert_eq!(fs::read_dir(&root.0).unwrap().count(), 1);
            let new = root.path("new.odt");
            session.confirmed_output = Some(super::super::capture_output(&new).unwrap());
            session.run("file.saveAs", &serde_json::json!({"path": new, "password": "sesame"})).unwrap();
            let mut reader = crate::Session::new(wordcraft_doc::Document::new());
            assert!(reader.run("file.open", &serde_json::json!({"path": new})).is_err());
            reader.run("file.open", &serde_json::json!({"path": new, "password": "sesame"})).unwrap();
        }

        #[test]
        fn replacing_a_link_keeps_the_document_private() {
            let root = Fixture::new();
            let path = root.path("copy");
            let original = root.path("original");
            fs::write(&original, b"private").unwrap();
            fs::set_permissions(&original, fs::Permissions::from_mode(0o600)).unwrap();
            symlink(&original, &path).unwrap();
            let captured = capture(&path).unwrap();
            publish_captured(&path, b"new", &captured).unwrap();
            assert_eq!(fs::read(&original).unwrap(), b"private");
            assert_eq!(fs::read(&path).unwrap(), b"new");
            assert_eq!(fs::metadata(path).unwrap().mode() & 0o777, 0o600);
        }

        #[test]
        fn password_loss_publishes_only_private_files() {
            for existing in [true, false] {
                let root = Fixture::new();
                let path = root.path("copy");
                if existing {
                    fs::write(&path, b"old").unwrap();
                    fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
                }
                let output = super::super::capture_output(&path).unwrap().confirm_password_loss();
                super::super::write_captured(&output, b"private").unwrap();
                assert_eq!(fs::metadata(&path).unwrap().mode() & 0o077, 0);
            }
        }

        #[test]
        fn withdrawing_a_new_output_preserves_a_successor() {
            for replaced in [true, false] {
                let root = Fixture::new();
                let stage = root.path("stage");
                let target = root.path("output");
                let rollback = root.path("rollback");
                fs::write(&stage, b"ours").unwrap();
                let owned = identity(&fs::metadata(&stage).unwrap());
                fs::hard_link(&stage, &target).unwrap();
                if replaced {
                    fs::remove_file(&target).unwrap();
                    fs::write(&target, b"successor").unwrap();
                }
                withdraw_new(&target, &stage, owned).unwrap();
                assert!(!rollback.exists());
                assert_eq!(target.exists(), replaced);
                if replaced {
                    assert_eq!(fs::read(target).unwrap(), b"successor");
                }
            }
        }

        #[test]
        fn exclusive_publication_preserves_arrivals_and_withdraws_without_a_hard_link() {
            let root = Fixture::new();
            let stage = root.path("stage");
            let target = root.path("target");
            fs::write(&stage, b"ours").unwrap();
            let owned = identity(&fs::metadata(&stage).unwrap());
            fs::write(&target, b"arrival").unwrap();
            assert!(move_exclusive(&stage, &target).is_err());
            assert_eq!(fs::read(&target).unwrap(), b"arrival");
            fs::remove_file(&target).unwrap();
            move_exclusive(&stage, &target).unwrap();
            fs::write(&target, b"late edit").unwrap();
            withdraw_new(&target, &stage, owned).unwrap();
            assert!(!target.exists());
            assert_eq!(fs::read(&stage).unwrap(), b"late edit");
        }

        #[test]
        fn snapshot_reports_the_retained_successor_even_if_recovery_fails() {
            let root = Fixture::new();
            let stage = root.path("document");
            let snapshot = root.path("provisional");
            let original = root.path("original");
            fs::write(&original, b"late edit").unwrap();
            let file = File::open(&original).unwrap();
            fs::write(&stage, b"successor").unwrap();
            for success in [true, false] {
                // The second exclusive snapshot encounters the first one.
                let withdrawal = Err(io::Error::other(format!("Retained at {}", stage.display())));
                let message = report_snapshot(&file, &stage, withdrawal).to_string();
                assert!(message.contains(&stage.display().to_string()), "{message}");
                assert!(message.contains(&snapshot.display().to_string()), "{message}");
                assert_eq!(message.contains("Could not finish recovery"), !success);
                assert_eq!(fs::read(&snapshot).unwrap(), b"late edit");
                assert_eq!(fs::read(&stage).unwrap(), b"successor");
            }
        }

        #[test]
        fn a_successor_after_exclusive_publication_keeps_a_snapshot_of_late_edits() {
            let root = Fixture::new();
            let path = root.path("copy");
            let captured = capture(&path).unwrap();
            let stage = std::cell::OnceCell::new();
            let error = publish_with_hooks(
                &path,
                b"ours",
                &captured,
                |p| {
                    stage.set(fs::canonicalize(p)?).unwrap();
                    Ok(())
                },
                || Ok(()),
                || {
                    // Model the consumed stage on a hard-link capable mount too.
                    let temporary = stage.get().unwrap();
                    if temporary.exists() {
                        fs::remove_file(temporary).unwrap();
                    }
                    fs::write(&path, b"late edit").unwrap();
                    fs::remove_file(&path).unwrap();
                    fs::write(&path, b"successor").unwrap();
                },
            )
            .unwrap_err();
            let snapshot = stage.get().unwrap().with_file_name("provisional");
            assert!(error.to_string().contains(&snapshot.display().to_string()), "{error}");
            assert_eq!(fs::read(&path).unwrap(), b"successor");
            assert_eq!(fs::read(&snapshot).unwrap(), b"late edit");
        }

        #[test]
        fn rollback_retains_edits_to_the_provisional_file() {
            for existing in [true, false] {
                let root = Fixture::new();
                let parent = root.path("selected");
                let moved = root.path("moved");
                fs::create_dir(&parent).unwrap();
                let path = parent.join("copy");
                if existing {
                    fs::write(&path, b"old").unwrap();
                }
                let captured = capture(&path).unwrap();
                let stage = std::cell::OnceCell::new();
                let error = publish_with_hooks(
                    &path,
                    b"new",
                    &captured,
                    |p| {
                        stage.set(fs::canonicalize(p)?.strip_prefix(&parent).unwrap().to_owned()).unwrap();
                        Ok(())
                    },
                    || Ok(()),
                    || {
                        fs::write(&path, b"concurrent edits").unwrap();
                        fs::rename(&parent, &moved).unwrap();
                    },
                )
                .unwrap_err();
                let saved = moved.join(stage.get().unwrap());
                assert!(error.to_string().contains(&saved.display().to_string()), "{error}");
                assert_eq!(fs::read(saved).unwrap(), b"concurrent edits");
                if existing {
                    assert_eq!(fs::read(moved.join("copy")).unwrap(), b"old");
                } else {
                    assert!(!moved.join("copy").exists());
                }
            }
        }

        #[test]
        fn confirmed_save_stamp_excludes_edits_after_publication() {
            let root = Fixture::new();
            let path = root.path("copy");
            let captured = capture(&path).unwrap();
            let prepared = publish_with_hooks(
                &path,
                b"ours",
                &captured,
                |_| Ok(()),
                || Ok(()),
                || {
                    fs::write(&path, b"another writer").unwrap();
                },
            )
            .unwrap();
            assert_eq!(prepared.stamp.len, 4);
            assert_ne!(super::super::super::file_stamp(&path), Some(prepared.stamp));
        }

        #[test]
        fn failed_selection_does_not_exchange_a_successor_back_into_staging() {
            let root = Fixture::new();
            let path = root.path("copy");
            let stage = root.path("staging");
            fs::write(&path, b"old").unwrap();
            let captured = capture(&path).unwrap();
            fs::write(&stage, b"new").unwrap();
            let id = identity(&fs::metadata(&stage).unwrap());
            let result = exchange_checked(
                &stage,
                &path,
                id,
                captured.entry.as_ref().unwrap(),
                || {
                    fs::rename(&path, root.path("ours")).unwrap();
                    fs::write(&path, b"successor").unwrap();
                    false
                },
                |p| fs::remove_file(p),
            );
            assert!(result.unwrap_err().to_string().contains(&stage.display().to_string()));
            assert_eq!(fs::read(path).unwrap(), b"successor");
            assert_eq!(fs::read(stage).unwrap(), b"old");
        }

        #[test]
        fn confirmed_save_does_not_require_listing_the_parent() {
            let root = Fixture::new();
            let path = root.path("new");
            fs::set_permissions(&root.0, fs::Permissions::from_mode(0o300)).unwrap();
            let result = capture(&path).and_then(|output| publish_captured(&path, b"new", &output));
            fs::set_permissions(&root.0, fs::Permissions::from_mode(0o700)).unwrap();
            result.unwrap();
            assert_eq!(fs::read(path).unwrap(), b"new");
        }

        #[test]
        fn exchange_rejects_same_size_edits_with_restored_modification_time() {
            let root = Fixture::new();
            let path = root.path("copy");
            let stage = root.path("staging");
            fs::write(&path, b"old").unwrap();
            let modified = fs::metadata(&path).unwrap().modified().unwrap();
            let captured = capture(&path).unwrap();
            fs::write(&stage, b"new").unwrap();
            let id = identity(&fs::metadata(&stage).unwrap());
            // Simulate a write after the final validation but before exchange.
            let file = File::create(&path).unwrap();
            (&file).write_all(b"alt").unwrap();
            file.set_modified(modified).unwrap();
            exchange_checked(&stage, &path, id, captured.entry.as_ref().unwrap(), || true, |p| fs::remove_file(p)).unwrap_err();
            assert_eq!(fs::read(&path).unwrap(), b"alt");
            assert_eq!(fs::read(&stage).unwrap(), b"new");
        }

        #[test]
        fn exchange_refuses_a_late_write_through_a_previously_open_descriptor() {
            let root = Fixture::new();
            let path = root.path("copy");
            let stage = root.path("staging");
            fs::write(&path, b"old").unwrap();
            let captured = capture(&path).unwrap();
            let mut writer = OpenOptions::new().write(true).open(&path).unwrap();
            let modified = writer.metadata().unwrap().modified().unwrap();
            fs::write(&stage, b"new").unwrap();
            let id = identity(&fs::metadata(&stage).unwrap());
            let result = exchange_checked(
                &stage,
                &path,
                id,
                captured.entry.as_ref().unwrap(),
                || {
                    // The old entry has already passed its first post-exchange check.
                    writer.write_all(b"alt").unwrap();
                    writer.set_modified(modified).unwrap();
                    true
                },
                |_| panic!("must not remove the other writer's file"),
            );
            assert!(result.is_err());
            assert_eq!(fs::read(path).unwrap(), b"alt");
            assert_eq!(fs::read(stage).unwrap(), b"new");
        }

        #[test]
        fn a_writer_can_finish_after_the_last_check_without_losing_the_displaced_inode() {
            let root = Fixture::new();
            let path = root.path("copy");
            fs::write(&path, b"old").unwrap();
            // Exercise bounded retention with a working recovery store.
            let recovery = Fixture::new();
            let capture_registered = || {
                let mut output = capture(&path).unwrap();
                output.recovery_root = Some(recovery.0.clone());
                output
            };
            let captured = capture_registered();
            let mut writer = OpenOptions::new().write(true).open(&path).unwrap();
            publish_captured(&path, b"new", &captured).unwrap();
            writer.write_all(b"late edit").unwrap();
            assert!(writer.metadata().unwrap().nlink() > 0);
            drop(writer);
            // Routine saves must not prune another writer's changed backup.
            for _ in 0..3 {
                publish_captured(&path, b"next", &capture_registered()).unwrap();
            }
            assert_eq!(fs::read(path).unwrap(), b"next");
            let backups: Vec<_> = fs::read_dir(&root.0).unwrap().flatten().map(|e| e.path().join("backup.orig")).filter(|p| p.is_file()).collect();
            assert_eq!(backups.len(), 3);
            assert!(backups.iter().any(|p| fs::read(p).unwrap() == b"late edit"));
        }

        #[test]
        fn an_edit_to_the_displaced_file_survives_cleanup() {
            let root = Fixture::new();
            let path = root.path("copy");
            let stage = root.path("staging");
            fs::write(&path, b"old").unwrap();
            let captured = capture(&path).unwrap();
            fs::write(&stage, b"new").unwrap();
            let id = identity(&fs::metadata(&stage).unwrap());
            exchange_checked(
                &stage,
                &path,
                id,
                captured.entry.as_ref().unwrap(),
                || {
                    fs::write(&stage, b"late edit").unwrap();
                    true
                },
                |p| fs::remove_file(p),
            )
            .unwrap_err();
            assert_eq!(fs::read(path).unwrap(), b"late edit");
            assert_eq!(fs::read(stage).unwrap(), b"new");
        }

        #[test]
        fn exchange_restores_an_unexpected_displaced_file() {
            let root = Fixture::new();
            let path = root.path("copy");
            fs::write(&path, b"old").unwrap();
            let captured = capture(&path).unwrap();
            let stage = root.path("staging");
            fs::write(&stage, b"prepared").unwrap();
            let id = identity(&fs::metadata(&stage).unwrap());
            fs::remove_file(&path).unwrap();
            fs::write(&path, b"competing save").unwrap();
            let error = exchange_checked(&stage, &path, id, captured.entry.as_ref().unwrap(), || true, |p| fs::remove_file(p)).unwrap_err();
            assert!(error.to_string().contains(&stage.display().to_string()));
            assert_eq!(fs::read(path).unwrap(), b"competing save");
            assert_eq!(fs::read(stage).unwrap(), b"prepared");
        }

        #[test]
        fn late_parent_and_stage_changes_are_refused() {
            for existing in [false, true] {
                for change_parent in [false, true] {
                    let root = Fixture::new();
                    let parent = root.path("selected");
                    let moved = root.path("moved");
                    fs::create_dir(&parent).unwrap();
                    let path = parent.join("copy");
                    if existing {
                        fs::write(&path, b"old").unwrap();
                    }
                    let captured = capture(&path).unwrap();
                    let staging = std::cell::OnceCell::new();
                    let result = publish_checked(
                        &path,
                        b"new",
                        &captured,
                        |stage| {
                            staging.set(fs::canonicalize(stage)?).unwrap();
                            Ok(())
                        },
                        || {
                            if change_parent {
                                fs::rename(&parent, &moved)?;
                                fs::create_dir(&parent)
                            } else {
                                let stage = staging.get().unwrap();
                                fs::remove_file(stage)?;
                                fs::write(stage, b"foreign")
                            }
                        },
                    );
                    assert!(result.is_err());
                    let original = if change_parent {
                        assert!(!path.exists());
                        moved.join("copy")
                    } else {
                        assert_eq!(fs::read(staging.get().unwrap()).unwrap(), b"foreign");
                        path
                    };
                    if existing {
                        assert_eq!(fs::read(original).unwrap(), b"old");
                    } else {
                        assert!(!original.exists());
                    }
                }
            }
        }

        #[test]
        fn confirmed_overwrite_without_recovery_reports_the_previous_version() {
            let root = Fixture::new();
            let path = root.path("copy");
            fs::write(&path, b"previous").unwrap();
            let captured = super::super::capture_output(&path).unwrap();
            super::super::write_captured(&captured, b"saved").unwrap();
            let retained = captured.unregistered_backup().expect("the user needs the backup location");
            assert_eq!(fs::read(retained).unwrap(), b"previous");
            assert!(!retained.with_file_name("committed").exists());
            assert_eq!(fs::read(path).unwrap(), b"saved");
        }

        #[test]
        fn failed_registration_reports_and_preserves_the_displaced_file() {
            let root = Fixture::new();
            let path = root.path("copy");
            let unavailable = root.path("unavailable");
            fs::write(&unavailable, b"not a directory").unwrap();
            fs::write(&path, b"old").unwrap();
            let captured = super::super::capture_output(&path).unwrap().with_recovery_root(Some(&unavailable));
            super::super::write_captured(&captured, b"new").unwrap();
            assert_eq!(fs::read(&path).unwrap(), b"new");
            let retained = captured.unregistered_backup().unwrap();
            assert!(!retained.with_file_name("committed").exists());
            let recovery = Fixture::new();
            for _ in 0..3 {
                let next = super::super::capture_output(&path).unwrap().with_recovery_root(Some(&recovery.0));
                super::super::write_captured(&next, b"later").unwrap();
            }
            assert_eq!(fs::read(retained).unwrap(), b"old");
        }

        #[test]
        fn confirmed_ordinary_publication_preserves_existing_permissions() {
            let root = Fixture::new();
            let path = root.path("copy");
            fs::write(&path, b"old").unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();
            let recovery = Fixture::new();
            let captured = super::super::capture_output(&path).unwrap().with_recovery_root(Some(&recovery.0));
            assert_eq!(captured.path(), path);
            let stamp = super::super::write_captured(&captured, b"copy").unwrap();
            assert_eq!(super::super::super::file_stamp(&path), Some(stamp));
            assert_eq!(fs::read(&path).unwrap(), b"copy");
            assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o640);
            let backup = fs::read_dir(&root.0).unwrap().flatten().find(|e| e.path().is_dir()).unwrap().path();
            assert_eq!(fs::metadata(&backup).unwrap().mode() & 0o077, 0);
            let original = backup.join("backup.orig");
            assert_eq!(fs::read(&original).unwrap(), b"old");
            let record = fs::read_dir(crate::recovery::in_place_dir(&recovery.0)).unwrap().flatten().find(|e| e.path().is_dir()).unwrap();
            let manifest: crate::recovery::InPlaceBackupManifest =
                serde_json::from_slice(&fs::read(record.path().join("manifest.json")).unwrap()).unwrap();
            assert_eq!(manifest.destination, fs::canonicalize(&path).unwrap());
            assert_eq!(manifest.external_backup, Some(fs::canonicalize(original).unwrap()));
            assert!(manifest.routine_retention && manifest.backup_fingerprint.is_some());
            assert_eq!(fs::read_dir(&root.0).unwrap().count(), 2);
        }
    }
}

/// A selected output entry held across a provider confirmation. Facts are private.
pub struct CapturedOutput {
    path: std::path::PathBuf,
    #[cfg(target_os = "linux")]
    captured: native::Captured,
}
impl CapturedOutput {
    /// Authorize just this one selected output after the explicit password-loss warning.
    #[cfg(target_os = "linux")]
    pub fn confirm_password_loss(mut self) -> Self {
        self.captured.password_loss_confirmed = true;
        self
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn password_loss_confirmed(&self) -> bool {
        self.captured.password_loss_confirmed
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn replaces_entry(&self) -> bool {
        self.captured.replaces_entry()
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn with_recovery_root(mut self, root: Option<&std::path::Path>) -> Self {
        self.captured.recovery_root = root.map(std::path::Path::to_owned);
        self
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn unregistered_backup(&self) -> Option<&std::path::Path> {
        self.captured.unregistered.get().map(std::path::PathBuf::as_path)
    }

    pub fn path(&self) -> &std::path::Path {
        &self.path
    }
}
/// Pin the selected directory and entry under the caller's access policy.
/// Only the descriptor-based read runs on the worker. No writable output
/// is returned to the dialog until verification finishes.
#[cfg(target_os = "linux")]
pub enum OutputCheck {
    Ready(Box<CapturedOutput>),
    Reading(std::thread::JoinHandle<Result<CapturedOutput, String>>),
}

#[cfg(target_os = "linux")]
pub fn begin_capture(path: &std::path::Path) -> Result<OutputCheck, String> {
    crate::file_access::check_write(&path.to_string_lossy())?;
    let captured = native::pin(path).map_err(|error| format!("{}: {error}", path.display()))?;
    let path = path.to_owned();
    if !captured.replaces_entry() {
        return Ok(OutputCheck::Ready(Box::new(CapturedOutput { path, captured })));
    }
    std::thread::Builder::new()
        .spawn(move || {
            let captured = captured.verify().map_err(|error| format!("{}: {error}", path.display()))?;
            Ok(CapturedOutput { path, captured })
        })
        .map(OutputCheck::Reading)
        .map_err(|e| e.to_string())
}

pub fn capture_output(path: &std::path::Path) -> Result<CapturedOutput, String> {
    #[cfg(target_os = "linux")]
    {
        crate::file_access::check_write(&path.to_string_lossy())?;
        native::capture(path)
            .map(|captured| CapturedOutput { path: path.to_owned(), captured })
            .map_err(|error| format!("{}: {error}", path.display()))
    }
    #[cfg(not(target_os = "linux"))]
    {
        Err(format!("{}: confirmed filesystem output is not supported on this platform", path.display()))
    }
}
pub fn write_captured(output: &CapturedOutput, bytes: &[u8]) -> Result<super::FileStamp, String> {
    write_document(output, bytes).map(|file| file.stamp)
}

pub(crate) fn write_document(output: &CapturedOutput, bytes: &[u8]) -> Result<super::DocumentFile, String> {
    #[cfg(target_os = "linux")]
    {
        crate::file_access::check_write(&output.path.to_string_lossy())?;
        native::publish_captured(&output.path, bytes, &output.captured).map_err(|error| {
            // An in-place provider fallback would bypass the confirmed entry checks.
            if error.kind() == std::io::ErrorKind::Unsupported || matches!(error.raw_os_error(), Some(18 | 95)) {
                format!("{}: this location does not support a confirmed atomic save. Choose another folder. ({error})", output.path.display())
            } else {
                format!("{}: {error}", output.path.display())
            }
        })
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = bytes;
        Err(format!("{}: confirmed filesystem output is not supported on this platform", output.path.display()))
    }
}
