//! One-time copy of the Flatpak's old private font store into the shared one.
//!
//! Before the sandbox was given `--filesystem=xdg-data/craft-fonts:create`, the Flatpak kept the
//! suite's font store (installed Language packs and `language-packs.json`) in its private data
//! folder, `~/.var/app/<id>/data/craft-fonts`. The grant mounts the host's shared store over that
//! path, so the old files can't be reached from inside the sandbox any more. The host can still
//! reach them, through the host spawn the updater already needs
//! (`--talk-name=org.freedesktop.Flatpak`). The host only reads: it copies the old store into a
//! folder of the app's own cache, and the sandbox writes the shared store from there, with no more
//! access than the sandbox has.
//!
//! An attempt goes ahead only when the folder the sandbox sees at that path is the host's shared
//! store and can be written, so a revoked or read-only grant skips it.
//!
//! It runs from [`super::use_font_store`], so both the app and `wordcraft-cli` try it at startup
//! until the shared store has a completion marker. The marker is also written when there is
//! nothing to copy. Startup waits at most five seconds for an attempt, and a separate deadline
//! stops the host copy itself; packs already copied to the cache are still moved into the shared
//! store, in the background if startup has stopped waiting. The next startup retries the rest.
//!
//! The copy adds missing locales and leaves existing shared entries and the old store intact. A
//! locale that was copied, seen in the shared store by an attempt or removed there by WordCraft
//! is recorded as handled, so a retry doesn't bring a removed pack back. WordCraft reads the
//! installed packs from their folders. The private installed record is copied into an empty
//! shared pack store only. The shared store keeps its own download setting.

use std::ffi::{OsStr, OsString};
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::io::link_safe::{Dir, copy_dir, copy_file, create_dir_all, discard, is_dir, is_file, mark, names, present, rename};

pub(super) const STARTUP_WAIT: Duration = Duration::from_secs(5);

/// The file in the shared store that says the old packs were handled.
pub(super) const DONE_FILE: &str = ".wordcraft-private-store-copied";
/// The folder in the shared store with one empty file for each handled locale, until [`DONE_FILE`].
pub(super) const HANDLED_DIR: &str = ".wordcraft-private-store-handled";
/// The folder in the shared store where a pack is put together before it is moved into place.
pub(super) const PARTIAL_DIR: &str = ".wordcraft-migrating";
/// The file [`SCRIPT`] leaves in the cache folder when it has copied everything it had to.
const STAGED_FILE: &str = "complete";
const PACKS_DIR: &str = "language-packs";
const RECORD: &str = "language-packs.json";

/// Run by `sh -c` on the host: succeeds when the shared store `$1` is the folder the sandbox
/// identified as `$2` (device and inode).
pub(super) const PROBE: &str = r#"[ "$(stat -L -c %d:%i -- "$1" 2>/dev/null)" = "$2" ]"#;

