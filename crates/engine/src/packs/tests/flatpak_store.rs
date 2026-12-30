use std::ffi::{OsStr, OsString};
use std::fs;
use std::io;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use super::super::flatpak_store::{
    DONE_FILE, HANDLED_DIR, PARTIAL_DIR, SCRIPT, STARTUP_WAIT, Stores, flatpak_host, host_copy, keep_removed, migrate, run_with_deadline,
    store_paths, wait_for_child,
};

#[test]
fn store_paths_come_from_the_sandbox_and_host_data_homes() {
    fn env_of(pairs: &'static [(&'static str, &'static str)]) -> impl Fn(&str) -> Option<OsString> {
        move |k| pairs.iter().find(|(n, _)| *n == k).map(|(_, v)| OsString::from(v))
    }
    let env = env_of(&[("XDG_DATA_HOME", "/h/.var/app/x/data"), ("XDG_CACHE_HOME", "/c"), ("HOST_XDG_DATA_HOME", "/data"), ("HOME", "/h")]);
    let private = PathBuf::from("/h/.var/app/x/data/craft-fonts");
    let stores = Stores { mount: private.clone(), private, shared: "/data/craft-fonts".into(), stage: "/c/craft-fonts-migration".into() };
    assert_eq!(store_paths(&env, true), Some(stores));
    let base = &[("XDG_DATA_HOME", "/h/.var/app/x/data"), ("XDG_CACHE_HOME", "/c"), ("HOME", "/h")];
    assert_eq!(store_paths(env_of(base), true).unwrap().shared, PathBuf::from("/h/.local/share/craft-fonts"));
    // Nothing to move outside the Flatpak, with a chosen store, or when both stores are one folder.
    assert_eq!(store_paths(env_of(base), false), None);
    let chosen = &[("XDG_DATA_HOME", "/h/.var/app/x/data"), ("XDG_CACHE_HOME", "/c"), ("HOME", "/h"), ("CRAFT_FONT_STORE", "/s")];
    assert_eq!(store_paths(env_of(chosen), true), None);
    let same = &[("XDG_DATA_HOME", "/h/.local/share"), ("XDG_CACHE_HOME", "/c"), ("HOME", "/h")];
    assert_eq!(store_paths(env_of(same), true), None);
}

/// The host runs a script under a timer of its own.
#[test]
fn the_host_command_runs_the_script_under_its_own_timer() {
    let now = Instant::now();
    let (cmd, deadline) = host_copy(flatpak_host(), &[OsStr::new("/old"), OsStr::new("/stage")], now);
    assert_eq!(cmd.get_program(), "flatpak-spawn");
    let args: Vec<String> = cmd.get_args().map(|a| a.to_string_lossy().into_owned()).collect();
    let timer = &args[3];
    assert_eq!(args, ["--host", "timeout", "--kill-after=1s", timer, "sh", "-c", SCRIPT, "sh", "/old", "/stage"]);
    let limit = Duration::from_secs(timer.strip_suffix('s').unwrap().parse().unwrap());
    assert!(limit > STARTUP_WAIT);
    assert!(deadline > now + limit + Duration::from_secs(1));
}

/// The stores of a sandbox whose grant is in effect: it sees the shared store at its own path.
fn granted(root: &Path, private: &Path, shared: &Path) -> Stores {
    fs::create_dir_all(shared).unwrap();
    Stores { mount: shared.into(), private: private.into(), shared: shared.into(), stage: root.join("cache/migration") }
}

/// The host is this machine: `env` runs the command it is given.
fn here() -> Command {
    Command::new("env")
}

fn attempt(stores: &Stores, host: impl Fn() -> Command) -> io::Result<()> {
    migrate(stores, host, Instant::now() + Duration::from_secs(60))
}

fn run(stores: &Stores) -> bool {
    attempt(stores, here).is_ok()
}

