//! App-owned nightly profile specification for `craft-nightly`; no stable fallback, migration or
//! process environment changes.
//!
//! SigmaWriter keeps all of its user state in one settings folder (`wordcraft_control_key::settings_dir`):
//! `config.toml`, `window.json`, `logs/`, `recovery/`, `fonts/`, `Templates/`,
//! `custom-dictionary.txt` and the control token files. The suite's shared font store
//! (`Craft Fonts` / `craft-fonts`, which also holds installed Language packs) is the one other
//! per-user folder the app writes, and Nightly points it at the profile too
//! (`wordcraft_engine::packs::use_font_store_in`). Every stable location of either is fenced here.

use std::ffi::OsString;
use std::path::PathBuf;

use craft_nightly::AppProfileSpec;

pub const APP_ID: &str = "sigmawriter";
pub const DISPLAY_NAME: &str = "SigmaWriter";
pub const STABLE_PACKAGE_ID: &str = "org.openw4.sigmawriter";
pub const NIGHTLY_PACKAGE_ID: &str = "org.openw4.sigmawriter.nightly";
pub const STABLE_DIR_NAMES: &[&str] = &["sigmawriter", "SigmaWriter", "craft-fonts", "Craft Fonts"];
pub const FORBIDDEN_ENV_VARS: &[&str] = &["SIGMAWRITER_PROFILE_DIR"];
pub const FOLDER_ONLY_ENTRIES: &[&str] = &["recovery", "logs", "fonts", "Templates", "FontStore"];

/// Returns SigmaWriter's `craft-nightly` isolation specification, including OS-specific installation
/// and sandbox roots that must never overlap a nightly profile.
pub fn spec() -> AppProfileSpec {
    spec_with(|key| std::env::var_os(key))
}

fn spec_with(env: impl Fn(&str) -> Option<OsString>) -> AppProfileSpec {
    AppProfileSpec {
        app_id: APP_ID,
        display_name: DISPLAY_NAME,
        stable_dir_names: STABLE_DIR_NAMES,
        stable_package_id: STABLE_PACKAGE_ID,
        nightly_package_id: NIGHTLY_PACKAGE_ID,
        profile_root_env: None,
        forbidden_env_vars: FORBIDDEN_ENV_VARS,
        portable_markers: &[],
        folder_only_entries: FOLDER_ONLY_ENTRIES,
        extra_forbidden_roots: extra_forbidden_roots_with(env),
    }
}

#[cfg(any(unix, target_os = "windows"))]
fn non_empty_abs(env: &impl Fn(&str) -> Option<OsString>, key: &str) -> Option<PathBuf> {
    let value = env(key)?;
    if value.is_empty() {
        return None;
    }
    let path = PathBuf::from(value);
    if path.is_absolute() { Some(path) } else { None }
}

fn extra_forbidden_roots_with(env: impl Fn(&str) -> Option<OsString>) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    #[cfg(target_os = "windows")]
    {
        // Per-user and per-machine MSI install locations.
        if let Some(local) =
            non_empty_abs(&env, "LOCALAPPDATA").or_else(|| non_empty_abs(&env, "USERPROFILE").map(|p| p.join("AppData").join("Local")))
        {
            roots.push(local.join("Programs").join("OpenW4").join("SigmaWriter"));
        }
        for key in ["ProgramW6432", "ProgramFiles", "ProgramFiles(x86)"] {
            if let Some(base) = non_empty_abs(&env, key) {
                roots.push(base.join("OpenW4").join("SigmaWriter"));
            }
        }
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        // Native packages' locations and the stable Flatpak's per-app data folder.
        roots.extend(["/usr/bin/sigmawriter", "/usr/local/bin/sigmawriter", "/opt/sigmawriter"].map(PathBuf::from));
        if let Some(home) = non_empty_abs(&env, "HOME") {
            roots.push(home.join(".var/app/org.openw4.sigmawriter"));
        }
    }
    #[cfg(target_os = "macos")]
    {
        roots.push(PathBuf::from("/Applications/SigmaWriter.app"));
        if let Some(home) = non_empty_abs(&env, "HOME") {
            let library = home.join("Library");
            roots.push(library.join("Preferences/org.openw4.sigmawriter.plist"));
            roots.push(library.join("Saved Application State/org.openw4.sigmawriter.savedState"));
            roots.push(home.join("Applications/SigmaWriter.app"));
        }
    }
    #[cfg(not(any(unix, target_os = "windows")))]
    let _ = env;
    roots
}

#[cfg(test)]
mod tests {
    use super::{
        APP_ID, DISPLAY_NAME, FOLDER_ONLY_ENTRIES, FORBIDDEN_ENV_VARS, NIGHTLY_PACKAGE_ID, STABLE_DIR_NAMES, STABLE_PACKAGE_ID,
        extra_forbidden_roots_with, spec_with,
    };
    use craft_nightly::{ProfileError, validate_and_prepare_root};
    use std::collections::BTreeMap;
    use std::ffi::OsString;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    struct TempRoot(PathBuf);

