//! The control channel's token file, one rule for the app (which writes it) and the MCP bridge
//! (which reads it): `<settings>/control-key.<instance>`. See `docs/control-protocol.md`, Token.
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

use std::path::{Path, PathBuf};

/// The folder the desktop app chose before any of its state was read: a Launcher-selected
/// Nightly profile (`launch_profile`). Set once, at startup, before the first [`settings_dir`]
/// call; tests and the CLI leave it unset.
static CHOSEN: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

/// Point [`settings_dir`] at `dir` for this process. Fails when a folder was already chosen.
pub fn use_settings_dir(dir: PathBuf) -> Result<(), String> {
    CHOSEN.set(dir).map_err(|_| "the settings folder was already selected".into())
}

/// The app's settings folder (preferences, logs, token files): macOS
/// `~/Library/Application Support/WordCraft`, Windows `%APPDATA%\WordCraft`, otherwise
/// `$XDG_CONFIG_HOME/wordcraft` or `~/.config/wordcraft`.
/// A folder chosen by the app through [`use_settings_dir`] wins: it is a launch decision, not
/// an environment variable a child or a wrapper might have inherited. `WORDCRAFT_PROFILE_DIR`
/// overrides the entire folder for isolated runs otherwise.
pub fn settings_dir() -> Option<PathBuf> {
    settings_dir_with(CHOSEN.get(), |k| std::env::var_os(k))
}

fn settings_dir_with(chosen: Option<&PathBuf>, mut env: impl FnMut(&str) -> Option<std::ffi::OsString>) -> Option<PathBuf> {
    if let Some(path) = chosen {
        return Some(path.clone());
    }
    if let Some(path) = env("WORDCRAFT_PROFILE_DIR").filter(|p| !p.is_empty()) {
        return Some(PathBuf::from(path));
    }
    platform_settings_dir_for(env)
}

/// The app's package id, which names its Flatpak's data folder.
const PACKAGE_ID: &str = "ai.storyteller.wordcraft";
/// The Nightly's, which names its profile folder as well (`craft_nightly::canonical_profile_root`).
const NIGHTLY_PACKAGE_ID: &str = "ai.storyteller.wordcraft.nightly";

/// The settings folders of every WordCraft the user may have, whichever this process is: the stable app's, the Nightly
/// profile's and, on Linux, those of their Flatpaks with the Flatpak's whole data folder. [`settings_dir`] may be yet
/// another one (`WORDCRAFT_PROFILE_DIR`).
pub fn all_settings_dirs(env: impl Fn(&str) -> Option<std::ffi::OsString>) -> Vec<PathBuf> {
    let folder = |name: &str| env(name).filter(|v| !v.is_empty()).map(PathBuf::from);
    let home = folder("HOME");
    if cfg!(target_os = "macos") {
        let support = home.map(|h| h.join("Library/Application Support"));
        return support.iter().flat_map(|s| [s.join("WordCraft"), s.join(NIGHTLY_PACKAGE_ID)]).collect();
    }
    if cfg!(windows) {
        let local = folder("LOCALAPPDATA").or_else(|| folder("USERPROFILE").map(|p| p.join("AppData").join("Local")));
        let nightly = local.map(|l| l.join("ArtCraft").join("Nightly").join("wordcraft"));
        return folder("APPDATA").map(|a| a.join("WordCraft")).into_iter().chain(nightly).collect();
    }
    // The home folder's own as well as the `XDG` ones: in a Flatpak those are the sandbox's, not the native app's.
    let bases = |xdg: &str, default: &str| folder(xdg).filter(|d| d.is_absolute()).into_iter().chain(home.as_ref().map(|h| h.join(default)));
    let mut dirs: Vec<PathBuf> = bases("XDG_CONFIG_HOME", ".config").map(|c| c.join("wordcraft")).collect();
    dirs.extend(bases("XDG_DATA_HOME", ".local/share").map(|d| d.join(NIGHTLY_PACKAGE_ID)));
    if let Some(home) = &home {
        let (stable, nightly) = (home.join(".var/app").join(PACKAGE_ID), home.join(".var/app").join(NIGHTLY_PACKAGE_ID));
        dirs.extend([stable.join("config/wordcraft"), stable, nightly.join("data").join(NIGHTLY_PACKAGE_ID), nightly]);
    }
    dirs
}

/// The platform's own folder, when nothing chose one (see [`settings_dir`]).
#[cfg(test)]
fn platform_settings_dir() -> Option<PathBuf> {
    platform_settings_dir_for(|k| std::env::var_os(k))
}

fn platform_settings_dir_for(mut env: impl FnMut(&str) -> Option<std::ffi::OsString>) -> Option<PathBuf> {
    if cfg!(target_os = "macos") {
        env("HOME").map(|h| PathBuf::from(h).join("Library/Application Support/WordCraft"))
    } else if cfg!(windows) {
        env("APPDATA").map(|a| PathBuf::from(a).join("WordCraft"))
    } else {
        env("XDG_CONFIG_HOME").map(PathBuf::from).or_else(|| env("HOME").map(|h| PathBuf::from(h).join(".config"))).map(|c| c.join("wordcraft"))
    }
}