#[test]
fn an_install_during_host_staging_keeps_its_pack_and_record() {
    let root = test_root("install-during-copy");
    let shared = root.join("shared");
    let private = old_store(&root);
    add_french(&private);
    let stores = granted(&root, &private, &shared);
    let probe = std::cell::Cell::new(true);
    let host = || {
        if !probe.replace(false) {
            let lock = fs::File::options().write(true).open(shared.join(".lock")).unwrap();
            lock.try_lock().expect("an install can take the store lock during the host copy");
            fs::create_dir_all(shared.join("language-packs/de-DE")).unwrap();
            fs::write(shared.join("language-packs/de-DE/pack.toml"), "installed").unwrap();
            fs::write(shared.join("language-packs.json"), "new record").unwrap();
        }
        here()
    };
    attempt(&stores, host).unwrap();
    assert_eq!(fs::read_to_string(shared.join("language-packs/de-DE/pack.toml")).unwrap(), "installed");
    assert_eq!(fs::read_to_string(shared.join("language-packs/fr-FR/pack.toml")).unwrap(), "French");
    assert_eq!(fs::read_to_string(shared.join("language-packs.json")).unwrap(), "new record");
    let _ = fs::remove_dir_all(&root);
}

fn old_store(root: &Path) -> PathBuf {
    let private = root.join("private");
    fs::create_dir_all(private.join("language-packs/de-DE")).unwrap();
    fs::write(private.join("language-packs/de-DE/pack.toml"), "old").unwrap();
    fs::write(private.join("language-packs.json"), "{}").unwrap();
    fs::write(private.join("settings.json"), "{\"network\":\"on\"}").unwrap();
    private
}

fn add_french(private: &Path) {
    fs::create_dir_all(private.join("language-packs/fr-FR")).unwrap();
    fs::write(private.join("language-packs/fr-FR/pack.toml"), "French").unwrap();
}

/// The names in `dir`, sorted.
fn names(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    v.sort();
    v
}

