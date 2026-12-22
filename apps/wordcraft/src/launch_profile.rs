//! Nightly-v1 bootstrap backed by `craft-nightly`. Selected before logging, preferences, fonts or
//! saved state. Stable launches retain their original arguments and directory policy.

use std::ffi::{OsStr, OsString};

pub use craft_nightly::Profile;

/// Returns the active launch profile for this process, defaulting to [`Profile::Stable`] before
/// `craft_nightly::prepare_launch` installs one.
pub fn current() -> &'static Profile {
    static STABLE: Profile = Profile::Stable;
    craft_nightly::current().unwrap_or(&STABLE)
}

fn is_nightly_flag_token(arg: &OsStr) -> bool {
    arg.to_str().is_some_and(|s| {
        s == craft_nightly::LAUNCH_PROFILE_FLAG
            || s == craft_nightly::PROFILE_ROOT_FLAG
            || s.starts_with("--launch-profile=")
            || s.starts_with("--profile-root=")
    })
}

/// Returns `true` when `args` starts with nightly launch protocol flags followed by `--`.
/// `craft_nightly::parse_startup` consumes that `--`; preserving it lets `main.rs`'s
/// `split_at_delimiter` treat every argument after `--` as a document path.
pub fn had_launcher_separator(args: &[OsString]) -> bool {
    if !args.first().is_some_and(|arg| is_nightly_flag_token(arg)) {
        return false;
    }
    let mut idx = 0;
    while let Some(arg) = args.get(idx) {
        if arg == "--" {
            return true;
        }
        if arg == craft_nightly::LAUNCH_PROFILE_FLAG || arg == craft_nightly::PROFILE_ROOT_FLAG {
            idx += 2;
        } else if arg.to_str().is_some_and(|s| s.starts_with("--launch-profile=") || s.starts_with("--profile-root=")) {
            idx += 1;
        } else {
            break;
        }
    }
    false
}

/// Re-attaches the `--` separator when `craft_nightly` stripped one from an explicit launcher
/// header, leaving direct-launch arguments untouched.
pub fn passthrough_args(args: Vec<OsString>, had_separator: bool) -> Vec<OsString> {
    if had_separator { std::iter::once(OsString::from("--")).chain(args).collect() } else { args }
}

/// The root the Launcher hands a nightly on this platform, in that platform's own spelling: `C:\NightlyData\profiles\wordcraft`
/// on Windows, `/nightly-data/profiles/wordcraft` elsewhere. A test that fixtures the hand-off uses this rather than a
/// literal, because a root literal in the other platform's spelling is not absolute here and validation refuses it (#7849).
#[cfg(test)]
pub(crate) fn launcher_root() -> &'static str {
    if cfg!(windows) { r"C:\NightlyData\profiles\wordcraft" } else { "/nightly-data/profiles/wordcraft" }
}

#[cfg(test)]
mod tests {
    use super::{had_launcher_separator, launcher_root, passthrough_args};
    use craft_nightly::{
        BuildFlavor, NIGHTLY_V1_CONTRACT, Profile, ProfileError, StartupOptions, canonical_profile_root, parse_startup, validate_and_prepare_root,
    };
    use std::ffi::OsString;
    use std::path::PathBuf;

    fn args(values: &[&str]) -> Vec<OsString> {
        values.iter().map(OsString::from).collect()
    }

