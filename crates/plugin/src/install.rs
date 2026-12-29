//! Installing a plugin from its GitHub repository.
//!
//! `https://github.com/owner/repo` (or `…/releases/tag/v1.2`, `…/tree/branch`) resolves to a zip:
//! the release asset built for this platform (`…-macos-aarch64.zip`), else the release's source,
//! else the source of the default branch (or the named one). The folder holding `plugin.json` in
//! the zip is unpacked into the plugins folder as `<plugin id>/`, replacing an earlier install, with
//! `.craft-source.json` recording where it came from. Loading it is the caller's job.
//!
//! An add-in another one requires (manifest 1.3) is installed from the newest release whose tag
//! is a version in the required range ([`fetch`] with a range; [`crate::requires::pick_release`]).

use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::sync::RwLock;

use serde_json::{Value as Json, json};

use crate::version::Range;
use crate::{MANIFEST, Manifest};

/// Written next to `plugin.json` in an installed plugin.
pub const SOURCE_FILE: &str = ".craft-source.json";
/// Largest download.
const MAX_DOWNLOAD: u64 = 256 << 20;
/// Largest unpacked plugin, and most files in it.
const MAX_UNPACKED: u64 = 512 << 20;
const MAX_ENTRIES: usize = 20_000;

static INSTALL_DIR: RwLock<Option<PathBuf>> = RwLock::new(None);

/// Sets where [`from_github`] installs plugins (the app: `plugins` in the settings folder).
pub fn set_install_dir(dir: Option<PathBuf>) {
    match INSTALL_DIR.write() {
        Ok(mut g) => *g = dir,
        Err(poisoned) => *poisoned.into_inner() = dir,
    }
}

/// The folder plugins are installed into, when the host has set one.
pub fn install_dir() -> Option<PathBuf> {
    match INSTALL_DIR.read() {
        Ok(g) => g.clone(),
        Err(poisoned) => poisoned.into_inner().clone(),
    }
}

/// Which version of a repository to install.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Version {
    /// The latest release, else the default branch.
    Latest,
    /// A release (`…/releases/tag/<tag>`).
    Release(String),
    /// A branch, tag or commit's source (`…/tree/<ref>`).
    Tree(String),
}

/// A GitHub repository and the version to install.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Repo {
    pub owner: String,
    pub name: String,
    pub version: Version,
}

fn valid_segment(s: &str) -> bool {
    !s.is_empty() && s.len() <= 100 && s != "." && s != ".." && s.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

/// Reads `https://github.com/owner/repo[.git][/releases/tag/T | /releases/latest | /tree/REF]`,
/// with or without the scheme or `www.`, or plain `owner/repo`.
pub fn parse_github_url(url: &str) -> Result<Repo, String> {
    let bad = || format!("`{url}` isn't a GitHub repository address (https://github.com/owner/repo)");
    let s = url.trim().trim_end_matches('/');
    let rest = s.strip_prefix("https://").or_else(|| s.strip_prefix("http://")).unwrap_or(s);
    let rest = rest.strip_prefix("www.").unwrap_or(rest);
    let path = match rest.strip_prefix("github.com/") {
        Some(p) => p,
        None if !s.contains("://") && rest.split('/').count() == 2 => rest,
        None => return Err(bad()),
    };
    let path = path.split(['?', '#']).next().unwrap_or("");
    let mut parts = path.splitn(3, '/');
    let owner = parts.next().unwrap_or("");
    let name = parts.next().unwrap_or("");
    let name = name.strip_suffix(".git").unwrap_or(name);
    if !valid_segment(owner) || !valid_segment(name) {
        return Err(bad());
    }
    let version = match parts.next() {
        None | Some("") | Some("releases") | Some("releases/latest") => Version::Latest,
        Some(more) => {
            if let Some(tag) = more.strip_prefix("releases/tag/") {
                Version::Release(tag.to_string())
            } else if let Some(r) = more.strip_prefix("tree/") {
                Version::Tree(r.to_string())
            } else {
                return Err(bad());
            }
        }
    };
    if let Version::Release(r) | Version::Tree(r) = &version
        && (r.is_empty() || r.len() > 255 || r.contains("..") || r.chars().any(|c| c.is_whitespace() || c.is_control()))
    {
        return Err(bad());
    }
    Ok(Repo { owner: owner.to_string(), name: name.to_string(), version })
}

fn os_tokens(os: &str) -> &'static [&'static str] {
    match os {
        "macos" => &["macos", "darwin", "mac", "osx", "apple"],
        "linux" => &["linux"],
        "windows" => &["windows", "win", "win64", "win32"],
        "freebsd" => &["freebsd"],
        _ => &[],
    }
}

fn arch_tokens(arch: &str) -> &'static [&'static str] {
    match arch {
        "aarch64" => &["aarch64", "arm64"],
        "x86_64" => &["x86_64", "x64", "amd64", "x86-64"],
        _ => &[],
    }
}

