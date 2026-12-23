//! Unsandboxed Linux XDG Document Portal host-path resolution.
//!
//! Isolated here so it can be upstreamed to `storytold/craft-libs` (`craft-dialogs`) in a
//! follow-up PR without blocking `#11725`.
//!
//! When an unsandboxed Linux build (`.deb` / AppImage) opens or saves a file through a portal
//! file chooser, the portal may hand WordCraft a FUSE path under `/run/user/<uid>/doc/<doc-id>/...`
//! instead of the underlying local path. For unsandboxed processes that can already access the
//! host path directly, resolving back to the real host path avoids persisting ephemeral portal
//! paths in Recent Files and writing through the document portal FUSE mount.

#[cfg(any(target_os = "linux", test))]
use std::path::{Path, PathBuf};

/// Whether the resolved host path is being opened for reading or targeted by Save / Save As.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AccessMode {
    Open,
    Save,
}

/// Parsed components of a document portal mount path.
#[cfg(any(target_os = "linux", test))]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PortalPath<'a> {
    pub(crate) doc_id: &'a str,
    pub(crate) tail: PathBuf,
}

/// Resolves an opened or recent Linux document portal path to its real host path when running
/// unsandboxed and the host path is directly accessible.
pub(crate) fn resolve_open_path(path: &str) -> String {
    resolve_path(path, AccessMode::Open)
}

/// Resolves a Save / Save As Linux document portal path to its real host path when running
/// unsandboxed and the host destination is directly accessible.
pub(crate) fn resolve_save_path(path: &str) -> String {
    resolve_path(path, AccessMode::Save)
}

#[cfg(target_os = "linux")]
fn resolve_path(path: &str, mode: AccessMode) -> String {
    let resolved = resolve_with(Path::new(path), mode, in_sandbox(), lookup_host_path, |root| root.is_dir(), host_accessible);
    lossless_or_original(path, &resolved)
}

/// Returns `resolved` only when it is valid UTF-8; otherwise keeps `original` unchanged so callers
/// never receive a lossy `U+FFFD` path different from what `host_accessible` probed.
#[cfg(any(target_os = "linux", all(unix, test)))]
pub(crate) fn lossless_or_original(original: &str, resolved: &Path) -> String {
    resolved.to_str().unwrap_or(original).to_string()
}

#[cfg(not(target_os = "linux"))]
fn resolve_path(path: &str, _mode: AccessMode) -> String {
    path.to_string()
}

/// Parses `/run/user/<uid>/doc/<doc-id>/<tail...>` (and `/var/run/...` or `/run/flatpak/doc/...`).
/// Returns `None` for non-portal paths, relative paths, missing filenames, or paths with `..`.
#[cfg(any(target_os = "linux", test))]
pub(crate) fn parse_portal_path(path: &Path) -> Option<PortalPath<'_>> {
    use std::path::Component::{Normal, ParentDir, RootDir};

    let mut components = path.components();
    if components.next() != Some(RootDir) {
        return None;
    }
    let mut normals = Vec::new();
    for component in components {
        match component {
            Normal(part) => normals.push(part),
            ParentDir => return None,
            _ => {}
        }
    }

    let start = usize::from(normals.first().and_then(|s| s.to_str()) == Some("var"));
    let prefix_len = match (
        normals.get(start).and_then(|s| s.to_str()),
        normals.get(start + 1).and_then(|s| s.to_str()),
        normals.get(start + 2).and_then(|s| s.to_str()),
        normals.get(start + 3).and_then(|s| s.to_str()),
    ) {
        (Some("run"), Some("user"), Some(uid), Some("doc")) if !uid.is_empty() && uid.bytes().all(|b| b.is_ascii_digit()) => start + 4,
        (Some("run"), Some("flatpak"), Some("doc"), _) => start + 3,
        _ => return None,
    };

    let doc_id = normals.get(prefix_len)?.to_str().filter(|id| !id.is_empty())?;
    let tail_parts = normals.get(prefix_len + 1..)?;
    if tail_parts.is_empty() {
        return None;
    }
    let mut tail = PathBuf::new();
    for part in tail_parts {
        tail.push(part);
    }
    Some(PortalPath { doc_id, tail })
}

