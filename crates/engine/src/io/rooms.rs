//! A live session's recovery files (plugin protocol 2): the room's whole state, kept in the
//! app's recovery folder so a crash and rejoin merges instead of losing offline edits. The
//! folder is the host's (the desktop app sets it); commands never pass paths here.

use std::path::{Path, PathBuf};

fn lock_path(dir: &Path, name: &str) -> PathBuf {
    dir.join(format!(".{name}.lock"))
}

/// Runs `f` holding a cross-process advisory lock for `name`: the OS releases it when the
/// process dies, so a crash cannot leave a stale lock behind (#8297).
#[cfg(unix)]
fn with_lock<T>(dir: &Path, name: &str, f: impl FnOnce() -> T) -> Result<T, String> {
    use rustix::fs::{FlockOperation, flock};
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    private(dir);
    let lock = lock_path(dir, name);
    let mut file = std::fs::OpenOptions::new().create(true).write(true).open(&lock).map_err(|e| e.to_string())?;
    for _ in 0..600 {
        match flock(&file, FlockOperation::NonBlockingLockExclusive) {
            Ok(()) => {
                let _ = file.set_len(0);
                let _ = std::io::Write::write_fmt(&mut file, format_args!("{}", std::process::id()));
                let out = f();
                let _ = flock(&file, FlockOperation::Unlock);
                return Ok(out);
            }
            Err(e) if e == rustix::io::Errno::WOULDBLOCK => std::thread::sleep(std::time::Duration::from_millis(10)),
            Err(e) => return Err(e.to_string()),
        }
    }
    Err(format!("{}: another process is writing it", lock.display()))
}

#[cfg(not(unix))]
fn with_lock<T>(dir: &Path, name: &str, f: impl FnOnce() -> T) -> Result<T, String> {
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    private(dir);
    let lock = lock_path(dir, name);
    for _ in 0..200 {
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&lock) {
            Ok(mut lock_file) => {
                use std::io::Write as _;
                let _ = write!(lock_file, "{}", std::process::id());
                let out = f();
                let _ = std::fs::remove_file(&lock);
                return Ok(out);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                // A crash can leave the non-Unix lock file behind: reclaim it after a minute.
                if std::fs::metadata(&lock)
                    .and_then(|m| m.modified())
                    .ok()
                    .and_then(|t| t.elapsed().ok())
                    .is_some_and(|age| age > std::time::Duration::from_secs(60))
                {
                    let _ = std::fs::remove_file(&lock);
                } else {
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
            }
            Err(e) => return Err(e.to_string()),
        }
    }
    Err(format!("{}: another process is writing it", lock.display()))
}

/// Writes `body` as `name` in `dir`, making the folder when needed. The previous good copy is
/// replaced only once the new one is complete (a crash mid-write leaves it intact).
pub fn write(dir: &Path, name: &str, body: &str) -> Result<(), String> {
    update(dir, name, |_| Ok(body.to_string()))
}

/// Reads the previous text under the same lock, builds the replacement with `f`, and writes it.
/// A failed build leaves the previous checkpoint untouched.
pub fn update(dir: &Path, name: &str, f: impl FnOnce(Option<String>) -> Result<String, String>) -> Result<(), String> {
    with_lock(dir, name, || {
        let path = dir.join(name);
        let old = read(dir, name);
        let body = f(old)?;
        super::safe_save::write(&path, body.as_bytes()).map_err(|e| e.to_string())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
        }
        Ok(())
    })?
}

/// Keeps a room-state folder private to this account where the platform allows it.
fn private(dir: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
    }
    #[cfg(not(unix))]
    let _ = dir;
}

/// A session's lease on a checkpoint: it expires unless renewed, and keeps the checkpoint alive
/// while another session may still need it.
fn lease_path(dir: &Path, name: &str, owner: u64) -> PathBuf {
    dir.join(format!(".{name}.lease-{owner}"))
}

fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

/// Renews `owner`'s lease until `ttl_ms` from now and drops expired leases.
pub fn renew_lease(dir: &Path, name: &str, owner: u64, ttl_ms: u64) -> Result<(), String> {
    // Lease renewal and pruning are one transaction against the lease set.
    with_lock(dir, ".leases", || renew_lease_inner(dir, name, owner, ttl_ms))?
}

/// Renews a lease where the caller already holds the checkpoint lock. The lease set keeps its
/// own `.leases` lock, taken second (checkpoint first) so pruning cannot see a partial write.
pub fn renew_lease_locked(dir: &Path, name: &str, owner: u64, ttl_ms: u64) -> Result<(), String> {
    with_lock(dir, ".leases", || renew_lease_inner(dir, name, owner, ttl_ms))?
}

fn renew_lease_inner(dir: &Path, name: &str, owner: u64, ttl_ms: u64) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    private(dir);
    let until = now_ms().saturating_add(ttl_ms);
    std::fs::write(lease_path(dir, name, owner), until.to_string()).map_err(|e| e.to_string())?;
    let prefix = format!(".{name}.lease-");
    if let Ok(entries) = std::fs::read_dir(dir) {
        for e in entries.flatten() {
            let n = e.file_name().to_string_lossy().into_owned();
            if n.starts_with(&prefix) {
                let expired = std::fs::read_to_string(e.path()).ok().and_then(|t| t.trim().parse::<u64>().ok()).is_none_or(|u| u <= now_ms());
                if expired {
                    let _ = std::fs::remove_file(e.path());
                }
            }
        }
    }
    Ok(())
}

