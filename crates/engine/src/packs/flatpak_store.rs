//! One-time copy of the Flatpak's old private font store into the shared one.
//!
//! Before the sandbox was given `--filesystem=xdg-data/craft-fonts:create`, the Flatpak kept the
//! suite's font store (installed Language packs and `language-packs.json`) in its private data
//! folder, `~/.var/app/<id>/data/craft-fonts`. The grant mounts the host's shared store over that
//! path, so the old files can't be reached from inside the sandbox any more. The host can still
//! reach both, so the copy runs there, through the host spawn the updater already needs
//! (`--talk-name=org.freedesktop.Flatpak`).
//!
//! It runs from [`super::use_font_store`], so both the app and `wordcraft-cli` try it at startup
//! until the shared store has a completion marker. The host also writes the marker if the shared
//! store exists and there is nothing to copy. Startup waits at most five seconds for an attempt,
//! and a separate deadline stops the host copy itself. The next startup retries unfinished work.
//!
//! The copy adds missing locales and leaves existing shared entries and the old store intact.
//! WordCraft reads the installed packs from their folders. The private installed record is copied
//! into an empty shared pack store only. The shared store keeps its own download setting.

use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

pub(super) const STARTUP_WAIT: Duration = Duration::from_secs(5);

/// The file in the shared store that says the old packs were handled.
pub(super) const DONE_FILE: &str = ".wordcraft-private-store-copied";

/// Run by `sh -c` on the host with the old store as `$1`, the shared store as `$2` and the name
/// of the done file as `$3`. It only reads the old store and only deletes staging folders of its
/// own, `$2/.wordcraft-migrating.*`.
///
/// Take the shared font store's `.lock` so an install, removal or second migration cannot race
/// with publication. Stage each missing locale before moving it into place without replacing or
/// nesting into anything. An interrupted run leaves any published locales complete and retries the
/// rest on the next launch. Only a finished run writes the marker, so a later removal stays removed.
/// Symlinks are skipped at every depth. Later runs clean up old staging folders.
pub(super) const SCRIPT: &str = r#"
src=$1
dst=$2
case "$src" in /?*) ;; *) exit 1 ;; esac
case "$dst" in /?*) ;; *) exit 1 ;; esac
case "$3" in ""|*/*) exit 1 ;; esac
done_file="$dst/$3"
finished() { [ ! -L "$done_file" ] && [ -f "$done_file" ]; }
finished && exit 0
src_packs="$src/language-packs"
src_record="$src/language-packs.json"
dst_record="$dst/language-packs.json"
read_source() {
  have_dir=0
  have_record=0
  if [ ! -L "$src_packs" ] && [ -d "$src_packs" ]; then have_dir=1; fi
  if [ ! -L "$src_record" ] && [ -f "$src_record" ]; then have_record=1; fi
}
have_source() { [ "$have_dir" = 1 ] || [ "$have_record" = 1 ]; }
if [ ! -d "$dst" ]; then
  read_source
  have_source || exit 0
  mkdir -p "$dst" || exit 1
fi
cd -P "$dst" || exit 1
dst_packs="$PWD/language-packs"
[ ! -L "$dst/.lock" ] || exit 1
exec 9>> "$dst/.lock"
flock -x 9 || exit 1
finished && exit 0
read_source
if ! have_source; then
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
if have_source; then
  find "$dst" -maxdepth 1 -type d -name '.wordcraft-migrating.*' -mmin +1440 -prune -exec rm -rf {} + 2>/dev/null
fi
stage=$(mktemp -d "$dst/.wordcraft-migrating.XXXXXX") || exit 1
trap 'rm -rf "$stage"' EXIT
trap 'exit 1' HUP INT TERM

# An old record only describes the private store. For an existing shared store, keep its record
# and let WordCraft discover the added packs from their folders.
if [ "$have_record" = 1 ] && [ ! -e "$dst_packs" ] && [ ! -L "$dst_packs" ] && [ ! -e "$dst_record" ] && [ ! -L "$dst_record" ]; then
  cp -P "$src_record" "$stage/record" || exit 1
  [ ! -L "$stage/record" ] || exit 1
fi
if [ "$have_dir" = 1 ]; then
  [ -r "$src_packs" ] && [ -x "$src_packs" ] && [ ! -L "$src_packs" ] || exit 1
  [ ! -L "$dst_packs" ] && mkdir -p "$dst_packs" || exit 1
  # Publish relative to the opened directory so a replaced path cannot redirect the moves.
  cd -P "$dst_packs" && [ "$PWD" = "$dst_packs" ] || exit 1
  for pack in "$src_packs"/*; do
    [ ! -L "$pack" ] && [ -d "$pack" ] || continue
    dest="./${pack##*/}"
    if [ -e "$dest" ] || [ -L "$dest" ]; then continue; fi
    cp -RP "$pack" "$stage/pack" || exit 1
    [ ! -L "$stage/pack" ] || exit 1
    find "$stage/pack" -type l -exec rm -f {} + || exit 1
    mv -T -n "$stage/pack" "$dest" || exit 1
    [ ! -e "$stage/pack" ] || exit 1
  done
  [ ! -L "$dst_packs" ] && [ "$dst_packs" -ef . ] || exit 1