    fn absolute() -> &'static str {
        launcher_root()
    }

    fn nightly() -> Vec<OsString> {
        args(&["--launch-profile", NIGHTLY_V1_CONTRACT, "--profile-root", absolute(), "--"])
    }

    #[test]
    fn stable_arguments_and_directory_policy_are_unchanged() {
        let spec = crate::profile_root::spec();
        for argv in [args(&[]), args(&["--control", "7981", "a.docx"]), args(&["--", "--launch-profile", "file.docx"])] {
            let had_sep = had_launcher_separator(&argv);
            assert!(!had_sep);
            let launch = parse_startup(BuildFlavor::Stable, &spec, argv.clone(), &StartupOptions::new()).unwrap();
            assert_eq!(launch.profile, Profile::Stable);
            assert_eq!(passthrough_args(launch.passthrough_args, had_sep), argv);
        }
    }

    #[test]
    fn direct_nightly_launch_resolves_canonical_root_and_preserves_user_arguments() {
        let spec = crate::profile_root::spec();
        let expected_root = canonical_profile_root(spec.app_id).unwrap();
        let argv = args(&["--sample", "letter.docx"]);
        let had_sep = had_launcher_separator(&argv);
        assert!(!had_sep);
        let launch = parse_startup(BuildFlavor::NightlyV1, &spec, argv.clone(), &StartupOptions::new()).unwrap();
        assert_eq!(launch.profile, Profile::NightlyV1(expected_root));
        assert_eq!(passthrough_args(launch.passthrough_args, had_sep), argv);
    }

    #[test]
    fn exact_version_and_root_are_parsed_without_reinterpreting_file_names() {
        let spec = crate::profile_root::spec();
        let mut argv = nightly();
        argv.extend(args(&["--profile-root", "letter with spaces.docx"]));
        let had_sep = had_launcher_separator(&argv);
        assert!(had_sep);
        let launch = parse_startup(BuildFlavor::NightlyV1, &spec, argv, &StartupOptions::new()).unwrap();
        assert_eq!(launch.profile, Profile::NightlyV1(PathBuf::from(absolute())));
        assert_eq!(passthrough_args(launch.passthrough_args, had_sep), args(&["--", "--profile-root", "letter with spaces.docx"]));
    }

    #[test]
    fn missing_duplicate_and_unknown_profile_arguments_are_refused() {
        let spec = crate::profile_root::spec();
        for argv in [
            args(&["--launch-profile", NIGHTLY_V1_CONTRACT]),
            args(&["--profile-root", absolute()]),
            args(&["--launch-profile", "future-v2", "--profile-root", absolute(), "--"]),
            args(&["--launch-profile", NIGHTLY_V1_CONTRACT, "--launch-profile", NIGHTLY_V1_CONTRACT, "--profile-root", absolute(), "--"]),
            args(&["--launch-profile", NIGHTLY_V1_CONTRACT, "--profile-root", absolute(), "--profile-root", absolute(), "--"]),
            args(&["--launch-profile", NIGHTLY_V1_CONTRACT, "--profile-root", "", "--"]),
        ] {
            assert!(parse_startup(BuildFlavor::NightlyV1, &spec, argv, &StartupOptions::new()).is_err());
        }
    }

    /// #7849: `/nightly-data/...` carries no drive prefix and so is not absolute on Windows, and `C:\...`
    /// is one relative name on Unix. A launch that carries the other platform's root spelling is refused
    /// instead of run against a directory this platform never meant.
    #[test]
    fn a_root_absolute_only_in_the_other_platforms_spelling_is_refused() {
        let spec = crate::profile_root::spec();
        let foreign = if cfg!(windows) { "/nightly-data/profiles/wordcraft" } else { r"C:\NightlyData\profiles\wordcraft" };
        let err = validate_and_prepare_root(std::path::Path::new(foreign), &spec).unwrap_err();
        assert!(matches!(err, ProfileError::RelativeProfileRoot(_)), "the other platform's root spelling must not stand in: {foreign}");
    }

    #[test]
    fn launcher_and_plain_version_queries_are_recognized() {
        let spec = crate::profile_root::spec();
        let pair = &["--launch-profile", NIGHTLY_V1_CONTRACT, "--profile-root", absolute()];
        let reversed = &["--profile-root", absolute(), "--launch-profile", NIGHTLY_V1_CONTRACT];
        for flag in ["--version", "-V"] {
            let plain = parse_startup(BuildFlavor::NightlyV1, &spec, args(&[flag]), &StartupOptions::new()).unwrap();
            assert!(plain.is_version_query());
            for form in [pair, reversed] {
                let mut argv = args(form);
                argv.push(flag.into());
                let direct = parse_startup(BuildFlavor::NightlyV1, &spec, argv.clone(), &StartupOptions::new()).unwrap();
                assert!(direct.is_version_query());
                argv.push("letter with spaces.docx".into());
                let with_document = parse_startup(BuildFlavor::NightlyV1, &spec, argv, &StartupOptions::new()).unwrap();
                assert!(!with_document.is_version_query());
                assert_eq!(with_document.passthrough_args, args(&[flag, "letter with spaces.docx"]));

                let mut with_sep = args(form);
                with_sep.push("--".into());
                with_sep.push(flag.into());
                let had_sep = had_launcher_separator(&with_sep);
                assert!(had_sep);
                let separated = parse_startup(BuildFlavor::NightlyV1, &spec, with_sep, &StartupOptions::new()).unwrap();
                assert!(!separated.is_version_query());
                assert_eq!(passthrough_args(separated.passthrough_args, had_sep), args(&["--", flag]));
            }
        }
    }
}
