//! One-time copy of the Flatpak's old private font store into the shared one.
//!
//! Before the sandbox was given `--filesystem=xdg-data/craft-fonts:create`, the Flatpak kept the
//! suite's font store (installed Language packs and `language-packs.json`) in its private data
//! folder, `~/.var/app/<id>/data/craft-fonts`. The grant mounts the host's shared store over that
//! path, so the old files can't be reached from inside the sandbox any more. The host can still
//! reach both, so the copy runs there, through the host spawn the updater already needs
//! (`--talk-name=org.freedesktop.Flatpak`).
//!
//! It runs from [`super::use_font_store`], so the app and `wordcraft-cli` (which the Flatpak
//! ships too) both do it, whichever starts first.
//!
//! The copy only happens while the shared store has no Language packs of its own, never
//! overwrites anything, never writes to the old store and leaves its files in place.
//! `settings.json` (the choice to allow downloads) is not copied: the person chooses again for
//! the shared store.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// The file in the shared store that says the old packs were handled.
const DONE_FILE: &str = ".wordcraft-private-store-copied";

/// Run by `sh -c` on the host with the old store as `$1`, the shared store as `$2` and the name
/// of the done file as `$3`. It only reads the old store and only deletes staging folders of its
/// own, `$2/.wordcraft-migrating.*`.
///
/// The done file in the shared store says the old packs were handled, so later starts stop at
/// once and a pack removed later isn't brought back. Each run copies into a staging folder of its
/// own (so two runs at once never share one) and moves the entries into place without replacing
/// or nesting into anything, the folder first: a run that stops part-way leaves no
/// `language-packs` entry, so the next start tries again, and the installed record is rebuilt
/// from the pack folders when it is missing. A move that is refused, because something else
/// created the entry meanwhile, is a failure: nothing is marked done and the next start sees the
/// shared store's own packs. Symlinks are not followed, and none is copied, at any depth. Staging
/// folders of runs that were killed are removed a day later.
const SCRIPT: &str = r#"
src=$1
dst=$2
case "$src" in /?*) ;; *) exit 1 ;; esac
case "$dst" in /?*) ;; *) exit 1 ;; esac
case "$3" in ""|*/*) exit 1 ;; esac
done_file="$dst/$3"
[ -e "$done_file" ] && exit 0
have_dir=0
have_json=0
[ -d "$src/language-packs" ] && [ ! -L "$src/language-packs" ] && have_dir=1
[ -f "$src/language-packs.json" ] && [ ! -L "$src/language-packs.json" ] && have_json=1
[ "$have_dir" = 1 ] || [ "$have_json" = 1 ] || exit 0
mkdir -p "$dst" || exit 1
if [ -e "$dst/language-packs" ] || [ -L "$dst/language-packs" ] || [ -e "$dst/language-packs.json" ] || [ -L "$dst/language-packs.json" ]; then
  : > "$done_file"
  exit 0
fi
find "$dst" -maxdepth 1 -type d -name '.wordcraft-migrating.*' -mmin +1440 -prune -exec rm -rf {} + 2>/dev/null
stage=$(mktemp -d "$dst/.wordcraft-migrating.XXXXXX") || exit 1
trap 'rm -rf "$stage"' EXIT
trap 'exit 1' HUP INT TERM
if [ "$have_dir" = 1 ]; then
  cp -RP "$src/language-packs" "$stage/language-packs" || exit 1
  find "$stage/language-packs" -type l -exec rm -f {} + || exit 1
  mv -T -n "$stage/language-packs" "$dst/language-packs" || exit 1
  if [ -e "$stage/language-packs" ]; then exit 1; fi
fi
if [ "$have_json" = 1 ]; then
  cp -P "$src/language-packs.json" "$stage/language-packs.json" || exit 1
  mv -T -n "$stage/language-packs.json" "$dst/language-packs.json" || exit 1
  if [ -e "$stage/language-packs.json" ]; then exit 1; fi
fi
: > "$done_file"
"#;

/// The old private store and the shared store, as host paths, from the sandbox's environment.
/// `None` outside the Flatpak, or when the person named a store with `CRAFT_FONT_STORE` or the
/// folders can't be worked out.
fn store_paths(env: impl Fn(&str) -> Option<OsString>, in_flatpak: bool) -> Option<(PathBuf, PathBuf)> {
    let set = |k: &str| env(k).filter(|v| !v.is_empty()).map(PathBuf::from).filter(|p| p.is_absolute());
    if !in_flatpak || env("CRAFT_FONT_STORE").is_some_and(|v| !v.is_empty()) {
        return None;
    }
    let private = set("XDG_DATA_HOME")?.join("craft-fonts");
    let shared = set("HOST_XDG_DATA_HOME").or_else(|| set("HOME").map(|h| h.join(".local/share")))?.join("craft-fonts");
    (private != shared).then_some((private, shared))
}

fn command(private: &Path, shared: &Path) -> Command {
    let mut cmd = Command::new("flatpak-spawn");
    cmd.arg("--host").arg("sh").arg("-c").arg(SCRIPT).arg("sh").arg::<&OsStr>(private.as_ref()).arg::<&OsStr>(shared.as_ref()).arg(DONE_FILE);
    cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped());
    cmd
}

/// Copy the old private store's Language packs into the shared store, when this is the Flatpak
/// and the shared store has none. Call before the font store is opened. A failure is logged and
/// leaves the old files as they were; the next start tries again.
pub(super) fn migrate_private_store() {
    let in_flatpak = Path::new("/.flatpak-info").exists();
    let Some((private, shared)) = store_paths(|k| std::env::var_os(k), in_flatpak) else { return };
    // The shared store is mounted at the old store's path inside the sandbox, so a done file in
    // it is visible here: nothing to start then.
    if private.join(DONE_FILE).exists() {
        return;
    }
    match command(&private, &shared).output() {
        Ok(out) if out.status.success() => {}
        Ok(out) => log::warn!("couldn't copy the Language packs of the old private font store: {}", String::from_utf8_lossy(&out.stderr).trim()),
        Err(e) => log::warn!("couldn't start the copy of the old private font store: {e}"),
    }
}

#[test]
fn store_paths_come_from_the_sandbox_and_host_data_homes() {
    fn env_of(pairs: &'static [(&'static str, &'static str)]) -> impl Fn(&str) -> Option<OsString> {
        move |k| pairs.iter().find(|(n, _)| *n == k).map(|(_, v)| OsString::from(v))
    }
    let env = env_of(&[("XDG_DATA_HOME", "/h/.var/app/x/data"), ("HOST_XDG_DATA_HOME", "/data"), ("HOME", "/h")]);
    assert_eq!(store_paths(&env, true), Some((PathBuf::from("/h/.var/app/x/data/craft-fonts"), PathBuf::from("/data/craft-fonts"))));
    let base = &[("XDG_DATA_HOME", "/h/.var/app/x/data"), ("HOME", "/h")];
    assert_eq!(store_paths(env_of(base), true).unwrap().1, PathBuf::from("/h/.local/share/craft-fonts"));
    // Nothing to move outside the Flatpak, with a chosen store, or when both stores are one folder.
    assert_eq!(store_paths(env_of(base), false), None);
    let chosen = &[("XDG_DATA_HOME", "/h/.var/app/x/data"), ("HOME", "/h"), ("CRAFT_FONT_STORE", "/s")];
    assert_eq!(store_paths(env_of(chosen), true), None);
    let same = &[("XDG_DATA_HOME", "/h/.local/share"), ("HOME", "/h")];
    assert_eq!(store_paths(env_of(same), true), None);
}

#[test]
fn the_host_script_copies_packs_once_and_never_overwrites() {
    use std::fs;
    use std::time::{Duration, SystemTime};
    fn run(private: &Path, shared: &Path) -> bool {
        Command::new("sh").arg("-c").arg(SCRIPT).arg("sh").arg(private).arg(shared).arg(DONE_FILE).status().unwrap().success()
    }
    fn old_store(root: &Path) -> PathBuf {
        let private = root.join("private");
        fs::create_dir_all(private.join("language-packs/de-DE")).unwrap();
        fs::write(private.join("language-packs/de-DE/pack.toml"), "old").unwrap();
        fs::write(private.join("language-packs.json"), "{}").unwrap();
        fs::write(private.join("settings.json"), "{\"network\":\"on\"}").unwrap();
        private
    }
    /// The names in `dir`, sorted.
    fn names(dir: &Path) -> Vec<String> {
        let mut v: Vec<String> = fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        v.sort();
        v
    }
    let root = std::env::temp_dir().join(format!("wordcraft-flatpak-store-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);

    // The first run copies the packs, not the download choice, and leaves the old store as it was.
    let (one, shared) = (root.join("one"), root.join("one/shared"));
    let private = old_store(&one);
    assert!(run(&private, &shared));
    assert_eq!(fs::read_to_string(shared.join("language-packs/de-DE/pack.toml")).unwrap(), "old");
    assert!(shared.join("language-packs.json").exists());
    assert!(!shared.join("settings.json").exists());
    assert_eq!(names(&shared), [DONE_FILE, "language-packs", "language-packs.json"]);
    assert_eq!(names(&private), ["language-packs", "language-packs.json", "settings.json"]);
    // A pack removed from the shared store later isn't brought back.
    fs::remove_dir_all(shared.join("language-packs")).unwrap();
    assert!(run(&private, &shared));
    assert!(!shared.join("language-packs").exists());

    // A shared store that has packs is left alone, and the old store is not written to.
    let (two, shared) = (root.join("two"), root.join("two/shared"));
    let private = old_store(&two);
    fs::create_dir_all(shared.join("language-packs/fr-FR")).unwrap();
    assert!(run(&private, &shared));
    assert!(!shared.join("language-packs/de-DE").exists());
    assert!(!shared.join("language-packs.json").exists());
    assert_eq!(names(&private), ["language-packs", "language-packs.json", "settings.json"]);

    // A missing or empty old store is not an error and creates nothing.
    let shared = root.join("three/shared");
    assert!(run(&root.join("three/none"), &shared));
    fs::create_dir_all(root.join("three/empty")).unwrap();
    assert!(run(&root.join("three/empty"), &shared));
    assert!(!shared.exists());

    // Staging folders of runs that were killed: one from a day or more ago is deleted, a recent
    // one (maybe a run still going) is left, and nothing else in the shared store is touched.
    let (four, shared) = (root.join("four"), root.join("four/shared"));
    let private = old_store(&four);
    fs::create_dir_all(shared.join(".wordcraft-migrating.old/junk")).unwrap();
    fs::File::open(shared.join(".wordcraft-migrating.old")).unwrap().set_modified(SystemTime::now() - Duration::from_secs(3 * 86_400)).unwrap();
    fs::create_dir_all(shared.join(".wordcraft-migrating.recent")).unwrap();
    fs::write(shared.join("keep.txt"), "mine").unwrap();
    assert!(run(&private, &shared));
    assert!(shared.join("language-packs/de-DE/pack.toml").exists());
    assert_eq!(names(&shared), [".wordcraft-migrating.recent", DONE_FILE, "keep.txt", "language-packs", "language-packs.json"]);
    assert_eq!(fs::read_to_string(shared.join("keep.txt")).unwrap(), "mine");

    // A symlink inside a pack is not copied, and not followed.
    let (five, shared) = (root.join("five"), root.join("five/shared"));
    let private = old_store(&five);
    std::os::unix::fs::symlink("/outside/missing", private.join("language-packs/de-DE/linked")).unwrap();
    std::os::unix::fs::symlink("/", private.join("language-packs/root")).unwrap();
    assert!(run(&private, &shared));
    assert_eq!(names(&shared.join("language-packs")), ["de-DE"]);
    assert_eq!(names(&shared.join("language-packs/de-DE")), ["pack.toml"]);
    assert_eq!(names(&private.join("language-packs/de-DE")), ["linked", "pack.toml"]);

    // Two runs at once each stage on their own: both succeed or fail whole, never leave a
    // half-copied `language-packs`, and leave no staging folder.
    let (six, shared) = (root.join("six"), root.join("six/shared"));
    let private = old_store(&six);
    for i in 0..20 {
        fs::write(private.join(format!("language-packs/de-DE/f{i}")), "x".repeat(1000)).unwrap();
    }
    let (a, b) = std::thread::scope(|s| {
        let a = s.spawn(|| run(&private, &shared));
        let b = s.spawn(|| run(&private, &shared));
        (a.join().unwrap(), b.join().unwrap())
    });
    assert!(a || b);
    assert_eq!(names(&shared.join("language-packs/de-DE")).len(), 21);
    assert!(!names(&shared).iter().any(|n| n.starts_with(".wordcraft-migrating")));
    assert!(!shared.join("language-packs/language-packs").exists());

    let _ = fs::remove_dir_all(&root);
}