/// Drops `owner`'s lease. True when no other live lease remains (the checkpoint can be removed).
pub fn drop_lease(dir: &Path, name: &str, owner: u64) -> bool {
    with_lock(dir, ".leases", || drop_lease_inner(dir, name, owner)).unwrap_or(false)
}

fn drop_lease_inner(dir: &Path, name: &str, owner: u64) -> bool {
    let _ = std::fs::remove_file(lease_path(dir, name, owner));
    let prefix = format!(".{name}.lease-");
    let Ok(entries) = std::fs::read_dir(dir) else { return false };
    for e in entries {
        let Ok(e) = e else { return false };
        let n = e.file_name().to_string_lossy().into_owned();
        if n.starts_with(&prefix) {
            let Ok(text) = std::fs::read_to_string(e.path()) else { return false };
            match text.trim().parse::<u64>().ok() {
                Some(until) if until > now_ms() => return false,
                _ => {
                    let _ = std::fs::remove_file(e.path());
                }
            }
        }
    }
    true
}

/// Reads `name` under the checkpoint lock and renews `lease` before returning, so a writer
/// leaving concurrently cannot delete the checkpoint between the read and the lease.
pub fn read_leased(dir: &Path, name: &str, lease: u64, ttl_ms: u64) -> Option<String> {
    with_lock(dir, name, || {
        let text = read(dir, name);
        if text.is_some()
            && let Err(e) = renew_lease_locked(dir, name, lease, ttl_ms)
        {
            log::warn!("recovery: could not renew the restoration lease for {name}: {e}");
        }
        text
    })
    .ok()
    .flatten()
}

/// Reads `name` in `dir` (at most 64 MiB), if it's there.
pub fn read(dir: &Path, name: &str) -> Option<String> {
    let path = dir.join(name);
    let len = std::fs::metadata(&path).ok()?.len();
    if len > 64 << 20 {
        return None;
    }
    std::fs::read_to_string(path).ok()
}

/// Removes `name` in `dir` (nothing when it isn't there).
pub fn remove(dir: &Path, name: &str) {
    let _ = with_lock(dir, name, || std::fs::remove_file(dir.join(name)));
}

/// Removes `name` only when its current text is still `keep`, under the write lock: a newer
/// checkpoint written between the read and removal is left alone (#8297).
/// Drops `lease`, then removes `name` if `keep` still accepts it, under one checkpoint lock.
pub fn drop_lease_and_remove_if(dir: &Path, name: &str, lease: u64, keep: impl FnOnce(&str) -> bool) -> bool {
    with_lock(dir, name, || {
        if !with_lock(dir, ".leases", || drop_lease_inner(dir, name, lease)).unwrap_or(false) {
            return false;
        }
        if read(dir, name).as_deref().is_some_and(keep) {
            let _ = std::fs::remove_file(dir.join(name));
        }
        true
    })
    .unwrap_or(false)
}

pub fn remove_if(dir: &Path, name: &str, keep: impl FnOnce(&str) -> bool) {
    let _ = with_lock(dir, name, || {
        if read(dir, name).as_deref().is_some_and(keep) {
            let _ = std::fs::remove_file(dir.join(name));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_recovery_file_replaces_its_predecessor() {
        let dir = std::env::temp_dir().join(format!("wordcraft-rooms-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        write(&dir, "room.json", "first").unwrap();
        assert_eq!(read(&dir, "room.json").as_deref(), Some("first"));
        write(&dir, "room.json", "second, complete").unwrap();
        assert_eq!(read(&dir, "room.json").as_deref(), Some("second, complete"));
        remove_if(&dir, "room.json", |t| t.contains("other"));
        assert_eq!(read(&dir, "room.json").as_deref(), Some("second, complete"), "a non-matching owner leaves it");
        remove_if(&dir, "room.json", |t| t.contains("third"));
        assert_eq!(read(&dir, "room.json").as_deref(), Some("second, complete"), "a later owner leaves it");
        remove_if(&dir, "room.json", |t| t.contains("second"));
        assert!(read(&dir, "room.json").is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod lease_tests {
    use super::{drop_lease, renew_lease};

    fn dir(tag: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("wc-lease-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn leases_keep_a_checkpoint_alive_until_the_last_session_leaves() {
        let d = dir("alive");
        renew_lease(&d, "room.json", 1, 60_000).unwrap();
        renew_lease(&d, "room.json", 2, 60_000).unwrap();
        assert!(!drop_lease(&d, "room.json", 1));
        assert!(drop_lease(&d, "room.json", 2));
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn expired_leases_do_not_block_cleanup() {
        let d = dir("expired");
        renew_lease(&d, "room.json", 7, 0).unwrap();
        assert!(drop_lease(&d, "room.json", 8));
        let _ = std::fs::remove_dir_all(d);
    }
}