/// Run by `sh -c` on the host with the old store as `$1`, an empty folder in the app's cache as
/// `$2` and the shared store's record of handled locales as `$3`. It writes only into `$2`.
///
/// Each pack not yet handled is copied, then renamed into `$2/language-packs`, so what is there is
/// complete even when the deadline stops the run. Symlinks at the top are skipped; the sandbox
/// skips the ones inside a pack.
pub(super) const SCRIPT: &str = r#"
src=$1
stage=$2
handled=$3
case "$src" in /?*) ;; *) exit 1 ;; esac
case "$stage" in /?*) ;; *) exit 1 ;; esac
case "$handled" in /?*) ;; *) exit 1 ;; esac
[ -d "$stage" ] || exit 1
src_packs="$src/language-packs"
src_record="$src/language-packs.json"
read_source() {
  have_dir=0
  have_record=0
  if [ ! -L "$src_packs" ] && [ -d "$src_packs" ]; then have_dir=1; fi
  if [ ! -L "$src_record" ] && [ -f "$src_record" ]; then have_record=1; fi
}
read_source
if [ "$have_dir" = 0 ] && [ "$have_record" = 0 ]; then
  # A failed lookup can look like a missing store. Check that the nearest existing
  # directory and its entries can be read before treating the absence as final.
  ancestor="$src"
  while [ "$ancestor" != / ] && [ ! -e "$ancestor" ] && [ ! -L "$ancestor" ]; do
    ancestor=${ancestor%/*}
    ancestor=${ancestor:-/}
  done
  [ -d "$ancestor" ] && [ -x "$ancestor" ] || exit 1
  find -H "$ancestor" -maxdepth 1 -ls >/dev/null || exit 1
  read_source
fi
if [ "$have_record" = 1 ]; then
  cp -P "$src_record" "$stage/language-packs.json" || exit 1
fi
if [ "$have_dir" = 1 ]; then
  [ -r "$src_packs" ] && [ -x "$src_packs" ] && [ ! -L "$src_packs" ] || exit 1
  mkdir "$stage/language-packs" || exit 1
  for pack in "$src_packs"/*; do
    [ ! -L "$pack" ] && [ -d "$pack" ] || continue
    name=${pack##*/}
    if [ -e "$handled/$name" ]; then continue; fi
    cp -RP "$pack" "$stage/part" || exit 1
    mv -T "$stage/part" "$stage/language-packs/$name" || exit 1
  done
fi
: > "$stage/complete"
"#;

/// The folders of one migration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Stores {
    /// The font store as the sandbox sees it: the shared one, when the grant is in effect.
    pub mount: PathBuf,
    /// The old private store, as the host sees it (the same path as `mount`).
    pub private: PathBuf,
    /// The shared store's path on the host.
    pub shared: PathBuf,
    /// Where the host copies the old store: in the app's cache, at the same path on both sides.
    /// Each attempt uses a folder of its own in it.
    pub stage: PathBuf,
}

/// The stores of a migration, from the sandbox's environment. `None` outside the Flatpak, or when
/// the person named a store with `CRAFT_FONT_STORE` or the folders can't be worked out.
pub(super) fn store_paths(env: impl Fn(&str) -> Option<OsString>, in_flatpak: bool) -> Option<Stores> {
    let set = |k: &str| env(k).filter(|v| !v.is_empty()).map(PathBuf::from).filter(|p| p.is_absolute());
    if !in_flatpak || env("CRAFT_FONT_STORE").is_some_and(|v| !v.is_empty()) {
        return None;
    }
    let private = set("XDG_DATA_HOME")?.join("craft-fonts");
    let shared = set("HOST_XDG_DATA_HOME").or_else(|| set("HOME").map(|h| h.join(".local/share")))?.join("craft-fonts");
    let stage = set("XDG_CACHE_HOME")?.join("craft-fonts-migration");
    (private != shared).then(|| Stores { mount: private.clone(), private, shared, stage })
}

fn flatpak_stores() -> Option<Stores> {
    store_paths(|k| std::env::var_os(k), Path::new("/.flatpak-info").exists())
}

/// The command that runs a program on the host.
pub(super) fn flatpak_host() -> Command {
    let mut cmd = Command::new("flatpak-spawn");
    cmd.arg("--host");
    cmd
}

/// `script` with `args`, run through `host`.
fn on_host(mut host: Command, limit: Duration, script: &str, args: &[&OsStr]) -> Command {
    // Keep the host timer independent of the client so it can stop the whole copy if the
    // sandbox kills flatpak-spawn before the host command exits.
    host.args(["timeout", "--kill-after=1s", &format!("{}s", limit.as_secs()), "sh", "-c", script, "sh"])
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null());
    host
}

/// Staging can outlast startup on slow storage. Bound a stuck client too, allowing the host
/// timer and its one-second kill grace to finish first.
pub(super) fn host_copy(host: Command, args: &[&OsStr], now: Instant) -> (Command, Instant) {
    let limit = Duration::from_secs(60);
    (on_host(host, limit, SCRIPT, args), now + limit + Duration::from_secs(2))
}

fn timeout_error() -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, "the startup wait expired")
}

