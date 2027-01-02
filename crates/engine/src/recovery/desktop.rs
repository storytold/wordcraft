use super::RecoveryInfo;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};
use wordcraft_doc::Document;

const INTERVAL: Duration = Duration::from_secs(10);
const MAX_BYTES: u64 = 256 << 20;
pub(crate) const MAX_IN_PLACE_BACKUP_BYTES: u64 = 300 << 20;
const MAX_RECORDS: usize = 128;
const MAX_FILES: usize = 16;
const MAX_MANIFEST_BYTES: u64 = 64 << 10;
const DISK_BUDGET: u64 = 2u64 << 30;
/// Times a record lock held for a moment (by a process being started) is tried again.
const LOCK_RETRIES: u32 = 10;
/// How many times, 10 ms apart, a record's emptied folder is removed again while it isn't empty
/// yet ([`remove_record_dir`]).
const REMOVE_RETRIES: u32 = 100;

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Snapshot {
    version: u32,
    pub info: RecoveryInfo,
    generation: u64,
    pub document: Document,
}
/// A failed snapshot write. `permanent` failures come from the snapshot itself (its size, the
/// folder or disk budget, a value the format cannot keep): writing the same document again would
/// fail the same way, so it is not retried until the document changes (#2625).
#[derive(Debug)]
struct SaveError {
    message: String,
    permanent: bool,
}
impl SaveError {
    fn permanent(message: impl Into<String>) -> Self {
        Self { message: message.into(), permanent: true }
    }
}
impl From<String> for SaveError {
    fn from(message: String) -> Self {
        Self { message, permanent: false }
    }
}
impl From<&str> for SaveError {
    fn from(message: &str) -> Self {
        message.to_owned().into()
    }
}
struct Entry {
    info: RecoveryInfo,
    path: PathBuf,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct InPlaceBackupManifest {
    pub version: u32,
    pub id: String,
    pub destination: PathBuf,
    pub name: String,
    pub saved_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external_backup: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at_unix_secs: Option<u64>,
    #[serde(default)]
    pub routine_retention: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backup_fingerprint: Option<String>,
}
#[derive(Clone)]
struct InPlaceEntry {
    info: RecoveryInfo,
    manifest: InPlaceBackupManifest,
    dir: PathBuf,
    backup_path: PathBuf,
}
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum LockKind {
    Snapshot,
    InPlace,
}
enum ScanStatus {
    Complete,
    Partial(String),
}
struct Store {
    root: PathBuf,
    entries: BTreeMap<String, Entry>,
    in_place_entries: BTreeMap<String, InPlaceEntry>,
    // Advisory locks prevent another running instance from restoring/discarding a live copy.
    locks: BTreeMap<(LockKind, String), File>,
}
pub(crate) fn in_place_dir(root: &Path) -> PathBuf {
    root.join("in-place")
}
pub(crate) fn lock_in_place_registration(base: &Path) -> io::Result<File> {
    let lock_path = base.with_file_name("in-place.lock");
    let file = private_file(&lock_path, false)?;
    for _ in 0..50 {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(fs::TryLockError::WouldBlock) => std::thread::sleep(Duration::from_millis(10)),
            Err(fs::TryLockError::Error(e)) => return Err(e),
        }
    }
    file.try_lock().map_err(|e| match e {
        fs::TryLockError::WouldBlock => io::Error::from(io::ErrorKind::WouldBlock),
        fs::TryLockError::Error(err) => err,
    })?;
    Ok(file)
}
pub(crate) fn new_record_id() -> Result<String, String> {
    new_id()
}
fn unix_secs_now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}
fn is_valid_external_backup_path(path: &Path) -> bool {
    if !path.is_absolute() || path.file_name() != Some(std::ffi::OsStr::new("backup.orig")) {
        return false;
    }
    let Some(dir) = path.parent() else {
        return false;
    };
    let Some(dir_name) = dir.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    if !dir_name.starts_with(".wordcraft-save-backup-dir-") || !dir_name.ends_with(".tmp") {
        return false;
    }
    if fs::symlink_metadata(dir).is_ok_and(|m| !m.is_dir() || m.file_type().is_symlink()) {
        return false;
    }
    if fs::symlink_metadata(path).is_ok_and(|m| !m.is_file() || m.file_type().is_symlink()) {
        return false;
    }
    true
}
#[cfg(target_os = "linux")]
fn retained_metadata(path: &Path, expected: Option<&str>) -> Option<io::Result<fs::Metadata>> {
    let metadata = fs::symlink_metadata(path);
    if !matches!(&metadata, Err(e) if e.kind() == io::ErrorKind::NotFound) {
        return Some(metadata);
    }
    if let Err(err) = restore_interrupted_retirement(path, expected) {
        if err.kind() == io::ErrorKind::WouldBlock {
            return None;
        }
        // A vanished candidate is not evidence that the registration is
        // stale. Only the subsequent lookup of backup.orig may establish that.
        return Some(Err(io::Error::other(err)));
    }
    Some(fs::symlink_metadata(path))
}

// Linux pruning briefly quarantines backup.orig to verify the moved inode.
// If interrupted, restore only the registered bytes, under lock and without
// replacing a concurrent restoration. An active retirement must keep its registration.
#[cfg(target_os = "linux")]
fn restore_interrupted_retirement(path: &Path, expected: Option<&str>) -> io::Result<()> {
    use rustix::fs::{RenameFlags, renameat_with};
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    let Some(dir) = path.parent() else { return Ok(()) };
    let parent = match OpenOptions::new().read(true).custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW).open(dir) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        if !name.to_str().and_then(|n| n.strip_prefix(".retiring-")).is_some_and(|n| n.len() == 16 && n.bytes().all(|b| b.is_ascii_hexdigit())) {
            continue;
        }
        let restore = || -> io::Result<()> {
            let Some(mut file) = open_external_backup_for_check(&entry.path(), false)? else { return Ok(()) };
            file.try_lock().map_err(io::Error::from)?;
            let meta = file.metadata()?;
            if meta.len() > MAX_IN_PLACE_BACKUP_BYTES || Some(crate::io::backup_open_file_fingerprint(&mut file)?.as_str()) != expected {
                return Err(io::Error::other("retiring backup needs manual inspection"));
            }
            let selected = rustix::fs::statat(&parent, &name, rustix::fs::AtFlags::SYMLINK_NOFOLLOW)?;
            if selected.st_dev != meta.dev() || selected.st_ino != meta.ino() {
                return Err(io::Error::other("retiring backup changed"));
            }
            renameat_with(&parent, &name, &parent, "backup.orig", RenameFlags::NOREPLACE)?;
            Ok(())
        };
        restore().map_err(|err| io::Error::new(err.kind(), format!("{} (check {} for manual recovery)", err, entry.path().display())))?;
        break;
    }
    Ok(())
}

enum ExternalBackupCleanup {
    Removed,
    PreservedModified,
}

