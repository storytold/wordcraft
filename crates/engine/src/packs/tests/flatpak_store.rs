use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime};

use super::super::flatpak_store::{DONE_FILE, SCRIPT, STARTUP_WAIT, command, run_with_deadline, store_paths};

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

/// The host runs the script under a timer of its own, with the stores and the done file in the
/// order the script reads them.
#[test]
fn the_host_command_runs_the_script_under_its_own_timer() {
    let cmd = command(Path::new("/old"), Path::new("/shared"));
    assert_eq!(cmd.get_program(), "flatpak-spawn");
    let args: Vec<String> = cmd.get_args().map(|a| a.to_string_lossy().into_owned()).collect();
    assert_eq!(args[..7], ["--host", "timeout", "--kill-after=1s", "4s", "sh", "-c", SCRIPT]);
    assert_eq!(args[7..], ["sh", "/old", "/shared", DONE_FILE]);
}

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
    assert!(run(&private, &shared));
    assert_eq!(fs::read_to_string(shared.join("language-packs/de-DE/pack.toml")).unwrap(), "old");
    assert!(shared.join("language-packs.json").exists());
    assert!(!shared.join("settings.json").exists());
    assert_eq!(names(&shared), [".lock", DONE_FILE, "language-packs", "language-packs.json"]);
    assert_eq!(names(&private), ["language-packs", "language-packs.json", "settings.json"]);
    // A pack removed from the shared store later isn't brought back.
    fs::remove_dir_all(shared.join("language-packs")).unwrap();
    assert!(run(&private, &shared));
    assert!(!shared.join("language-packs").exists());

    // A missing or empty old store does not create a shared store.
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
    assert_eq!(names(&shared), [".lock", ".wordcraft-migrating.recent", DONE_FILE, "keep.txt", "language-packs", "language-packs.json"]);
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

    // Two concurrent runs serialize and leave a complete pack and no staging folder.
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
    assert!(a && b);
    assert_eq!(names(&shared.join("language-packs/de-DE")).len(), 21);
    assert!(!names(&shared).iter().any(|n| n.starts_with(".wordcraft-migrating")));
    assert!(!shared.join("language-packs/language-packs").exists());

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
        fs::create_dir_all(&shared).unwrap();
        assert!(run(&private, &shared));
        assert!(shared.join(DONE_FILE).symlink_metadata().unwrap().is_file());
        assert_eq!(names(&shared), [".lock", DONE_FILE]);
        assert!(run(&private, &shared));
    }
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn the_host_script_adds_missing_locales_to_existing_stores() {
    let root = test_root("merge");
    // A missing locale is added to a populated store. Its packs and record keep precedence.
    let shared = root.join("shared");
    let private = old_store(&root);
    fs::create_dir_all(private.join("language-packs/fr-FR")).unwrap();
    fs::write(private.join("language-packs/fr-FR/pack.toml"), "private French").unwrap();
    fs::create_dir_all(shared.join("language-packs/fr-FR")).unwrap();
    fs::write(shared.join("language-packs/fr-FR/pack.toml"), "shared French").unwrap();
    fs::write(shared.join("language-packs.json"), r#"{"version":1,"packs":[]}"#).unwrap();
    assert!(run(&private, &shared));
    assert_eq!(fs::read_to_string(shared.join("language-packs/de-DE/pack.toml")).unwrap(), "old");
    assert_eq!(fs::read_to_string(shared.join("language-packs/fr-FR/pack.toml")).unwrap(), "shared French");
    assert_eq!(fs::read_to_string(shared.join("language-packs.json")).unwrap(), r#"{"version":1,"packs":[]}"#);
    assert!(shared.join(DONE_FILE).is_file());
    assert_eq!(names(&private), ["language-packs", "language-packs.json", "settings.json"]);

    // An existing shared record alone also permits the copy.
    let shared = root.join("record-only");
    fs::create_dir_all(&shared).unwrap();
    fs::write(shared.join("language-packs.json"), r#"{"version":1,"packs":[]}"#).unwrap();
    assert!(run(&private, &shared));
    assert_eq!(names(&shared.join("language-packs")), ["de-DE", "fr-FR"]);
    assert_eq!(fs::read_to_string(shared.join("language-packs.json")).unwrap(), r#"{"version":1,"packs":[]}"#);

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn the_host_script_retries_an_interrupted_copy() {
    let root = test_root("retry");
    // Stop the host midway through the second pack. A retry keeps the first and copies the rest.
    let shared = root.join("shared");
    let private = old_store(&root);
    fs::create_dir_all(private.join("language-packs/fr-FR")).unwrap();
    fs::write(private.join("language-packs/fr-FR/pack.toml"), "French").unwrap();
    let interrupted_copy = format!(
        r#"
cp() {{
  command cp "$@" || return
  case "$2" in */language-packs/fr-FR) kill -TERM "$$" ;; esac
}}
{SCRIPT}"#
    );
    let status = Command::new("sh").args(["-c", &interrupted_copy, "sh"]).arg(&private).arg(&shared).arg(DONE_FILE).status().unwrap();
    assert!(!status.success());
    assert!(!shared.join(DONE_FILE).exists());
    assert_eq!(names(&shared.join("language-packs")), ["de-DE"]);
    fs::write(shared.join("language-packs/de-DE/pack.toml"), "edited after interruption").unwrap();
    assert!(run(&private, &shared));
    assert_eq!(fs::read_to_string(shared.join("language-packs/de-DE/pack.toml")).unwrap(), "edited after interruption");
    assert_eq!(fs::read_to_string(shared.join("language-packs/fr-FR/pack.toml")).unwrap(), "French");
    assert!(shared.join(DONE_FILE).is_file());

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn a_stalled_client_cannot_hold_up_startup() {
    let mut stalled = Command::new("sleep");
    stalled.arg("60");
    assert_eq!(run_with_deadline(stalled, Duration::from_millis(100)).unwrap_err().kind(), io::ErrorKind::TimedOut);
    assert!(run_with_deadline(Command::new("true"), STARTUP_WAIT).unwrap().success());
}