    impl TempRoot {
        fn new(label: &str) -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let root = loop {
                let candidate = std::env::temp_dir().join(format!(
                    "wordcraft-profile-spec-{label}-{}-{}",
                    std::process::id(),
                    NEXT.fetch_add(1, Ordering::Relaxed)
                ));
                match std::fs::create_dir(&candidate) {
                    Ok(()) => break std::fs::canonicalize(candidate).unwrap(),
                    Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                    Err(error) => panic!("cannot create owned fixture: {error}"),
                }
            };
            Self(root)
        }
    }

    impl Drop for TempRoot {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn spec_preserves_wordcraft_isolation_contract() {
        let spec = spec_with(|_| None);
        assert_eq!(spec.app_id, APP_ID);
        assert_eq!(spec.display_name, DISPLAY_NAME);
        assert_eq!(spec.stable_dir_names, STABLE_DIR_NAMES);
        assert_eq!(spec.stable_package_id, STABLE_PACKAGE_ID);
        assert_eq!(spec.nightly_package_id, NIGHTLY_PACKAGE_ID);
        assert_eq!(spec.profile_root_env, None);
        assert_eq!(spec.forbidden_env_vars, FORBIDDEN_ENV_VARS);
        assert!(spec.portable_markers.is_empty());
        assert_eq!(spec.folder_only_entries, FOLDER_ONLY_ENTRIES);
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    #[test]
    fn linux_extra_forbidden_roots_cover_native_packages_and_stable_flatpak() {
        let env = BTreeMap::from([(String::from("HOME"), OsString::from("/home/tester"))]);
        let roots = extra_forbidden_roots_with(|k| env.get(k).cloned());
        assert!(roots.contains(&PathBuf::from("/usr/bin/sigmawriter")));
        assert!(roots.contains(&PathBuf::from("/usr/local/bin/sigmawriter")));
        assert!(roots.contains(&PathBuf::from("/opt/sigmawriter")));
        assert!(roots.contains(&PathBuf::from("/home/tester/.var/app/org.openw4.sigmawriter")));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_extra_forbidden_roots_cover_bundles_plist_and_saved_state() {
        let env = BTreeMap::from([(String::from("HOME"), OsString::from("/Users/tester"))]);
        let roots = extra_forbidden_roots_with(|k| env.get(k).cloned());
        assert!(roots.contains(&PathBuf::from("/Applications/SigmaWriter.app")));
        assert!(roots.contains(&PathBuf::from("/Users/tester/Applications/SigmaWriter.app")));
        assert!(roots.contains(&PathBuf::from("/Users/tester/Library/Preferences/org.openw4.sigmawriter.plist")));
        assert!(roots.contains(&PathBuf::from("/Users/tester/Library/Saved Application State/org.openw4.sigmawriter.savedState")));
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn windows_extra_forbidden_roots_cover_per_user_and_machine_installs() {
        let env = BTreeMap::from([
            (String::from("LOCALAPPDATA"), OsString::from(r"C:\Users\tester\AppData\Local")),
            (String::from("ProgramFiles"), OsString::from(r"C:\Program Files")),
            (String::from("ProgramFiles(x86)"), OsString::from(r"C:\Program Files (x86)")),
        ]);
        let roots = extra_forbidden_roots_with(|k| env.get(k).cloned());
        assert!(roots.contains(&PathBuf::from(r"C:\Users\tester\AppData\Local\Programs\OpenW4\SigmaWriter")));
        assert!(roots.contains(&PathBuf::from(r"C:\Program Files\OpenW4\SigmaWriter")));
        assert!(roots.contains(&PathBuf::from(r"C:\Program Files (x86)\OpenW4\SigmaWriter")));
    }

    #[test]
    fn nightly_profile_reopens_and_enforces_folder_only_entries_and_extra_fences() {
        let temp = TempRoot::new("reopen");
        let fenced = temp.0.join("fenced-stable");
        let mut spec = spec_with(|_| None);
        spec.extra_forbidden_roots.push(fenced.clone());

        let overlap = validate_and_prepare_root(&fenced.join("nightly"), &spec).unwrap_err();
        assert!(matches!(overlap, ProfileError::ForbiddenRootOverlap { .. }));
        assert!(!fenced.exists());

        let private = temp.0.join("nightly-private");
        assert_eq!(validate_and_prepare_root(&private, &spec).unwrap(), private);
        for name in ["config.toml", "window.json", "nightly-session.lock", "nightly-session.json"] {
            std::fs::write(private.join(name), b"saved profile data").unwrap();
        }
        for name in FOLDER_ONLY_ENTRIES {
            std::fs::create_dir(private.join(name)).unwrap();
        }
        assert_eq!(validate_and_prepare_root(&private, &spec).unwrap(), private);
        for name in ["config.toml", "window.json", "nightly-session.lock", "nightly-session.json"] {
            assert_eq!(std::fs::read(private.join(name)).unwrap(), b"saved profile data", "{name} remains intact after reopen");
        }

        for name in FOLDER_ONLY_ENTRIES {
            let path = private.join(name);
            std::fs::remove_dir(&path).unwrap();
            std::fs::write(&path, b"not a directory").unwrap();
            let err = validate_and_prepare_root(&private, &spec).unwrap_err();
            assert!(matches!(err, ProfileError::ExpectedDirectoryEntry(_)), "{name} must stay a directory");
            std::fs::remove_file(&path).unwrap();
            std::fs::create_dir(&path).unwrap();
        }
    }
}
