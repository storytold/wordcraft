//! The folders automation may read and write (#769).
//!
//! `wordcraft-cli mcp --automation-read-root <dir> --automation-write-root <dir>` confines the
//! files an agent's commands reach. [`AutomationRoots`] holds the two folders. While they are in force, every path a command
//! reads goes through [`check_read`] and every path it writes through [`check_write`]:
//!
//! - The path is made absolute against the working directory, as the file system reads it. Its
//!   links are followed: for a file that doesn't exist yet, the links of its nearest existing
//!   folder, the rest of the path being plain names (`..` below a missing folder is refused, and so
//!   is a link that leads nowhere).
//! - The result must lie inside the root, compared by whole components (`/work2` isn't inside
//!   `/work`), exactly: on Windows what exists is resolved to its real case first.
//! - Writing replaces or removes a directory entry, so for write access the entry itself (its
//!   folder's links followed, its own name as it stands) must lie inside the root as well: a link
//!   outside the root that leads into it is not a way to write outside (#3735).
//! - Read and write access are separate: a root given alone grants only its own kind of access.
//! - The app's settings folders (the stable app's, the Nightly's and their Flatpaks', whichever this is) and the suite's own
//!   (`ArtCraft`, with the launcher's list of apps agents may use) say what agents may do, so a root that contains them
//!   does not open them (#10028). Only the personal templates in them (`Templates`) can be read.
//!
//! Roots are in force on a thread inside [`confine`], and in the whole process after
//! [`confine_process`] (`wordcraft-cli mcp`), except inside [`unconfined`]. Without roots
//! nothing is checked.
//!
//! A path is checked, then opened: a process that can change the folders in between (swapping in
//! a link) can still win that race. The roots keep an agent to the files it was given; they don't
//! guard against other programs on the computer.

use std::cell::RefCell;
use std::ffi::OsString;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, OnceLock};

/// Read access or write access.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    Read,
    Write,
}

/// The folders automation may read and write; a root left out grants no access of its kind.
#[derive(Debug)]
pub struct AutomationRoots {
    read: Option<Root>,
    write: Option<Root>,
    /// Folders no root opens ([`settings_folders`]).
    closed: Vec<PathBuf>,
}

#[derive(Debug)]
struct Root {
    /// The folder made absolute, links followed: what paths are compared with.
    resolved: PathBuf,
    /// The same without Windows' `\\?\` prefix, for people.
    shown: PathBuf,
    /// The folder as the person gave it, made absolute, links and all.
    given: PathBuf,
}

impl Root {
    /// The folder at `path`, which must exist.
    fn open(path: &Path, access: Access) -> Result<Self, String> {
        let kind = match access {
            Access::Read => "read",
            Access::Write => "write",
        };
        let resolved = std::fs::canonicalize(path)
            .and_then(|p| if p.is_dir() { Ok(p) } else { Err(std::io::ErrorKind::NotADirectory.into()) })
            .map_err(|e| format!("cannot open the automation {kind} root `{}`: {e}", path.display()))?;
        Ok(Self { shown: plain(resolved.clone()), resolved, given: std::path::absolute(path).unwrap_or_default() })
    }
}

/// The folders that decide what agents may do: the app's settings folders, those of the profiles and packages this process
/// doesn't use included (the CLI's agent must not let itself into a Nightly window), and the suite's folder (its feature
/// flags, and in `mcp` the apps the launcher lets agents use) with the one `CRAFT_MCP_DIR` puts in the place of `mcp`.
fn settings_folders(env: impl Fn(&str) -> Option<OsString>) -> Vec<PathBuf> {
    let folder = |name: &str| env(name).filter(|v| !v.is_empty()).map(PathBuf::from);
    let bases = if cfg!(target_os = "macos") {
        [folder("HOME").map(|h| h.join("Library/Application Support")), None]
    } else if cfg!(windows) {
        [folder("LOCALAPPDATA"), None]
    } else {
        // Both: in a Flatpak the first is the sandbox's, not the launcher's.
        [folder("XDG_CONFIG_HOME").filter(|dir| dir.is_absolute()), folder("HOME").map(|h| h.join(".config"))]
    };
    let suites: Vec<PathBuf> = bases.into_iter().flatten().map(|b| b.join("ArtCraft")).collect();
    // The launcher's folder by itself as well: where it is a link, the folder it leads to is closed under its own name too.
    let launchers: Vec<PathBuf> = suites.iter().map(|s| s.join("mcp")).chain(folder("CRAFT_MCP_DIR")).collect();
    let settings = wordcraft_control_key::settings_dir().into_iter().chain(wordcraft_control_key::all_settings_dirs(&env));
    settings.chain(suites).chain(launchers).collect()
}

impl AutomationRoots {
    /// The roots `read` and `write`, which must be existing folders; `None` when neither is given
    /// (nothing is confined then).
    pub fn new(read: Option<&Path>, write: Option<&Path>) -> Result<Option<Arc<Self>>, String> {
        Self::with_closed(read, write, settings_folders(|name| std::env::var_os(name)))
    }

    fn with_closed(read: Option<&Path>, write: Option<&Path>, closed: Vec<PathBuf>) -> Result<Option<Arc<Self>>, String> {
        if read.is_none() && write.is_none() {
            return Ok(None);
        }
        let read = read.map(|p| Root::open(p, Access::Read)).transpose()?;
        let write = write.map(|p| Root::open(p, Access::Write)).transpose()?;
        Ok(Some(Arc::new(Self { read, write, closed })))
    }

    /// Roots that grant no access at all: what an agent gets when its folders can't be used, so it
    /// is refused rather than left unconfined.
    pub fn none() -> Arc<Self> {
        Arc::new(Self { read: None, write: None, closed: vec![] })
    }

    /// The read root, absolute with its links followed.
    pub fn read_root(&self) -> Option<&Path> {
        self.read.as_ref().map(|r| r.shown.as_path())
    }

    /// The write root, absolute with its links followed.
    pub fn write_root(&self) -> Option<&Path> {
        self.write.as_ref().map(|r| r.shown.as_path())
    }

    /// May the file or folder at `path` be read (or written)? `Err` says why not.
    pub fn check(&self, path: &str, access: Access) -> Result<(), String> {
        self.check_for(path, access, false)
    }

