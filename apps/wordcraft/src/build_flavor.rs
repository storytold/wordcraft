//! Build-time channel is distinct from a launch selector. A runtime environment cannot promote a stable build.

use std::ffi::OsString;

pub use craft_nightly::BuildFlavor;

pub const COMPILED: BuildFlavor = if cfg!(wordcraft_nightly_v1) { BuildFlavor::NightlyV1 } else { BuildFlavor::Stable };

pub fn needs_native_error(flavor: BuildFlavor, desktop_session: bool) -> bool {
    desktop_session && flavor == BuildFlavor::NightlyV1
}

/// The Launcher's version line: `WordCraft <version> (nightly-v1)` for a nightly build.
pub fn version(flavor: BuildFlavor, stable: &str) -> String {
    match flavor {
        BuildFlavor::Stable => stable.to_owned(),
        BuildFlavor::NightlyV1 => format!("WordCraft {stable} (nightly-v1)"),
    }
}

/// A plain `--version` / `-V`: the only arguments, answered before any startup work.
pub fn version_query(args: &[OsString]) -> bool {
    matches!(args, [arg] if arg == "--version" || arg == "-V")
}

#[cfg(test)]
mod tests {
    use super::{BuildFlavor, needs_native_error, version, version_query};
    use craft_nightly::{Profile, ProfileError, StartupOptions, canonical_profile_root, parse_startup};
    use std::ffi::OsString;

    #[test]
    fn only_a_nightly_desktop_refusal_requests_a_native_dialog() {
        assert!(needs_native_error(BuildFlavor::NightlyV1, true));
        assert!(!needs_native_error(BuildFlavor::NightlyV1, false));
        assert!(!needs_native_error(BuildFlavor::Stable, true));
        assert!(!needs_native_error(BuildFlavor::Stable, false));
    }

    #[test]
    fn direct_nightly_launch_self_isolates_into_canonical_profile_root() {
        let spec = crate::profile_root::spec();
        let expected_root = canonical_profile_root(spec.app_id).unwrap();
        // Agents are kept out of this folder by any WordCraft, the CLI included (#10028).
        assert!(wordcraft_control_key::all_settings_dirs(|name| std::env::var_os(name)).contains(&expected_root));
        let launch = parse_startup(BuildFlavor::NightlyV1, &spec, [OsString::from("letter.docx")], &StartupOptions::new()).unwrap();
        assert_eq!(launch.profile, Profile::NightlyV1(expected_root));
        assert_eq!(launch.passthrough_args, vec![OsString::from("letter.docx")]);
    }

    #[test]
    fn stable_build_refuses_nightly_launch_flags() {
        let spec = crate::profile_root::spec();
        let args = craft_nightly::launch_arguments(std::path::Path::new(crate::launch_profile::launcher_root()), &[]);
        let err = parse_startup(BuildFlavor::Stable, &spec, args, &StartupOptions::new()).unwrap_err();
        assert!(matches!(err, ProfileError::NightlyFlagsInStableBuild));
    }

    #[test]
    fn nightly_version_query_is_unambiguous_and_never_reinterprets_file_arguments() {
        assert_eq!(version(BuildFlavor::Stable, "0.18.1"), "0.18.1");
        assert_eq!(version(BuildFlavor::NightlyV1, "0.18.1"), "WordCraft 0.18.1 (nightly-v1)");
        assert!(version_query(&["--version".into()]));
        assert!(version_query(&["-V".into()]));
        assert!(!version_query(&["--".into(), "--version".into()]));
        assert!(!version_query(&[]));
    }
}