/// Do `work`, which gets the deadline, off the startup thread. Neither a stalled spawn, a child
/// that is slow to exit after being killed nor a slow copy can extend the caller's wait.
pub(super) fn run_with_deadline<T: Send + 'static>(wait: Duration, work: impl FnOnce(Instant) -> io::Result<T> + Send + 'static) -> io::Result<T> {
    let deadline = Instant::now() + wait;
    let (result, completed) = mpsc::channel();
    std::thread::Builder::new().name("flatpak-store-copy".into()).spawn(move || {
        // Nobody is left to report a late failure to, so log it here.
        if let Err(mpsc::SendError(Err(e))) = result.send(work(deadline)) {
            log::warn!("couldn't copy the Language packs of the old private font store: {e}");
        }
    })?;
    completed.recv_timeout(deadline.saturating_duration_since(Instant::now())).map_err(|e| match e {
        mpsc::RecvTimeoutError::Timeout => timeout_error(),
        mpsc::RecvTimeoutError::Disconnected => io::Error::other("the migration worker exited without a result"),
    })?
}

/// Run `cmd` until it exits or `deadline` passes, when it is killed.
pub(super) fn wait_for_child(cmd: &mut Command, deadline: Instant) -> io::Result<ExitStatus> {
    if Instant::now() >= deadline {
        return Err(timeout_error());
    }
    let mut child = cmd.spawn()?;
    let error = loop {
        match child.try_wait() {
            Ok(Some(status)) => return Ok(status),
            Ok(None) => {}
            Err(e) => break e,
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break timeout_error();
        }
        std::thread::sleep(remaining.min(Duration::from_millis(20)));
    };
    let _ = child.kill();
    let _ = child.wait();
    Err(error)
}

fn succeed(mut cmd: Command, deadline: Instant, failure: &str) -> io::Result<()> {
    let status = wait_for_child(&mut cmd, deadline)?;
    if status.success() { Ok(()) } else { Err(io::Error::other(format!("{failure}: {status}"))) }
}

fn is_finished(store: &Path) -> bool {
    is_file(&store.join(DONE_FILE))
}

/// `name` is, or was, in the shared store: never copy it again, nor move a waiting copy there.
fn handle(store: &Dir, name: &OsStr) -> io::Result<()> {
    mark(&store.child(HANDLED_DIR)?.path(name))?;
    discard(&store.child(PARTIAL_DIR)?.path(name))
}

/// Move the finished, recorded copy of `name` into place. A pack that arrived meanwhile stays.
fn place(store: &Dir, partial: &Dir, name: &OsStr) -> io::Result<()> {
    let from = partial.path(name);
    if !is_dir(&from)? {
        return discard(&from);
    }
    let packs = store.child(PACKS_DIR)?;
    let to = packs.path(name);
    if present(&to)? { discard(&from) } else { rename(&from, &to) }
}

/// Add the packs the host copied to `stage` to the store, each locale at most once. A copy is
/// recorded as handled when it is complete and before it is moved into place, so a retry can tell
/// a waiting copy from a pack that was moved there and removed since.
fn publish(store: &Dir, stage: &Path) -> io::Result<()> {
    let partial = store.child(PARTIAL_DIR)?;
    let handled = store.child(HANDLED_DIR)?;
    for name in names(&partial.path("."))? {
        if present(&handled.path(&name))? {
            place(store, &partial, &name)?;
        } else {
            discard(&partial.path(&name))?;
        }
    }
    let staged = stage.join(PACKS_DIR);
    for name in names(&staged)? {
        let from = staged.join(&name);
        if present(&handled.path(&name))? || !is_dir(&from)? {
            continue;
        }
        copy_dir(&from, &partial, &name)?;
        mark(&handled.path(&name))?;
        place(store, &partial, &name)?;
    }
    Ok(())
}

