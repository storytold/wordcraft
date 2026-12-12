use std::path::Path;
use std::process::Command;

use serde_json::{Value, json};

#[test]
fn folder_options_save_home_relative_paths_and_validate_before_reading() {
    let profile = std::env::temp_dir().join(format!("wc-folder-options-profile-{}", std::process::id()));
    let templates = profile.join("Templates").join("Personal");
    let dictionaries = profile.join("Dictionaries");
    std::fs::create_dir_all(&templates).unwrap();
    std::fs::create_dir_all(&dictionaries).unwrap();
    let options = |profile: Option<&Path>, params: Value| {
        let mut cli = Command::new(env!("CARGO_BIN_EXE_wordcraft-cli"));
        cli.env_remove("HOME").env_remove("USERPROFILE");
        if let Some(profile) = profile {
            cli.env(if cfg!(windows) { "USERPROFILE" } else { "HOME" }, profile);
        }
        cli.args(["run", "--print", "--cmd", &format!("file.options={params}"), "--cmd", "file.options"]).output().unwrap()
    };
    let assert_saved = |profile, params| {
        let report = options(profile, params);
        assert!(report.status.success(), "{}", String::from_utf8_lossy(&report.stderr));
        let out = String::from_utf8(report.stdout).unwrap();
        let reads: Vec<Value> =
            out.lines().filter_map(|line| line.strip_prefix("file.options: ")).map(|line| serde_json::from_str(line).unwrap()).collect();
        assert_eq!(reads.len(), 2, "{out}");
        for read in reads {
            assert_eq!(Path::new(read["userTemplatesFolder"].as_str().unwrap()), templates);
            assert_eq!(Path::new(read["dictionariesFolder"].as_str().unwrap()), dictionaries);
        }
    };
    assert_saved(Some(profile.as_path()), json!({"userTemplatesFolder": "~/Templates/Personal", "dictionariesFolder": "~/Dictionaries"}));
    assert_saved(None, json!({"userTemplatesFolder": templates, "dictionariesFolder": dictionaries}));

    let win_params = json!({"userTemplatesFolder": r"~\Templates/Personal", "dictionariesFolder": r"~\Dictionaries"});
    let assert_refused = |profile, params, reason: &str| {
        let report = options(profile, params);
        let error = String::from_utf8_lossy(&report.stderr);
        assert!(!report.status.success() && error.contains(reason), "{error}");
    };
    if cfg!(windows) {
        assert_saved(Some(profile.as_path()), win_params.clone());
        assert_refused(None, win_params, "cannot expand");
        assert_refused(Some(profile.as_path()), json!({"userTemplatesFolder": r"~\C:\Templates"}), "relative to the home folder");
    } else {
        assert_refused(Some(profile.as_path()), win_params, "isn't a full path");
    }
    assert_refused(None, json!({"dictionariesFolder": "~/Dictionaries"}), "cannot expand");
    assert_refused(None, json!({"userTemplatesFolder": r"\\unreachable.invalid\share"}), "can't be a network folder");
    std::fs::remove_dir_all(profile).unwrap();
}
