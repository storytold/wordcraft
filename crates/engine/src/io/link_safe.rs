//! Writing into a folder other programs can write too, without following what they put there:
//! names are reached through the open folder, files are made new, and links are refused or
//! deleted. For paths the engine works out itself, never one a command gives.

use std::ffi::{OsStr, OsString};
use std::fs::{self, File};
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

/// A folder held open. What is named through it lands in that folder even if its path is replaced.
/// A path from [`Dir::path`] works only while its `Dir` is held: keep it in a variable.
pub(crate) struct Dir(File);

/// A lock on a file, released when dropped.
pub(crate) struct Lock {
    _file: File,
}

impl Dir {
    /// The folder at `path`, which may be reached through a link.
    pub(crate) fn root(path: &Path) -> io::Result<Self> {
        File::options().read(true).custom_flags(libc::O_DIRECTORY).open(path).map(Self)
    }

    fn open(path: &Path) -> io::Result<Self> {
        File::options().read(true).custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW).open(path).map(Self)
    }

    pub(crate) fn path(&self, name: impl AsRef<Path>) -> PathBuf {
        PathBuf::from(format!("/proc/self/fd/{}", self.0.as_raw_fd())).join(name)
    }

    /// The folder `name` in this one, made if missing. A link there is refused.
    pub(crate) fn child(&self, name: impl AsRef<Path>) -> io::Result<Self> {
        let path = self.path(name);
        match fs::create_dir(&path) {
            Err(e) if e.kind() != io::ErrorKind::AlreadyExists => return Err(e),
            _ => {}
        }
        Self::open(&path)
    }

    /// The device and inode of the folder held, as `stat -c %d:%i` prints them.
    pub(crate) fn identity(&self) -> io::Result<String> {
        self.0.metadata().map(|m| format!("{}:{}", m.dev(), m.ino()))
    }

    /// Serialize migrations on the directory itself until this handle is dropped. This is
    /// independent of the store's lock file, which also guards installs and removals.
    pub(crate) fn lock_directory(&self) -> io::Result<()> {
        self.0.lock()
    }

    /// Wait for the exclusive lock on the file `name`, made if missing. Opening it for writing
    /// fails on a read-only mount.
    pub(crate) fn lock(&self, name: &str) -> io::Result<Lock> {
        let file = File::options().read(true).write(true).create(true).truncate(false).custom_flags(libc::O_NOFOLLOW).open(self.path(name))?;
        file.lock()?;
        Ok(Lock { _file: file })
    }
}

/// Whether anything, a link included, is at `path`.
pub(crate) fn present(path: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

/// Whether a plain file is at `path`.
pub(crate) fn is_file(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.is_file())
}

/// Whether a folder, not a link to one, is at `path`.
pub(crate) fn is_dir(path: &Path) -> io::Result<bool> {
    fs::symlink_metadata(path).map(|m| m.is_dir())
}

/// Delete what is at `path`, if anything. A link is deleted, never followed.
pub(crate) fn discard(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(m) if m.is_dir() => fs::remove_dir_all(path),
        Ok(_) => fs::remove_file(path),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

/// The names in the folder at `path`, sorted; none when there is no folder.
pub(crate) fn names(path: &Path) -> io::Result<Vec<OsString>> {
    let entries = match fs::read_dir(path) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    let mut names = entries.map(|e| e.map(|e| e.file_name())).collect::<io::Result<Vec<_>>>()?;
    names.sort();
    Ok(names)
}

/// An empty file made new at `path`; one already there is left as it is.
pub(crate) fn mark(path: &Path) -> io::Result<()> {
    match File::options().write(true).create_new(true).open(path) {
        Ok(_) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists && fs::symlink_metadata(path)?.is_file() => Ok(()),
        Err(e) => Err(e),
    }
}

/// Copy the file `from` to a new file at `to`.
pub(crate) fn copy_file(from: &Path, to: &Path) -> io::Result<()> {
    let mut from = File::open(from)?;
    let mut to = File::options().write(true).create_new(true).open(to)?;
    io::copy(&mut from, &mut to).map(drop)
}

/// Copy the folder `from` into `to` as `name`. Everything is made new, so nothing already there is
/// written to or followed. Links and special files are left out.
pub(crate) fn copy_dir(from: &Path, to: &Dir, name: &OsStr) -> io::Result<()> {
    fs::create_dir(to.path(name))?;
    let to = Dir::open(&to.path(name))?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        if kind.is_dir() {
            copy_dir(&entry.path(), &to, &entry.file_name())?;
        } else if kind.is_file() {
            copy_file(&entry.path(), &to.path(entry.file_name()))?;
        }
    }
    Ok(())
}

/// Move `from` to `to`, replacing a file or link there.
pub(crate) fn rename(from: &Path, to: &Path) -> io::Result<()> {
    fs::rename(from, to)
}

/// Make the folder `path` and its missing parents.
pub(crate) fn create_dir_all(path: &Path) -> io::Result<()> {
    fs::create_dir_all(path)
}