#[cfg(any(target_os = "linux", test))]
pub(crate) fn in_sandbox_with(flatpak_info_exists: bool, snap_env: Option<&std::ffi::OsStr>) -> bool {
    flatpak_info_exists || snap_env.is_some_and(|value| !value.is_empty())
}

#[cfg(target_os = "linux")]
fn in_sandbox() -> bool {
    in_sandbox_with(Path::new("/.flatpak-info").exists(), std::env::var_os("SNAP").as_deref())
}

/// Combines the portal's exported `host_root` with the relative `tail` under `<doc-id>/`.
#[cfg(any(target_os = "linux", test))]
pub(crate) fn combine_host_path(host_root: &Path, tail: &Path, root_is_dir: bool) -> PathBuf {
    if root_is_dir {
        return host_root.join(tail);
    }
    let single_name = tail.parent().is_some_and(|parent| parent.as_os_str().is_empty()).then(|| tail.file_name()).flatten();
    if let Some(name) = single_name
        && host_root.file_name() == Some(name)
    {
        return host_root.to_path_buf();
    }
    host_root.join(tail)
}

/// Testable resolution pipeline: keeps `path` when sandboxed, non-portal, unresolvable, or when
/// the resolved host path is not directly accessible by this process.
#[cfg(any(target_os = "linux", test))]
pub(crate) fn resolve_with<L, D, A>(path: &Path, mode: AccessMode, sandboxed: bool, lookup: L, root_is_dir: D, is_accessible: A) -> PathBuf
where
    L: FnOnce(&str) -> Option<PathBuf>,
    D: FnOnce(&Path) -> bool,
    A: FnOnce(&Path, AccessMode) -> bool,
{
    if sandboxed {
        return path.to_path_buf();
    }
    let Some(parsed) = parse_portal_path(path) else {
        return path.to_path_buf();
    };
    let Some(host_root) = lookup(parsed.doc_id) else {
        return path.to_path_buf();
    };
    let candidate = combine_host_path(&host_root, &parsed.tail, root_is_dir(&host_root));
    if is_accessible(&candidate, mode) { candidate } else { path.to_path_buf() }
}

#[cfg(target_os = "linux")]
fn lookup_host_path(doc_id: &str) -> Option<PathBuf> {
    use std::collections::HashMap;
    use std::os::unix::ffi::OsStrExt;
    use std::time::Duration;

    const DBUS_TIMEOUT: Duration = Duration::from_millis(250);
    let connection = zbus::blocking::connection::Builder::session().ok()?.method_timeout(DBUS_TIMEOUT).build().ok()?;
    let reply = connection
        .call_method(
            Some("org.freedesktop.portal.Documents"),
            "/org/freedesktop/portal/documents",
            Some("org.freedesktop.portal.Documents"),
            "Info",
            &(doc_id,),
        )
        .ok()?;
    let (mut origin, _apps): (Vec<u8>, HashMap<String, Vec<String>>) = reply.body().deserialize().ok()?;
    while origin.last() == Some(&0) {
        origin.pop();
    }
    (!origin.is_empty()).then(|| PathBuf::from(std::ffi::OsStr::from_bytes(&origin)))
}