fi
if [ -f "$stage/record" ]; then
  mv -T -n "$stage/record" "$dst_record" || exit 1
  [ ! -e "$stage/record" ] || exit 1
fi
: > "$stage/done" || exit 1
mv -T -n "$stage/done" "$done_file" || exit 1
[ ! -e "$stage/done" ]
"#;

/// The old private store and the shared store, as host paths, from the sandbox's environment.
/// `None` outside the Flatpak, or when the person named a store with `CRAFT_FONT_STORE` or the
/// folders can't be worked out.
pub(super) fn store_paths(env: impl Fn(&str) -> Option<OsString>, in_flatpak: bool) -> Option<(PathBuf, PathBuf)> {
    let set = |k: &str| env(k).filter(|v| !v.is_empty()).map(PathBuf::from).filter(|p| p.is_absolute());
    if !in_flatpak || env("CRAFT_FONT_STORE").is_some_and(|v| !v.is_empty()) {
        return None;
    }
    let private = set("XDG_DATA_HOME")?.join("craft-fonts");
    let shared = set("HOST_XDG_DATA_HOME").or_else(|| set("HOME").map(|h| h.join(".local/share")))?.join("craft-fonts");
    (private != shared).then_some((private, shared))
}

pub(super) fn command(private: &Path, shared: &Path) -> Command {
    let mut cmd = Command::new("flatpak-spawn");
    // Keep the host timer independent of the client so it can stop the whole copy if the
    // sandbox kills flatpak-spawn before the host command exits.
    cmd.args(["--host", "timeout", "--kill-after=1s", "4s", "sh", "-c", SCRIPT, "sh"])
        .arg(private)
        .arg(shared)
        .arg(DONE_FILE)
        .stdin(Stdio::null())
        .stdout(Stdio::null());
    cmd
}

fn timeout_error() -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, "the startup wait expired")
}

/// Keep spawning and reaping the client off the startup thread. Neither a stalled spawn nor a
/// child that is slow to exit after being killed can extend the caller's wait.
pub(super) fn run_with_deadline(mut cmd: Command, wait: Duration) -> io::Result<ExitStatus> {
    let deadline = Instant::now() + wait;
    let (result, completed) = mpsc::channel();
    std::thread::Builder::new().name("flatpak-store-copy".into()).spawn(move || {
        let _ = result.send(wait_for_child(&mut cmd, deadline));
    })?;
    completed.recv_timeout(deadline.saturating_duration_since(Instant::now())).map_err(|e| match e {
        mpsc::RecvTimeoutError::Timeout => timeout_error(),
        mpsc::RecvTimeoutError::Disconnected => io::Error::other("the migration worker exited without a result"),
    })?
}

fn wait_for_child(cmd: &mut Command, deadline: Instant) -> io::Result<ExitStatus> {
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

/// Attempt the Flatpak's private store migration before opening the shared store.
/// A failure or timeout is logged and the next startup retries unfinished work.
pub(super) fn migrate_private_store() {
    let in_flatpak = Path::new("/.flatpak-info").exists();
    let Some((private, shared)) = store_paths(|k| std::env::var_os(k), in_flatpak) else { return };
    // The shared store is mounted at the old store's path inside the sandbox, so a done file in
    // it is visible here: nothing to start then.
    if private.join(DONE_FILE).symlink_metadata().is_ok_and(|m| m.is_file()) {
        return;
    }
    match run_with_deadline(command(&private, &shared), STARTUP_WAIT) {
        Ok(status) if status.success() => {}
        Ok(status) => log::warn!("couldn't copy the Language packs of the old private font store: {status}"),
        Err(e) => log::warn!("couldn't copy the Language packs of the old private font store: {e}"),
    }
}
