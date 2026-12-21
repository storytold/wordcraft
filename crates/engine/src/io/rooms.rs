//! A live session's recovery files (plugin protocol 2): the room's whole state, kept in the
//! app's recovery folder so a crash and rejoin merges instead of losing offline edits. The
//! folder is the host's (the desktop app sets it); commands never pass paths here.

use std::path::{Path, PathBuf};

fn lock_path(dir: &Path, name: &str) -> PathBuf {
    dir.join(format!(".{name}.lock"))
}

/// Runs `f` holding a cross-process lock for `name`, so a write and a conditional removal of
/// the same checkpoint cannot interleave (#8297).
fn with_lock<T>(dir: &Path, name: &str, f: impl FnOnce() -> T) -> Result<T, String> {
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let lock = lock_path(dir, name);
    for _ in 0..200 {
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&lock) {
            Ok(mut f) => {
                use std::io::Write as _;
                let _ = write!(f, "{}", std::process::id());
                let out = f();
                let _ = std::fs::remove_file(&lock);
                return Ok(out);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                // A process killed while holding the lock leaves it behind: its PID no longer
                // runs, so the lock is stale (#8297).
                if lock_is_stale(&lock) {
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

fn lock_is_stale(lock: &Path) -> bool {
    let Ok(text) = std::fs::read_to_string(lock) else { return false };
    let Ok(pid) = text.trim().parse::<u32>() else { return false };
    #[cfg(unix)]
    {
        !Path::new("/proc").join(pid.to_string()).exists()
    }
    #[cfg(not(unix))]
    {
        let _ = pid;
        false
    }
}

/// Writes `body` as `name` in `dir`, making the folder when needed. The previous good copy is
/// replaced only once the new one is complete (a crash mid-write leaves it intact).
pub fn write(dir: &Path, name: &str, body: &str) -> Result<(), String> {
    with_lock(dir, name, || super::safe_save::write(&dir.join(name), body.as_bytes()).map_err(|e| e.to_string()))?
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