    /// [`check`](Self::check); with `own_store` also in a folder no root opens ([`check_own_store`]).
    fn check_for(&self, path: &str, access: Access, own_store: bool) -> Result<(), String> {
        let root = match access {
            Access::Read => self.read.as_ref(),
            Access::Write => self.write.as_ref(),
        };
        let Some(Root { resolved: folder, shown, given }) = root else {
            return match access {
                Access::Read => Err(format!("automation filesystem access is not granted: read authority is absent: {path}")),
                Access::Write => Err(format!("automation filesystem access is not granted: write authority is absent: {path}")),
            };
        };
        // Writing replaces or removes the directory entry `path` names (a safe save renames its
        // temporary file over it, a rename removes it): that entry must be inside the root too,
        // not only what a link there leads to (#3735).
        let entry_inside = || match access {
            Access::Read => Ok(true),
            Access::Write => resolve_entry(path).map(|entry| inside(&entry, folder)),
        };
        let target = resolve(path)?;
        if inside(&target, folder) && entry_inside()? {
            if !own_store && self.in_settings(path, &target, folder, given, access) {
                return Err(format!("automation path rejected: WordCraft's settings are not open to agents: {path}"));
            }
            return Ok(());
        }
        let root = shown.display();
        match access {
            Access::Read => Err(format!("automation path rejected: outside the read root {root}: {path}")),
            Access::Write => Err(format!("automation path rejected: outside the write root {root}: {path}")),
        }
    }

    /// Does `path`, which leads to `target`, lie in or go through a folder that the root `root` (`given` by the person as
    /// such) does not open? A root of its own below such a folder is open: the person named it.
    fn in_settings(&self, path: &str, target: &Path, root: &Path, given: &Path, access: Access) -> bool {
        // Resolved now: one may not have existed, or may have become a link, since the roots were made.
        let folders: Vec<PathBuf> = self.closed.iter().map(|c| resolve(&c.to_string_lossy()).unwrap_or_else(|_| c.clone())).collect();
        let is_closed = |place: &Path| {
            folders.iter().any(|closed| inside_any_case(place, closed) && (inside_any_case(closed, root) || !inside_any_case(root, closed)))
        };
        // The personal templates are documents to start from: they are listed and opened, not changed.
        let templates: Vec<PathBuf> = if access == Access::Read { folders.iter().map(|f| f.join("Templates")).collect() } else { vec![] };
        let is_template = |place: &Path| templates.iter().any(|t| inside(place, t));
        if is_closed(target) && !is_template(target) {
            return true;
        }
        // The entry too, and each folder on the way: a link in the settings folder is part of the settings, wherever it
        // leads, and so is what is reached through it. Not the way to the root itself, which the person gave.
        let absolute = std::path::absolute(path).unwrap_or_default();
        absolute.ancestors().filter(|at| !given.starts_with(at)).any(|at| {
            let Ok(place) = resolve_entry(&at.to_string_lossy()) else { return false };
            let to_templates = at != absolute && templates.iter().any(|t| inside(t, &place));
            is_closed(&place) && !is_template(&place) && !to_templates
        })
    }
}

/// Where the roots are in force on a thread ([`confine`], [`unconfined`]).
#[derive(Clone, Debug)]
enum Scope {
    Confined(Arc<AutomationRoots>),
    Unconfined,
}

thread_local! {
    /// This thread's scope; `None`: the process's roots ([`confine_process`]).
    static SCOPE: RefCell<Option<Scope>> = const { RefCell::new(None) };
}

/// The roots in force in every thread outside [`confine`] and [`unconfined`].
static PROCESS: OnceLock<Arc<AutomationRoots>> = OnceLock::new();

/// Put `roots` in force in the whole process, for good. `false` when roots were in force already
/// (they stay as they were).
pub fn confine_process(roots: Arc<AutomationRoots>) -> bool {
    PROCESS.set(roots).is_ok()
}

/// Puts the scope it replaced back when dropped (also when `f` panics).
struct Restore(Option<Scope>);

impl Drop for Restore {
    fn drop(&mut self) {
        let previous = self.0.take();
        SCOPE.with(|s| *s.borrow_mut() = previous);
    }
}

fn with_scope<T>(scope: Option<Scope>, f: impl FnOnce() -> T) -> T {
    let _restore = Restore(SCOPE.with(|s| s.replace(scope)));
    f()
}

/// Run `f` with `roots` in force on this thread (`None`: as things stand).
pub fn confine<T>(roots: Option<&Arc<AutomationRoots>>, f: impl FnOnce() -> T) -> T {
    match roots {
        Some(r) => with_scope(Some(Scope::Confined(r.clone())), f),
        None => f(),
    }
}

/// Run `f` with no roots in force on this thread: what the person at the keyboard does, and the
/// app's own folders.
pub fn unconfined<T>(f: impl FnOnce() -> T) -> T {
    with_scope(Some(Scope::Unconfined), f)
}

/// The roots in force on this thread, if any.
pub fn current() -> Option<Arc<AutomationRoots>> {
    match SCOPE.with(|s| s.borrow().clone()) {
        Some(Scope::Confined(r)) => Some(r),
        Some(Scope::Unconfined) => None,
        None => PROCESS.get().cloned(),
    }
}

/// `path` without Windows' `\\?\` prefix (which `canonicalize` adds), for people to read.
fn plain(path: PathBuf) -> PathBuf {
    if !cfg!(windows) {
        return path;
    }
    let text = path.to_string_lossy();
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        return PathBuf::from(format!(r"\\{rest}"));
    }
    match text.strip_prefix(r"\\?\") {
        Some(rest) => PathBuf::from(rest),
        None => path,
    }
}

/// May `path` be read here? Always, without roots in force.
pub fn check_read(path: &str) -> Result<(), String> {
    current().map_or(Ok(()), |r| r.check(path, Access::Read))
}

/// May `path` be written here? Always, without roots in force.
pub fn check_write(path: &str) -> Result<(), String> {
    current().map_or(Ok(()), |r| r.check(path, Access::Write))
}

/// May a command change the app's own store at `path`, its font folder or default custom dictionary? It must lie inside
/// the roots as any file, but may lie in the settings folder (#10028): the app picks the place and writes the file, and
/// an agent gives a font or a word, never a path. A path an agent names goes through [`check_write`].
pub(crate) fn check_own_store(path: &str, access: Access) -> Result<(), String> {
    current().map_or(Ok(()), |r| r.check_for(path, access, true))
}

/// `path` made absolute with its links followed; for a path that doesn't exist (yet), its nearest
/// existing folder's links followed and the rest appended.
fn resolve(path: &str) -> Result<PathBuf, String> {
    if path.is_empty() {
        return Err("automation path rejected: path is empty".into());
    }
    // Checked as given: making `…\NUL` absolute gives the device path `\\.\NUL` on Windows.
    if cfg!(windows) && Path::new(path).components().any(|c| matches!(c, Component::Normal(n) if is_device_name(&n.to_string_lossy()))) {
        return Err(format!("automation path rejected: reserved device names are not allowed: {path}"));
    }
    let absolute = std::path::absolute(path).map_err(|e| format!("automation path rejected: cannot resolve {path}: {e}"))?;
    resolve_absolute(path, &absolute)
}

/// Whether `canon` (`after`) is the filesystem entry `entry` (`before`). On Windows, `entry` is
/// opened as it stands now, a link there itself, as `before` has no identity there.
fn same_entry(entry: &Path, before: &std::fs::Metadata, canon: &Path, after: &std::fs::Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let _ = (entry, canon);
        (before.dev(), before.ino()) == (after.dev(), after.ino())
    }
    #[cfg(windows)]
    {
        let _ = (before, after);
        windows_identity(entry).is_some_and(|id| windows_identity(canon) == Some(id))
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (entry, before, canon, after);
        true
    }
}

