//! A live session's recovery files (plugin protocol 2): the room's whole state, kept in the
//! app's recovery folder so a crash and rejoin merges instead of losing offline edits. The
//! folder is the host's (the desktop app sets it); commands never pass paths here.

use std::path::Path;

/// Writes `body` as `name` in `dir`, making the folder when needed. The previous good copy is
/// replaced only once the new one is complete (a crash mid-write leaves it intact).
pub fn write(dir: &Path, name: &str, body: &str) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    super::safe_save::write(&dir.join(name), body.as_bytes()).map_err(|e| e.to_string())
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
    let _ = std::fs::remove_file(dir.join(name));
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
        remove(&dir, "room.json");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