/// One attempt to migrate. `host` makes the command that runs a program on the host.
pub(super) fn migrate(stores: &Stores, host: impl Fn() -> Command, deadline: Instant) -> io::Result<()> {
    if is_finished(&stores.mount) {
        return Ok(());
    }
    // Before writing anything: the folder held here must be the host's shared store.
    let store = Dir::root(&stores.mount)?;
    let identity = OsString::from(store.identity()?);
    let probe = on_host(host(), Duration::from_secs(4), PROBE, &[stores.shared.as_os_str(), &identity]);
    succeed(probe, deadline, "the shared font store isn't mounted here")?;
    // Only one migration may use the staging area at a time. Hold the store's own lock
    // just while examining or changing the shared packs. A read-only mount fails here.
    store.lock_directory()?;
    let lock = store.lock(".lock")?;
    if is_finished(&stores.mount) {
        return Ok(());
    }
    for name in names(&store.path(PACKS_DIR))? {
        if !name.as_encoded_bytes().starts_with(b".") {
            handle(&store, &name)?;
        }
    }
    drop(lock);
    discard(&stores.stage)?;
    // A new name each time: a host copy left running by an earlier attempt can't write into it.
    let stamp = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos();
    let stage = stores.stage.join(format!("{}-{stamp}", std::process::id()));
    create_dir_all(&stage)?;
    let handled = stores.shared.join(HANDLED_DIR);
    let args = [stores.private.as_os_str(), stage.as_os_str(), handled.as_os_str()];
    let (copy, copy_deadline) = host_copy(host(), &args, Instant::now());
    let copied = succeed(copy, copy_deadline, "the host copy didn't finish");
    let _lock = store.lock(".lock")?;
    // An install may have populated the store while the host was copying.
    let record = store.path(RECORD);
    let empty = !present(&store.path(PACKS_DIR))? && !present(&record)?;
    // Whatever the host finished is added, even when its deadline stopped it.
    publish(&store, &stage)?;
    copied?;
    if !present(&stage.join(STAGED_FILE))? {
        return Err(io::Error::other("the host's copy isn't visible in the app's cache"));
    }
    let staged_record = stage.join(RECORD);
    if empty && is_file(&staged_record) && !present(&record)? {
        let partial = store.child(PARTIAL_DIR)?;
        let waiting = partial.path(".record");
        discard(&waiting)?;
        copy_file(&staged_record, &waiting)?;
        rename(&waiting, &record)?;
    }
    mark(&store.path(DONE_FILE))?;
    // Only tidying: nothing reads these once the marker is there.
    for leftover in [store.path(PARTIAL_DIR), store.path(HANDLED_DIR), stores.stage.clone()] {
        if let Err(e) = discard(&leftover) {
            log::warn!("couldn't delete a leftover of the font store migration: {e}");
        }
    }
    Ok(())
}

/// Record that `locale` is about to be removed from `store`, while a migration is unfinished.
pub(super) fn keep_removed(store: &Path, locale: &str) -> io::Result<()> {
    let name = Path::new(locale);
    // A single folder name, of a pack that is there.
    if name.file_name() != Some(name.as_os_str()) || is_finished(store) || !store.join(PACKS_DIR).join(name).is_dir() {
        return Ok(());
    }
    handle(&Dir::root(store)?, name.as_os_str())
}

/// A pack is about to be removed from `store`: an unfinished migration must not bring it back.
pub(super) fn removing(store: &Path, locale: &str) {
    if flatpak_stores().is_some_and(|s| s.mount == store)
        && let Err(e) = keep_removed(store, locale)
    {
        log::warn!("couldn't record the removal of the {locale} pack for the font store migration: {e}");
    }
}

/// Attempt the Flatpak's private store migration before opening the shared store.
/// A failure or timeout is logged and the next startup retries unfinished work.
pub(super) fn migrate_private_store() {
    let Some(stores) = flatpak_stores() else { return };
    // The shared store is mounted at the old store's path inside the sandbox, so a done file in
    // it is visible here: nothing to start then.
    if is_finished(&stores.mount) {
        return;
    }
    if let Err(e) = run_with_deadline(STARTUP_WAIT, move |deadline| migrate(&stores, flatpak_host, deadline)) {
        log::warn!("the Language pack migration did not finish during startup: {e}");
    }
}