/// The volume serial number and file index of the entry `path` names, a link there itself.
#[cfg(windows)]
fn windows_identity(path: &Path) -> Option<(u64, u64)> {
    use std::os::windows::fs::OpenOptionsExt;
    // No data access; FILE_FLAG_BACKUP_SEMANTICS opens a folder, FILE_FLAG_OPEN_REPARSE_POINT a link.
    let file = std::fs::OpenOptions::new().access_mode(0).custom_flags(0x0200_0000 | 0x0020_0000).open(path).ok()?;
    let info = winapi_util::file::information(winapi_util::HandleRef::from_file(&file)).ok()?;
    Some((info.volume_serial_number(), info.file_index()))
}

/// The file system's identity for the file `path` leads to (links followed): its device and inode
/// on Unix, its volume serial number and file index on Windows. Two paths with the same identity
/// name one file, whatever their spelling (case, `.` and `..`, links, Windows' short names).
/// Reading it needs no access to the file's contents.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn file_identity(path: &Path) -> std::io::Result<(u64, u64)> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        std::fs::metadata(path).map(|m| (m.dev(), m.ino()))
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // No data access; FILE_FLAG_BACKUP_SEMANTICS opens a folder too. Links are followed.
        let file = std::fs::OpenOptions::new().access_mode(0).custom_flags(0x0200_0000).open(path)?;
        let info = winapi_util::file::information(winapi_util::HandleRef::from_file(&file))?;
        Ok((info.volume_serial_number(), info.file_index()))
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = path;
        Err(std::io::Error::new(std::io::ErrorKind::Unsupported, "file identity isn't available on this system"))
    }
}

/// Only accept `canonicalize` (for on-disk case/normalization) when `canon` stays in
/// `resolved_folder` and refers to the same entry (#9292, #9368, #9396). On Unix and Windows, file
/// identity (`(dev, ino)`, or volume serial number and file index) covers case folding, Unicode
/// normalization and Windows' short names (#9677, #9398); elsewhere, compare Unicode-lowercased
/// names.
fn accept_canonical_entry(resolved_folder: &Path, name: &std::ffi::OsStr, entry_meta: &std::fs::Metadata, canon: &Path) -> bool {
    accept_canonical_entry_with(resolved_folder, name, entry_meta, canon, cfg!(any(unix, windows)))
}

fn accept_canonical_entry_with(resolved_folder: &Path, name: &std::ffi::OsStr, entry_meta: &std::fs::Metadata, canon: &Path, identity: bool) -> bool {
    let name_ok = identity || canon.file_name().is_some_and(|c| c.to_string_lossy().to_lowercase() == name.to_string_lossy().to_lowercase());
    canon.parent() == Some(resolved_folder)
        && name_ok
        && std::fs::symlink_metadata(canon)
            .is_ok_and(|canon_meta| !canon_meta.file_type().is_symlink() && same_entry(&resolved_folder.join(name), entry_meta, canon, &canon_meta))
}

/// The directory entry `path` names: its folder resolved as [`resolve`] resolves it, then its own
/// name as given, so a link there is the entry itself, not what it leads to. That entry is what
/// replacing or removing the file changes. What exists and isn't a link gets its real case, which
/// is how the root is spelled when another spelling of the root is named.
fn resolve_entry(path: &str) -> Result<PathBuf, String> {
    resolve_entry_with(path, |p| std::fs::canonicalize(p))
}

fn resolve_entry_with(path: &str, canonicalize: impl FnOnce(&Path) -> std::io::Result<PathBuf>) -> Result<PathBuf, String> {
    let absolute = std::path::absolute(path).map_err(|e| format!("automation path rejected: cannot resolve {path}: {e}"))?;
    let (Some(folder), Some(name)) = (absolute.parent(), absolute.file_name()) else {
        return Err(format!("automation path rejected: not a file name: {path}"));
    };
    let resolved_folder = resolve_absolute(path, folder)?;
    let entry = resolved_folder.join(name);
    if let Ok(entry_meta) = std::fs::symlink_metadata(&entry)
        && !entry_meta.file_type().is_symlink()
        && let Ok(canon) = canonicalize(&entry)
        && accept_canonical_entry(resolved_folder.as_path(), name, &entry_meta, &canon)
    {
        return Ok(canon);
    }
    Ok(entry)
}

/// [`resolve`] for `absolute`, `path` made absolute (`path` as given, for messages).
fn resolve_absolute(path: &str, absolute: &Path) -> Result<PathBuf, String> {
    // The names below the nearest existing folder, last first.
    let mut missing: Vec<OsString> = vec![];
    let mut at = absolute;
    loop {
        match std::fs::canonicalize(at) {
            Ok(mut found) => {
                found.extend(missing.iter().rev());
                return Ok(found);
            }
            Err(e) => match std::fs::symlink_metadata(at) {
                Ok(m) if m.file_type().is_symlink() => return Err(format!("automation path rejected: a link that leads nowhere: {path}")),
                // There, yet its real path can't be had (no permission): nothing to compare.
                Ok(_) => return Err(format!("automation path rejected: cannot resolve {path}: {e}")),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(format!("automation path rejected: cannot resolve {path}: {e}")),
            },
        }
        let parent = at.parent();
        match (at.components().next_back(), parent) {
            (Some(Component::Normal(name)), Some(parent)) => {
                missing.push(name.to_os_string());
                at = parent;
            }
            (Some(Component::ParentDir), _) => {
                return Err(format!("automation path rejected: parent traversal below a folder that doesn't exist: {path}"));
            }
            // Down to the root (or drive) and it doesn't exist either.
            _ => {
                let e = std::io::Error::from(std::io::ErrorKind::NotFound);
                return Err(format!("automation path rejected: cannot resolve {path}: {e}"));
            }
        }
    }
}

/// Is `path` (resolved) `root` or inside it, component by component? Exactly, on Windows too: what
/// exists has its real case from [`resolve`], and a folder that doesn't exist yet may be a different
/// one from the root where a parent folder is case sensitive.
fn inside(path: &Path, root: &Path) -> bool {
    let mut path = path.components();
    root.components().all(|r| path.next() == Some(r))
}

/// [`inside`] with names compared in any case, to refuse: a folder that doesn't exist yet has no real case to go by, and on
/// Windows and macOS `wordcraft` made now is what the app opens as `WordCraft` later.
fn inside_any_case(path: &Path, root: &Path) -> bool {
    let folded = |p: &Path| PathBuf::from(p.to_string_lossy().to_lowercase());
    inside(&folded(path), &folded(root))
}