const ALL_OS: [&str; 4] = ["macos", "linux", "windows", "freebsd"];
const ALL_ARCH: [&str; 2] = ["aarch64", "x86_64"];
/// Architectures this build does not run, but which still name an architecture in an asset.
const OTHER_ARCH: [&str; 6] = ["armv6", "armv7", "i686", "x86", "riscv64", "powerpc64"];

/// The release asset to install on `os`/`arch` (as in `std::env::consts`): a `.zip` naming this
/// platform (with this architecture, `universal`, or no architecture), else a `.zip` naming no
/// platform at all. `None`: no asset fits (install the source instead).
pub fn pick_asset(names: &[String], os: &str, arch: &str) -> Option<usize> {
    let mut best: Option<(u8, usize)> = None;
    for (i, name) in names.iter().enumerate() {
        let lower = name.to_ascii_lowercase();
        let Some(stem) = lower.strip_suffix(".zip") else { continue };
        let tokens: Vec<&str> = stem.split(['-', '.', ' ', '+', '_']).collect();
        let has = |words: &[&str]| words.iter().any(|w| tokens.contains(w) || (w.contains(['_', '-']) && stem.contains(w)));
        let names_os = ALL_OS.iter().any(|o| has(os_tokens(o)));
        let names_arch = ALL_ARCH.iter().any(|a| has(arch_tokens(a))) || OTHER_ARCH.iter().any(|a| tokens.contains(a));
        let score = if !names_os {
            // No OS in the name: still this build's generic asset only when it claims no other
            // architecture (an arm64 build on x86_64 must not win the generic slot).
            if names_arch && !has(arch_tokens(arch)) {
                continue;
            }
            1
        } else if !has(os_tokens(os)) {
            continue;
        } else if has(arch_tokens(arch)) {
            4
        } else if tokens.contains(&"universal") || !names_arch {
            3
        } else {
            continue; // This platform, another architecture.
        };
        if best.is_none_or(|(s, _)| score > s) {
            best = Some((score, i));
        }
    }
    best.map(|(_, i)| i)
}

/// Opens a plugin zip and reads its manifest: the shallowest `plugin.json` (a GitHub source zip
/// wraps everything in one folder). Returns the zip, the manifest and the folder holding it.
fn open_zip(zip_bytes: &[u8]) -> Result<(zip::ZipArchive<std::io::Cursor<&[u8]>>, Manifest, PathBuf), String> {
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(zip_bytes)).map_err(|e| format!("not a zip file: {e}"))?;
    if zip.len() > MAX_ENTRIES {
        return Err(format!("the zip holds more than {MAX_ENTRIES} files"));
    }
    // Find the manifest.
    let mut manifest_at: Option<(usize, PathBuf)> = None;
    for i in 0..zip.len() {
        let Ok(f) = zip.by_index(i) else { continue };
        if f.is_symlink() {
            continue;
        }
        let Some(p) = f.enclosed_name() else { continue };
        if p.file_name().is_some_and(|n| n == MANIFEST) && manifest_at.as_ref().is_none_or(|(_, q)| p.components().count() < q.components().count()) {
            manifest_at = Some((i, p));
        }
    }
    let (index, manifest_path) = manifest_at.ok_or_else(|| format!("no {MANIFEST} in the download: is this a plugin?"))?;
    let prefix = manifest_path.parent().map(Path::to_path_buf).unwrap_or_default();
    let mut text = String::new();
    // One byte past the limit: a manifest exactly at it reads whole, an oversized one shows
    // itself here, before unpacking writes anything (a valid prefix would parse truncated).
    zip.by_index(index)
        .map_err(|e| e.to_string())?
        .take(crate::MAX_MANIFEST_BYTES + 1)
        .read_to_string(&mut text)
        .map_err(|e| format!("{MANIFEST}: {e}"))?;
    if text.len() as u64 > crate::MAX_MANIFEST_BYTES {
        return Err(format!("{MANIFEST}: larger than {} bytes", crate::MAX_MANIFEST_BYTES));
    }
    let manifest = Manifest::parse(&text)?;
    Ok((zip, manifest, prefix))
}

/// The manifest of the plugin in a zip, without unpacking it.
pub fn zip_manifest(zip_bytes: &[u8]) -> Result<Manifest, String> {
    open_zip(zip_bytes).map(|(_, m, _)| m)
}