fn open_external_backup_for_check(path: &Path, check_lock: bool) -> io::Result<Option<File>> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        match OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(path) {
            Ok(file) => {
                if !file.metadata()?.is_file() {
                    return Err(io::Error::new(io::ErrorKind::InvalidInput, "retained backup is not a regular file"));
                }
                if check_lock && let Err(fs::TryLockError::WouldBlock) = file.try_lock() {
                    return Err(io::Error::from(io::ErrorKind::WouldBlock));
                }
                Ok(Some(file))
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_SHARE_READ: u32 = 1;
        const ERROR_SHARING_VIOLATION: i32 = 32;
        const ERROR_LOCK_VIOLATION: i32 = 33;
        let sym_meta = match fs::symlink_metadata(path) {
            Ok(m) => m,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e),
        };
        if !sym_meta.is_file() || sym_meta.file_type().is_symlink() {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "retained backup is not a regular file"));
        }
        match OpenOptions::new().read(true).share_mode(FILE_SHARE_READ).open(path) {
            Ok(file) => {
                if !file.metadata()?.is_file() {
                    return Err(io::Error::new(io::ErrorKind::InvalidInput, "retained backup is not a regular file"));
                }
                Ok(Some(file))
            }
            Err(e) if check_lock && matches!(e.raw_os_error(), Some(ERROR_SHARING_VIOLATION | ERROR_LOCK_VIOLATION)) => {
                Err(io::Error::from(io::ErrorKind::WouldBlock))
            }
            Err(e) => Err(e),
        }
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = check_lock;
        let sym_meta = match fs::symlink_metadata(path) {
            Ok(m) => m,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e),
        };
        if !sym_meta.is_file() || sym_meta.file_type().is_symlink() {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "retained backup is not a regular file"));
        }
        match File::open(path) {
            Ok(file) => {
                if !file.metadata()?.is_file() {
                    return Err(io::Error::new(io::ErrorKind::InvalidInput, "retained backup is not a regular file"));
                }
                Ok(Some(file))
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }
}

fn cleanup_external_backup(path: &Path, check_lock: bool, expected_fingerprint: Option<&str>) -> io::Result<ExternalBackupCleanup> {
    if !is_valid_external_backup_path(path) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "invalid retained backup path"));
    }
    let Some(dir) = path.parent() else {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "retained backup missing parent folder"));
    };
    let mut lock_guard = if check_lock || expected_fingerprint.is_some() { open_external_backup_for_check(path, check_lock)? } else { None };
    if let (Some(expected), Some(file)) = (expected_fingerprint, lock_guard.as_mut())
        && crate::io::backup_open_file_fingerprint(file)? != expected
    {
        return Ok(ExternalBackupCleanup::PreservedModified);
    }
    #[cfg(not(unix))]
    drop(lock_guard);
    for file_path in [path.to_path_buf(), dir.join("probe-1"), dir.join("probe-2"), dir.join("committed")] {
        if let Err(e) = fs::remove_file(&file_path)
            && e.kind() != io::ErrorKind::NotFound
        {
            return Err(e);
        }
    }
    #[cfg(unix)]
    drop(lock_guard);
    match fs::remove_dir(dir) {
        Ok(()) => Ok(ExternalBackupCleanup::Removed),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(ExternalBackupCleanup::Removed),
        Err(e) => Err(e),
    }
}

fn is_pending_in_place_manifest(name: &std::ffi::OsStr) -> bool {
    name.to_str().is_some_and(|n| n.strip_prefix("manifest-").and_then(|n| n.strip_suffix(".tmp")).is_some_and(id_ok))
}

fn write_in_place_manifest_with(
    dir: &Path,
    manifest: &InPlaceBackupManifest,
    write_and_sync: impl FnOnce(&mut File, &[u8]) -> io::Result<()>,
) -> io::Result<()> {
    let encoded = serde_json::to_vec(manifest).map_err(io::Error::other)?;
    let tmp_path = dir.join(format!("manifest-{}.tmp", new_id().map_err(io::Error::other)?));
    let result = (|| -> io::Result<()> {
        let mut file = private_file(&tmp_path, true)?;
        write_and_sync(&mut file, &encoded)?;
        drop(file);
        fs::rename(&tmp_path, dir.join("manifest.json"))?;
        sync_dir(dir)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp_path);
    }
    result
}

pub(crate) fn write_in_place_manifest(dir: &Path, manifest: &InPlaceBackupManifest) -> io::Result<()> {
    write_in_place_manifest_with(dir, manifest, |file, encoded| {
        file.write_all(encoded)?;
        file.flush()?;
        file.sync_all()
    })
}