fn test_root(case: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!("wordcraft-flatpak-store-{}-{case}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    root
}

#[test]
fn the_host_script_copies_packs_once_and_never_overwrites() {
    let root = test_root("copy");
    // The first run copies the packs, not the download choice, and leaves the old store as it was.
    let (one, shared) = (root.join("one"), root.join("one/shared"));
    let private = old_store(&one);
    let stores = granted(&one, &private, &shared);
    assert!(run(&stores));
    assert_eq!(fs::read_to_string(shared.join("language-packs/de-DE/pack.toml")).unwrap(), "old");
    assert!(shared.join("language-packs.json").exists());
    assert!(!shared.join("settings.json").exists());
    assert_eq!(names(&shared), [".lock", DONE_FILE, "language-packs", "language-packs.json"]);
    assert_eq!(names(&private), ["language-packs", "language-packs.json", "settings.json"]);
    assert!(!stores.stage.exists());
    // A pack removed from the shared store later isn't brought back.
    fs::remove_dir_all(shared.join("language-packs")).unwrap();
    assert!(run(&stores));
    assert!(!shared.join("language-packs").exists());

    // A missing or empty old store does not create a shared store: with none to mount, the
    // sandbox sees the old store at its path.
    let shared = root.join("five/shared");
    let empty = root.join("five/empty");
    fs::create_dir_all(&empty).unwrap();
    for private in [root.join("five/none"), empty] {
        let stores = Stores { mount: private.clone(), private, shared: shared.clone(), stage: root.join("five/cache") };
        assert!(!run(&stores));
    }
    assert!(!shared.exists());

    // Nothing else in the shared store is touched.
    let (two, shared) = (root.join("two"), root.join("two/shared"));
    let stores = granted(&two, &old_store(&two), &shared);
    fs::create_dir_all(shared.join(".wordcraft-migrating.recent")).unwrap();
    fs::write(shared.join("keep.txt"), "mine").unwrap();
    assert!(run(&stores));
    assert!(shared.join("language-packs/de-DE/pack.toml").exists());
    assert_eq!(names(&shared), [".lock", ".wordcraft-migrating.recent", DONE_FILE, "keep.txt", "language-packs", "language-packs.json"]);
    assert_eq!(fs::read_to_string(shared.join("keep.txt")).unwrap(), "mine");

    // A symlink inside a pack is not copied, and not followed.
    let (three, shared) = (root.join("three"), root.join("three/shared"));
    let private = old_store(&three);
    symlink("/outside/missing", private.join("language-packs/de-DE/linked")).unwrap();
    symlink("/", private.join("language-packs/root")).unwrap();
    assert!(run(&granted(&three, &private, &shared)));
    assert_eq!(names(&shared.join("language-packs")), ["de-DE"]);
    assert_eq!(names(&shared.join("language-packs/de-DE")), ["pack.toml"]);
    assert_eq!(names(&private.join("language-packs/de-DE")), ["linked", "pack.toml"]);

    // Two concurrent runs serialize and leave a complete pack and no leftover.
    let (four, shared) = (root.join("four"), root.join("four/shared"));
    let private = old_store(&four);
    for i in 0..20 {
        fs::write(private.join(format!("language-packs/de-DE/f{i}")), "x".repeat(1000)).unwrap();
    }
    let stores = granted(&four, &private, &shared);
    let (a, b) = std::thread::scope(|s| {
        let a = s.spawn(|| run(&stores));
        let b = s.spawn(|| run(&stores));
        (a.join().unwrap(), b.join().unwrap())
    });
    assert!(a && b);
    assert_eq!(names(&shared.join("language-packs/de-DE")).len(), 21);
    assert_eq!(names(&shared), [".lock", DONE_FILE, "language-packs", "language-packs.json"]);
    assert!(!names(&shared).iter().any(|n| n.starts_with(".wordcraft-migrating")));
    assert!(!shared.join("language-packs/language-packs").exists());

    let _ = fs::remove_dir_all(&root);
}

/// A revoked or read-only grant (`flatpak override`) leaves both stores alone.
#[test]
fn the_migration_needs_the_shared_store_mounted_writable() {
    let root = test_root("grant");
    let private = old_store(&root);
    let shared = root.join("shared");
    fs::create_dir_all(&shared).unwrap();
    // Revoked: the sandbox sees its private folder at the store path.
    let revoked = Stores { mount: private.clone(), private: private.clone(), shared: shared.clone(), stage: root.join("cache/migration") };
    assert!(!run(&revoked));
    assert_eq!(names(&private), ["language-packs", "language-packs.json", "settings.json"]);
    assert!(names(&shared).is_empty());
    assert!(!revoked.stage.exists());

    // Read-only: nobody can make a file in `/proc`, as on a read-only mount. The host is asked
    // which folder it is, and then not to copy anything.
    let read_only = Stores { mount: "/proc".into(), private, shared: "/proc".into(), stage: root.join("cache/migration") };
    let calls = std::cell::Cell::new(0);
    let counted = || {
        calls.set(calls.get() + 1);
        here()
    };
    assert!(attempt(&read_only, counted).is_err());
    assert_eq!(calls.get(), 1);
    assert!(!read_only.stage.exists());

    let _ = fs::remove_dir_all(&root);
}

/// Links put where the migration writes, while the host copies, change nothing they point at.
#[test]
fn a_substituted_entry_cannot_change_an_unrelated_file() {
    let root = test_root("substituted");
    // Runs `$3…` on the host, first putting a link to `$1` at `$2` when it is the copy.
    let plant = r#"target=$1; link=$2; shift 2
case "$*" in *language-packs*) mkdir -p "${link%/*}" && ln -sfn "$target" "$link" || exit 1 ;; esac
exec "$@""#;
    let cases = [
        DONE_FILE.to_string(),
        HANDLED_DIR.to_string(),
        format!("{HANDLED_DIR}/de-DE"),
        PARTIAL_DIR.to_string(),
        format!("{PARTIAL_DIR}/de-DE"),
        format!("{PARTIAL_DIR}/.record"),
        "language-packs".to_string(),
    ];
    for (i, entry) in cases.iter().enumerate() {
        for to_folder in [false, true] {
            let case = root.join(format!("{i}-{to_folder}"));
            let outside = case.join("outside");
            fs::create_dir_all(&outside).unwrap();
            fs::write(outside.join("victim"), "mine").unwrap();
            let target = if to_folder { outside.clone() } else { outside.join("victim") };
            let shared = case.join("shared");
            let stores = granted(&case, &old_store(&case), &shared);
            let host = || {
                let mut cmd = Command::new("sh");
                cmd.args(["-c", plant, "plant"]).arg(&target).arg(shared.join(entry));
                cmd
            };
            let _ = attempt(&stores, host);
            assert_eq!(fs::read_to_string(outside.join("victim")).unwrap(), "mine", "{entry}");
            assert_eq!(names(&outside), ["victim"], "{entry}");
        }
    }
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn the_host_script_marks_an_existing_shared_store_when_there_are_no_old_packs() {
    let root = test_root("nothing-to-copy");
    let settings_only = root.join("settings-only");
    fs::create_dir_all(&settings_only).unwrap();
    fs::write(settings_only.join("settings.json"), "{\"network\":\"on\"}").unwrap();
    for private in [root.join("missing"), settings_only] {
        let shared = private.with_extension("shared");
        let stores = granted(&root, &private, &shared);
        assert!(run(&stores));
        assert!(shared.join(DONE_FILE).symlink_metadata().unwrap().is_file());
        assert_eq!(names(&shared), [".lock", DONE_FILE]);
        assert!(run(&stores));
    }
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn the_host_script_adds_missing_locales_to_existing_stores() {
    let root = test_root("merge");
    // A missing locale is added to a populated store. Its packs and record keep precedence.
    let shared = root.join("shared");
    let private = old_store(&root);
    add_french(&private);
    fs::create_dir_all(shared.join("language-packs/fr-FR")).unwrap();
    fs::write(shared.join("language-packs/fr-FR/pack.toml"), "shared French").unwrap();
    fs::write(shared.join("language-packs.json"), r#"{"version":1,"packs":[]}"#).unwrap();
    assert!(run(&granted(&root, &private, &shared)));
    assert_eq!(fs::read_to_string(shared.join("language-packs/de-DE/pack.toml")).unwrap(), "old");
    assert_eq!(fs::read_to_string(shared.join("language-packs/fr-FR/pack.toml")).unwrap(), "shared French");
    assert_eq!(fs::read_to_string(shared.join("language-packs.json")).unwrap(), r#"{"version":1,"packs":[]}"#);
    assert!(shared.join(DONE_FILE).is_file());
    assert_eq!(names(&private), ["language-packs", "language-packs.json", "settings.json"]);

    // An existing shared record alone also permits the copy.
    let shared = root.join("record-only");
    fs::create_dir_all(&shared).unwrap();
    fs::write(shared.join("language-packs.json"), r#"{"version":1,"packs":[]}"#).unwrap();
    assert!(run(&granted(&root, &private, &shared)));
    assert_eq!(names(&shared.join("language-packs")), ["de-DE", "fr-FR"]);
    assert_eq!(fs::read_to_string(shared.join("language-packs.json")).unwrap(), r#"{"version":1,"packs":[]}"#);

    let _ = fs::remove_dir_all(&root);
}

/// A host whose copy is stopped midway through the French pack.
fn interrupted() -> Command {
    let wrap = r#"shift 5; script=$1; shift
exec sh -c 'cp() { command cp "$@" || return; case "$2" in */language-packs/fr-FR) kill -TERM "$$" ;; esac; }
'"$script" "$@""#;
    let probe_or_copy = format!(r#"case "$6" in *language-packs*) {wrap} ;; *) exec "$@" ;; esac"#);
    let mut cmd = Command::new("sh");
    cmd.args(["-c", &probe_or_copy, "wrap"]);
    cmd
}

#[test]
fn the_host_script_retries_an_interrupted_copy() {
    let root = test_root("retry");
    // A retry keeps the first pack and copies the rest.
    let shared = root.join("shared");
    let private = old_store(&root);
    add_french(&private);
    let stores = granted(&root, &private, &shared);
    assert!(attempt(&stores, interrupted).is_err());
    assert!(!shared.join(DONE_FILE).exists());
    assert_eq!(names(&shared.join("language-packs")), ["de-DE"]);
    fs::write(shared.join("language-packs/de-DE/pack.toml"), "edited after interruption").unwrap();
    assert!(run(&stores));
    assert_eq!(fs::read_to_string(shared.join("language-packs/de-DE/pack.toml")).unwrap(), "edited after interruption");
    assert_eq!(fs::read_to_string(shared.join("language-packs/fr-FR/pack.toml")).unwrap(), "French");
    assert!(shared.join(DONE_FILE).is_file());

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn a_retry_does_not_bring_back_a_removed_pack() {
    let root = test_root("removed");
    // Copied by the interrupted attempt, then removed.
    let (one, shared) = (root.join("one"), root.join("one/shared"));
    let private = old_store(&one);
    add_french(&private);
    let stores = granted(&one, &private, &shared);
    assert!(attempt(&stores, interrupted).is_err());
    fs::remove_dir_all(shared.join("language-packs/de-DE")).unwrap();
    assert!(run(&stores));
    assert_eq!(names(&shared.join("language-packs")), ["fr-FR"]);

    // Already in the shared store when an attempt looked, then removed.
    let (two, shared) = (root.join("two"), root.join("two/shared"));
    let private = old_store(&two);
    add_french(&private);
    let stores = granted(&two, &private, &shared);
    fs::create_dir_all(shared.join("language-packs/de-DE")).unwrap();
    assert!(attempt(&stores, interrupted).is_err());
    fs::remove_dir_all(shared.join("language-packs/de-DE")).unwrap();
    assert!(run(&stores));
    assert_eq!(names(&shared.join("language-packs")), ["fr-FR"]);

    // Installed after a failed attempt and removed in the app, before the next one.
    let (three, shared) = (root.join("three"), root.join("three/shared"));
    let stores = granted(&three, &old_store(&three), &shared);
    fs::create_dir_all(shared.join("language-packs/de-DE")).unwrap();
    keep_removed(&shared, "de-DE").unwrap();
    fs::remove_dir_all(shared.join("language-packs/de-DE")).unwrap();
    assert!(run(&stores));
    assert!(names(&shared.join("language-packs")).is_empty());

    let _ = fs::remove_dir_all(&root);
}

/// An app stopped while adding a pack: what was recorded is moved into place, the rest copied again.
#[test]
fn a_retry_finishes_or_redoes_a_copy_left_behind() {
    let root = test_root("left-behind");
    let shared = root.join("shared");
    let private = old_store(&root);
    add_french(&private);
    let stores = granted(&root, &private, &shared);
    for (locale, text) in [("de-DE", "whole"), ("fr-FR", "half")] {
        fs::create_dir_all(shared.join(PARTIAL_DIR).join(locale)).unwrap();
        fs::write(shared.join(PARTIAL_DIR).join(locale).join("pack.toml"), text).unwrap();
    }
    fs::create_dir_all(shared.join(HANDLED_DIR)).unwrap();
    fs::write(shared.join(HANDLED_DIR).join("de-DE"), "").unwrap();
    assert!(run(&stores));
    assert_eq!(fs::read_to_string(shared.join("language-packs/de-DE/pack.toml")).unwrap(), "whole");
    assert_eq!(fs::read_to_string(shared.join("language-packs/fr-FR/pack.toml")).unwrap(), "French");
    assert!(!shared.join(PARTIAL_DIR).exists());

    let _ = fs::remove_dir_all(&root);
}

/// A host copy that an earlier attempt left running writes to its own folder, not the next one's.
#[test]
fn a_copy_left_running_stays_out_of_the_next_attempt() {
    let root = test_root("left-running");
    let shared = root.join("shared");
    let stores = granted(&root, &old_store(&root), &shared);
    // The first copy fails at once. During the next, what it would still be writing appears.
    let left_running = r#"last=$1; shift
case "$6" in *language-packs*)
  if [ -f "$last" ]; then mkdir -p "$(cat "$last")/part/stray"; else printf %s "$9" > "$last"; exit 1; fi ;;
esac
exec "$@""#;
    let host = || {
        let mut cmd = Command::new("sh");
        cmd.args(["-c", left_running, "host"]).arg(root.join("last-stage"));
        cmd
    };
    assert!(attempt(&stores, host).is_err());
    attempt(&stores, host).unwrap();
    assert_eq!(names(&shared.join("language-packs/de-DE")), ["pack.toml"]);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn a_stalled_client_cannot_hold_up_startup() {
    let wait = |wait, mut cmd: Command| run_with_deadline(wait, move |deadline| wait_for_child(&mut cmd, deadline));
    let mut stalled = Command::new("sleep");
    stalled.arg("60");
    assert_eq!(wait(Duration::from_millis(100), stalled).unwrap_err().kind(), io::ErrorKind::TimedOut);
    assert!(wait(STARTUP_WAIT, Command::new("true")).unwrap().success());
}