/// Unpacks the plugin zip into a hidden staging folder under `root`, writes the pending-consent
/// marker, and returns `(staging, manifest_id)` without touching any live install.
pub fn stage(zip_bytes: &[u8], root: &Path) -> Result<PathBuf, String> {
    let (mut zip, manifest, prefix) = open_zip(zip_bytes)?;
    std::fs::create_dir_all(root).map_err(|e| format!("{}: {e}", root.display()))?;
    static STAGE_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = STAGE_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let staging = root.join(format!(".installing-{}-{}-{}", manifest.id, std::process::id(), seq));
    let _ = std::fs::remove_dir_all(&staging);
    let unpacked = (|| -> Result<(), String> {
        let mut total = 0u64;
        let mut written = std::collections::HashSet::<String>::new();
        for i in 0..zip.len() {
            let mut f = zip.by_index(i).map_err(|e| e.to_string())?;
            let Some(path) = f.enclosed_name() else { continue };
            let Ok(rel) = path.strip_prefix(&prefix) else { continue };
            if rel.as_os_str().is_empty() || f.is_symlink() || rel.components().any(|c| !matches!(c, Component::Normal(_))) {
                continue;
            }
            let key: String = rel
                .components()
                .filter_map(|c| match c {
                    Component::Normal(s) => Some(s.to_string_lossy().to_lowercase()),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join("/");
            if !written.insert(key) {
                return Err(format!("{}: listed twice in the download", rel.display()));
            }
            let out = staging.join(rel);
            if f.is_dir() {
                std::fs::create_dir_all(&out).map_err(|e| format!("{}: {e}", out.display()))?;
                continue;
            }
            if let Some(parent) = out.parent() {
                std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
            }
            let mut file = std::fs::File::create(&out).map_err(|e| format!("{}: {e}", out.display()))?;
            let room = MAX_UNPACKED.saturating_sub(total);
            let n = std::io::copy(&mut (&mut f).take(room.saturating_add(1)), &mut file).map_err(|e| format!("{}: {e}", out.display()))?;
            total = total.saturating_add(n);
            if total > MAX_UNPACKED {
                return Err(format!("the plugin is larger than {} MiB unpacked", MAX_UNPACKED >> 20));
            }
            #[cfg(unix)]
            if let Some(mode) = f.unix_mode() {
                use std::os::unix::fs::PermissionsExt;
                let mode = if mode & 0o111 != 0 { 0o755 } else { 0o644 };
                let _ = std::fs::set_permissions(&out, std::fs::Permissions::from_mode(mode));
            }
        }
        Ok(())
    })();
    if let Err(e) = unpacked {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(e);
    }
    // The staged manifest must be the exact manifest validated before consent.
    match crate::read_manifest(&staging) {
        Ok((staged, _)) if staged == manifest => {}
        _ => {
            let _ = std::fs::remove_dir_all(&staging);
            return Err("the unpacked plugin.json doesn't match the downloaded manifest".into());
        }
    }
    // Create the marker in staging before any live-install swap; a marker-write failure leaves
    // the previous version untouched.
    let marker = staging.join(PENDING_CONSENT);
    if marker.is_dir() {
        let _ = std::fs::remove_dir_all(&marker);
    } else {
        let _ = std::fs::remove_file(&marker);
    }
    if let Err(e) = std::fs::write(&marker, b"") {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(format!("{}: {e}", marker.display()));
    }
    Ok(staging)
}

/// A published candidate whose root swap lock is still held, with the exact identity committed
/// under that lock. Keeping this guard alive prevents a concurrent publisher from replacing the
/// folder before the caller loads it or decides to roll it back.
pub struct Published {
    pub dir: PathBuf,
    pub token: String,
    pub manifest: Manifest,
    _swap: std::fs::File,
}

impl Published {
    /// Settles this publication while its root swap lock remains held.
    pub fn settle(&self, loaded: bool) -> bool {
        settle_update_inner(&self.dir, loaded, Some(&self.token), true)
    }
}

/// Restores the registration that was loaded before a failed publication.
fn restore_previous(previous: &Option<(PathBuf, bool)>) {
    if let Some((dir, enabled)) = previous
        && let Ok(p) = crate::load(dir)
        && !enabled
    {
        let _ = crate::set_enabled(&p.manifest.id, false);
    }
}

/// Publishes a staged candidate and keeps the root swap lock until the returned guard drops.
pub fn publish_staged_locked(staging: &Path) -> Result<Published, String> {
    let (manifest, _) = crate::read_manifest(staging)?;
    let root = staging.parent().ok_or_else(|| format!("{}: no parent folder", staging.display()))?;
    let _swap = swap_lock(root).ok_or_else(|| format!("{}: another install is being published", root.display()))?;
    // Resolve any deferred rollback for this add-in before choosing its predecessor, so a
    // second approved update cannot inherit a failed intermediate version as its backup.
    recover_settlements_for(root, Some(&manifest.id));
    let target = root.join(&manifest.id);
    if has_rollback_marker(root, &manifest.id, &target) {
        return Err(format!("{}: a deferred rollback for this add-in is still unresolved", target.display()));
    }
    let mut backup_num = u64::from(std::process::id());
    let old = loop {
        let candidate = root.join(format!(".replaced-{}-{backup_num}", manifest.id));
        if !candidate.exists() {
            break candidate;
        }
        backup_num += 1;
    };
    let discard = root.join(format!(".discard-{}-{}", manifest.id, std::process::id()));
    let had_target = target.exists();
    // Keep the registration that is live before publication so failure restores that folder and
    // its enabled state, not whichever manifest happens to sit in the install root.
    let previous = crate::get(&manifest.id).map(|p| (p.dir.clone(), p.enabled()));
    if had_target {
        let existing = std::fs::read_to_string(target.join("plugin.json")).ok().and_then(|t| Manifest::parse(&t).ok());
        match existing {
            Some(existing) if existing.id == manifest.id => {}
            Some(existing) => return Err(format!("{} already holds plugin {} (not {})", target.display(), existing.id, manifest.id)),
            None => return Err(format!("{} is not a plugin folder; refusing to replace it", target.display())),
        }
        // Retire the predecessor registration before the live folder changes identity, so a
        // concurrent start cannot mix the old manifest with replacement files.
        crate::unload(&manifest.id);
        let _ = std::fs::remove_dir_all(&discard);
        if old.exists() {
            if let Err(e) = std::fs::rename(&target, &discard) {
                restore_previous(&previous);
                return Err(format!("{}: {e}", target.display()));
            }
        } else if let Err(e) = std::fs::rename(&target, &old) {
            restore_previous(&previous);
            return Err(format!("{}: {e}", target.display()));
        }
    }
    if let Err(e) = std::fs::rename(staging, &target) {
        if discard.exists() {
            let _ = std::fs::rename(&discard, &target);
        } else {
            let _ = std::fs::rename(&old, &target);
        }
        restore_previous(&previous);
        return Err(format!("{}: {e}", target.display()));
    }
    // Commit consent and bind the live folder to this exact publication while the swap lock is
    // still held: a concurrent recovery that sees the target without its pending marker must
    // never restore the predecessor before this process loads the approved candidate. Keep
    // `discard` until this succeeds so a failure can restore the immediate predecessor.
    static PUB_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = PUB_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let token = format!("{}-{seq}", std::process::id());
    let backup_name = old.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let commit = std::fs::write(target.join(PUBLICATION), format!("{token}\t{backup_name}"))
        .map_err(|e| format!("{}: {e}", target.join(PUBLICATION).display()))
        .and_then(|()| clear_pending_consent(&target));
    if let Err(e) = commit {
        let _ = std::fs::remove_dir_all(&target);
        if discard.exists() {
            let _ = std::fs::rename(&discard, &target);
        } else {
            let _ = std::fs::rename(&old, &target);
        }
        restore_previous(&previous);
        return Err(e);
    }
    let _ = std::fs::remove_dir_all(&discard);
    Ok(Published { dir: target, token, manifest, _swap })
}

/// Publishes a staged candidate into `root/<id>/`, moving any earlier install to its backup.
pub fn publish_staged(staging: &Path) -> Result<PathBuf, String> {
    publish_staged_locked(staging).map(|published| published.dir)
}

/// Unpacks the plugin in a zip into `root/<id>/` and publishes it immediately (approved engine
/// installs; callers clear the pending consent marker after their decision).
pub fn unpack(zip_bytes: &[u8], root: &Path) -> Result<PathBuf, String> {
    let staging = stage(zip_bytes, root)?;
    publish_staged(&staging).inspect_err(|_| {
        let _ = std::fs::remove_dir_all(&staging);
    })
}

/// Marker inside a freshly unpacked candidate until the UI commits the install decision.
pub const PENDING_CONSENT: &str = ".pending-consent";

/// Identifies the publication transaction that produced the live folder, binding settlement to
/// the exact publication instead of any backup with the same plugin id.
const PUBLICATION: &str = ".publication";

/// Reads `(token, backup file name)` from a published folder's publication marker.
pub fn read_publication(dir: &Path) -> Option<(String, String)> {
    let text = std::fs::read_to_string(dir.join(PUBLICATION)).ok()?;
    let (token, backup) = text.trim().split_once('\t')?;
    (!token.is_empty() && !backup.is_empty()).then(|| (token.to_string(), backup.to_string()))
}

/// The publication token written into a freshly published live folder.
pub fn publication_token(dir: &Path) -> Option<String> {
    read_publication(dir).map(|(token, _)| token)
}

/// Whether this publication's startup was already recorded successful with a valid record
/// (cleanup may still be pending after lock contention).
pub fn publication_settled(dir: &Path, token: &str) -> bool {
    let (Some(root), Some(name)) = (dir.parent(), dir.file_name()) else { return false };
    let Some((current, backup)) = read_publication(dir) else { return false };
    current == token && settled_record(root, token, &name.to_string_lossy(), &backup)
}

/// Removes the pending-consent marker after the install decision commits loading the candidate.
pub fn clear_pending_consent(dir: &Path) -> Result<(), String> {
    match std::fs::remove_file(dir.join(PENDING_CONSENT)) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("{}: {e}", dir.join(PENDING_CONSENT).display())),
    }
}