fn demote_modified_retained_backup(dir: &Path, manifest: &mut InPlaceBackupManifest, ext_path: &Path) -> io::Result<()> {
    let mut updated = manifest.clone();
    updated.routine_retention = false;
    updated.expires_at_unix_secs = None;
    write_in_place_manifest(dir, &updated)?;
    *manifest = updated;
    if let Some(ext_dir) = ext_path.parent() {
        let _ = fs::remove_file(ext_dir.join("committed"));
    }
    Ok(())
}
fn private_dir(path: &Path) -> io::Result<()> {
    let mut b = fs::DirBuilder::new();
    b.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        b.mode(0o700);
    }
    b.create(path)
}
fn private_file(path: &Path, exclusive: bool) -> io::Result<File> {
    let mut o = OpenOptions::new();
    o.read(true).write(true);
    if exclusive {
        o.create_new(true);
    } else {
        o.create(true).truncate(false);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    o.open(path)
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
fn id_ok(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit())
}
fn new_id() -> Result<String, String> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|e| e.to_string())?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}
fn generation(path: &Path) -> Option<u64> {
    path.file_name()?.to_str()?.strip_prefix("snapshot-")?.strip_suffix(".json")?.parse().ok()
}
fn read_snapshot(path: &Path) -> Result<Snapshot, String> {
    let meta = fs::symlink_metadata(path).map_err(|e| e.to_string())?;
    if !meta.is_file() || meta.len() > MAX_BYTES {
        return Err("not a regular recovery file, or it exceeds 256 MiB".into());
    }
    let mut file = File::open(path).map_err(|e| e.to_string())?;
    if !file.metadata().map_err(|e| e.to_string())?.is_file() {
        return Err("not a regular recovery file".into());
    }
    // Snapshot wraps Document one JSON level deeper than a native `.json` file.
    let s: Snapshot = crate::io::read_json_file_bounded(&mut file, MAX_BYTES, crate::io::NATIVE_MAX_DEPTH + 1)?;
    if s.version != 1 || !id_ok(&s.info.id) {
        return Err("unsupported recovery file".into());
    }
    Ok(s)
}
fn read_in_place_manifest(path: &Path, expected_id: &str) -> Result<InPlaceBackupManifest, String> {
    let meta = fs::symlink_metadata(path).map_err(|e| e.to_string())?;
    if !meta.is_file() || meta.file_type().is_symlink() || meta.len() > MAX_MANIFEST_BYTES {
        return Err("not a regular in-place backup manifest".into());
    }
    let file = File::open(path).map_err(|e| e.to_string())?;
    if !file.metadata().map_err(|e| e.to_string())?.is_file() {
        return Err("not a regular in-place backup manifest".into());
    }
    let m: InPlaceBackupManifest = serde_json::from_reader(BufReader::new(file.take(MAX_MANIFEST_BYTES + 1))).map_err(|e| e.to_string())?;
    if m.version != 1 || m.id != expected_id || !id_ok(&m.id) {
        return Err("unsupported in-place backup manifest".into());
    }
    Ok(m)
}
fn read_bounded_bytes(path: &Path, max_bytes: u64) -> Result<Vec<u8>, String> {
    let limit_mib = max_bytes >> 20;
    let meta = fs::symlink_metadata(path).map_err(|e| e.to_string())?;
    if !meta.is_file() || meta.file_type().is_symlink() || meta.len() > max_bytes {
        return Err(format!("not a regular recovery file, or it exceeds {limit_mib} MiB"));
    }
    let file = File::open(path).map_err(|e| e.to_string())?;
    if !file.metadata().map_err(|e| e.to_string())?.is_file() {
        return Err("not a regular recovery file".into());
    }
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    file.take(max_bytes + 1).read_to_end(&mut bytes).map_err(|e| e.to_string())?;
    if bytes.len() as u64 > max_bytes {
        return Err(format!("recovery file exceeds {limit_mib} MiB"));
    }
    Ok(bytes)
}
impl Store {
    fn new(root: PathBuf) -> Result<Self, String> {
        private_dir(&root).map_err(|e| e.to_string())?;
        Ok(Self { root, entries: BTreeMap::new(), in_place_entries: BTreeMap::new(), locks: BTreeMap::new() })
    }
    fn directories(&self) -> Result<Vec<PathBuf>, String> {
        let mut dirs = Vec::new();
        for e in fs::read_dir(&self.root).map_err(|e| e.to_string())? {
            let e = e.map_err(|e| e.to_string())?;
            if e.file_type().map_err(|e| e.to_string())?.is_dir() && e.file_name().to_str().is_some_and(id_ok) {
                if dirs.len() >= MAX_RECORDS {
                    return Err("recovery folder has too many records".into());
                }
                dirs.push(e.path());
            }
        }
        Ok(dirs)
    }
    fn files(dir: &Path) -> Result<Vec<PathBuf>, String> {
        let mut paths = Vec::new();
        for e in fs::read_dir(dir).map_err(|e| e.to_string())? {
            let e = e.map_err(|e| e.to_string())?;
            if e.file_type().map_err(|e| e.to_string())?.is_file() && generation(&e.path()).is_some() {
                if paths.len() >= MAX_FILES {
                    return Err("recovery record has too many generations".into());
                }
                paths.push(e.path());
            }
        }
        paths.sort_by_key(|p| std::cmp::Reverse(generation(p)));
        Ok(paths)
    }
    /// Locks `lock_path`, retrying [`LOCK_RETRIES`] times 10 ms apart, preserving `io::ErrorKind`.
    fn lock_io_at(&self, lock_path: &Path) -> io::Result<File> {
        let file = private_file(lock_path, false)?;
        // A process another part of the app (or a test) is starting holds the lock for a moment
        // (a forked child shares it until it execs): wait that out, but not a live owner.
        for _ in 0..LOCK_RETRIES {
            match file.try_lock() {
                Ok(()) => return Ok(file),
                Err(std::fs::TryLockError::WouldBlock) => std::thread::sleep(Duration::from_millis(10)),
                Err(std::fs::TryLockError::Error(e)) => return Err(e),
            }
        }
        file.try_lock().map_err(|e| match e {
            std::fs::TryLockError::WouldBlock => io::Error::from(io::ErrorKind::WouldBlock),
            std::fs::TryLockError::Error(err) => err,
        })?;
        Ok(file)
    }
    /// Locks `lock_path`, retrying [`LOCK_RETRIES`] times 10 ms apart.
    fn lock_at(&self, lock_path: &Path) -> Result<File, String> {
        self.lock_io_at(lock_path).map_err(|e| format!("recovery copy is in use or cannot be locked: {e}"))
    }
    /// Locks a record's `owner.lock`, retrying [`LOCK_RETRIES`] times 10 ms apart.
    fn lock(&self, id: &str) -> Result<File, String> {
        if !id_ok(id) {
            return Err("invalid recovery id".into());
        }
        self.lock_at(&self.root.join(id).join("owner.lock"))
    }
    fn acquire(&mut self, id: &str) -> Result<(), String> {
        let key = (LockKind::Snapshot, id.to_string());
        if !self.locks.contains_key(&key) {
            let lock = self.lock(id)?;
            self.locks.insert(key, lock);
        }
        Ok(())
    }
    fn acquire_in_place(&mut self, id: &str, dir: &Path) -> Result<(), String> {
        if !id_ok(id) {
            return Err("invalid recovery id".into());
        }
        let key = (LockKind::InPlace, id.to_string());
        if !self.locks.contains_key(&key) {
            let lock = self.lock_at(&dir.join("owner.lock"))?;
            self.locks.insert(key, lock);
        }
        Ok(())
    }
    fn scan(&mut self) -> Result<(), String> {
        match self.scan_status()? {
            ScanStatus::Complete => Ok(()),
            ScanStatus::Partial(warning) => Err(warning),
        }
    }
    fn scan_status(&mut self) -> Result<ScanStatus, String> {
        let mut entries = BTreeMap::new();
        let mut unreadable = false;
        for dir in self.directories()? {
            let Some(id) = dir.file_name().and_then(std::ffi::OsStr::to_str) else { continue };
            let guard = if self.locks.contains_key(&(LockKind::Snapshot, id.to_string())) {
                None
            } else {
                match self.lock(id) {
                    Ok(f) => Some(f),
                    Err(e) => {
                        log::debug!("recovery: {e}");
                        continue;
                    }
                }
            };
            // A crashed writer can leave an incomplete temporary file. Only clean records
            // we have locked, so another instance's write is never interrupted.
            for entry in fs::read_dir(&dir).map_err(|e| e.to_string())? {
                let entry = entry.map_err(|e| e.to_string())?;
                if entry.file_type().map_err(|e| e.to_string())?.is_file()
                    && entry.file_name().to_str().is_some_and(|n| n.strip_prefix("pending-").and_then(|n| n.strip_suffix(".tmp")).is_some_and(id_ok))
                {
                    fs::remove_file(entry.path()).map_err(|e| e.to_string())?;
                }
            }
            for path in Self::files(&dir)? {
                match read_snapshot(&path) {
                    Ok(s) if s.info.id == id && Some(s.generation) == generation(&path) => {
                        entries.insert(id.to_string(), Entry { info: s.info, path });
                        break;
                    }
                    Ok(_) => {
                        unreadable = true;
                        log::warn!("recovery: mismatched record {}", path.display());
                    }
                    Err(e) => {
                        unreadable = true;
                        log::warn!("recovery: unreadable {}: {e}", path.display());
                    }
                }
            }
            drop(guard);
            // A crash before the first commit leaves no document to recover. Reclaim
            // that slot only under a fresh lock and the discard path's entry checks.
            if Self::files(&dir)?.is_empty()
                && let Err(e) = self.discard_snapshot_dir(id, &dir)
            {
                log::warn!("recovery: cannot remove empty record: {e}");
            }
        }
        self.entries = entries;
        let mut detail = String::new();
        let ip_unreadable = self.scan_in_place(&mut detail)?;
        if unreadable || ip_unreadable {
            Ok(ScanStatus::Partial(format!("Some recovery files could not be read. Earlier valid copies are listed when available.{detail}")))
        } else {
            Ok(ScanStatus::Complete)
        }
    }
    fn scan_in_place(&mut self, detail: &mut String) -> Result<bool, String> {
        let mut ip_entries = BTreeMap::new();
        let mut unreadable = false;
        let base = in_place_dir(&self.root);
        let Ok(base_meta) = fs::symlink_metadata(&base) else {
            self.in_place_entries = ip_entries;
            return Ok(false);
        };
        if !base_meta.is_dir() || base_meta.file_type().is_symlink() {
            return Err("in-place recovery folder is not a directory".into());
        }
        for e in fs::read_dir(&base).map_err(|e| e.to_string())? {
            let e = e.map_err(|e| e.to_string())?;
            let Some(id) = e.file_name().to_str().filter(|id| id_ok(id)).map(str::to_owned) else { continue };
            if !e.file_type().map_err(|e| e.to_string())?.is_dir() {
                continue;
            }
            match self.scan_in_place_entry(&id, &e.path(), detail) {
                Ok(Some(entry)) => {
                    ip_entries.insert(id, entry);
                }
                Ok(None) => {}
                Err(()) => unreadable = true,
            }
        }
        self.in_place_entries = ip_entries;
        Ok(unreadable)
    }
    fn scan_in_place_entry(&mut self, id: &str, dir: &Path, detail: &mut String) -> Result<Option<InPlaceEntry>, ()> {
        let guard = if self.locks.contains_key(&(LockKind::InPlace, id.to_string())) {
            None
        } else {
            let reg_lock = match lock_in_place_registration(&in_place_dir(&self.root)) {
                Ok(f) => f,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    log::debug!("recovery in-place registration lock: {e}");
                    return Ok(None);
                }
                Err(e) => {
                    log::warn!("recovery in-place registration lock: {e}");
                    return Err(());
                }
            };
            let locked = self.lock_io_at(&dir.join("owner.lock"));
            drop(reg_lock);
            match locked {
                Ok(f) => Some(f),
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    log::debug!("recovery in-place: {e}");
                    return Ok(None);
                }
                Err(e) => {
                    log::warn!("recovery in-place: {e}");
                    return Err(());
                }
            }
        };
        for entry in fs::read_dir(dir).map_err(|err| log::warn!("recovery: cannot read {}: {err}", dir.display()))? {
            let entry = entry.map_err(|err| log::warn!("recovery: cannot read {}: {err}", dir.display()))?;
            if entry.file_type().map_err(|err| log::warn!("recovery: cannot stat {}: {err}", entry.path().display()))?.is_file()
                && is_pending_in_place_manifest(&entry.file_name())
                && let Err(err) = fs::remove_file(entry.path())
            {
                log::warn!("recovery: cannot remove stale temp manifest {}: {err}", entry.path().display());
            }
        }
        let manifest_path = dir.join("manifest.json");
        if !manifest_path.exists() {
            drop(guard);
            if let Err(err) = self.discard_in_place_dir(id, dir) {
                log::warn!("recovery: cannot clean incomplete or orphaned in-place backup: {err}");
            }
            return Ok(None);
        }
        let mut manifest = read_in_place_manifest(&manifest_path, id).map_err(|err| {
            log::warn!("recovery: unreadable {}: {err}", manifest_path.display());
        })?;
        if let Some(ext_path) = manifest.external_backup.clone() {
            if !is_valid_external_backup_path(&ext_path) {
                log::warn!("recovery: invalid retained backup path {}", ext_path.display());
                drop(guard);
                return Err(());
            }
            #[cfg(target_os = "linux")]
            let Some(metadata) = retained_metadata(&ext_path, manifest.backup_fingerprint.as_deref()) else { return Ok(None) };
            #[cfg(not(target_os = "linux"))]
            let metadata = fs::symlink_metadata(&ext_path);
            match metadata {
                Err(e) if e.kind() == io::ErrorKind::NotFound => {
                    let parent_folder_exists = ext_path.parent().and_then(Path::parent).is_some_and(Path::exists);
                    let expired = manifest.expires_at_unix_secs.is_some_and(|exp| unix_secs_now() >= exp);
                    drop(guard);
                    if (parent_folder_exists || expired)
                        && let Err(err) = self.discard_in_place_dir(id, dir)
                    {
                        log::warn!("recovery: cannot clean stale retained backup registration: {err}");
                    }
                    return Ok(None);
                }
                Err(e) => {
                    drop(guard);
                    detail.push_str(&format!(" {}: {e}", ext_path.display()));
                    log::warn!("recovery: unreadable retained backup {}: {e}", ext_path.display());
                    return Err(());
                }
                Ok(m) => {
                    if !m.is_file() || m.file_type().is_symlink() {
                        drop(guard);
                        log::warn!("recovery: invalid retained backup {}", ext_path.display());
                        return Err(());
                    }
                }
            }
            let is_expired = manifest.expires_at_unix_secs.is_some_and(|exp| unix_secs_now() >= exp);
            if manifest.routine_retention && is_expired {
                match cleanup_external_backup(&ext_path, true, manifest.backup_fingerprint.as_deref()) {
                    Ok(ExternalBackupCleanup::Removed) => {
                        let expected_fp = manifest.backup_fingerprint.clone();
                        drop(guard);
                        if let Err(err) = self.discard_in_place_dir_checked(id, dir, true, expected_fp.as_deref()) {
                            log::warn!("recovery: cannot clean expired retained backup registration: {err}");
                        }
                        return Ok(None);
                    }
                    Ok(ExternalBackupCleanup::PreservedModified) => {
                        if let Err(err) = demote_modified_retained_backup(dir, &mut manifest, &ext_path) {
                            drop(guard);
                            log::warn!("recovery: cannot update {}: {err}", manifest_path.display());
                            return Err(());
                        }
                    }
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
                    Err(e) => {
                        log::warn!("recovery: cannot clean expired retained backup {}: {e}", ext_path.display());
                    }
                }
            } else if manifest.routine_retention
                && let Some(expected_fp) = manifest.backup_fingerprint.clone()
            {
                match open_external_backup_for_check(&ext_path, true) {
                    Ok(Some(mut file)) => match crate::io::backup_open_file_fingerprint(&mut file) {
                        Ok(actual_fp) if actual_fp == expected_fp => {}
                        Ok(_) => {
                            drop(file);
                            if let Err(err) = demote_modified_retained_backup(dir, &mut manifest, &ext_path) {
                                drop(guard);
                                log::warn!("recovery: cannot update {}: {err}", manifest_path.display());
                                return Err(());
                            }
                        }
                        Err(e) => {
                            drop(file);
                            drop(guard);
                            log::warn!("recovery: unreadable retained backup {}: {e}", ext_path.display());
                            return Err(());
                        }
                    },
                    // It was present at the start of this scan. A concurrent
                    // retirement may still restore it. Reconcile on the next scan.
                    Ok(None) => return Ok(None),
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
                    Err(e) => {
                        drop(guard);
                        log::warn!("recovery: unreadable retained backup {}: {e}", ext_path.display());
                        return Err(());
                    }
                }
            }
            drop(guard);
            let backup_path = ext_path;
            let info = RecoveryInfo { id: id.to_owned(), name: manifest.name.clone(), saved_at: manifest.saved_at.clone() };
            return Ok(Some(InPlaceEntry { info, manifest, dir: dir.to_path_buf(), backup_path }));
        }
        let backup_path = dir.join("backup.bin");
        let valid_backup =
            fs::symlink_metadata(&backup_path).is_ok_and(|m| m.is_file() && !m.file_type().is_symlink() && m.len() <= MAX_IN_PLACE_BACKUP_BYTES);
        drop(guard);
        if !valid_backup {
            log::warn!("recovery: missing or invalid backup {}", backup_path.display());
            return Err(());
        }
        let info = RecoveryInfo { id: id.to_owned(), name: manifest.name.clone(), saved_at: manifest.saved_at.clone() };
        Ok(Some(InPlaceEntry { info, manifest, dir: dir.to_path_buf(), backup_path }))
    }
    fn inventory(&self) -> Vec<RecoveryInfo> {
        let mut v: Vec<_> = self
            .entries
            .values()
            .map(|e| e.info.clone())
            .chain(
                self.in_place_entries
                    .iter()
                    .filter(|(id, e)| !e.manifest.routine_retention && !self.entries.contains_key(*id))
                    .map(|(_, e)| e.info.clone()),
            )
            .collect();
        v.sort_by(|a, b| b.saved_at.cmp(&a.saved_at).then(a.id.cmp(&b.id)));
        v
    }
    fn retained_backup_count(&self) -> usize {
        self.in_place_entries.values().filter(|e| e.manifest.routine_retention).count()
    }
    fn disk_used(&self) -> Result<u64, String> {
        let mut used = 0u64;
        for dir in self.directories()? {
            for p in Self::files(&dir)? {
                used = used.saturating_add(fs::metadata(p).map_err(|e| e.to_string())?.len());
            }
        }
        for e in self.in_place_entries.values() {
            if e.manifest.external_backup.is_some() {
                continue;
            }
            for p in [&e.backup_path, &e.dir.join("staged.bin")] {
                if let Ok(m) = fs::metadata(p) {
                    used = used.saturating_add(m.len());
                }
            }
        }
        Ok(used)
    }
    fn save(&mut self, s: Snapshot) -> Result<(), SaveError> {
        let id = s.info.id.clone();
        let result = self.write_snapshot(s);
        // Include failures before temp-file creation (quota checks, locking, etc.).
        // A record containing any committed generation is never removed here.
        let dir = self.root.join(&id);
        if result.is_err()
            && dir.exists()
            && Self::files(&dir).is_ok_and(|files| files.is_empty())
            && let Err(e) = self.discard_snapshot_dir(&id, &dir)
        {
            log::warn!("recovery: cannot remove failed empty record: {e}");
        }
        result
    }
    fn write_snapshot(&mut self, mut s: Snapshot) -> Result<(), SaveError> {
        let dir = self.root.join(&s.info.id);
        if !dir.exists() {
            if self.directories()?.len() >= MAX_RECORDS {
                return Err(SaveError::permanent("recovery folder is full; discard an older copy"));
            }
            private_dir(&dir).map_err(|e| e.to_string())?;
        }
        self.acquire(&s.info.id)?;
        let files = Self::files(&dir)?;
        if files.len() >= MAX_FILES {
            return Err("older recovery generations could not be pruned; keeping the last valid copy".into());
        }
        s.generation = files.first().and_then(|p| generation(p)).unwrap_or(0).checked_add(1).ok_or("recovery generation overflow")?;
        let previous = self.entries.get(&s.info.id).map(|e| e.path.clone());
        let limit = MAX_BYTES.min(DISK_BUDGET.saturating_sub(self.disk_used()?));
        let tmp = dir.join(format!("pending-{}.tmp", new_id()?));
        let final_path = dir.join(format!("snapshot-{:020}.json", s.generation));
        let result = (|| -> Result<(), SaveError> {
            let file = private_file(&tmp, true).map_err(|e| e.to_string())?;
            let mut writer = Limited { inner: BufWriter::new(file), remaining: limit, exceeded: false };
            let written = serde_json::to_writer(&mut writer, &s).map_err(|e| e.to_string()).and_then(|()| writer.flush().map_err(|e| e.to_string()));
            if let Err(e) = written {
                return Err(SaveError { message: e, permanent: writer.exceeded });
            }
            writer.inner.get_ref().sync_all().map_err(|e| e.to_string())?;
            drop(writer);
            // The copy was written and synchronized; one that does not decode back to the same
            // document fails the same way every time.
            let check = read_snapshot(&tmp).map_err(SaveError::permanent)?;
            if check.document != s.document {
                return Err(SaveError::permanent("recovery format did not preserve the full document"));
            }
            // A new generation is never written over the last valid file.
            fs::rename(&tmp, &final_path).map_err(|e| e.to_string())?;
            sync_dir(&dir).map_err(|e| e.to_string())?;
            let id = s.info.id.clone();
            self.entries.insert(id.clone(), Entry { info: s.info, path: final_path.clone() });
            for old in Self::files(&dir)?.into_iter().filter(|p| p != &final_path && Some(p) != previous.as_ref()) {
                if let Err(e) = fs::remove_file(old) {
                    log::warn!("recovery: cannot prune old generation: {e}");
                }
            }
            let ip_dir = in_place_dir(&self.root).join(&id);
            if ip_dir.exists()
                && let Err(e) = self.retire_in_place_backup_keeping_staged(&id, &ip_dir)
            {
                log::warn!("recovery: cannot prune superseded in-place backup: {e}");
            }
            Ok(())
        })();
        if result.is_err() {
            let _ = fs::remove_file(&tmp);
        }
        result
    }
    fn load(&mut self, id: &str) -> Result<Snapshot, String> {
        if let Some(entry) = self.entries.get(id) {
            let path = entry.path.clone();
            self.acquire(id)?;
            return read_snapshot(&path);
        }
        let Some(entry) = self.in_place_entries.get(id).cloned() else {
            return Err("no such recovery copy".into());
        };
        self.acquire_in_place(id, &entry.dir)?;
        let max_bytes = if entry.manifest.external_backup.is_some() { crate::io::MAX_READ_FILE } else { MAX_IN_PLACE_BACKUP_BYTES };
        let bytes = read_bounded_bytes(&entry.backup_path, max_bytes).map_err(|err| {
            if entry.manifest.external_backup.is_some() {
                format!("{err}; open {} directly to recover it.", entry.backup_path.display())
            } else {
                err
            }
        })?;
        match crate::io::open_bytes_with(&entry.manifest.name, &bytes, None) {
            Ok((document, _)) => Ok(Snapshot { version: 1, info: entry.info, generation: 0, document }),
            Err(e) if crate::io::needs_password(&e) => Err(format!(
                "Interrupted save backup for {} is password-protected; open {} directly to recover it.",
                entry.manifest.destination.display(),
                entry.backup_path.display()
            )),
            Err(e) => Err(e),
        }
    }
    fn retire_in_place_backup_keeping_staged(&mut self, id: &str, dir: &Path) -> Result<(), String> {
        if !dir.exists() {
            self.in_place_entries.remove(id);
            self.locks.remove(&(LockKind::InPlace, id.to_string()));
            return Ok(());
        }
        self.acquire_in_place(id, dir)?;
        let staged_path = dir.join("staged.bin");
        match fs::symlink_metadata(&staged_path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return self.discard_in_place_dir(id, dir),
            Err(e) => return Err(e.to_string()),
            Ok(meta) => {
                if !meta.is_file() || meta.file_type().is_symlink() || meta.len() > MAX_IN_PLACE_BACKUP_BYTES {
                    return Err("staged in-place copy is invalid".into());
                }
            }
        }
        let manifest = read_in_place_manifest(&dir.join("manifest.json"), id)?;
        let base = in_place_dir(&self.root);
        let entry = self.promote_staged_in_place_copy(&base, &staged_path, manifest)?;
        self.in_place_entries.insert(entry.info.id.clone(), entry);
        self.discard_in_place_dir(id, dir)
    }
    fn promote_staged_in_place_copy(&self, base: &Path, staged_path: &Path, manifest: InPlaceBackupManifest) -> Result<InPlaceEntry, String> {
        let reg_lock = lock_in_place_registration(base).map_err(|e| e.to_string())?;
        let (staged_id, staged_dir) = loop {
            let candidate_id = new_id()?;
            let candidate_dir = base.join(&candidate_id);
            #[cfg(unix)]
            let b = {
                use std::os::unix::fs::DirBuilderExt;
                let mut b = fs::DirBuilder::new();
                b.mode(0o700);
                b
            };
            #[cfg(not(unix))]
            let b = fs::DirBuilder::new();
            match b.create(&candidate_dir) {
                Ok(()) => break (candidate_id, candidate_dir),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e.to_string()),
            }
        };
        let promoted = (|| -> Result<InPlaceEntry, String> {
            let _staged_lock = self.lock_io_at(&staged_dir.join("owner.lock")).map_err(|e| e.to_string())?;
            drop(reg_lock);
            let staged_manifest = InPlaceBackupManifest {
                version: 1,
                id: staged_id.clone(),
                destination: manifest.destination,
                name: manifest.name,
                saved_at: manifest.saved_at,
                external_backup: None,
                expires_at_unix_secs: None,
                routine_retention: false,
                backup_fingerprint: None,
            };
            let encoded = serde_json::to_vec(&staged_manifest).map_err(|e| e.to_string())?;
            let mut manifest_file = private_file(&staged_dir.join("manifest.json"), true).map_err(|e| e.to_string())?;
            manifest_file.write_all(&encoded).map_err(|e| e.to_string())?;
            manifest_file.flush().map_err(|e| e.to_string())?;
            manifest_file.sync_all().map_err(|e| e.to_string())?;
            drop(manifest_file);
            let staged_backup = staged_dir.join("backup.bin");
            fs::rename(staged_path, &staged_backup).map_err(|e| e.to_string())?;
            let _ = sync_dir(&staged_dir);
            let _ = sync_dir(base);
            let info = RecoveryInfo { id: staged_id.clone(), name: staged_manifest.name.clone(), saved_at: staged_manifest.saved_at.clone() };
            Ok(InPlaceEntry { info, manifest: staged_manifest, dir: staged_dir.clone(), backup_path: staged_backup })
        })();
        if promoted.is_err() {
            let _ = fs::remove_dir_all(&staged_dir);
        }
        promoted
    }
    fn discard_in_place_files(&self, dir: &Path) -> Result<(), String> {
        let mut pending_manifests = Vec::new();
        for entry in fs::read_dir(dir).map_err(|e| e.to_string())? {
            let entry = entry.map_err(|e| e.to_string())?;
            let name = entry.file_name();
            let pending = is_pending_in_place_manifest(&name);
            let known = name == "owner.lock" || name == "backup.bin" || name == "staged.bin" || name == "manifest.json" || pending;
            if !known || !entry.file_type().map_err(|e| e.to_string())?.is_file() {
                return Err("in-place recovery folder contains an unexpected entry".into());
            }
            if pending {
                pending_manifests.push(entry.path());
            }
        }
        for p in pending_manifests {
            if p.exists() {
                fs::remove_file(p).map_err(|e| e.to_string())?;
            }
        }
        for name in ["manifest.json", "backup.bin", "staged.bin"] {
            let p = dir.join(name);
            if p.exists() {
                fs::remove_file(p).map_err(|e| e.to_string())?;
            }
        }
        sync_dir(dir).map_err(|e| e.to_string())?;
        Ok(())
    }
    fn discard_in_place_dir(&mut self, id: &str, dir: &Path) -> Result<(), String> {
        self.discard_in_place_dir_checked(id, dir, false, None)
    }
    fn prepare_discard_in_place_dir(&mut self, id: &str, dir: &Path, check_lock: bool, expected_fingerprint: Option<&str>) -> Result<bool, String> {
        let manifest_path = dir.join("manifest.json");
        if manifest_path.exists() {
            let manifest = match read_in_place_manifest(&manifest_path, id) {
                Ok(m) => Some(m),
                Err(err) if check_lock || expected_fingerprint.is_some() => return Err(err),
                Err(_) => None,
            };
            if let Some(mut manifest) = manifest {
                if let Some(expected_fp) = expected_fingerprint
                    && (!manifest.routine_retention
                        || manifest.backup_fingerprint.as_deref() != Some(expected_fp)
                        || manifest.external_backup.is_none())
                {
                    if let Some(entry) = self.in_place_entries.get_mut(id) {
                        entry.manifest = manifest;
                    }
                    return Ok(false);
                }
                if let Some(ext_path) = manifest.external_backup.clone() {
                    match cleanup_external_backup(&ext_path, check_lock, expected_fingerprint).map_err(|e| e.to_string())? {
                        ExternalBackupCleanup::Removed => {}
                        ExternalBackupCleanup::PreservedModified => {
                            demote_modified_retained_backup(dir, &mut manifest, &ext_path).map_err(|e| e.to_string())?;
                            if let Some(entry) = self.in_place_entries.get_mut(id) {
                                entry.manifest = manifest;
                            }
                            return Ok(false);
                        }
                    }
                }
            }
        }
        self.discard_in_place_files(dir)?;
        Ok(true)
    }
    fn discard_in_place_dir_checked(&mut self, id: &str, dir: &Path, check_lock: bool, expected_fingerprint: Option<&str>) -> Result<(), String> {
        if !dir.exists() {
            self.in_place_entries.remove(id);
            self.locks.remove(&(LockKind::InPlace, id.to_string()));
            return Ok(());
        }
        let already_locked = self.locks.contains_key(&(LockKind::InPlace, id.to_string()));
        if !already_locked {
            self.acquire_in_place(id, dir)?;
        }
        match self.prepare_discard_in_place_dir(id, dir, check_lock, expected_fingerprint) {
            Ok(true) => {}
            Ok(false) => {
                if !already_locked {
                    self.locks.remove(&(LockKind::InPlace, id.to_string()));
                }
                return Ok(());
            }
            Err(err) => {
                if !already_locked {
                    self.locks.remove(&(LockKind::InPlace, id.to_string()));
                }
                return Err(err);
            }
        }
        self.in_place_entries.remove(id);
        self.locks.remove(&(LockKind::InPlace, id.to_string()));
        let lock_path = dir.join("owner.lock");
        if lock_path.exists() {
            fs::remove_file(lock_path).map_err(|e| e.to_string())?;
        }
        remove_record_dir(dir, |d| fs::remove_dir(d)).map_err(|e| e.to_string())?;
        sync_dir(&in_place_dir(&self.root)).map_err(|e| e.to_string())?;
        Ok(())
    }
    fn discard(&mut self, id: &str) -> Result<(), String> {
        if !id_ok(id) {
            return Err("invalid recovery id".into());
        }
        let dir = self.root.join(id);
        if dir.exists() {
            self.discard_snapshot_dir(id, &dir)?;
        } else {
            self.entries.remove(id);
        }
        let ip_dir = in_place_dir(&self.root).join(id);
        self.discard_in_place_dir(id, &ip_dir)?;
        Ok(())
    }
    fn reclaim_retained_backups(&mut self) -> Result<(), String> {
        let partial_warning = match self.scan_status()? {
            ScanStatus::Complete => None,
            ScanStatus::Partial(warning) => Some(warning),
        };
        let targets: Vec<(String, PathBuf, Option<String>)> = self
            .in_place_entries
            .iter()
            .filter(|(_, e)| e.manifest.routine_retention)
            .map(|(id, e)| (id.clone(), e.dir.clone(), e.manifest.backup_fingerprint.clone()))
            .collect();
        let mut first_err = None;
        for (id, dir, expected_fp) in targets {
            if let Err(e) = self.discard_in_place_dir_checked(&id, &dir, true, expected_fp.as_deref())
                && first_err.is_none()
            {
                first_err = Some(e);
            }
        }
        match (first_err, partial_warning) {
            (Some(e), Some(w)) => Err(format!("{e} ({w})")),
            (Some(e), None) | (None, Some(e)) => Err(e),
            (None, None) => Ok(()),
        }
    }
    fn discard_snapshot_dir(&mut self, id: &str, dir: &Path) -> Result<(), String> {
        self.acquire(id)?;
        for entry in fs::read_dir(dir).map_err(|e| e.to_string())? {
            let entry = entry.map_err(|e| e.to_string())?;
            let name = entry.file_name();
            let known = name == "owner.lock"
                || generation(&entry.path()).is_some()
                || name.to_str().is_some_and(|n| n.strip_prefix("pending-").and_then(|n| n.strip_suffix(".tmp")).is_some_and(id_ok));
            if !known || !entry.file_type().map_err(|e| e.to_string())?.is_file() {
                return Err("recovery folder contains an unexpected entry".into());
            }
        }
        for p in Self::files(dir)? {
            fs::remove_file(p).map_err(|e| e.to_string())?;
        }
        for e in fs::read_dir(dir).map_err(|e| e.to_string())? {
            let e = e.map_err(|e| e.to_string())?;
            let name = e.file_name();
            if name.to_str().is_some_and(|n| n.strip_prefix("pending-").and_then(|n| n.strip_suffix(".tmp")).is_some_and(id_ok)) {
                fs::remove_file(e.path()).map_err(|e| e.to_string())?;
            }
        }
        sync_dir(dir).map_err(|e| e.to_string())?;
        self.entries.remove(id);
        self.locks.remove(&(LockKind::Snapshot, id.to_string()));
        fs::remove_file(dir.join("owner.lock")).map_err(|e| e.to_string())?;
        remove_record_dir(dir, |d| fs::remove_dir(d)).map_err(|e| e.to_string())?;
        sync_dir(&self.root).map_err(|e| e.to_string())?;
        Ok(())
    }
}
/// Removes a record's emptied folder `dir` with `remove`. On Windows a file just deleted stays in
/// its folder, pending deletion, while another process still has it open (an antivirus scanner
/// or a search indexer looking at a file just written), so the folder isn't empty yet and
/// removing it fails ("The directory is not empty", os error 145): wait that out, retrying
/// [`REMOVE_RETRIES`] times 10 ms apart, as [`Store::lock`] waits out a lock held for a moment.
fn remove_record_dir(dir: &Path, mut remove: impl FnMut(&Path) -> io::Result<()>) -> io::Result<()> {
    for _ in 0..REMOVE_RETRIES {
        match remove(dir) {
            Err(e) if e.kind() == io::ErrorKind::DirectoryNotEmpty => std::thread::sleep(Duration::from_millis(10)),
            done => return done,
        }
    }
    remove(dir)
}
struct Limited<W> {
    inner: W,
    remaining: u64,
    exceeded: bool,
}
impl<W: Write> Write for Limited<W> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() as u64 > self.remaining {
            self.exceeded = true;
            return Err(io::Error::other("recovery snapshot or folder size limit exceeded"));
        }
        let n = self.inner.write(bytes)?;
        self.remaining -= n as u64;
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}
enum Job {
    /// Write `document`'s copy.
    Save(Box<Snapshot>, u64),
    Scan,
    Load(String, Request),
    /// Delete a record: an open document's copy it no longer needs, a closed document's, or one
    /// from an earlier run that the user discarded (`None`).
    Discard(String, Option<u64>),
    ReclaimRetainedBackups,
}
enum Outcome {
    Done,
    Discarded(String),
    Loaded(Box<Snapshot>, Request),
}
pub(crate) struct Event {
    documents: Vec<RecoveryInfo>,
    retained_backup_count: usize,
    outcome: Result<Outcome, String>,
    /// The failure would repeat for the same document; see [`SaveError`].
    permanent: bool,
    /// The open document a failed save or discard was for.
    document: Option<u64>,
    /// The record a failed discard was for.
    discard: Option<String>,
}
/// Who asked for a restore, and whether the copy replaces that document (an untouched blank
/// one) or opens as another document.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Request {
    pub document: u64,
    pub revision: u64,
    pub replace: bool,
}
/// One open document's recovery state: the record its copy is kept in, the revision that copy
/// holds, and when the next copy may be written. Each open document has its own, parked with it.
#[derive(Clone, Debug)]
pub(crate) struct Slot {
    pub id: Option<String>,
    pub revision: Option<u64>,
    pub due: Instant,
    /// A failed discard of this document's copy is tried again from then on.
    pub retry: Option<Instant>,
}
impl Default for Slot {
    fn default() -> Self {
        Self { id: None, revision: None, due: Instant::now() + INTERVAL, retry: None }
    }
}
impl Slot {
    /// The document now keeps its copy in record `id`, which holds `revision`.
    pub fn adopt(&mut self, id: String, revision: u64) {
        self.id = Some(id);
        self.revision = Some(revision);
        self.due = Instant::now() + INTERVAL;
        self.retry = None;
    }
}
/// A worker report, for the session to apply to its documents.
pub(crate) enum Applied {
    Nothing,
    /// Record `id` is gone: no document keeps its copy there any more.
    Discarded(String),
    /// A restored copy, to open.
    Loaded(Box<Snapshot>, Request),
    /// Writing or discarding `document`'s copy failed.
    Failed {
        document: u64,
        discard: bool,
        permanent: bool,
    },
}
impl Slot {
    /// Take in a report about this document's copy.
    pub fn apply(&mut self, applied: &Applied) {
        match applied {
            Applied::Discarded(id) if self.id.as_deref() == Some(id) => {
                self.id = None;
                self.retry = None;
            }
            Applied::Failed { discard, permanent, .. } => {
                let now = Instant::now();
                if *discard {
                    self.retry = Some(now + INTERVAL);
                } else if !permanent {
                    // A transient failure (a lock, an I/O error) is retried at the next
                    // interval; one the snapshot itself causes waits for the next edit.
                    self.revision = None;
                }
                self.due = now + INTERVAL;
            }
            _ => {}
        }
    }
}
/// What [`Recovery::tick`] reads from an open document, and the document's [`Slot`].
pub(crate) struct DocRecovery<'a> {
    pub id: u64,
    /// Dirty and without a password: the document should have a current copy.
    pub wants_copy: bool,
    pub rev: u64,
    pub doc: &'a Document,
    pub path: Option<&'a Path>,
    pub slot: &'a mut Slot,
}
/// The process's recovery worker: one thread and one store for every open document, so records
/// are locked once per process and the list of copies is the same whichever document is shown.
pub(crate) struct Recovery {
    root: PathBuf,
    tx: mpsc::SyncSender<Job>,
    rx: mpsc::Receiver<Event>,
    /// Every record the store found or wrote, this process's own included.
    pub documents: Vec<RecoveryInfo>,
    pub retained_backup_count: usize,
    pub ready: bool,
    pub busy: bool,
    pub error: Option<String>,
    alive: bool,
    refresh_pending: bool,
    /// Records of closed documents waiting to be deleted, and whether that is queued.
    closed: Vec<(String, bool)>,
    /// A loaded copy that replaces its (untouched blank) document once that document is active.
    pub held: Option<(Box<Snapshot>, Request)>,
}
impl Recovery {
    pub fn root(&self) -> &Path {
        &self.root
    }
    pub fn start(root: PathBuf, wake: Arc<dyn Fn() + Send + Sync>) -> Result<Self, String> {
        let store_root = root.clone();
        let (tx, jobs) = mpsc::sync_channel(1);
        let (events, rx) = mpsc::channel();
        std::thread::Builder::new()
            .name("wordcraft-recovery".into())
            .spawn(move || {
                let mut store = match Store::new(store_root) {
                    Ok(s) => s,
                    Err(e) => {
                        let _ = events.send(Event {
                            documents: Vec::new(),
                            retained_backup_count: 0,
                            outcome: Err(e),
                            permanent: false,
                            document: None,
                            discard: None,
                        });
                        wake();
                        return;
                    }
                };
                let initial = store.scan().map(|_| Outcome::Done);
                if events
                    .send(Event {
                        documents: store.inventory(),
                        retained_backup_count: store.retained_backup_count(),
                        outcome: initial,
                        permanent: false,
                        document: None,
                        discard: None,
                    })
                    .is_err()
                {
                    return;
                }
                wake();
                while let Ok(job) = jobs.recv() {
                    let mut permanent = false;
                    let (mut document, mut discard) = (None, None);
                    let result = match job {
                        Job::Save(s, d) => {
                            document = Some(d);
                            store.save(*s).map(|_| Outcome::Done).map_err(|e| {
                                permanent = e.permanent;
                                e.message
                            })
                        }
                        Job::Scan => store.scan().map(|_| Outcome::Done),
                        Job::Load(id, request) => store.load(&id).map(|s| Outcome::Loaded(Box::new(s), request)),
                        Job::Discard(id, d) => {
                            document = d;
                            let r = store.discard(&id).map(|_| Outcome::Discarded(id.clone()));
                            discard = Some(id);
                            r
                        }
                        Job::ReclaimRetainedBackups => store.reclaim_retained_backups().map(|_| Outcome::Done),
                    };
                    if result.is_ok() {
                        (document, discard) = (None, None);
                    }
                    if events
                        .send(Event {
                            documents: store.inventory(),
                            retained_backup_count: store.retained_backup_count(),
                            outcome: result,
                            permanent,
                            document,
                            discard,
                        })
                        .is_err()
                    {
                        break;
                    }
                    wake();
                }
            })
            .map_err(|e| e.to_string())?;
        Ok(Self {
            root,
            tx,
            rx,
            documents: Vec::new(),
            retained_backup_count: 0,
            ready: false,
            busy: true,
            error: None,
            alive: true,
            refresh_pending: false,
            closed: Vec::new(),
            held: None,
        })
    }
    fn queue(&mut self, job: Job) -> Result<(), String> {
        if !self.alive {
            return Err("recovery worker is unavailable".into());
        }
        if self.busy {
            return Err("recovery is busy; try again when it finishes".into());
        }
        self.tx.try_send(job).map_err(|e| e.to_string())?;
        self.busy = true;
        self.error = None;
        Ok(())
    }
    /// The worker's answer to the job under way: waits for it when `block`, else only takes one
    /// that has arrived.
    pub fn receive(&mut self, block: bool) -> Option<Event> {
        let e = if block {
            if !self.busy {
                return None;
            }
            self.rx.recv().map_err(|_| mpsc::TryRecvError::Disconnected)
        } else {
            self.rx.try_recv()
        };
        match e {
            Ok(e) => {
                self.busy = false;
                self.ready = true;
                self.documents.clone_from(&e.documents);
                self.retained_backup_count = e.retained_backup_count;
                Some(e)
            }
            Err(mpsc::TryRecvError::Empty) => None,
            Err(mpsc::TryRecvError::Disconnected) => {
                self.busy = false;
                self.alive = false;
                if self.error.is_none() {
                    self.error = Some("recovery worker is unavailable".into());
                }
                None
            }
        }
    }
    /// Run `job` now and wait for its answer.
    fn run_now(&mut self, job: Job) -> Result<Event, String> {
        self.queue(job)?;
        self.receive(true).ok_or_else(|| "recovery worker is unavailable".to_string())
    }
    /// Discard record `id` now (the worker must be idle) and wait for it.
    pub fn discard_now(&mut self, id: &str, document: Option<u64>) -> Result<Event, String> {
        self.run_now(Job::Discard(id.into(), document))
    }
    /// A closed document's record: deleted at the next chance, and not listed meanwhile.
    pub fn close(&mut self, id: String) {
        if !self.closed.iter().any(|(c, _)| *c == id) {
            self.closed.push((id, false));
        }
    }
    /// Records the open documents of this process don't hold any more but haven't deleted yet.
    pub fn closing(&self) -> impl Iterator<Item = &str> {
        self.closed.iter().map(|(id, _)| id.as_str())
    }
    /// Closed documents' records not yet queued for deletion.
    pub fn take_closed(&mut self) -> Vec<String> {
        self.closed
            .iter_mut()
            .filter(|(_, queued)| !*queued)
            .map(|(id, queued)| {
                *queued = true;
                id.clone()
            })
            .collect()
    }
    /// Take in what the worker reported: the record lists here, and what the session applies
    /// to its documents.
    pub fn apply(&mut self, e: Event) -> Applied {
        match e.outcome {
            Ok(Outcome::Done) => Applied::Nothing,
            Ok(Outcome::Discarded(id)) => {
                self.closed.retain(|(c, _)| *c != id);
                Applied::Discarded(id)
            }
            Ok(Outcome::Loaded(s, request)) => Applied::Loaded(s, request),
            Err(message) => {
                self.error = Some(message);
                if let Some(id) = &e.discard {
                    // A closed document's copy that can't be deleted stays listed, for the user
                    // to restore or discard.
                    self.closed.retain(|(c, _)| c != id);
                }
                match e.document {
                    Some(document) => Applied::Failed { document, discard: e.discard.is_some(), permanent: e.permanent },
                    None => Applied::Nothing,
                }
            }
        }
    }
    /// Queue at most one job: a closed document's discard first, then, document by document in
    /// the order given, a discard of a copy its document no longer needs (saved, closed without
    /// saving, password-protected) or a new copy of a dirty document whose interval has passed.
    pub fn tick<'a>(&mut self, docs: impl Iterator<Item = DocRecovery<'a>>, now: Instant) -> Result<(), String> {
        if self.busy || !self.ready || !self.alive {
            return Ok(());
        }
        if self.refresh_pending {
            self.queue(Job::Scan)?;
            self.refresh_pending = false;
            return Ok(());
        }
        if let Some(at) = self.closed.iter().position(|(_, queued)| !queued) {
            let id = self.closed.get(at).map(|(id, _)| id.clone()).ok_or("recovery record list changed")?;
            self.queue(Job::Discard(id, None))?;
            if let Some(c) = self.closed.get_mut(at) {
                c.1 = true;
            }
            return Ok(());
        }
        for d in docs {
            if !d.wants_copy {
                if let Some(id) = d.slot.id.clone()
                    && d.slot.retry.is_none_or(|t| now >= t)
                {
                    return self.queue(Job::Discard(id, Some(d.id)));
                }
                continue;
            }
            if d.slot.revision == Some(d.rev) || now < d.slot.due {
                continue;
            }
            let id = match &d.slot.id {
                Some(id) => id.clone(),
                None => new_id()?,
            };
            let name = d.path.and_then(|p| p.file_name()).map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "Untitled draft".into());
            let info = RecoveryInfo { id: id.clone(), name, saved_at: crate::cmd::now_iso() };
            self.queue(Job::Save(Box::new(Snapshot { version: 1, info, generation: 0, document: d.doc.clone() }), d.id))?;
            d.slot.id = Some(id);
            d.slot.revision = Some(d.rev);
            d.slot.due = now + INTERVAL;
            return Ok(());
        }
        Ok(())
    }
    /// How long until [`tick`](Self::tick) has work, for a host that repaints only on demand.
    pub fn wait<'a>(&self, docs: impl Iterator<Item = (bool, u64, &'a Slot)>) -> Option<Duration> {
        if !self.alive || !self.ready || self.busy {
            return None;
        }
        let now = Instant::now();
        let min = Duration::from_millis(100);
        if self.refresh_pending || self.closed.iter().any(|(_, queued)| !queued) || self.held.as_ref().is_some_and(|(_, r)| !r.replace) {
            return Some(min);
        }
        docs.filter_map(|(wants_copy, rev, slot)| match (wants_copy, &slot.id) {
            (false, Some(_)) => Some(slot.retry.map_or(min, |t| t.saturating_duration_since(now))),
            (false, None) => None,
            (true, _) if slot.revision == Some(rev) => None,
            (true, _) => Some(slot.due.saturating_duration_since(now)),
        })
        .min()
        .map(|d| d.max(min))
    }
    pub fn restore(&mut self, id: &str, request: Request) -> Result<(), String> {
        if !self.documents.iter().any(|d| d.id == id) {
            return Err("no such recovery copy".into());
        }
        if self.held.is_some() {
            return Err("another restored copy is waiting for its document".into());
        }
        self.queue(Job::Load(id.into(), request))
    }
    pub fn discard(&mut self, id: &str) -> Result<(), String> {
        if !self.documents.iter().any(|d| d.id == id) {
            return Err("no such recovery copy".into());
        }
        self.queue(Job::Discard(id.into(), None))
    }
    pub fn refresh(&mut self) -> Result<(), String> {
        self.queue(Job::Scan)?;
        self.refresh_pending = false;
        Ok(())
    }
    pub fn request_refresh(&mut self) {
        if !self.alive {
            return;
        }
        if !self.busy && self.ready {
            if self.queue(Job::Scan).is_ok() {
                self.refresh_pending = false;
            }
        } else {
            self.refresh_pending = true;
        }
    }
    pub fn reclaim_retained_backups(&mut self) -> Result<(), String> {
        self.queue(Job::ReclaimRetainedBackups)
    }
}

#[cfg(test)]
mod tests;
