use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::{Value, json};

/// Removes the temporary test folder when the test finishes or panics.
struct TempRoot(PathBuf);

impl TempRoot {
    /// Removes the folder now, reporting a failure; the guard's drop then has no folder left to remove.
    fn remove(mut self) -> std::io::Result<()> {
        std::fs::remove_dir_all(std::mem::take(&mut self.0))
    }
}

impl Drop for TempRoot {
    fn drop(&mut self) {
        if !self.0.as_os_str().is_empty() {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
}

#[test]
fn custom_dictionary_saves_home_relative_paths_and_can_clear_the_override() {
    let root = TempRoot(std::env::temp_dir().join(format!("wc-custom-dictionary-{}", std::process::id())));
    let home = root.0.join("home");
    let profile = root.0.join("profile");
    for folder in [&home, &profile] {
        std::fs::create_dir_all(folder).unwrap();
        std::fs::write(folder.join("custom.dic"), "wordcraftdictionary\n").unwrap();
    }
    let (preferred, fallback) = if cfg!(windows) { (&profile, &home) } else { (&home, &profile) };
    let options = |home: Option<&Path>, profile: Option<&Path>, paths: &[&str]| {
        let mut cli = Command::new(env!("CARGO_BIN_EXE_wordcraft-cli"));
        cli.env_remove("HOME").env_remove("USERPROFILE");
        if let Some(home) = home {
            cli.env("HOME", home);
        }
        if let Some(profile) = profile {
            cli.env("USERPROFILE", profile);
        }
        cli.args(["run", "--print"]);
        for path in paths {
            cli.args(["--cmd", &format!("file.options={}", json!({"customDictionary": path})), "--cmd", "file.options"]);
        }
        cli.output().unwrap()
    };
    let assert_saved = |home, profile, paths: &[&str], expected: &[Option<&Path>]| {
        let report = options(home, profile, paths);
        assert!(report.status.success(), "{}", String::from_utf8_lossy(&report.stderr));
        let out = String::from_utf8(report.stdout).unwrap();
        let reads: Vec<Value> =
            out.lines().filter_map(|line| line.strip_prefix("file.options: ")).map(|line| serde_json::from_str(line).unwrap()).collect();
        assert_eq!(reads.len(), expected.len() * 2, "{out}");
        for (pair, expected) in reads.as_chunks::<2>().0.iter().zip(expected) {
            for read in pair {
                assert_eq!(read["customDictionary"].as_str().map(Path::new), *expected, "{out}");
            }
        }
    };
    let assert_refused = |home, profile, path, reason: &str| {
        let report = options(home, profile, &[path]);
        let error = String::from_utf8_lossy(&report.stderr);
        assert!(!report.status.success() && error.contains(reason), "{error}");
    };

    let dic = preferred.join("custom.dic");
    let absolute = dic.to_str().unwrap();
    assert_saved(Some(&home), Some(&profile), &["~/custom.dic"], &[Some(&dic)]);
    assert_saved(None, None, &[absolute, "auto", absolute, ""], &[Some(&dic), None, Some(&dic), None]);
    let empty = Path::new("");
    let (empty_home, empty_profile) = if cfg!(windows) { (fallback.as_path(), empty) } else { (empty, fallback.as_path()) };
    assert_saved(Some(empty_home), Some(empty_profile), &["~/custom.dic"], &[Some(&fallback.join("custom.dic"))]);
    assert_refused(None, None, "~/custom.dic", "cannot expand");
    if cfg!(windows) {
        assert_saved(Some(&home), Some(&profile), &[r"~\custom.dic"], &[Some(&dic)]);
        assert_refused(None, None, r"~\custom.dic", "cannot expand");
        assert_refused(Some(&home), Some(&profile), r"~\C:\custom.dic", "relative to the home folder");
        assert_refused(Some(&home), Some(&profile), r"~\\custom.dic", "relative to the home folder");
    } else {
        assert_refused(Some(&home), Some(&profile), r"~\custom.dic", "isn't a full path");
    }
    root.remove().unwrap();
}