/// The `instance-id=` value of a `/.flatpak-info` file, only when it is `[A-Za-z0-9_-]+` (it
/// becomes part of a file name).
pub fn parse_instance_id(info: &str) -> Option<String> {
    let v = info.lines().find_map(|l| l.strip_prefix("instance-id="))?.trim();
    (!v.is_empty() && v.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')).then(|| v.to_string())
}

/// The Flatpak instance id, or `None` outside Flatpak.
pub fn instance_id() -> Option<String> {
    parse_instance_id(&std::fs::read_to_string("/.flatpak-info").ok()?)
}

/// The token file `<settings>/control-key.<instance>`, with `<instance>` the Flatpak instance id
/// or `local-<port>`.
pub fn key_path(settings: &Path, port: u16) -> PathBuf {
    key_path_for(settings, instance_id().as_deref(), port)
}

fn key_path_for(settings: &Path, instance: Option<&str>, port: u16) -> PathBuf {
    match instance {
        Some(id) => settings.join(format!("control-key.{id}")),
        None => settings.join(format!("control-key.local-{port}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn instance_id_only_safe_values() {
        assert_eq!(parse_instance_id("[Instance]\ninstance-id=abc_123-X\n").as_deref(), Some("abc_123-X"));
        assert_eq!(parse_instance_id("instance-id= 42 \n").as_deref(), Some("42"));
        // It ends up in a file name.
        assert_eq!(parse_instance_id("instance-id=../etc\n"), None);
        assert_eq!(parse_instance_id("instance-id=a/b\n"), None);
        assert_eq!(parse_instance_id("instance-id=a b\n"), None);
        assert_eq!(parse_instance_id("instance-id=..\n"), None);
        assert_eq!(parse_instance_id("instance-id=\n"), None);
        assert_eq!(parse_instance_id("app=ai.storyteller.wordcraft\n"), None);
    }

    #[test]
    fn a_chosen_folder_wins_over_the_environment() {
        // The chosen folder is process-wide and set once, so this test only reads the rule when
        // nothing chose one (the crate's own tests and the CLI never do).
        if CHOSEN.get().is_none() {
            assert_eq!(settings_dir(), super::platform_settings_dir());
            assert!(use_settings_dir(PathBuf::from("/chosen/profile")).is_ok());
            assert_eq!(settings_dir().as_deref(), Some(std::path::Path::new("/chosen/profile")));
            assert!(use_settings_dir(PathBuf::from("/other")).is_err(), "the folder is selected once");
        }
    }

    #[test]
    fn all_settings_dirs_are_the_stable_the_nightly_and_the_flatpaks() {
        let env = |name: &str| matches!(name, "HOME" | "APPDATA" | "LOCALAPPDATA").then(|| std::ffi::OsString::from("/home/a"));
        let expected: &[&str] = if cfg!(target_os = "macos") {
            &["Library/Application Support/WordCraft", "Library/Application Support/ai.storyteller.wordcraft.nightly"]
        } else if cfg!(windows) {
            &["WordCraft", "ArtCraft/Nightly/wordcraft"]
        } else {
            &[
                ".config/wordcraft",
                ".local/share/ai.storyteller.wordcraft.nightly",
                ".var/app/ai.storyteller.wordcraft/config/wordcraft",
                ".var/app/ai.storyteller.wordcraft",
                ".var/app/ai.storyteller.wordcraft.nightly/data/ai.storyteller.wordcraft.nightly",
                ".var/app/ai.storyteller.wordcraft.nightly",
            ]
        };
        let expected: Vec<PathBuf> = expected.iter().map(|d| Path::new("/home/a").join(d)).collect();
        assert_eq!(all_settings_dirs(env), expected);
        assert!(all_settings_dirs(|_| None).is_empty());
        if cfg!(all(unix, not(target_os = "macos"))) {
            // A sandbox's folders don't hide the native app's.
            let sandbox = |name: &str| if name.starts_with("XDG_") { Some("/box".into()) } else { env(name) };
            let found = all_settings_dirs(sandbox);
            assert!(expected.iter().all(|d| found.contains(d)), "{found:?}");
            assert!(found.contains(&PathBuf::from("/box/wordcraft")) && found.contains(&PathBuf::from("/box/ai.storyteller.wordcraft.nightly")));
        }
    }

    #[test]
    fn key_file_per_instance() {
        let dir = Path::new("/settings/wordcraft");
        assert_eq!(key_path_for(dir, Some("1234"), 7981), dir.join("control-key.1234"));
        assert_eq!(key_path_for(dir, None, 7981), dir.join("control-key.local-7981"));
        assert_eq!(key_path_for(dir, None, 7982), dir.join("control-key.local-7982"));
        if instance_id().is_none() {
            assert_eq!(key_path(dir, 7981), dir.join("control-key.local-7981"));
        }
    }

    #[test]
    fn settings_dir_is_the_apps_folder() {
        let default_dir = settings_dir_with(None, |key| match key {
            "HOME" | "APPDATA" | "XDG_CONFIG_HOME" => Some("/tmp/base".into()),
            _ => None,
        })
        .expect("settings_dir should return Some when platform env var is set");
        let default_name = default_dir.file_name().and_then(|n| n.to_str()).unwrap_or("");
        assert!(default_name == "wordcraft" || default_name == "WordCraft", "{}", default_dir.display());
        assert_eq!(settings_dir_with(None, |_| None), None);

        let override_dir = settings_dir_with(None, |key| (key == "WORDCRAFT_PROFILE_DIR").then(|| "/tmp/profile".into()));
        assert_eq!(override_dir.as_deref(), Some(Path::new("/tmp/profile")));

        let empty_override = settings_dir_with(None, |key| match key {
            "WORDCRAFT_PROFILE_DIR" => Some("".into()),
            "HOME" | "APPDATA" | "XDG_CONFIG_HOME" => Some("/tmp/base".into()),
            _ => None,
        });
        assert_eq!(empty_override, Some(default_dir));
    }
}