/// A Windows device name (`CON`, `NUL`, `COM1`, `COM¹`… also with an extension or a colon), which names no file.
fn is_device_name(component: &str) -> bool {
    let stem = component.split(['.', ':']).next().unwrap_or(component).trim_end_matches(' ').to_ascii_uppercase();
    let numbered =
        |prefix: &str| stem.strip_prefix(prefix).is_some_and(|n| matches!(n, "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"));
    matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CLOCK$" | "CONIN$" | "CONOUT$") || numbered("COM") || numbered("LPT")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fresh folder holding `in` (read root), `out` (write root) and `outside`.
    fn folders(name: &str) -> (PathBuf, Arc<AutomationRoots>) {
        let base = std::env::temp_dir().join(format!("wc-file-access-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        for d in ["in/sub", "out", "outside", "in2"] {
            std::fs::create_dir_all(base.join(d)).unwrap();
        }
        std::fs::write(base.join("in/a.docx"), "x").unwrap();
        std::fs::write(base.join("outside/secret.docx"), "x").unwrap();
        let roots = AutomationRoots::new(Some(&base.join("in")), Some(&base.join("out"))).unwrap().unwrap();
        (base, roots)
    }

    fn s(p: PathBuf) -> String {
        p.to_string_lossy().into_owned()
    }

    #[test]
    fn paths_inside_the_roots_pass_and_others_dont() {
        let (base, roots) = folders("inside");
        assert_eq!(roots.check(&s(base.join("in/a.docx")), Access::Read), Ok(()));
        assert_eq!(roots.check(&s(base.join("in")), Access::Read), Ok(()), "the root itself");
        assert_eq!(roots.check(&s(base.join("in/sub/new.docx")), Access::Read), Ok(()), "missing files are checked by their folder");
        assert_eq!(roots.check(&s(base.join("out/new/deeper/x.png")), Access::Write), Ok(()), "and by their nearest folder");
        let e = roots.check(&s(base.join("outside/secret.docx")), Access::Read).unwrap_err();
        assert!(e.starts_with("automation path rejected: outside the read root"), "{e}");
        // Read and write access are separate.
        let e = roots.check(&s(base.join("in/a.docx")), Access::Write).unwrap_err();
        assert!(e.contains("outside the write root"), "{e}");
        assert!(roots.check(&s(base.join("out/x.png")), Access::Read).unwrap_err().contains("outside the read root"));
        let _ = std::fs::remove_dir_all(base);
    }

    /// A root that contains the settings (a home folder) opens neither them nor the launcher's list (#10028).
    #[test]
    fn a_root_around_the_settings_does_not_open_them() {
        let (base, _) = folders("settings");
        let (settings, suite) = (base.join("WordCraft"), base.join("ArtCraft"));
        std::fs::create_dir_all(settings.join("agents")).unwrap();
        std::fs::write(settings.join("config.toml"), "x").unwrap();
        // The launcher's folder doesn't exist yet: an agent can't make it either.
        let closed = vec![settings.clone(), suite.clone()];
        let roots = |root: &Path| AutomationRoots::with_closed(Some(root), Some(root), closed.clone()).unwrap().unwrap();
        let home = roots(&base);
        let up = base.join("in").join("..").join("WordCraft").join("config.toml");
        for path in [
            settings.join("config.toml"),
            settings.join("new.docx"),
            settings.clone(),
            up,
            suite.join("mcp/apps.json"),
            base.join("artcraft/mcp/apps.json"),
        ] {
            for access in [Access::Read, Access::Write] {
                let e = home.check(&s(path.clone()), access).unwrap_err();
                assert!(e.contains("settings are not open to agents") && e.ends_with(&s(path.clone())), "{access:?}: {e}");
            }
        }
        for path in [base.join("in/a.docx"), base.join("WordCraft notes.docx"), base.join("ArtCraft2/x.docx")] {
            assert_eq!(home.check(&s(path), Access::Write), Ok(()), "the rest of the root is open");
        }
        assert!(roots(&settings).check(&s(settings.join("config.toml")), Access::Write).is_err(), "nor does the settings folder as the root");
        assert_eq!(roots(&settings.join("agents")).check(&s(settings.join("agents/a.docx")), Access::Write), Ok(()), "a root below it is open");
        #[cfg(unix)]
        {
            // Into the settings through a link, and a settings file that is itself a link out of them.
            std::os::unix::fs::symlink(&settings, base.join("in/way")).unwrap();
            std::os::unix::fs::symlink(base.join("in/a.docx"), settings.join("linked.toml")).unwrap();
            assert!(home.check(&s(base.join("in/way/config.toml")), Access::Write).is_err());
            assert!(home.check(&s(settings.join("linked.toml")), Access::Write).is_err());
            // A folder in the settings that is a link: neither through it, nor, for the launcher's, where it leads.
            std::fs::create_dir_all(base.join("launcher")).unwrap();
            std::fs::create_dir_all(&suite).unwrap();
            for link in [suite.join("mcp"), settings.join("more")] {
                std::os::unix::fs::symlink(base.join("launcher"), &link).unwrap();
                for access in [Access::Read, Access::Write] {
                    assert!(home.check(&s(link.join("apps.json")), access).is_err(), "{access:?} {link:?}");
                }
            }
            let named = AutomationRoots::with_closed(Some(&base), Some(&base), vec![suite.clone(), suite.join("mcp")]).unwrap().unwrap();
            assert!(named.check(&s(base.join("launcher/apps.json")), Access::Write).is_err());
            assert_eq!(roots(&base.join("launcher")).check(&s(base.join("launcher/a.docx")), Access::Write), Ok(()), "a root of its own is open");
            // A root given through the link, below the launcher's folder: open by both its names, and nothing beside it.
            std::fs::create_dir_all(base.join("launcher/sub")).unwrap();
            let sub = suite.join("mcp/sub");
            let below = AutomationRoots::with_closed(Some(&sub), Some(&sub), vec![suite.clone(), suite.join("mcp")]).unwrap().unwrap();
            for path in [sub.join("a.docx"), base.join("launcher/sub/a.docx")] {
                assert_eq!(below.check(&s(path), Access::Write), Ok(()));
            }
            assert!(below.check(&s(suite.join("mcp/apps.json")), Access::Write).is_err());
        }
        let _ = std::fs::remove_dir_all(base);
    }

    /// The personal templates in the settings folder are listed and opened with a root around it, not changed (#10028).
    #[test]
    fn the_personal_templates_in_the_settings_can_be_read() {
        let (base, _) = folders("templates");
        let settings = base.join("WordCraft");
        let templates = settings.join("Templates");
        std::fs::create_dir_all(templates.join("Letters")).unwrap();
        std::fs::write(settings.join("config.toml"), "x").unwrap();
        for file in ["Memo.dotx", "Letters/Thanks.dotx"] {
            std::fs::write(templates.join(file), "x").unwrap();
        }
        let roots = AutomationRoots::with_closed(Some(&base), Some(&base), vec![settings.clone()]).unwrap();
        confine(roots.as_ref(), || {
            let listed = crate::cmd::user_templates::list_templates(&s(templates.clone())).unwrap();
            assert_eq!(listed.templates.len(), 2, "{listed:?}");
            for t in &listed.templates {
                assert_eq!(check_read(&t.path), Ok(()));
                assert!(check_write(&t.path).is_err());
            }
            assert!(check_read(&s(settings.clone())).is_err());
            assert!(check_read(&s(templates.join("..").join("config.toml"))).is_err());
            #[cfg(unix)]
            {
                std::os::unix::fs::symlink(settings.join("config.toml"), templates.join("Way.dotx")).unwrap();
                assert!(check_read(&s(templates.join("Way.dotx"))).is_err(), "a link there back into the settings");
            }
        });
        let _ = std::fs::remove_dir_all(base);
    }

    /// The settings folder given as the root in another case is still the settings folder.
    #[test]
    fn a_root_that_is_the_settings_in_another_case_does_not_open_them() {
        let (base, _) = folders("root-case");
        let root = base.join("wordcraft");
        std::fs::create_dir_all(&root).unwrap();
        let roots = AutomationRoots::with_closed(Some(&root), Some(&root), vec![base.join("WordCraft")]).unwrap().unwrap();
        assert!(roots.check(&s(root.join("config.toml")), Access::Write).is_err());
        let _ = std::fs::remove_dir_all(base);
    }

    /// The app's own stores in the settings folder still take a font and a word inside the root, and nothing else does.
    #[test]
    fn the_apps_own_stores_in_the_settings_take_a_commands_change() {
        let _guard = crate::custom_dict::DICT_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let (base, _) = folders("stores");
        let settings = base.join("WordCraft");
        std::fs::create_dir_all(settings.join("fonts")).unwrap();
        std::fs::write(settings.join("config.toml"), "mine").unwrap();
        let roots = |root: &Path| AutomationRoots::with_closed(Some(root), Some(root), vec![settings.clone()]).unwrap();
        let fonts = s(settings.join("fonts"));
        confine(roots(&base).as_ref(), || {
            assert_eq!(check_own_store(&fonts, Access::Write), Ok(()));
            assert!(check_write(&fonts).is_err(), "a path an agent names is refused there");
        });
        confine(roots(&base.join("in")).as_ref(), || assert!(check_own_store(&fonts, Access::Write).is_err(), "outside the root"));

        let word = |dictionary: &str, default: &str| {
            let mut session = crate::Session::new(wordcraft_doc::Document::new());
            session.user_dict_path = Some(settings.join(dictionary));
            session.default_user_dict_path = Some(settings.join(default));
            confine(roots(&base).as_ref(), || session.run("review.addToDictionary", &serde_json::json!({"word": "zxqownstore"}))).unwrap();
            std::fs::read_to_string(settings.join(dictionary)).unwrap_or_default()
        };
        assert!(word("custom-dictionary.txt", "custom-dictionary.txt").contains("zxqownstore"));
        assert_eq!(word("config.toml", "custom-dictionary.txt"), "mine", "a dictionary that is not the app's own is refused there");
        wordcraft_proof::remove_word("zxqownstore");
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn the_settings_folders_are_the_apps_and_the_suites() {
        let env = |name: &str| match name {
            "HOME" | "APPDATA" | "LOCALAPPDATA" => Some(OsString::from("/home/a")),
            "CRAFT_MCP_DIR" => Some("/launcher".into()),
            _ => None,
        };
        let found = settings_folders(env);
        assert!(found.contains(&PathBuf::from("/launcher")), "{found:?}");
        assert!(found.iter().any(|f| f.starts_with("/home/a") && f.ends_with("ArtCraft")), "{found:?}");
        let found_default = settings_folders(|name| if name == "CRAFT_MCP_DIR" { None } else { env(name) });
        assert!(found_default.iter().any(|f| f.starts_with("/home/a") && f.ends_with("ArtCraft/mcp")), "{found_default:?}");
        // A relative folder there is ignored, as the launcher ignores it.
        let relative = |name: &str| if name == "XDG_CONFIG_HOME" { Some("cfg".into()) } else { env(name) };
        assert_eq!(settings_folders(relative), found);
        assert!(wordcraft_control_key::settings_dir().is_none_or(|d| found.contains(&d)));
        // Those of the profiles and packages this process doesn't use too.
        let nightly = if cfg!(windows) { "ArtCraft/Nightly/wordcraft" } else { "ai.storyteller.wordcraft.nightly" };
        assert!(found.iter().any(|f| f.starts_with("/home/a") && f.ends_with(nightly)), "{found:?}");
        let stable = if cfg!(any(windows, target_os = "macos")) { "WordCraft" } else { ".config/wordcraft" };
        assert!(found.iter().any(|f| f.starts_with("/home/a") && f.ends_with(stable)), "{found:?}");
        if cfg!(all(unix, not(target_os = "macos"))) {
            assert!(found.contains(&PathBuf::from("/home/a/.var/app/ai.storyteller.wordcraft")), "{found:?}");
        }
    }

    #[test]
    fn a_sibling_with_the_same_prefix_is_outside() {
        let (base, roots) = folders("prefix");
        std::fs::write(base.join("in2/b.docx"), "x").unwrap();
        assert!(roots.check(&s(base.join("in2/b.docx")), Access::Read).is_err(), "in2 is not inside in");
        assert!(roots.check(&format!("{}2/c.docx", s(base.join("in"))), Access::Read).is_err());
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn parent_traversal_is_resolved_or_refused() {
        let (base, roots) = folders("dotdot");
        let sep = std::path::MAIN_SEPARATOR;
        let up = format!("{}{sep}..{sep}outside{sep}secret.docx", s(base.join("in")));
        assert!(roots.check(&up, Access::Read).unwrap_err().contains("outside the read root"), "`..` out of the root");
        let back = format!("{}{sep}..{sep}a.docx", s(base.join("in/sub")));
        assert_eq!(roots.check(&back, Access::Read), Ok(()), "`..` that stays inside");
        let missing = format!("{}{sep}nope{sep}..{sep}..{sep}outside{sep}x.docx", s(base.join("out")));
        let e = roots.check(&missing, Access::Write).unwrap_err();
        // Windows resolves `..` by name first (so does opening the file there): then it's outside.
        assert!(e.contains("parent traversal below a folder that doesn't exist") || e.contains("outside the write root"), "{e}");
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn relative_paths_resolve_against_the_working_directory() {
        let (base, roots) = folders("relative");
        // The tests' working directory is the crate's folder: not inside the roots.
        assert!(roots.check("a.docx", Access::Read).unwrap_err().contains("outside the read root"));
        assert!(roots.check("", Access::Read).unwrap_err().contains("path is empty"));
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn a_missing_root_is_an_error_and_none_is_no_confinement() {
        let (base, _) = folders("missing");
        let e = AutomationRoots::new(Some(&base.join("nope")), None).unwrap_err();
        assert!(e.starts_with("cannot open the automation read root"), "{e}");
        let e = AutomationRoots::new(None, Some(&base.join("in/a.docx"))).unwrap_err();
        assert!(
            e.starts_with("cannot open the automation write root")
                && e.ends_with(&std::io::Error::from(std::io::ErrorKind::NotADirectory).to_string()),
            "{e}"
        );
        assert!(AutomationRoots::new(Some(Path::new("")), None).unwrap_err().starts_with("cannot open the automation read root ``"));
        assert!(AutomationRoots::new(None, None).unwrap().is_none());
        // One root alone grants only its own access.
        let read_only = AutomationRoots::new(Some(&base.join("in")), None).unwrap().unwrap();
        let e = read_only.check(&s(base.join("in/x.docx")), Access::Write).unwrap_err();
        assert!(e.contains("write authority is absent"), "{e}");
        let _ = std::fs::remove_dir_all(base);
    }

    /// A root and a path reached through links are compared after the links are followed.
    #[test]
    fn links_are_followed_before_comparing() {
        let (base, roots) = folders("links");
        #[cfg(unix)]
        let made = |target: &Path, link: &Path| std::os::unix::fs::symlink(target, link).is_ok();
        #[cfg(windows)]
        let made = |target: &Path, link: &Path| {
            let made =
                if target.is_dir() { std::os::windows::fs::symlink_dir(target, link) } else { std::os::windows::fs::symlink_file(target, link) };
            made.is_ok()
        };
        #[cfg(not(any(unix, windows)))]
        let made = |_: &Path, _: &Path| false;
        // Windows needs Developer Mode or elevation to make links: nothing to test without them.
        if !made(&base.join("outside/secret.docx"), &base.join("in/leak.docx")) {
            eprintln!("skipped: symbolic links can't be made here");
            let _ = std::fs::remove_dir_all(base);
            return;
        }
        assert!(roots.check(&s(base.join("in/leak.docx")), Access::Read).unwrap_err().contains("outside the read root"), "a file link out");
        assert!(made(&base.join("outside"), &base.join("out/away")));
        let e = roots.check(&s(base.join("out/away/new.png")), Access::Write).unwrap_err();
        assert!(e.contains("outside the write root"), "a folder link out: {e}");
        assert!(made(&base.join("outside/gone.docx"), &base.join("out/dangling.png")));
        let e = roots.check(&s(base.join("out/dangling.png")), Access::Write).unwrap_err();
        assert!(e.contains("a link that leads nowhere"), "writing would create the file outside: {e}");
        // A link to a folder inside the root stays inside.
        assert!(made(&base.join("in/sub"), &base.join("in/alias")));
        assert_eq!(roots.check(&s(base.join("in/alias/x.docx")), Access::Read), Ok(()));
        // A link outside the write root that leads into it: writing would replace the link,
        // outside (#3735). One inside that leads to a file inside is fine.
        std::fs::write(base.join("out/doc.docx"), "x").unwrap();
        assert!(made(&base.join("out/doc.docx"), &base.join("outside/alias.docx")));
        let e = roots.check(&s(base.join("outside/alias.docx")), Access::Write).unwrap_err();
        assert!(e.contains("outside the write root"), "the link itself is outside: {e}");
        assert!(made(&base.join("out/doc.docx"), &base.join("out/alias.docx")));
        assert_eq!(roots.check(&s(base.join("out/alias.docx")), Access::Write), Ok(()));
        // A folder link outside that leads into the root: the entry is inside, as the system opens it.
        assert!(made(&base.join("out"), &base.join("outside/to-out")));
        assert_eq!(roots.check(&s(base.join("outside/to-out/new.docx")), Access::Write), Ok(()));
        // A root given through a link is the folder it leads to.
        assert!(made(&base.join("in"), &base.join("in-link")));
        let linked = AutomationRoots::new(Some(&base.join("in-link")), None).unwrap().unwrap();
        assert_eq!(linked.check(&s(base.join("in/a.docx")), Access::Read), Ok(()));
        let _ = std::fs::remove_dir_all(base);
    }

    /// A name that differs in case is another name until the file system says otherwise.
    #[test]
    fn names_are_compared_exactly() {
        let root = Path::new("/work/In");
        assert!(inside(Path::new("/work/In/new/a.docx"), root));
        assert!(!inside(Path::new("/work/IN/a.docx"), root));
        assert!(!inside(Path::new("/WORK/In/a.docx"), root));
        assert!(!inside(Path::new("/work/in\u{212A}/a.docx"), Path::new("/work/ink")), "the Kelvin sign folds to k");
        if cfg!(windows) {
            let root = Path::new(r"C:\work\In");
            assert!(inside(Path::new(r"c:\work\In\a.docx"), root), "a drive letter is one drive in either case");
            assert!(!inside(Path::new(r"C:\work\IN\a.docx"), root));
        }
    }

    /// In a case-sensitive folder, `IN` beside the root `in` is another folder, there or not yet.
    #[cfg(windows)]
    #[test]
    fn a_case_sensitive_folder_keeps_a_differently_cased_name_out() {
        let base = std::env::temp_dir().join(format!("wc-file-access-case-sensitive-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        let set = std::process::Command::new("fsutil").args(["file", "setCaseSensitiveInfo"]).arg(&base).arg("enable").output();
        if !set.as_ref().is_ok_and(|o| o.status.success()) {
            let _ = std::fs::remove_dir_all(&base);
            if std::env::var_os("CI").is_some() {
                panic!("a case-sensitive folder could not be created in CI: {set:?}");
            }
            eprintln!("skipped: a case-sensitive folder can't be made here: {set:?}");
            return;
        }
        std::fs::create_dir(base.join("in")).unwrap();
        let roots = AutomationRoots::new(Some(&base.join("in")), Some(&base.join("in"))).unwrap().unwrap();
        assert_eq!(roots.check(&s(base.join("in/new.docx")), Access::Write), Ok(()));
        let e = roots.check(&s(base.join("IN/new.docx")), Access::Write).unwrap_err();
        assert!(e.contains("outside the write root"), "{e}");
        std::fs::create_dir(base.join("IN")).unwrap();
        std::fs::write(base.join("IN/secret.docx"), "x").unwrap();
        let e = roots.check(&s(base.join("IN/secret.docx")), Access::Read).unwrap_err();
        assert!(e.contains("outside the read root"), "{e}");
        let _ = std::fs::remove_dir_all(base);
    }

    /// On Windows a path finds its real case on disk, and device names are refused.
    #[cfg(windows)]
    #[test]
    fn windows_finds_the_real_case_and_refuses_devices() {
        let (base, roots) = folders("case");
        let upper = s(base.join("IN/A.SVG"));
        assert_eq!(roots.check(&upper, Access::Read), Ok(()), "{upper}");
        assert_eq!(roots.check(&s(base.join("In/Sub/New.docx")), Access::Read), Ok(()));
        assert_eq!(roots.check(&s(base.join("OUT/New.docx")), Access::Write), Ok(()));
        assert_eq!(roots.check(&s(base.join("OUT")), Access::Write), Ok(()), "the root itself, in another spelling");
        let e = roots.check(&s(base.join("out/NUL")), Access::Write).unwrap_err();
        assert!(e.contains("reserved device names"), "{e}");
        assert!(roots.check(&s(base.join("out/com1.txt")), Access::Write).is_err());
        let e = roots.check(&s(base.join("out/COM¹.txt")), Access::Write).unwrap_err();
        assert!(e.contains("reserved device names"), "{e}");
        assert_eq!(roots.check(&s(base.join("out/console.txt")), Access::Write), Ok(()));
        let _ = std::fs::remove_dir_all(base);
    }

    /// If a symlink is swapped in between `symlink_metadata` and `canonicalize`, `resolve_entry`
    /// ignores any canonical path that leaves the entry's folder or, off Unix, changes its name (#9292, #9397, #9368).
    #[test]
    fn canonicalize_leaving_the_folder_is_not_accepted_by_resolve_entry() {
        let (base, roots) = folders("canonicalize-race");
        let outside_file = base.join("outside/Doc.txt");
        std::fs::write(&outside_file, "x").unwrap();
        let canon_outside = std::fs::canonicalize(base.join("outside")).unwrap();
        let canon_out = std::fs::canonicalize(base.join("out")).unwrap();

        let outside_str = s(outside_file);
        // Simulate canonicalize following a newly swapped symlink into `out/`: create `out/Doc.txt` so
        // `symlink_metadata(canon)` succeeds and only the folder/identity checks can reject it (#9726).
        let swapped_into_out = canon_out.join("Doc.txt");
        std::fs::write(&swapped_into_out, "y").unwrap();
        let resolved = super::resolve_entry_with(&outside_str, |_| Ok(swapped_into_out.clone())).unwrap();
        assert_eq!(resolved, canon_outside.join("Doc.txt"));
        assert!(!super::inside(&resolved, &canon_out));
        assert!(roots.check(&outside_str, Access::Write).is_err());

        // Same folder, same file identity: `resolve_entry` accepts the canonical path.
        let same_entry = canon_outside.join("Doc.txt");
        let resolved_same = super::resolve_entry_with(&outside_str, |_| Ok(same_entry.clone())).unwrap();
        assert_eq!(resolved_same, same_entry);
        let _ = std::fs::remove_dir_all(base);
    }

    /// #9368: on Unix, `accept_canonical_entry` accepts non-ASCII case and NFC/NFD differences
    /// when `canon` is the same filesystem entry (`(dev, ino)`).
    #[cfg(unix)]
    #[test]
    fn accept_canonical_entry_allows_non_ascii_and_unicode_normalization_for_same_entry() {
        let (base, _roots) = folders("unicode-case");
        let dir = base.join("über");
        std::fs::create_dir(&dir).unwrap();
        let entry_meta = std::fs::symlink_metadata(&dir).unwrap();
        let resolved_folder = std::fs::canonicalize(&base).unwrap();
        let canon = std::fs::canonicalize(&dir).unwrap();
        assert!(accept_canonical_entry(&resolved_folder, std::ffi::OsStr::new("ÜBER"), &entry_meta, &canon));
        assert!(accept_canonical_entry(&resolved_folder, std::ffi::OsStr::new("u\u{0308}ber"), &entry_meta, &canon));
        let _ = std::fs::remove_dir_all(base);
    }

    /// #9368 / #9776: the name branch of `accept_canonical_entry` accepts Unicode-lowercased
    /// names (`ÜBER` vs `über`) and refuses a different name on all platforms.
    #[test]
    fn non_unix_accept_canonical_entry_checks_unicode_lowercase_name() {
        let (base, _roots) = folders("non-unix-unicode-case");
        let dir = base.join("über");
        std::fs::create_dir(&dir).unwrap();
        let entry_meta = std::fs::symlink_metadata(&dir).unwrap();
        let resolved_folder = std::fs::canonicalize(&base).unwrap();
        let canon = std::fs::canonicalize(&dir).unwrap();
        assert!(super::accept_canonical_entry_with(&resolved_folder, std::ffi::OsStr::new("ÜBER"), &entry_meta, &canon, false));
        assert!(!super::accept_canonical_entry_with(&resolved_folder, std::ffi::OsStr::new("other"), &entry_meta, &canon, false));
        let _ = std::fs::remove_dir_all(base);
    }

    /// Swapping an entry for a symlink between `symlink_metadata` and `canonicalize` must
    /// not be accepted as the write root, even when the names differ only in case (#9396).
    #[cfg(unix)]
    #[test]
    fn a_swapped_case_variant_symlink_is_not_accepted_as_canonical_entry() {
        let (base, _roots) = folders("case-swap");
        let sibling = base.join("OUT");
        let target = base.join("out");
        let entry_meta = match std::fs::create_dir(&sibling) {
            Ok(()) => {
                let meta = std::fs::symlink_metadata(&sibling).unwrap();
                std::fs::remove_dir(&sibling).unwrap();
                std::os::unix::fs::symlink(&target, &sibling).unwrap();
                meta
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                // On case-insensitive volumes OUT already names out. Keep its old
                // identity alive while replacing it, so the inode cannot be reused.
                let meta = std::fs::symlink_metadata(&sibling).unwrap();
                std::fs::rename(&target, base.join("parked")).unwrap();
                std::fs::create_dir(&target).unwrap();
                meta
            }
            Err(e) => panic!("cannot create the case-variant directory: {e}"),
        };
        let resolved_folder = std::fs::canonicalize(&base).unwrap();
        let canon = std::fs::canonicalize(&sibling).unwrap();
        assert!(
            !accept_canonical_entry(&resolved_folder, std::ffi::OsStr::new("OUT"), &entry_meta, &canon),
            "the canonical entry has a different identity"
        );
        let _ = std::fs::remove_dir_all(base);
    }

    /// In a case-sensitive Windows folder, swapping a sibling `OUT` folder for a link `OUT -> out`
    /// between `symlink_metadata` and `canonicalize` must not be accepted as the write root (#9677).
    #[cfg(windows)]
    #[test]
    fn a_swapped_case_variant_link_is_not_the_entry_on_windows() {
        let base = std::env::temp_dir().join(format!("wc-file-access-case-swap-windows-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        let set = std::process::Command::new("fsutil").args(["file", "setCaseSensitiveInfo"]).arg(&base).arg("enable").output();
        std::fs::create_dir(base.join("out")).unwrap();
        let sibling = base.join("OUT");
        if set.as_ref().is_ok_and(|o| o.status.success()) && std::fs::create_dir(&sibling).is_ok() {
            let entry_meta = std::fs::symlink_metadata(&sibling).unwrap();
            std::fs::remove_dir(&sibling).unwrap();
            if std::os::windows::fs::symlink_dir(base.join("out"), &sibling).is_ok() {
                let resolved_folder = std::fs::canonicalize(&base).unwrap();
                let canon = std::fs::canonicalize(&sibling).unwrap();
                assert!(!accept_canonical_entry(&resolved_folder, std::ffi::OsStr::new("OUT"), &entry_meta, &canon));
            } else {
                eprintln!("skipped: symbolic links can't be made here");
            }
        } else {
            eprintln!("skipped: a case-sensitive folder can't be made here: {set:?}");
        }
        let _ = std::fs::remove_dir_all(base);
    }

    /// A canonical path to another folder whose name lowercases alike (`K`, the Kelvin sign, and
    /// `k` are two names on NTFS) is not the entry, as when a link swapped in leads there (#9677,
    /// #9775).
    #[test]
    fn a_folder_whose_name_lowercases_alike_is_not_the_entry() {
        let (base, _roots) = folders("kelvin");
        std::fs::create_dir(base.join("k")).unwrap();
        let kelvin = base.join("\u{212A}");
        let canon_k = std::fs::canonicalize(base.join("k")).unwrap();
        // A file system that folds the two names together has one folder: nothing to swap.
        if std::fs::create_dir(&kelvin).is_ok() && std::fs::canonicalize(&kelvin).is_ok_and(|c| c != canon_k) {
            let resolved = super::resolve_entry_with(&s(kelvin), |_| Ok(canon_k.clone())).unwrap();
            assert_ne!(resolved, canon_k);
        }
        let _ = std::fs::remove_dir_all(base);
    }

    /// The write root named by its 8.3 short name is the root itself (#9398).
    #[cfg(windows)]
    #[test]
    fn the_write_root_by_its_short_name_is_the_root() {
        let (base, _roots) = folders("short-name");
        let long = base.join("Long Write Root");
        std::fs::create_dir(&long).unwrap();
        let roots = AutomationRoots::new(None, Some(&long)).unwrap().unwrap();
        use std::os::windows::process::CommandExt;
        let short = std::process::Command::new("cmd").raw_arg(format!("/C for %I in (\"{}\") do @echo %~sI", long.display())).output();
        let short = short.ok().map(|o| PathBuf::from(String::from_utf8_lossy(&o.stdout).trim()));
        match short.filter(|p| p.file_name() != long.file_name() && p.exists()) {
            Some(short) => assert_eq!(roots.check(&s(short), Access::Write), Ok(())),
            None => eprintln!("skipped: this volume gives no short names"),
        }
        let _ = std::fs::remove_dir_all(base);
    }

    /// Scopes nest, and a scope applies only on the thread that set it.
    #[test]
    fn scopes_nest_and_stay_on_their_thread() {
        let (base, roots) = folders("scopes");
        let outside = s(base.join("outside/secret.docx"));
        assert_eq!(check_read(&outside), Ok(()), "nothing is confined by default");
        confine(Some(&roots), || {
            assert!(check_read(&outside).is_err());
            assert_eq!(unconfined(|| check_read(&outside)), Ok(()));
            assert!(check_read(&outside).is_err(), "restored after unconfined");
            let o = outside.clone();
            let there = std::thread::spawn(move || check_read(&o).is_ok()).join().unwrap();
            assert!(there, "another thread is not confined by this thread's scope");
        });
        assert_eq!(check_read(&outside), Ok(()), "restored after confine");
        let r = std::panic::catch_unwind(|| confine(Some(&roots), || panic!("boom")));
        assert!(r.is_err());
        assert_eq!(check_read(&outside), Ok(()), "restored after a panic");
        assert_eq!(confine(None, || check_read(&outside)), Ok(()));
        let _ = std::fs::remove_dir_all(base);
    }

    /// What is a device name, with superscript digits and a name before a colon, and what isn't.
    #[test]
    fn device_names() {
        for d in ["CON", "nul", "Com1", "LPT9.txt", "aux.docx", "NUL ", "COM¹", "Lpt²", "lpt³.txt", "COM1:", "nul:x", "COM¹:"] {
            assert!(is_device_name(d), "{d}");
        }
        for f in ["console", "com10", "COM0", "lpt", "a.docx", "nul-x", "COM⁴", "com¹0", "lpt¹x", "console:x"] {
            assert!(!is_device_name(f), "{f}");
        }
    }

    /// Every file a command reads or writes by path goes through `io` (`open_path_with`,
    /// `save_path_with`, `read_file`, `write_file`), which check the roots. Engine code that
    /// reaches for `std::fs` itself would bypass them, so none may: every file under `src/`
    /// (commands, `print.rs`, `session.rs`…) except `io.rs` with its `io/` helpers (`safe_save`,
    /// reached only after `io` checked the roots), this module, and the test files.
    /// The host-enabled recovery store owns its profile files; commands address known snapshot
    /// IDs, never paths. Only that storage module is exempt, not recovery commands in general.
    #[test]
    fn commands_do_not_touch_the_file_system_themselves() {
        fn walk(dir: &Path, files: &mut Vec<PathBuf>) {
            for entry in std::fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    walk(&path, files);
                } else if path.extension().is_some_and(|e| e == "rs") {
                    files.push(path);
                }
            }
        }
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut files = vec![];
        walk(&src, &mut files);
        assert!(files.iter().any(|f| f.ends_with("print.rs")) && files.iter().any(|f| f.ends_with("cmd/file.rs")), "{files:?}");
        let mut offenders = vec![];
        for path in files {
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            // `io` and this module are the checked gateway; `tests*.rs` files and `tests/`
            // directories are test-only modules.
            if path.parent() == Some(src.as_path()) && (name == "io.rs" || name == "file_access.rs")
                || name.starts_with("tests")
                || path.strip_prefix(&src).is_ok_and(|rel| rel.components().any(|c| c.as_os_str() == "tests"))
                || path.starts_with(src.join("io"))
                || path == src.join("recovery/desktop.rs")
            {
                continue;
            }
            let text = std::fs::read_to_string(&path).unwrap();
            // Inline test modules (which build their own fixtures) come last in each file. A
            // `#[cfg(test)]` on a `use` line, a `mod tests;` declaration or another item doesn't end
            // the code.
            let end = text
                .match_indices("#[cfg(test)]")
                .find(|&(i, a)| {
                    let first = text[i + a.len()..].trim_start().lines().next().unwrap_or("");
                    first.starts_with("mod ") && first.trim_end().ends_with('{')
                })
                .map_or(text.len(), |(i, _)| i);
            let code = &text[..end];
            for (n, line) in code.lines().enumerate() {
                let line = line.trim_start();
                let touches = ["std::fs", "File::open", "File::create", "OpenOptions"].iter().any(|w| line.contains(w));
                if !line.starts_with("//") && touches {
                    offenders.push(format!("{}:{}: {line}", path.display(), n + 1));
                }
            }
        }
        assert!(offenders.is_empty(), "use crate::io::{{read_file, write_file, open_path_with, save_path_with}}: {offenders:#?}");
    }
}