/// Serializes filesystem publication/recovery of installs under `root`; returns `None` when
/// another live process is currently publishing a swap.
pub(crate) fn swap_lock(root: &Path) -> Option<std::fs::File> {
    let file = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(root.join(".install-swap.lock")).ok()?;
    file.try_lock().ok().map(|()| file)
}

/// Acquires the install-root swap lock, waiting a bounded time for a concurrent publisher.
pub(crate) fn swap_lock_wait(root: &Path, budget: std::time::Duration) -> Option<std::fs::File> {
    let start = std::time::Instant::now();
    loop {
        if let Some(file) = swap_lock(root) {
            return Some(file);
        }
        if start.elapsed() >= budget {
            return None;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

/// The `.replaced-<id>-<pid>` backup for `id`, matching the complete plugin id and any process.
fn backup_path(root: &Path, id: &str) -> Option<PathBuf> {
    let prefix = format!(".replaced-{id}-");
    std::fs::read_dir(root).ok()?.flatten().find_map(|e| {
        let name = e.file_name();
        let name = name.to_string_lossy();
        name.strip_prefix(&prefix).filter(|pid| !pid.is_empty() && pid.chars().all(|c| c.is_ascii_digit())).map(|_| e.path())
    })
}

/// Whether an update backup exists for the plugin folder `dir`.
pub fn update_backup_exists(dir: &Path) -> bool {
    let (Some(root), Some(name)) = (dir.parent(), dir.file_name()) else { return false };
    backup_path(root, &name.to_string_lossy()).is_some()
}

/// Settles the copy an update replaced: after a successful load remove it, after a failed one
/// put it back (#8297). Binds settlement to the exact publication token under the swap lock, so a
/// successor publication is never discarded or overwritten. Records success/failure markers so a
/// busy root lock defers cleanup/rollback to discovery instead of losing the obligation.
pub fn settle_update(dir: &Path, loaded: bool, token: Option<&str>) -> bool {
    let (Some(root), Some(_)) = (dir.parent(), dir.file_name()) else { return false };
    if let Some(_swap) = swap_lock_wait(root, std::time::Duration::from_secs(2)) {
        return settle_update_inner(dir, loaded, token, true);
    }
    settle_update_inner(dir, loaded, token, false)
}

fn settled_record(root: &Path, token: &str, name: &str, backup: &str) -> bool {
    let path = root.join(format!(".settled-{token}"));
    std::fs::read_to_string(&path).is_ok_and(|t| t.trim_end_matches('\n') == format!("{name}\t{backup}"))
}

fn write_settled(root: &Path, token: &str, name: &str, backup: &str) -> bool {
    let path = root.join(format!(".settled-{token}"));
    let tmp = root.join(format!(".settled-{token}.tmp-{}", std::process::id()));
    if std::fs::write(&tmp, format!("{name}\t{backup}")).is_err() {
        let _ = std::fs::remove_file(&tmp);
        return false;
    }
    if std::fs::rename(&tmp, &path).is_err() {
        let _ = std::fs::remove_file(&tmp);
        return false;
    }
    true
}

fn settle_update_inner(dir: &Path, loaded: bool, token: Option<&str>, have_lock: bool) -> bool {
    let (Some(root), Some(name)) = (dir.parent(), dir.file_name()) else { return false };
    let Some((current, backup)) = read_publication(dir) else { return false };
    if token != Some(current.as_str()) {
        return false;
    }
    let old = root.join(&backup);
    let settled = root.join(format!(".settled-{current}"));
    let rollback = root.join(format!(".rollback-{current}"));
    let still_current = || read_publication(dir).is_some_and(|(t, _)| t == current);
    if loaded {
        // Record the successful startup before touching the backup: when the record cannot be
        // made durable, leave the backup whole so a later rollback still restores it.
        let name_text = name.to_string_lossy();
        if !write_settled(root, &current, &name_text, &backup) {
            return false;
        }
        if have_lock {
            if still_current() {
                if old.exists() {
                    let _ = std::fs::remove_dir_all(&old);
                }
                if !old.exists() {
                    // Superseded backups from earlier interrupted publications are no longer
                    // needed; match only complete numeric suffixes of this exact plugin id.
                    let prefix = format!(".replaced-{}-", name.to_string_lossy());
                    if let Ok(entries) = std::fs::read_dir(root) {
                        for entry in entries.flatten() {
                            let entry_name = entry.file_name().to_string_lossy().into_owned();
                            if let Some(suffix) = entry_name.strip_prefix(&prefix)
                                && !suffix.is_empty()
                                && suffix.chars().all(|c| c.is_ascii_digit())
                            {
                                let _ = std::fs::remove_dir_all(entry.path());
                            }
                        }
                    }
                    let _ = std::fs::remove_file(&settled);
                }
                if still_current() {
                    let _ = std::fs::remove_file(&rollback);
                }
            } else {
                let _ = std::fs::remove_file(&settled);
            }
        }
        return false;
    }
    if settled_record(root, &current, &name.to_string_lossy(), &backup) {
        // Startup already succeeded; never roll a later failure back over it, only retry cleanup.
        if have_lock && still_current() {
            let _ = std::fs::remove_dir_all(&old);
            if !old.exists() {
                let _ = std::fs::remove_file(&settled);
            }
        }
        return false;
    }
    if !old.exists() {
        return false;
    }
    if have_lock {
        if !still_current() {
            return false;
        }
        let aside = root.join(format!(".discard-{current}"));
        if aside.exists() {
            let _ = std::fs::remove_dir_all(&aside);
        }
        let moved = !dir.exists() || std::fs::rename(dir, &aside).is_ok();
        let ok = moved && std::fs::rename(&old, dir).is_ok();
        if ok {
            let _ = std::fs::remove_dir_all(&aside);
            let _ = std::fs::remove_file(&rollback);
            let _ = std::fs::remove_file(&settled);
        } else {
            if moved && aside.exists() && !dir.exists() {
                let _ = std::fs::rename(&aside, dir);
            }
            if still_current() {
                let _ = std::fs::write(&rollback, format!("{}\t{backup}\t{current}", name.to_string_lossy()));
            }
        }
        ok
    } else if still_current() {
        let _ = std::fs::write(&rollback, format!("{}\t{backup}\t{current}", name.to_string_lossy()));
        false
    } else {
        false
    }
}

/// Processes deferred settlement markers under the held root swap lock.
pub(crate) fn recover_settlements(root: &Path) {
    recover_settlements_for(root, None);
}

/// Processes settlement markers under the held lock, optionally for one plugin id only.
pub(crate) fn recover_settlements_for(root: &Path, only_id: Option<&str>) {
    let Ok(entries) = std::fs::read_dir(root) else { return };
    for e in entries.flatten() {
        let fname = e.file_name();
        let Some(fname) = fname.to_str() else { continue };
        let (kind, token) = if let Some(t) = fname.strip_prefix(".settled-") {
            (true, t)
        } else if let Some(t) = fname.strip_prefix(".rollback-") {
            (false, t)
        } else {
            continue;
        };
        let Ok(text) = std::fs::read_to_string(e.path()) else {
            let _ = std::fs::remove_file(e.path());
            continue;
        };
        let parts: Vec<&str> = text.trim().split('\t').collect();
        let (Some(id), Some(backup)) = (parts.first(), parts.get(1)) else {
            let _ = std::fs::remove_file(e.path());
            continue;
        };
        if only_id.is_some_and(|only| only != *id) {
            continue;
        }
        // Records are untrusted input: confine the target and backup to this root, and require
        // the backup to name this exact plugin id with a numeric suffix.
        let safe_id = !id.is_empty() && !id.contains('/') && !id.contains('\\') && *id != "." && *id != "..";
        let backup_prefix = format!(".replaced-{id}-");
        let safe_backup = backup.strip_prefix(&backup_prefix).is_some_and(|suffix| !suffix.is_empty() && suffix.chars().all(|c| c.is_ascii_digit()))
            && !backup.contains('/')
            && !backup.contains('\\');
        if !safe_id || !safe_backup {
            let _ = std::fs::remove_file(e.path());
            continue;
        }
        let target = root.join(id);
        let old = root.join(backup);
        let aside = root.join(format!(".discard-{token}"));
        let mut remove_marker = true;
        if let Some((current, published_backup)) = read_publication(&target) {
            if current == token && *backup != published_backup {
                // A parent-directory record cannot substitute a different same-ID backup.
                let _ = std::fs::remove_file(e.path());
                continue;
            }
            if current == token {
                if kind {
                    if old.exists() {
                        let _ = std::fs::remove_dir_all(&old);
                    }
                    if old.exists() {
                        remove_marker = false;
                    }
                } else if settled_record(root, token, id, backup) {
                    // A later successful startup supersedes the earlier rollback record.
                } else if old.exists() {
                    let moved = !target.exists() || std::fs::rename(&target, &aside).is_ok();
                    if moved && std::fs::rename(&old, &target).is_ok() {
                        let _ = std::fs::remove_dir_all(&aside);
                        if aside.exists() {
                            remove_marker = false;
                        }
                    } else {
                        if moved && aside.exists() && !target.exists() {
                            let _ = std::fs::rename(&aside, &target);
                        }
                        remove_marker = false;
                    }
                } else if aside.exists() {
                    let _ = std::fs::remove_dir_all(&aside);
                    if aside.exists() {
                        remove_marker = false;
                    }
                }
            }
        }
        if remove_marker {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

/// Whether a credible pending rollback record names `id` for the target's current publication.
pub(crate) fn has_rollback_marker(root: &Path, id: &str, target: &Path) -> bool {
    let Some((current, _)) = read_publication(target) else { return false };
    let Ok(entries) = std::fs::read_dir(root) else { return false };
    let prefix = format!(".replaced-{id}-");
    for e in entries.flatten() {
        let fname = e.file_name();
        let Some(fname) = fname.to_str() else { continue };
        let Some(token) = fname.strip_prefix(".rollback-") else { continue };
        if token != current {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(e.path()) else { continue };
        let mut parts = text.trim().split('\t');
        let (Some(record_id), Some(backup), Some(record_token)) = (parts.next(), parts.next(), parts.next()) else {
            continue;
        };
        let suffix = backup.strip_prefix(&prefix);
        if record_id == id
            && record_token == current
            && suffix.is_some_and(|suffix| !suffix.is_empty() && suffix.chars().all(|c| c.is_ascii_digit()))
            && !backup.contains('/')
            && !backup.contains('\\')
            && root.join(backup).is_dir()
        {
            return true;
        }
    }
    false
}

/// Where an installed plugin came from (its `.craft-source.json`), if it was installed.
pub fn read_source(dir: &Path) -> Option<Json> {
    let f = std::fs::File::open(dir.join(SOURCE_FILE)).ok()?;
    let mut text = String::new();
    f.take(64 * 1024).read_to_string(&mut text).ok()?;
    serde_json::from_str(&text).ok()
}

/// A plugin downloaded from GitHub, not unpacked yet: its manifest can be checked first (does
/// the new version still suit the add-ins that need it?).
#[derive(Clone, Debug)]
pub struct Fetched {
    pub manifest: Manifest,
    /// The release's tag, when it came from a release.
    pub release: Option<String>,
    /// What `.craft-source.json` records.
    pub source: Json,
    bytes: Vec<u8>,
}

impl Fetched {
    /// Stages the candidate in a hidden folder under `root` without touching any live install;
    /// call [`publish_staged`] after the consent decision commits.
    pub fn stage(&self, root: &Path) -> Result<PathBuf, String> {
        let staging = stage(&self.bytes, root)?;
        if let Err(e) = std::fs::write(staging.join(SOURCE_FILE), serde_json::to_vec_pretty(&self.source).unwrap_or_default()) {
            let _ = std::fs::remove_dir_all(&staging);
            return Err(format!("{}: {e}", staging.display()));
        }
        Ok(staging)
    }

    /// Unpacks it into `root/<id>/` (replacing an earlier install) and records where it came from.
    pub fn unpack(&self, root: &Path) -> Result<PathBuf, String> {
        match self.unpack_locked(root) {
            Ok(published) => Ok(published.dir),
            Err(e) => Err(e),
        }
    }

    /// Unpacks and publishes it while keeping the root swap lock held until the guard drops.
    pub fn unpack_locked(&self, root: &Path) -> Result<Published, String> {
        let staging = self.stage(root)?;
        match publish_staged_locked(&staging) {
            Ok(published) => Ok(published),
            Err(e) => {
                let _ = std::fs::remove_dir_all(&staging);
                Err(e)
            }
        }
    }
}

/// Downloads the plugin in a GitHub repository and unpacks it into `root` (see the module docs).
/// Returns its folder; load it with [`crate::load`].
pub fn from_github(url: &str, root: &Path) -> Result<PathBuf, String> {
    let dir = fetch(url, None)?.unpack(root)?;
    clear_pending_consent(&dir)?;
    Ok(dir)
}

/// Downloads the plugin in a GitHub repository (see the module docs) without unpacking it. With
/// `want` (a required add-in's range) and an address naming no release, the newest release
/// whose tag is a version in range is taken; with `*` that's simply the latest.
#[cfg(not(target_arch = "wasm32"))]
#[allow(clippy::disallowed_methods)] // The clock is fine off wasm.
pub fn fetch(url: &str, want: Option<&Range>) -> Result<Fetched, String> {
    let repo = parse_github_url(url)?;
    let api = format!("https://api.github.com/repos/{}/{}", repo.owner, repo.name);
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(std::time::Duration::from_secs(15))
        .timeout_read(std::time::Duration::from_secs(60))
        .user_agent(&format!("WordCraft/{}", env!("CARGO_PKG_VERSION")))
        .build();
    let release = match (&repo.version, want.filter(|r| !r.is_any())) {
        (Version::Latest, Some(range)) => {
            // Follow the pages until one comes back short (a matching release past the first
            // hundred must not read as no such release), stopping at five pages of newest first.
            let mut list: Vec<Json> = Vec::new();
            let mut capped = false;
            for page in 1..=5u32 {
                let batch = get_json(&agent, &format!("{api}/releases?per_page=100&page={page}"))?.unwrap_or(Json::Null);
                let batch = batch.as_array().cloned().unwrap_or_default();
                capped = batch.len() == 100;
                list.extend(batch);
                if !capped {
                    break;
                }
            }
            let (i, _) = crate::requires::pick_release(&list, range).ok_or_else(|| {
                if capped {
                    format!(
                        "{}/{} has no release whose tag is a version in {range} among the newest {} releases (the search stops there)",
                        repo.owner,
                        repo.name,
                        list.len()
                    )
                } else {
                    format!("{}/{} has no release whose tag is a version in {range}", repo.owner, repo.name)
                }
            })?;
            list.get(i).cloned()
        }
        (Version::Latest, None) => get_json(&agent, &format!("{api}/releases/latest"))?,
        (Version::Release(tag), _) => Some(
            get_json(&agent, &format!("{api}/releases/tags/{tag}"))?.ok_or_else(|| format!("{}/{} has no release {tag}", repo.owner, repo.name))?,
        ),
        (Version::Tree(_), _) => None,
    };
    let (download, asset) = match &release {
        Some(r) => {
            let assets = r.get("assets").and_then(Json::as_array).cloned().unwrap_or_default();
            let names: Vec<String> = assets.iter().map(|a| a.get("name").and_then(Json::as_str).unwrap_or("").to_string()).collect();
            match pick_asset(&names, std::env::consts::OS, std::env::consts::ARCH)
                .and_then(|i| Some((assets.get(i)?.get("browser_download_url")?.as_str()?.to_string(), names.get(i)?.clone())))
            {
                Some((u, name)) => (u, Some(name)),
                None => (r.get("zipball_url").and_then(Json::as_str).ok_or("the release has no source zip")?.to_string(), None),
            }
        }
        None => match &repo.version {
            Version::Tree(r) => (format!("{api}/zipball/{r}"), None),
            _ => (format!("{api}/zipball"), None),
        },
    };
    log::info!("downloading plugin from {download}");
    let bytes = get_bytes(&agent, &download)?;
    let manifest = zip_manifest(&bytes)?;
    let tag = release.as_ref().and_then(|r| r.get("tag_name")).and_then(Json::as_str).map(str::to_string);
    let source = json!({
        "url": url.trim(),
        "repository": format!("https://github.com/{}/{}", repo.owner, repo.name),
        "release": tag,
        "asset": asset,
        "download": download,
        "version": manifest.version,
        "installed": std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0),
    });
    Ok(Fetched { manifest, release: tag, source, bytes })
}

#[cfg(target_arch = "wasm32")]
pub fn fetch(_url: &str, _want: Option<&Range>) -> Result<Fetched, String> {
    Err("plugins need the desktop app or the CLI".into())
}

/// A [`Fetched`] made from zip bytes at hand (tests, and installs from a file).
pub fn fetched_from_zip(bytes: Vec<u8>, source: Json) -> Result<Fetched, String> {
    let manifest = zip_manifest(&bytes)?;
    let release = source.get("release").and_then(Json::as_str).map(str::to_string);
    Ok(Fetched { manifest, release, source, bytes })
}

#[cfg(not(target_arch = "wasm32"))]
fn http_error(url: &str, e: ureq::Error) -> String {
    match e {
        ureq::Error::Status(403 | 429, _) => {
            format!("GitHub refused the request ({url}); its limit for anonymous requests may be used up, try again later")
        }
        ureq::Error::Status(404, _) => format!("not found on GitHub ({url}): check the address; private repositories can't be installed"),
        ureq::Error::Status(code, _) => format!("{url}: HTTP {code}"),
        ureq::Error::Transport(t) => format!("{url}: {t}"),
    }
}

/// A GitHub API answer; `None` for 404.
#[cfg(not(target_arch = "wasm32"))]
fn get_json(agent: &ureq::Agent, url: &str) -> Result<Option<Json>, String> {
    match agent.get(url).set("Accept", "application/vnd.github+json").call() {
        Ok(r) => {
            let mut text = String::new();
            r.into_reader().take(8 << 20).read_to_string(&mut text).map_err(|e| format!("{url}: {e}"))?;
            serde_json::from_str(&text).map(Some).map_err(|e| format!("{url}: {e}"))
        }
        Err(ureq::Error::Status(404, _)) => Ok(None),
        Err(e) => Err(http_error(url, e)),
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn get_bytes(agent: &ureq::Agent, url: &str) -> Result<Vec<u8>, String> {
    let r = agent.get(url).call().map_err(|e| http_error(url, e))?;
    let mut bytes = Vec::new();
    r.into_reader().take(MAX_DOWNLOAD + 1).read_to_end(&mut bytes).map_err(|e| format!("{url}: {e}"))?;
    if bytes.len() as u64 > MAX_DOWNLOAD {
        return Err(format!("the download is larger than {} MiB", MAX_DOWNLOAD >> 20));
    }
    Ok(bytes)
}