#[cfg(target_os = "linux")]
fn host_accessible(path: &Path, mode: AccessMode) -> bool {
    match mode {
        AccessMode::Open => std::fs::metadata(path).ok().is_some_and(|meta| meta.is_file()) && std::fs::File::open(path).is_ok(),
        AccessMode::Save => match std::fs::metadata(path) {
            Ok(meta) => meta.is_file() && std::fs::OpenOptions::new().write(true).open(path).is_ok(),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                path.parent().and_then(|parent| std::fs::metadata(parent).ok()).is_some_and(|meta| meta.is_dir() && !meta.permissions().readonly())
            }
            Err(_) => false,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_valid_portal_paths_and_rejects_others() {
        assert_eq!(
            parse_portal_path(Path::new("/run/user/1000/doc/a1b2c3/report.docx")),
            Some(PortalPath { doc_id: "a1b2c3", tail: PathBuf::from("report.docx") })
        );
        assert_eq!(
            parse_portal_path(Path::new("/var/run/user/1000/doc/a1b2c3/sub/report.docx")),
            Some(PortalPath { doc_id: "a1b2c3", tail: PathBuf::from("sub/report.docx") })
        );
        assert_eq!(
            parse_portal_path(Path::new("/run/flatpak/doc/deadbeef/notes.docx")),
            Some(PortalPath { doc_id: "deadbeef", tail: PathBuf::from("notes.docx") })
        );

        for non_portal in [
            "/home/alice/report.docx",
            "run/user/1000/doc/a1b2/report.docx",
            "/run/user/alice/doc/a1b2/report.docx",
            "/run/user/1000/doc/a1b2",
            "/run/user/1000/doc/a1b2/../secret.docx",
            "/run/user/1000/documents/a1b2/report.docx",
        ] {
            assert_eq!(parse_portal_path(Path::new(non_portal)), None, "{non_portal}");
        }
    }

    #[test]
    fn sandbox_detection_matches_flatpak_and_snap() {
        use std::ffi::OsStr;
        assert!(!in_sandbox_with(false, None));
        assert!(!in_sandbox_with(false, Some(OsStr::new(""))));
        assert!(in_sandbox_with(true, None));
        assert!(in_sandbox_with(false, Some(OsStr::new("/snap/wordcraft/1"))));
    }

    #[test]
    fn combines_single_file_and_directory_portal_roots() {
        assert_eq!(combine_host_path(Path::new("/mnt/data/report.docx"), Path::new("report.docx"), false), PathBuf::from("/mnt/data/report.docx"));
        assert_eq!(combine_host_path(Path::new("/mnt/data"), Path::new("report.docx"), true), PathBuf::from("/mnt/data/report.docx"));
        assert_eq!(combine_host_path(Path::new("/mnt/data"), Path::new("sub/report.docx"), true), PathBuf::from("/mnt/data/sub/report.docx"));
    }

    #[test]
    fn resolve_with_respects_sandbox_lookup_and_accessibility() {
        let portal = Path::new("/run/user/1000/doc/abc123/report.docx");
        let host = PathBuf::from("/mnt/d/Work/report.docx");

        let resolved = resolve_with(portal, AccessMode::Open, false, |_| Some(host.clone()), |_| false, |_, _| true);
        assert_eq!(resolved, host);

        let sandboxed = resolve_with(portal, AccessMode::Open, true, |_| Some(host.clone()), |_| false, |_, _| true);
        assert_eq!(sandboxed, portal);

        let inaccessible = resolve_with(portal, AccessMode::Save, false, |_| Some(host.clone()), |_| false, |_, _| false);
        assert_eq!(inaccessible, portal);

        let missing_lookup = resolve_with(portal, AccessMode::Open, false, |_| None, |_| false, |_, _| true);
        assert_eq!(missing_lookup, portal);

        let regular = Path::new("/mnt/d/Work/report.docx");
        assert_eq!(resolve_with(regular, AccessMode::Open, false, |_| Some(host), |_| false, |_, _| true), regular);
    }

    #[cfg(unix)]
    #[test]
    fn non_utf8_host_path_falls_back_to_original_portal_path() {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;

        let portal = "/run/user/1000/doc/abc123/report.docx";
        let non_utf8 = Path::new(OsStr::from_bytes(b"/mnt/data/report-\xff.docx"));
        assert_eq!(lossless_or_original(portal, non_utf8), portal);

        let valid_utf8 = Path::new("/mnt/data/report.docx");
        assert_eq!(lossless_or_original(portal, valid_utf8), "/mnt/data/report.docx");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_host_accessible_checks_open_and_save_targets() {
        let dir = std::env::temp_dir().join(format!("wordcraft-portal-path-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        assert!(std::fs::create_dir_all(&dir).is_ok());

        let existing = dir.join("doc.docx");
        assert!(std::fs::write(&existing, b"hello").is_ok());
        assert!(host_accessible(&existing, AccessMode::Open));
        assert!(host_accessible(&existing, AccessMode::Save));

        let new_file = dir.join("new.docx");
        assert!(!host_accessible(&new_file, AccessMode::Open));
        assert!(host_accessible(&new_file, AccessMode::Save));

        let missing_parent = dir.join("no_such_dir").join("new.docx");
        assert!(!host_accessible(&missing_parent, AccessMode::Save));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
