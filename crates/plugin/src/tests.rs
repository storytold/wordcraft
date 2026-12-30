use serde_json::json;

use crate::{ButtonSize, Manifest, MenuKind, parse_reply};

/// A uniquely named folder under the system temp directory, removed when the test ends: an
/// assertion that fails first must not leave the folder, and no other test's files are in it (#8297).
struct Scratch(std::path::PathBuf);

impl Scratch {
    fn new(tag: &str) -> Self {
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
        Scratch(std::env::temp_dir().join(format!("wordcraft-{tag}-{}-{nanos}", std::process::id())))
    }

    fn path(&self) -> &std::path::Path {
        &self.0
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn manifests_are_validated() {
    let m = Manifest::parse(r#"{"id": "t.plugin", "name": "T", "run": {"command": "true"}, "commands": [{"id": "go", "label": "Go"}]}"#).unwrap();
    assert_eq!(m.command("go").map(|c| c.label.as_str()), Some("Go"));
    assert!(m.ui().ribbon.is_empty() && m.ui().menus.is_empty());
    for bad in [
        r#"{"id": "bad id", "name": "x", "run": {"command": "x"}}"#,
        r#"{"id": ".hidden", "name": "x", "run": {"command": "x"}}"#,
        r#"{"id": "x", "name": " ", "run": {"command": "x"}}"#,
        r#"{"id": "x", "name": "x", "run": {"command": ""}}"#,
        r#"{"id": "x", "name": "x", "run": {"command": "x"}, "commands": [{"id": "a", "label": "A"}, {"id": "a", "label": "B"}]}"#,
        r#"{"id": "x", "name": "x", "run": {"command": "x"}, "homepage": "javascript:alert(1)"}"#,
        "not json",
    ] {
        assert!(Manifest::parse(bad).is_err(), "{bad}");
    }
}

#[test]
fn ui_declarations_must_name_the_plugins_commands() {
    let with_ui = |ui: serde_json::Value| {
        json!({"id": "t.ui", "name": "T", "run": {"command": "true"}, "commands": [{"id": "go", "label": "Go"}], "ui": ui}).to_string()
    };
    let m = Manifest::parse(&with_ui(json!({
        "ribbon": [{"tab": "Review", "group": "Mine", "buttons": [{"command": "go", "size": "small", "params": {"n": 1}}]}],
        "menus": [{"command": "go"}, {"menu": "table", "command": "go", "label": "Go here"}]
    })))
    .unwrap();
    let ui = m.ui();
    assert_eq!(ui.ribbon[0].buttons[0].size, ButtonSize::Small);
    assert_eq!(ui.menus[0].menu, MenuKind::Text);
    assert_eq!(ui.menus[1].menu, MenuKind::Table);
    for bad in [
        json!({"ribbon": [{"tab": "Review", "group": "Mine", "buttons": [{"command": "nope"}]}]}),
        json!({"ribbon": [{"tab": "Review", "group": "Mine", "buttons": []}]}),
        json!({"ribbon": [{"tab": "", "group": "Mine", "buttons": [{"command": "go"}]}]}),
        json!({"ribbon": [{"tab": "Review", "group": "x".repeat(65), "buttons": [{"command": "go"}]}]}),
        json!({"menus": [{"command": "nope"}]}),
        json!({"menus": [{"menu": "cell", "command": "go"}]}),
    ] {
        assert!(Manifest::parse(&with_ui(bad.clone())).is_err(), "{bad}");
    }
}

#[test]
fn one_manifest_serves_several_apps() {
    // GridCraft's functions and cell menus mean nothing here; `uiFor.wordcraft` is what shows.
    let both = json!({
        "id": "t.both", "name": "Both", "run": {"command": "true"}, "apps": ["gridcraft", "wordcraft"],
        "functions": [{"name": "T.TWICE", "minArgs": 1, "maxArgs": 1}],
        "commands": [{"id": "tidy", "label": "Tidy"}],
        "ui": {"menus": [{"menu": "cell", "command": "tidy"}]},
        "uiFor": {"wordcraft": {"menus": [{"command": "tidy"}], "ribbon": [{"tab": "Tools", "group": "Tidy", "buttons": [{"command": "tidy"}]}]}}
    });
    let m = Manifest::parse(&both.to_string()).unwrap();
    assert_eq!(m.ui().menus.len(), 1);
    assert_eq!(m.ui().menus[0].menu, MenuKind::Text);
    assert_eq!(m.ui().ribbon[0].tab, "Tools");
    assert_eq!(m.functions.len(), 1);
    let only_grid = json!({"id": "t.grid", "name": "Grid", "run": {"command": "true"}, "apps": ["GridCraft"]});
    assert!(Manifest::parse(&only_grid.to_string()).unwrap_err().contains("not WordCraft"));
    let any_case = json!({"id": "t.w", "name": "W", "run": {"command": "true"}, "apps": ["WordCraft"]});
    assert!(Manifest::parse(&any_case.to_string()).is_ok());
}

#[test]
fn homepages_must_be_web_links() {
    let with = |h: &str| json!({"id": "t.h", "name": "T", "run": {"command": "true"}, "homepage": h}).to_string();
    assert!(Manifest::parse(&with("https://example.org/docs")).is_ok());
    assert!(Manifest::parse(&with("http://example.org")).is_ok());
    for bad in ["file:///etc/passwd", "example.org", "https://exa mple.org"] {
        assert!(Manifest::parse(&with(bad)).is_err(), "{bad}");
    }
}

#[test]
fn command_replies_are_checked() {
    let r = parse_reply(
        json!({"commands": [{"command": "text.insert", "params": {"text": "x"}}, {"command": "format.bold"}], "message": "ok", "result": 3}),
    )
    .unwrap();
    assert_eq!(r.commands.len(), 2);
    assert_eq!(r.commands[1], ("format.bold".to_string(), serde_json::Value::Null));
    assert_eq!(r.message.as_deref(), Some("ok"));
    assert_eq!(r.result, json!(3));
    assert!(parse_reply(json!({"commands": "text.insert"})).is_err());
    assert!(parse_reply(json!({"commands": [{"params": {}}]})).is_err());
    assert!(parse_reply(json!({})).unwrap().commands.is_empty());
}

#[test]
fn discover_finds_plugin_folders() {
    let scratch = Scratch::new("discover");
    let root = scratch.path().to_path_buf();
    for name in ["b", "a"] {
        std::fs::create_dir_all(root.join(name)).unwrap();
        std::fs::write(root.join(name).join("plugin.json"), "{}").unwrap();
    }
    std::fs::create_dir_all(root.join("not-a-plugin")).unwrap();
    // Discovery of the roots given outright, with no configured WORDCRAFT_PLUGIN_PATH able to put
    // a developer's own plugin into the expectations (#8297).
    assert_eq!(crate::discover_folders(&[], std::slice::from_ref(&root)), vec![root.join("a"), root.join("b")]);
    assert_eq!(crate::discover_folders(&[], &[root.join("a")]), vec![root.join("a")]);
}

#[test]
fn turned_off_plugins_refuse_their_commands() {
    let m = Manifest::parse(r#"{"id": "t.off", "name": "Off", "run": {"command": "true"}, "commands": [{"id": "go", "label": "Go"}]}"#).unwrap();
    let p = crate::add(m, std::env::temp_dir());
    assert_eq!(p.status(), "ready");
    assert_eq!(crate::set_enabled("t.off", false), Ok(true));
    assert_eq!(crate::set_enabled("t.off", false), Ok(false));
    assert_eq!(p.status(), "off");
    assert!(crate::run_command("t.off", "go", json!({}), json!({})).unwrap_err().contains("turned off"));
    assert_eq!(p.info()["enabled"], false);
    assert_eq!(crate::set_enabled("t.off", true), Ok(true));
    assert!(crate::run_command("t.off", "nope", json!({}), json!({})).unwrap_err().contains("no command"));
    assert!(crate::unload("t.off"));
    assert!(crate::set_enabled("t.off", true).is_err());
}

mod install {
    use super::Scratch;
    use std::io::Write;

    use crate::install::{Repo, Version, parse_github_url, pick_asset, unpack};

    fn repo(owner: &str, name: &str, version: Version) -> Repo {
        Repo { owner: owner.into(), name: name.into(), version }
    }

    #[test]
    fn github_addresses_are_read() {
        for url in ["https://github.com/acme/fin-tools", "github.com/acme/fin-tools/", "http://www.github.com/acme/fin-tools.git", "acme/fin-tools"] {
            assert_eq!(parse_github_url(url), Ok(repo("acme", "fin-tools", Version::Latest)), "{url}");
        }
        assert_eq!(parse_github_url("https://github.com/acme/fin/releases/tag/v1.2.0"), Ok(repo("acme", "fin", Version::Release("v1.2.0".into()))));
        assert_eq!(parse_github_url("https://github.com/acme/fin/tree/feat/x"), Ok(repo("acme", "fin", Version::Tree("feat/x".into()))));
        assert_eq!(parse_github_url("https://github.com/acme/fin/releases/latest"), Ok(repo("acme", "fin", Version::Latest)));
        for bad in [
            "",
            "https://gitlab.com/acme/fin",
            "https://github.com/acme",
            "https://github.com/../fin",
            "https://github.com/acme/fin/blob/main/x",
            "https://github.com/acme/fin/tree/../../x",
            "ftp://github.com/acme/fin",
            "a/b/c",
        ] {
            assert!(parse_github_url(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_release_zip_for_this_platform_is_picked() {
        let names: Vec<String> = [
            "fin-1.0-linux-x86_64.zip",
            "fin-1.0-macos-x86_64.zip",
            "fin-1.0-macos-aarch64.zip",
            "fin-1.0-windows-x64.zip",
            "fin-1.0-macos-aarch64.tar.gz",
            "checksums.txt",
        ]
        .map(String::from)
        .to_vec();
        assert_eq!(pick_asset(&names, "macos", "aarch64"), Some(2));
        assert_eq!(pick_asset(&names, "macos", "x86_64"), Some(1));
        assert_eq!(pick_asset(&names, "windows", "x86_64"), Some(3));
        assert_eq!(pick_asset(&names, "linux", "aarch64"), None, "no build for it: install the source");
        let universal: Vec<String> = ["fin-darwin-universal.zip", "fin-linux-amd64.zip"].map(String::from).to_vec();
        assert_eq!(pick_asset(&universal, "macos", "aarch64"), Some(0));
        let any: Vec<String> = ["fin-plugin.zip", "fin-linux-arm64.zip"].map(String::from).to_vec();
        assert_eq!(pick_asset(&any, "macos", "aarch64"), Some(0), "a zip naming no platform suits every one");
        assert_eq!(pick_asset(&any, "linux", "aarch64"), Some(1), "this platform's build beats the generic zip");
        assert_eq!(pick_asset(&["darwin-tools-windows.zip".to_string()], "macos", "x86_64"), Some(0));
        let underscores: Vec<String> = ["fin_linux_arm64.zip", "fin_macos_x86_64.zip"].map(String::from).to_vec();
        assert_eq!(pick_asset(&underscores, "macos", "x86_64"), Some(1), "underscores name the platform too");
        assert_eq!(pick_asset(&underscores, "linux", "aarch64"), Some(0));
        assert_eq!(pick_asset(&[], "macos", "aarch64"), None);
    }

    fn zip(files: &[(&str, &[u8], u32)]) -> Vec<u8> {
        let mut out = std::io::Cursor::new(Vec::new());
        let mut w = zip::ZipWriter::new(&mut out);
        for (name, data, mode) in files {
            let opts = zip::write::SimpleFileOptions::default().unix_permissions(*mode);
            w.start_file(*name, opts).unwrap();
            w.write_all(data).unwrap();
        }
        w.finish().unwrap();
        out.into_inner()
    }

    fn manifest(id: &str) -> Vec<u8> {
        serde_json::json!({"id": id, "name": "Fin", "run": {"command": "./run.sh"}}).to_string().into_bytes()
    }

    #[test]
    fn a_source_zip_unpacks_into_a_folder_named_after_the_plugin() {
        let scratch = Scratch::new("unpack");
        let root = scratch.path().to_path_buf();
        let m = manifest("acme.fin");
        let bytes = zip(&[
            ("acme-fin-1a2b3c/README.md", b"readme", 0o644),
            ("acme-fin-1a2b3c/plugin.json", &m, 0o644),
            ("acme-fin-1a2b3c/run.sh", b"#!/bin/sh\n", 0o755),
            ("acme-fin-1a2b3c/lib/util.py", b"x = 1\n", 0o644),
            ("acme-fin-1a2b3c/examples/other/plugin.json", b"{}", 0o644),
            ("elsewhere/secret.txt", b"not part of the plugin", 0o644),
        ]);
        let dir = unpack(&bytes, &root).unwrap();
        assert_eq!(dir, root.join("acme.fin"));
        assert!(dir.join("plugin.json").is_file() && dir.join("lib/util.py").is_file() && dir.join("examples/other/plugin.json").is_file());
        assert!(!dir.join("elsewhere").exists() && !root.join("elsewhere").exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(dir.join("run.sh")).unwrap().permissions().mode() & 0o777, 0o755);
            assert_eq!(std::fs::metadata(dir.join("README.md")).unwrap().permissions().mode() & 0o777, 0o644);
        }
        crate::load(&dir).unwrap();
        assert!(crate::unload("acme.fin"));

        // Installing again replaces the earlier copy, leftovers included.
        std::fs::write(dir.join("stale.txt"), "old").unwrap();
        let again = unpack(&zip(&[("plugin.json", &m, 0o644), ("run.sh", b"new", 0o755)]), &root).unwrap();
        assert_eq!(again, dir);
        assert!(!dir.join("stale.txt").exists() && !dir.join("lib").exists());
        // No staging folder is left behind; the copy it replaced is kept beside it until the new
        // one loads, so a load that fails can put it back (#8297).
        let names: Vec<String> = std::fs::read_dir(&root)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n != ".install-swap.lock")
            .collect();
        assert_eq!(names.len(), 2, "the new copy and the one it replaced: {names:?}");
        assert!(names.iter().any(|n| n.starts_with(".replaced-acme.fin-")), "{names:?}");
    }

    #[test]
    fn publish_staged_refuses_to_replace_a_non_plugin_directory() {
        let scratch = Scratch::new("publish-nonplugin");
        let root = scratch.path().to_path_buf();
        let live = root.join("notes.nonplugin");
        std::fs::create_dir_all(&live).unwrap();
        std::fs::write(live.join("important.docx"), b"keep me").unwrap();
        let new = br#"{"id":"notes.nonplugin","name":"New","run":{"command":"run.sh"}}"#.to_vec();
        let staging = crate::install::stage(&zip(&[("plugin.json", &new, 0o644)]), &root).unwrap();
        let err = crate::install::publish_staged(&staging).unwrap_err();
        assert!(err.contains("not a plugin folder"), "{err}");
        assert_eq!(std::fs::read(live.join("important.docx")).unwrap(), b"keep me");
        assert!(staging.exists(), "refused publication leaves its staging folder");
    }

    #[test]
    fn publish_staged_refuses_when_another_writer_holds_the_swap_lock() {
        let scratch = Scratch::new("publish-contention");
        let root = scratch.path().to_path_buf();
        let live = root.join("acme.lock");
        std::fs::create_dir_all(&live).unwrap();
        std::fs::write(live.join("plugin.json"), manifest("acme.lock")).unwrap();
        let new = br#"{"id":"acme.lock","name":"New","run":{"command":"run.sh"}}"#.to_vec();
        let staging = crate::install::stage(&zip(&[("plugin.json", &new, 0o644)]), &root).unwrap();
        let held = crate::install::swap_lock(&root).expect("test holds the swap lock");
        let err = crate::install::publish_staged(&staging).unwrap_err();
        assert!(err.contains("another install is being published"), "{err}");
        assert!(staging.join("plugin.json").is_file(), "staging survives a refused publication");
        assert!(!std::fs::read_to_string(live.join("plugin.json")).unwrap().contains("\"New\""));
        drop(held);
    }

    #[test]
    fn locked_publication_holds_swap_lock_and_snapshot_identity() {
        let scratch = Scratch::new("publish-locked");
        let root = scratch.path().to_path_buf();
        let live = root.join("acme.snap");
        std::fs::create_dir_all(&live).unwrap();
        std::fs::write(live.join("plugin.json"), manifest("acme.snap")).unwrap();
        let new = br#"{"id":"acme.snap","name":"New","run":{"command":"run.sh"}}"#.to_vec();
        let staging = crate::install::stage(&zip(&[("plugin.json", &new, 0o644)]), &root).unwrap();
        let published = crate::install::publish_staged_locked(&staging).unwrap();
        assert_eq!(published.dir, live);
        assert_eq!(published.manifest.name, "New");
        assert_eq!(Some(published.token.clone()), crate::install::publication_token(&live));
        assert!(crate::install::swap_lock(&root).is_none(), "published guard must hold the swap lock");
        drop(published);
        assert!(crate::install::swap_lock(&root).is_some(), "dropping the guard releases the swap lock");
    }

    #[test]
    fn publish_commits_consent_under_lock_so_discovery_keeps_the_candidate() {
        let scratch = Scratch::new("publish-consent");
        let root = scratch.path().to_path_buf();
        let live = root.join("acme.pub");
        std::fs::create_dir_all(&live).unwrap();
        let old = manifest("acme.pub");
        std::fs::write(live.join("plugin.json"), &old).unwrap();
        let new = br#"{"id":"acme.pub","name":"New","run":{"command":"run.sh"}}"#.to_vec();
        let staging = crate::install::stage(&zip(&[("plugin.json", &new, 0o644)]), &root).unwrap();
        assert!(staging.join(crate::install::PENDING_CONSENT).is_file());
        let published = crate::install::publish_staged(&staging).unwrap();
        assert_eq!(published, live);
        assert!(!live.join(crate::install::PENDING_CONSENT).exists(), "publication commits consent before releasing the swap lock");
        let found = crate::discover_folders(&[], std::slice::from_ref(&root));
        assert!(found.contains(&live));
        assert!(std::fs::read_to_string(live.join("plugin.json")).unwrap().contains("\"New\""), "discovery keeps the approved candidate");
    }

    #[test]
    fn staged_install_does_not_touch_the_live_plugin_until_published() {
        let scratch = Scratch::new("stage-live");
        let root = scratch.path().to_path_buf();
        let live = root.join("acme.fin");
        std::fs::create_dir_all(&live).unwrap();
        let old = manifest("acme.fin");
        std::fs::write(live.join("plugin.json"), &old).unwrap();
        std::fs::write(live.join("run.sh"), "old").unwrap();
        let new = br#"{"id":"acme.fin","name":"New","run":{"command":"run.sh"}}"#.to_vec();
        let staging = crate::install::stage(&zip(&[("plugin.json", &new, 0o644), ("run.sh", b"new", 0o755)]), &root).unwrap();
        assert!(staging.join(crate::install::PENDING_CONSENT).is_file());
        assert_eq!(std::fs::read_to_string(live.join("run.sh")).unwrap(), "old", "live install is untouched before consent");
        let published = crate::install::publish_staged(&staging).unwrap();
        assert_eq!(published, live);
        assert_eq!(std::fs::read_to_string(live.join("run.sh")).unwrap(), "new");
        assert!(
            root.join(".replaced-acme.fin-").exists()
                || std::fs::read_dir(&root).unwrap().flatten().any(|e| e.file_name().to_string_lossy().starts_with(".replaced-acme.fin-"))
        );
    }

    #[test]
    fn a_failed_first_use_start_restores_the_replaced_plugin() {
        let scratch = Scratch::new("swap-start-fail");
        let root = scratch.path().to_path_buf();
        let target = root.join("t.swapfail");
        let backup = root.join(".replaced-t.swapfail-999999");
        std::fs::create_dir_all(&target).unwrap();
        std::fs::create_dir_all(&backup).unwrap();
        std::fs::write(target.join("plugin.json"), br#"{"id":"t.swapfail","name":"New","run":{"command":"/nonexistent-wordcraft-plugin"}}"#).unwrap();
        std::fs::write(target.join(".publication"), "test-pub\t.replaced-t.swapfail-999999").unwrap();
        std::fs::write(backup.join("plugin.json"), br#"{"id":"t.swapfail","name":"Old","run":{"command":"/nonexistent-old"}}"#).unwrap();
        let p = crate::load(&target).unwrap();
        assert!(p.ensure_running().is_err());
        assert!(target.join("plugin.json").is_file());
        assert!(!backup.exists(), "the backup was put back as the live folder");
        let text = std::fs::read_to_string(target.join("plugin.json")).unwrap();
        assert!(text.contains("\"Old\""), "restored the working version: {text}");
        assert_eq!(crate::get("t.swapfail").map(|p| p.manifest.name.clone()), Some("Old".into()), "registration reloaded from restored files");
        let _ = crate::unload("t.swapfail");
    }

    #[test]
    fn a_failed_settlement_record_keeps_the_backup_contents() {
        let scratch = Scratch::new("settle-record-fail");
        let root = scratch.path().to_path_buf();
        let live = root.join("acme.settle");
        std::fs::create_dir_all(&live).unwrap();
        std::fs::write(live.join("plugin.json"), manifest("acme.settle")).unwrap();
        let new = br#"{"id":"acme.settle","name":"New","run":{"command":"run.sh"}}"#.to_vec();
        let staging = crate::install::stage(&zip(&[("plugin.json", &new, 0o644)]), &root).unwrap();
        let published = crate::install::publish_staged_locked(&staging).unwrap();
        let backup = std::fs::read_dir(&root)
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .find(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with(".replaced-acme.settle-")))
            .unwrap();
        assert!(backup.join("plugin.json").is_file());
        // A directory where the success record goes makes writing it fail even for root.
        std::fs::create_dir(root.join(format!(".settled-{}", published.token))).unwrap();
        assert!(!published.settle(true));
        assert!(backup.join("plugin.json").is_file(), "a failed success record leaves the backup intact for rollback");
        assert!(!crate::install::publication_settled(&live, &published.token), "a directory is not a valid success record");
        assert!(published.settle(false), "a failed startup rollback still restores the backup");
        assert_eq!(std::fs::read(live.join("plugin.json")).unwrap(), manifest("acme.settle"));
    }

    #[test]
    fn settlement_is_bound_to_the_exact_publication_token() {
        let scratch = Scratch::new("settle-token");
        let root = scratch.path().to_path_buf();
        let target = root.join("t.token");
        let backup = root.join(".replaced-t.token-1234");
        std::fs::create_dir_all(&target).unwrap();
        std::fs::create_dir_all(&backup).unwrap();
        std::fs::write(target.join("plugin.json"), manifest("t.token")).unwrap();
        std::fs::write(target.join(".publication"), "publication-1\t.replaced-t.token-1234").unwrap();
        std::fs::write(backup.join("plugin.json"), manifest("t.token")).unwrap();
        assert!(!crate::install::settle_update(&target, true, Some("publication-2")));
        assert!(backup.exists(), "a successor publication is not settled by an older token");
        assert!(!crate::install::settle_update(&target, true, Some("publication-1")));
        assert!(!backup.exists(), "the matching publication settles its own backup");
    }

    #[test]
    fn discovery_restores_a_backup_from_an_interrupted_swap() {
        let scratch = Scratch::new("recover-swap");
        let root = scratch.path().to_path_buf();
        let backup = root.join(".replaced-acme.fin-4242");
        std::fs::create_dir_all(&backup).unwrap();
        std::fs::write(backup.join("plugin.json"), manifest("acme.fin")).unwrap();
        let found = crate::discover_folders(&[], std::slice::from_ref(&root));
        assert_eq!(found, vec![root.join("acme.fin")]);
        assert!(root.join("acme.fin/plugin.json").is_file());
        assert!(!backup.exists());
    }

    #[test]
    fn unsafe_or_foreign_zips_are_refused() {
        let scratch = Scratch::new("unpack-bad");
        let root = scratch.path().to_path_buf();
        assert!(unpack(b"not a zip", &root).unwrap_err().contains("not a zip"));
        assert!(unpack(&zip(&[("README.md", b"hi", 0o644)]), &root).unwrap_err().contains("plugin.json"));
        assert!(unpack(&zip(&[("plugin.json", &manifest(".."), 0o644)]), &root).is_err(), "an id can't climb out of the folder");
        let first = manifest("acme.dup");
        let second = manifest("acme.other");
        assert!(
            unpack(&zip(&[("pkg/./plugin.json", &first, 0o644), ("pkg/plugin.json", &second, 0o644)]), &root).unwrap_err().contains("listed twice"),
            "two entries may not map to one output file"
        );
        assert!(unpack(&zip(&[("plugin.json", b"{", 0o644)]), &root).is_err());
        // Paths escaping the plugin folder are skipped, not written.
        let m = manifest("acme.safe");
        let dir = unpack(&zip(&[("plugin.json", &m, 0o644), ("../escaped.txt", b"x", 0o644), ("/abs.txt", b"x", 0o644)]), &root).unwrap();
        // Only destinations inside this workspace count: a stray file in the shared system temp
        // directory says nothing about where this extraction wrote (#8297).
        assert!(!root.join("escaped.txt").exists());
        assert!(dir.join("plugin.json").is_file());
    }
}

mod office {
    use crate::office::{OfficeCommand, Permission, parse_manifest};
    use crate::{MenuKind, run_command};

    /// An add-in manifest written for these tests from the public schema: a default task pane, a
    /// button on the References tab, and a text menu item.
    const MANIFEST: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<OfficeApp xmlns="http://schemas.microsoft.com/office/appforoffice/1.1" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"
  xmlns:bt="http://schemas.microsoft.com/office/officeappbasictypes/1.0" xsi:type="TaskPaneApp">
  <Id>0d5c7a1e-2222-4bcd-9eaf-0123456789ab</Id>
  <Version>1.0.0.0</Version>
  <ProviderName>Acme</ProviderName>
  <DefaultLocale>en-US</DefaultLocale>
  <DisplayName DefaultValue="Acme Cite"/>
  <Description DefaultValue="Citations from the web."/>
  <Hosts><Host Name="Document"/></Hosts>
  <Requirements><Sets DefaultMinVersion="1.1"><Set Name="Selection" MinVersion="1.1"/></Sets></Requirements>
  <DefaultSettings><SourceLocation DefaultValue="https://acme.example/pane.html"/></DefaultSettings>
  <Permissions>ReadWriteDocument</Permissions>
  <VersionOverrides xmlns="http://schemas.microsoft.com/office/taskpaneappversionoverrides" xsi:type="VersionOverridesV1_0">
    <Hosts>
      <Host xsi:type="Document">
        <DesktopFormFactor>
          <ExtensionPoint xsi:type="PrimaryCommandSurface">
            <OfficeTab id="TabReferences">
              <Group id="Acme.Group"><Label resid="Group.Label"/>
                <Control xsi:type="Button" id="Acme.Pane"><Label resid="Button.Label"/>
                  <Action xsi:type="ShowTaskpane"><SourceLocation resid="Pane.Url"/></Action>
                </Control>
              </Group>
            </OfficeTab>
          </ExtensionPoint>
          <ExtensionPoint xsi:type="ContextMenu">
            <OfficeMenu id="ContextMenuText">
              <Control xsi:type="Button" id="Acme.Text"><Label resid="Text.Label"/>
                <Action xsi:type="ShowTaskpane"><SourceLocation resid="Pane.Url"/></Action>
              </Control>
            </OfficeMenu>
          </ExtensionPoint>
        </DesktopFormFactor>
      </Host>
    </Hosts>
    <Resources>
      <bt:Urls><bt:Url id="Pane.Url" DefaultValue="https://acme.example/pane.html"/></bt:Urls>
      <bt:ShortStrings>
        <bt:String id="Group.Label" DefaultValue="Acme"/>
        <bt:String id="Button.Label" DefaultValue="Cite"/>
        <bt:String id="Text.Label" DefaultValue="Cite This"/>
      </bt:ShortStrings>
    </Resources>
  </VersionOverrides>
</OfficeApp>"#;

    #[test]
    fn word_add_in_manifests_become_plugins_that_open_panes() {
        let m = parse_manifest(MANIFEST, "wordcraft").unwrap();
        assert_eq!(m.id, "office.0d5c7a1e-2222-4bcd-9eaf-0123456789ab");
        assert_eq!(m.apps, ["wordcraft"]);
        let o = m.office.as_ref().unwrap();
        assert_eq!(o.permissions, Permission::ReadWriteDocument);
        let cdata = MANIFEST.replace("<Permissions>ReadWriteDocument</Permissions>", "<Permissions><![CDATA[ReadWriteDocument]]></Permissions>");
        assert_eq!(parse_manifest(&cdata, "wordcraft").unwrap().office.unwrap().permissions, Permission::ReadWriteDocument);
        assert_eq!(o.requirements, [("Selection".to_string(), "1.1".to_string())]);
        assert_eq!((m.ui().ribbon[0].tab.as_str(), m.ui().ribbon[0].group.as_str()), ("References", "Acme"));
        assert_eq!(m.ui().menus[0].menu, MenuKind::Text);
        assert!(parse_manifest(MANIFEST, "gridcraft").is_err(), "a Word add-in isn't Excel's");
        let id = m.id.clone();
        crate::add(m, std::env::temp_dir());
        let r = run_command(&id, "Acme.Text", serde_json::json!({}), serde_json::json!({})).unwrap();
        assert!(matches!(r.office, Some(OfficeCommand::ShowTaskpane { .. })));
        assert_eq!(crate::get(&id).unwrap().info()["kind"], "office");
        assert!(crate::unload(&id));
    }

    #[test]
    fn a_ribbon_group_with_more_than_200_controls_is_refused() {
        let mut controls = String::new();
        for i in 0..200 {
            controls.push_str(&format!(
                r#"<Control xsi:type="Button" id="Acme.Extra{i}"><Label resid="Button.Label"/><Action xsi:type="ShowTaskpane"><SourceLocation resid="Pane.Url"/></Action></Control>"#
            ));
        }
        let xml = MANIFEST.replace(
            r#"<Group id="Acme.Group"><Label resid="Group.Label"/>"#,
            &format!(r#"<Group id="Acme.Group"><Label resid="Group.Label"/>{controls}"#),
        );
        let why = parse_manifest(&xml, "wordcraft").unwrap_err();
        assert!(why.contains("too many controls"), "{why}");
    }

    /// The manifest the host refuses: an id that isn't a GUID, no permission (or an unknown one),
    /// no host, a clear-text page, a DOCTYPE, and an entity it doesn't know (which would silently
    /// change the add-in's own text).
    #[test]
    fn malformed_add_in_manifests_are_refused() {
        const ID: &str = "0d5c7a1e-9999-4bcd-9eaf-0123456789ab";
        let base = MANIFEST.replace("0d5c7a1e-2222-4bcd-9eaf-0123456789ab", ID);
        assert!(parse_manifest(&base, "wordcraft").is_ok());
        let id = "<Id>0d5c7a1e-9999-4bcd-9eaf-0123456789ab</Id>";
        let cases = [
            base.replace(id, "<Id>not-a-guid</Id>"),
            base.replace(id, "<Id>0d5c7a1e9999-4bcd-9eaf-0123456789ab</Id>"),
            base.replace("<Permissions>ReadWriteDocument</Permissions>", "<Permissions>ReadWriteDocuments</Permissions>"),
            base.replace("<Permissions>ReadWriteDocument</Permissions>", ""),
            base.replace("<Hosts><Host Name=\"Document\"/></Hosts>", "<Hosts></Hosts>"),
            base.replace(
                "<DefaultSettings><SourceLocation DefaultValue=\"https://acme.example/pane.html\"/></DefaultSettings>",
                "<DefaultSettings><SourceLocation DefaultValue=\"http://acme.example/pane.html\"/></DefaultSettings>",
            ),
            base.replace("<OfficeApp ", "<!DOCTYPE OfficeApp [<!ENTITY x \"x\">]><OfficeApp "),
            base.replace("<Description DefaultValue=\"Citations from the web.\"/>", "<Description>Citations &madeUp; from the web.</Description>"),
        ];
        for (i, bad) in cases.into_iter().enumerate() {
            assert!(parse_manifest(&bad, "wordcraft").is_err(), "case {i}: {}", &bad[..bad.len().min(160)]);
        }
    }

    /// `<AppDomain>`s are navigation destinations: only `https` ones are kept, and the others are
    /// dropped rather than widening where the page may go.
    #[test]
    fn app_domains_keep_only_https_destinations() {
        let xml = MANIFEST
            .replace("0d5c7a1e-2222-4bcd-9eaf-0123456789ab", "0d5c7a1e-8888-4bcd-9eaf-0123456789ab")
            .replace(
                "<Permissions>ReadWriteDocument</Permissions>",
                "<AppDomains><AppDomain>https://login.example/</AppDomain><AppDomain>*.acme.example</AppDomain><AppDomain>http://clear.example</AppDomain><AppDomain>javascript:alert(1)</AppDomain></AppDomains><Permissions>ReadWriteDocument</Permissions>",
            );
        let m = parse_manifest(&xml, "wordcraft").unwrap();
        assert_eq!(m.office.unwrap().app_domains, ["https://login.example/", "*.acme.example"]);
    }

    /// A function command (a menu item whose action is `ExecuteFunction`) carries the function's
    /// name, the function file, and the control id the function reads as `event.source.id`.
    #[test]
    fn function_commands_carry_their_function_file_and_control_id() {
        let xml = MANIFEST.replace("0d5c7a1e-2222-4bcd-9eaf-0123456789ab", "0d5c7a1e-4444-4bcd-9eaf-0123456789ab").replace(
            r#"<DesktopFormFactor>"#,
            r#"<DesktopFormFactor>
          <FunctionFile resid="Commands.Url"/>
          <ExtensionPoint xsi:type="PrimaryCommandSurface">
            <OfficeTab id="TabHome">
              <Group id="Acme.Fn"><Label resid="Group.Label"/>
                <Control xsi:type="Menu" id="Acme.Menu"><Label resid="Group.Label"/>
                  <Items>
                    <Item id="Acme.Function Button"><Label resid="Button.Label"/>
                      <Action xsi:type="ExecuteFunction"><FunctionName>writeValue</FunctionName></Action>
                    </Item>
                  </Items>
                </Control>
              </Group>
            </OfficeTab>
          </ExtensionPoint>"#,
        ).replace(
            r#"<bt:Url id="Pane.Url" DefaultValue="https://acme.example/pane.html"/>"#,
            r#"<bt:Url id="Pane.Url" DefaultValue="https://acme.example/pane.html"/><bt:Url id="Commands.Url" DefaultValue="https://acme.example/commands.html"/>"#,
        );
        let m = parse_manifest(&xml, "wordcraft").unwrap();
        let o = m.office.as_ref().unwrap();
        let (id, cmd) = o.commands.iter().find(|(_, c)| matches!(c, OfficeCommand::ExecuteFunction { .. })).expect("a function command");
        assert_eq!(id, "Acme.Function_Button", "the command id is the control id, sanitised");
        assert_eq!(
            cmd,
            &OfficeCommand::ExecuteFunction {
                function: "writeValue".into(),
                url: "https://acme.example/commands.html".into(),
                control: "Acme.Function Button".into()
            }
        );
        // Saved before the control id was kept, a command reads back without one.
        let old: OfficeCommand =
            serde_json::from_value(serde_json::json!({"kind": "executeFunction", "function": "f", "url": "https://a.example/f.html"})).unwrap();
        assert!(matches!(old, OfficeCommand::ExecuteFunction { control, .. } if control.is_empty()));
    }

    /// The host blocks Office add-ins that need more than WordCraft's Office.js reports: both
    /// read the same table.
    #[test]
    fn the_office_js_library_reports_the_same_requirement_sets() {
        let here: Vec<(String, (u64, u64))> = crate::office::API_SETS.iter().map(|(n, v)| (n.to_string(), *v)).collect();
        let library: Vec<(String, (u64, u64))> =
            wordcraft_office_js::core::REQUIREMENT_SETS.iter().map(|(n, (a, b))| (n.to_string(), (u64::from(*a), u64::from(*b)))).collect();
        assert_eq!(here, library);
        assert_eq!(crate::office::API_METHODS, wordcraft_office_js::core::SUPPORTED_METHODS);
    }

    #[test]
    fn unmet_requirement_sets_block_the_add_in() {
        let xml = MANIFEST.replace("0d5c7a1e-2222-4bcd-9eaf-0123456789ab", "0d5c7a1e-3333-4bcd-9eaf-0123456789ab").replace(
            r#"<Requirements><Sets DefaultMinVersion="1.1"><Set Name="Selection" MinVersion="1.1"/></Sets></Requirements>"#,
            r#"<Requirements><Sets DefaultMinVersion="1.9"><Set Name="WordApi"/><Set Name="Selection" MinVersion="1.1"/></Sets>
               <Methods><Method Name="Document.getSelectedDataAsync"/><Method Name="Document.goToByIdAsync"/></Methods></Requirements>"#,
        );
        let m = parse_manifest(&xml, "wordcraft").unwrap();
        let o = m.office.as_ref().unwrap();
        assert_eq!(
            o.requirements,
            [("WordApi".to_string(), "1.9".to_string()), ("Selection".to_string(), "1.1".to_string())],
            "DefaultMinVersion applies"
        );
        assert_eq!(o.methods, ["Document.getSelectedDataAsync", "Document.goToByIdAsync"]);
        let id = m.id.clone();
        crate::add(m, std::env::temp_dir());
        let p = crate::get(&id).unwrap();
        assert_eq!(p.state(), "blocked");
        let why: Vec<String> = p.blocked_by().iter().map(|b| b.message.clone()).collect();
        assert_eq!(why, ["Needs WordApi 1.9, which WordCraft doesn't support", "Needs Document.goToByIdAsync, which WordCraft doesn't support"]);
        assert!(run_command(&id, "Acme.Text", serde_json::json!({}), serde_json::json!({})).unwrap_err().contains("blocked"));
        assert!(crate::unload(&id));
    }

    #[test]
    fn macro_plugins_are_listed_with_their_language() {
        let m = crate::Manifest::parse(r#"{"id": "t.vba", "name": "VBA", "macros": {"language": "VBA"}, "run": {"command": "./never"}}"#).unwrap();
        crate::add(m, std::env::temp_dir());
        assert!(crate::macro_plugins().contains(&("t.vba".to_string(), "VBA".to_string())));
        let e = crate::call_macros("t.vba", "commands/run", serde_json::json!({}), &mut |_, _| Err(crate::HostError::unknown())).unwrap_err();
        assert!(e.contains("doesn't run macros"), "{e}");
        crate::set_enabled("t.vba", false).unwrap();
        assert!(!crate::macro_plugins().iter().any(|(id, _)| id == "t.vba"));
        assert!(crate::unload("t.vba"));
    }
}

mod protocol_1_2 {
    use serde_json::json;

    use crate::dialog::{DialogKind, FieldKind, MAX_BUTTONS, MAX_FIELDS, MAX_ITEMS, MAX_PROMPT, MAX_TITLE, parse_dialog, parse_open};
    use crate::{Manifest, parse_reply};

    #[test]
    fn manifests_declare_events() {
        let m =
            Manifest::parse(r#"{"id": "t.ev", "name": "Ev", "run": {"command": "true"}, "events": ["documentSaved", "somethingLater"]}"#).unwrap();
        assert_eq!(m.events, ["documentSaved", "somethingLater"]);
        assert!(Manifest::parse(r#"{"id": "t.ev", "name": "Ev", "run": {"command": "true"}}"#).unwrap().events.is_empty());
        assert!(Manifest::parse(r#"{"id": "t.ev", "name": "Ev", "run": {"command": "true"}, "events": "documentSaved"}"#).is_err());
        let many = json!({"id": "t.ev", "name": "Ev", "run": {"command": "true"}, "events": vec!["documentSaved"; 65]});
        assert!(Manifest::parse(&many.to_string()).is_err());
        assert_eq!(crate::FEATURES, ["dialogs", "open", "events", "document", "push", "collab", "multiline", "literalValues"]);
    }

    #[test]
    fn transports_declare_collab_and_answer_with_a_room() {
        let m = Manifest::parse(
            r#"{"id": "t.live", "name": "Live", "run": {"command": "true"}, "collab": {"transport": "mqtt", "label": "Live (MQTT)"}}"#,
        )
        .unwrap();
        assert_eq!(m.collab.as_ref().map(|c| c.transport.as_str()), Some("mqtt"));
        let bad = r#"{"id": "t.live", "name": "Live", "run": {"command": "true"}, "collab": {"transport": ""}}"#;
        assert!(Manifest::parse(bad).is_err(), "a transport needs a name");
        assert!(Manifest::parse(r#"{"id": "t.p", "name": "P", "run": {"command": "true"}}"#).unwrap().collab.is_none());
        let r = parse_reply(json!({"collab": {"join": {"room": "mqtt:x", "mode": "share"}}, "result": {"link": "craft+mqtt://h/x"}})).unwrap();
        assert_eq!(r.collab_join, Some(json!({"room": "mqtt:x", "mode": "share"})));
        assert!(parse_reply(json!({"collab": {"join": "mqtt:x"}})).is_err(), "`collab.join` is an object");
        assert!(parse_reply(json!({"collab": {"join": null}})).unwrap().collab_join.is_none());
    }

    #[test]
    fn flooding_is_cut_off_and_the_queue_is_bounded() {
        // The flood meter (5 s over 1,000 messages a second) is tested in `push`; the queue keeps
        // what it's given, per add-in.
        crate::push::push("t.a", crate::push::Incoming::Overlong);
        crate::push::push("t.b", crate::push::Incoming::Flood);
        let a = crate::push::take_for("t.a");
        assert_eq!(a.len(), 1);
        assert!(crate::push::take_for("t.b").iter().any(|p| p.incoming == crate::push::Incoming::Flood));
    }

    #[test]
    fn list_dialogs_are_read_and_bounded() {
        let items: Vec<_> =
            (0..MAX_ITEMS + 5).map(|i| json!({"id": format!("/f{i}"), "label": "x".repeat(300), "detail": "Folder", "icon": "folder"})).collect();
        let d = parse_dialog(&json!({
            "title": "t".repeat(500), "kind": "list", "prompt": "p".repeat(5000), "items": items, "command": "browse",
            "params": {"account": "me"}, "multi": true,
            "buttons": (0..6).map(|i| json!({"label": format!("B{i}"), "command": "browse", "params": {"path": "/"}})).collect::<Vec<_>>(),
        }))
        .unwrap();
        assert_eq!(d.kind, DialogKind::List);
        assert_eq!(d.items.len(), MAX_ITEMS, "anything over a limit is cut");
        assert_eq!(d.items[0].label.chars().count(), 256);
        assert_eq!(d.title.chars().count(), MAX_TITLE);
        assert_eq!(d.prompt.chars().count(), MAX_PROMPT);
        assert_eq!(d.buttons.len(), MAX_BUTTONS);
        assert!(d.multi);
        assert_eq!(d.params, json!({"account": "me"}));
        assert_eq!(d.ok_label, None);
        assert_eq!(d.commands().count(), 1 + MAX_BUTTONS);
        // Text is cut at character boundaries.
        let d = parse_dialog(&json!({"kind": "message", "title": "é".repeat(300)})).unwrap();
        assert_eq!(d.title, "é".repeat(MAX_TITLE));
        assert_eq!(d.command, None, "a message may just close");
    }

    #[test]
    fn forms_are_read_with_typed_values() {
        let fields: Vec<_> = (0..MAX_FIELDS + 3).map(|i| json!({"id": format!("f{i}"), "label": "F"})).collect();
        let d = parse_dialog(&json!({"kind": "form", "command": "go", "fields": fields})).unwrap();
        assert_eq!(d.fields.len(), MAX_FIELDS);
        let d = parse_dialog(&json!({"kind": "form", "command": "go", "okLabel": "Sign in", "fields": [
            {"id": "user", "label": "User", "value": 12},
            {"id": "pw", "label": "Password", "kind": "secret"},
            {"id": "n", "label": "N", "kind": "number", "value": "3.5"},
            {"id": "ok", "label": "Remember", "kind": "checkbox", "value": true},
            {"id": "c", "label": "Server", "kind": "choice", "value": "nope", "options": [{"id": "a", "label": "A"}, {"id": "b"}]}
        ]}))
        .unwrap();
        let v: Vec<_> = d.fields.iter().map(|f| f.value.clone()).collect();
        assert_eq!(v, [json!("12"), json!(""), json!(3.5), json!(true), json!("a")]);
        assert_eq!(d.fields[1].kind, FieldKind::Secret);
        assert_eq!(d.fields[4].options[1].label, "b", "an option without a label shows its id");
        assert_eq!(d.ok_label.as_deref(), Some("Sign in"));
    }

    #[test]
    fn malformed_dialogs_fail_never_panic() {
        for bad in [
            json!("list"),
            json!({"title": "No kind"}),
            json!({"kind": "web", "command": "x"}),
            json!({"kind": "list", "items": []}),
            json!({"kind": "form", "fields": []}),
            json!({"kind": "list", "command": "x", "items": [{"label": "no id"}]}),
            json!({"kind": "list", "command": "x", "items": [{"id": 3, "label": "L"}]}),
            json!({"kind": "list", "command": "x", "items": "many"}),
            json!({"kind": "list", "command": "x y", "items": []}),
            json!({"kind": "list", "command": "x", "params": [1]}),
            json!({"kind": "list", "command": "x", "multi": "yes"}),
            json!({"kind": "form", "command": "x", "fields": [{"id": "a"}, {"id": "a"}]}),
            json!({"kind": "form", "command": "x", "fields": [{"id": "a", "kind": "slider"}]}),
            json!({"kind": "form", "command": "x", "fields": [{"id": "a", "kind": "choice"}]}),
            json!({"kind": "form", "command": "x", "fields": [{"id": "a", "kind": "checkbox", "value": "yes"}]}),
            json!({"kind": "form", "command": "x", "fields": [{"id": "a", "kind": "number", "value": "many"}]}),
            json!({"kind": "message", "buttons": [{"label": "Go"}]}),
            json!({"kind": "message", "title": 5}),
        ] {
            assert!(parse_dialog(&bad).is_err(), "{bad}");
        }
        // In a reply, a bad dialog fails the whole answer.
        assert!(parse_reply(json!({"dialog": {"kind": "nope"}})).is_err());
        assert!(parse_reply(json!({"dialog": null, "open": null})).is_ok());
    }

    #[test]
    fn open_requests_are_read() {
        let o = parse_open(&json!({"path": "/home/me/Budget.docx", "label": "L".repeat(300), "readOnly": true})).unwrap();
        assert_eq!(o.label.as_deref().map(|l| l.chars().count()), Some(MAX_TITLE));
        assert!(o.read_only);
        for bad in [
            json!({"label": "x"}),
            json!({"path": ""}),
            json!({"path": 3}),
            json!({"path": "a\u{0}b"}),
            json!({"path": "/a", "readOnly": 1}),
            json!("/a"),
        ] {
            assert!(parse_open(&bad).is_err(), "{bad}");
        }
        let r = parse_reply(json!({"open": {"path": "/x.docx"}, "message": "Opening"})).unwrap();
        assert_eq!(r.open.map(|o| o.path), Some("/x.docx".to_string()));
    }

    #[test]
    fn dialogs_may_only_run_the_plugins_commands() {
        // Checked against the manifest when the command answers (a fake that answers nothing
        // can't be run here; the engine's tests drive a real process).
        let d = parse_dialog(&json!({"kind": "list", "command": "browse", "items": [], "buttons": [{"label": "Up", "command": "up"}]})).unwrap();
        assert_eq!(d.commands().collect::<Vec<_>>(), ["browse", "up"]);
    }

    #[test]
    fn host_language_must_look_like_a_tag() {
        crate::set_host_language("pt-br");
        assert_eq!(crate::host_language().as_deref(), Some("pt-br"));
        crate::set_host_language("not a tag!");
        assert_eq!(crate::host_language().as_deref(), Some("pt-br"), "ignored");
    }
}

// ---------------------------------------------------------------- requirements (manifest 1.3)

mod requirements {
    use serde_json::json;

    use crate::Manifest;

    fn add(id: &str, version: &str, extra: serde_json::Value) {
        let mut m = json!({"id": id, "name": id.rsplit('.').next().unwrap_or(id), "version": version, "run": {"command": "./not-started"}});
        if let (Some(m), Some(extra)) = (m.as_object_mut(), extra.as_object()) {
            m.extend(extra.clone());
        }
        crate::add(Manifest::parse(&m.to_string()).unwrap(), std::env::temp_dir());
    }

    fn messages(id: &str) -> Vec<String> {
        crate::get(id).unwrap().blocked_by().iter().map(|b| b.message.clone()).collect()
    }

    #[test]
    fn blocked_add_ins_lose_their_commands_until_what_they_need_arrives() {
        add(
            "t.req.reports",
            "1.4.0",
            json!({"commands": [{"id": "go", "label": "Go"}], "macros": {"language": "ReqTest"},
                   "requires": {"addins": [{"id": "t.req.vba", "version": "^0.1.4", "github": "sirmmo/craft-vba", "why": "Runs the report macros"}]}}),
        );
        let reports = crate::get("t.req.reports").unwrap();
        assert_eq!(reports.state(), "blocked");
        assert!(!reports.active() && reports.enabled());
        assert_eq!(messages("t.req.reports"), ["Needs craft-vba, which isn't installed"]);
        assert!(!crate::macro_plugins().iter().any(|(id, _)| id == "t.req.reports"), "a blocked add-in runs no macros");
        assert!(crate::run_command("t.req.reports", "go", json!({}), json!({})).unwrap_err().contains("blocked"));
        let info = reports.info();
        assert_eq!(info["state"], "blocked");
        assert_eq!(info["blockedBy"][0]["kind"], "addin");
        assert_eq!(info["blockedBy"][0]["id"], "t.req.vba");
        assert_eq!(info["requires"]["addins"][0]["github"], "sirmmo/craft-vba");
        assert!(reports.status().starts_with("blocked: "));
        let missing = crate::missing("t.req.reports");
        assert_eq!((missing.len(), missing[0].name.as_str(), missing[0].version.as_str()), (1, "craft-vba", "^0.1.4"));

        // Out of range: still blocked; an update out of range conflicts.
        add("t.req.vba", "0.1.3", json!({}));
        assert_eq!(messages("t.req.reports"), ["Needs vba ^0.1.4 (installed: 0.1.3)"]);
        let newer = Manifest::parse(&json!({"id": "t.req.vba", "name": "vba", "version": "0.2.0", "run": {"command": "x"}}).to_string()).unwrap();
        assert_eq!(crate::conflicts(&newer).len(), 1, "0.2.0 doesn't suit reports either");

        // In range: unblocked without a restart.
        add("t.req.vba", "0.1.5", json!({}));
        assert!(reports.active(), "{:?}", messages("t.req.reports"));
        assert_eq!(reports.state(), "loaded");
        assert!(crate::macro_plugins().iter().any(|(id, _)| id == "t.req.reports"));
        assert_eq!(crate::required_by("t.req.vba"), ["t.req.reports"]);
        assert_eq!(crate::get("t.req.vba").unwrap().info()["requiredBy"], json!(["t.req.reports"]));
        let order = crate::start_order();
        let at = |id: &str| order.iter().position(|x| x == id).unwrap();
        assert!(at("t.req.vba") < at("t.req.reports"), "{order:?}");
        let c = crate::conflicts(&newer);
        assert_eq!(c.len(), 1);
        assert_eq!(c[0].message, "reports needs vba ^0.1.4; 0.2.0 doesn't match");
        let tree = crate::requirements("t.req.reports").unwrap();
        assert_eq!(tree["satisfied"], true);
        assert_eq!((tree["tree"][0]["have"].as_str(), tree["tree"][0]["state"].as_str()), (Some("0.1.5"), Some("loaded")));

        blocked_again_when_what_they_need_goes();
    }

    /// The rest of the test above: `t.req.vba` 0.1.5 is loaded and `t.req.reports` is active.
    fn blocked_again_when_what_they_need_goes() {
        let reports = crate::get("t.req.reports").unwrap();
        // Turning the required one off blocks the dependent; back on unblocks it.
        assert_eq!(crate::dependents("t.req.vba"), ["t.req.reports"]);
        crate::set_enabled("t.req.vba", false).unwrap();
        assert_eq!(messages("t.req.reports"), ["Needs vba, which is turned off"]);
        crate::set_enabled("t.req.vba", true).unwrap();
        assert!(reports.active());
        // A required add-in that fails for good blocks its dependents too.
        crate::get("t.req.vba").unwrap().fail("flooded the app");
        assert_eq!(messages("t.req.reports"), ["Needs vba, which has failed"]);
        crate::set_enabled("t.req.vba", false).unwrap();
        crate::set_enabled("t.req.vba", true).unwrap();
        assert!(reports.active(), "turning it off and on gives it a fresh start");

        // Unloading it blocks the dependent again.
        assert!(crate::unload("t.req.vba"));
        assert_eq!(messages("t.req.reports"), ["Needs craft-vba, which isn't installed"]);
        let tree = crate::requirements("t.req.reports").unwrap();
        assert_eq!((tree["satisfied"].as_bool(), tree["tree"][0]["state"].as_str()), (Some(false), Some("missing")));
        assert!(crate::unload("t.req.reports"));
    }

    #[test]
    fn app_and_protocol_requirements_are_checked_against_this_host() {
        add(
            "t.req.future",
            "1.0.0",
            json!({"requires": {"apps": {"wordcraft": ">=99.0"}, "protocol": ">=9.0", "features": ["dialogs", "telepathy"]}}),
        );
        let why = messages("t.req.future");
        assert_eq!(why.len(), 3, "{why:?}");
        assert!(why[0].starts_with("Needs WordCraft 99.0 or later (this is "), "{why:?}");
        assert_eq!(why[1], "Needs plugin protocol 9.0 or later (this WordCraft has 2.2)");
        assert_eq!(why[2], "Needs `telepathy`, which this WordCraft doesn't have");
        add(
            "t.req.today",
            "1.0.0",
            json!({"requires": {"apps": {"wordcraft": ">=0.1", "deckcraft": ">=99"}, "protocol": ">=1.2", "features": ["dialogs", "push"]}}),
        );
        assert!(crate::get("t.req.today").unwrap().active());
        assert!(crate::unload("t.req.future") && crate::unload("t.req.today"));
    }

    #[test]
    fn cycles_block_and_unloading_breaks_them() {
        add("t.req.cyc-a", "1.0.0", json!({"requires": {"addins": [{"id": "t.req.cyc-b"}]}}));
        add("t.req.cyc-b", "1.0.0", json!({"requires": {"addins": [{"id": "t.req.cyc-a"}]}}));
        assert_eq!(messages("t.req.cyc-a"), ["Requirement cycle: cyc-a → cyc-b → cyc-a"]);
        assert_eq!(crate::get("t.req.cyc-b").unwrap().blocked_by()[0].kind, crate::requires::Kind::Cycle);
        assert!(crate::unload("t.req.cyc-b"));
        assert_eq!(messages("t.req.cyc-a"), ["Needs t.req.cyc-b, which isn't installed"]);
        assert!(crate::unload("t.req.cyc-a"));
    }
}

#[cfg(unix)]
mod scripted {
    use super::Scratch;
    use std::io::Write;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::atomic::Ordering;
    use std::time::{Duration, Instant};

    use serde_json::json;

    const RESPONDER: &str = r#"#!/bin/sh
while IFS= read -r line; do
  case "$line" in
    *'"method":"initialize"'*)
      printf '%s\n' '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1}}'
      ;;
  esac
done
"#;

    /// Starts, then waits for a byte on `go.fifo` before answering `initialize`.
    const BLOCKED_INIT: &str = r#"#!/bin/sh
: > started
while IFS= read -r line; do
  case "$line" in
    *'"method":"initialize"'*)
      IFS= read -r trigger < ./go.fifo
      printf '%s\n' '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1}}'
      ;;
  esac
done
"#;

    struct Loaded {
        plugin: std::sync::Arc<crate::Plugin>,
        id: String,
        scratch: Scratch,
    }

    impl Drop for Loaded {
        fn drop(&mut self) {
            let _ = crate::unload(&self.id);
        }
    }

    fn load_script(tag: &str, script: &str) -> Loaded {
        let scratch = Scratch::new(tag);
        std::fs::create_dir_all(scratch.path()).unwrap();
        let run = scratch.path().join("run.sh");
        std::fs::write(&run, script).unwrap();
        std::fs::set_permissions(&run, std::fs::Permissions::from_mode(0o755)).unwrap();
        let made = std::process::Command::new("mkfifo").arg(scratch.path().join("go.fifo")).status().unwrap();
        assert!(made.success(), "mkfifo failed");
        let id = format!("t.{}", tag.replace('-', "_"));
        let manifest = json!({
            "id": id, "name": "Script", "run": {"command": "./run.sh"},
            "commands": [{"id": "go", "label": "Go"}]
        });
        std::fs::write(scratch.path().join("plugin.json"), manifest.to_string()).unwrap();
        let plugin = crate::load(scratch.path()).unwrap();
        Loaded { plugin, id, scratch }
    }

    fn wait_for(path: &std::path::Path) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !path.exists() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(path.exists(), "the scripted plugin did not start");
    }

    #[test]
    fn current_generation_is_read_without_waiting_for_the_state_lock() {
        let loaded = load_script("is-current", RESPONDER);
        let p = &loaded.plugin;
        p.ensure_running().unwrap();
        let generation = match &crate::lock(&p.state).0 {
            crate::State::Running(conn) => conn.generation(),
            _ => panic!("the scripted plugin should be running"),
        };
        assert!(p.is_current(generation));
        assert!(!p.is_current(generation + 1));
        let guard = crate::lock(&p.state);
        let (tx, rx) = std::sync::mpsc::channel();
        let other = p.clone();
        std::thread::spawn(move || {
            let _ = tx.send((other.is_current(generation), other.is_current(generation + 1)));
        });
        let answer = rx.recv_timeout(Duration::from_secs(2)).expect("is_current waited for the state lock");
        drop(guard);
        assert_eq!(answer, (true, false));
        crate::set_enabled(&loaded.id, false).unwrap();
        assert!(!p.is_current(generation), "a stopped connection is no longer current");
    }

    #[test]
    fn a_blocked_stop_retires_the_killed_connection_even_if_the_blocker_clears() {
        let loaded = load_script("stop-blocked", RESPONDER);
        // Unregistered: its synthetic blocker is not overwritten by another test's refresh().
        let p = std::sync::Arc::new(crate::Plugin::new(loaded.plugin.manifest.clone(), loaded.plugin.dir.clone()));
        p.ensure_running().unwrap();
        let generation = match &crate::lock(&p.state).0 {
            crate::State::Running(conn) => conn.generation(),
            _ => panic!("the scripted plugin should be running"),
        };
        *crate::lock(&p.blocked) = vec![crate::requires::Blocker {
            id: None,
            kind: crate::requires::Kind::Addin,
            need: "another add-in".into(),
            have: None,
            message: "blocked for the test".into(),
        }];
        let guard = crate::lock(&p.state);
        p.stop_if_blocked();
        assert_eq!(p.stop_pending.load(Ordering::Relaxed), generation, "the busy state lock defers cleanup of that connection");
        crate::lock(&p.blocked).clear();
        drop(guard);
        p.stop_if_blocked();
        assert_eq!(p.stop_pending.load(Ordering::Relaxed), 0);
        assert!(!p.is_running(), "the killed connection remained running after the blocker cleared");
        assert_eq!(p.status(), "ready");
        p.stop();
    }

    #[test]
    fn a_pending_blocked_cleanup_does_not_retire_a_replacement_connection() {
        let loaded = load_script("stop-replacement", RESPONDER);
        let p = std::sync::Arc::new(crate::Plugin::new(loaded.plugin.manifest.clone(), loaded.plugin.dir.clone()));
        p.ensure_running().unwrap();
        let first = match &crate::lock(&p.state).0 {
            crate::State::Running(conn) => conn.generation(),
            _ => panic!("the scripted plugin should be running"),
        };
        *crate::lock(&p.blocked) = vec![crate::requires::Blocker {
            id: None,
            kind: crate::requires::Kind::Addin,
            need: "another add-in".into(),
            have: None,
            message: "blocked for the test".into(),
        }];
        let mut guard = crate::lock(&p.state);
        p.stop_if_blocked();
        assert_eq!(p.stop_pending.load(Ordering::Relaxed), first, "the old connection's retirement is deferred");
        // The request holding the state lock reports the failure and puts the state back to Idle.
        p.store_state(&mut guard.0, crate::State::Idle);
        drop(guard);
        crate::lock(&p.blocked).clear();
        // The replacement starts while the old cleanup obligation is still pending.
        p.ensure_running_inner(None).unwrap();
        let second = match &crate::lock(&p.state).0 {
            crate::State::Running(conn) => conn.generation(),
            _ => panic!("the replacement should be running"),
        };
        assert_ne!(first, second);
        p.stop_if_blocked();
        assert_eq!(p.stop_pending.load(Ordering::Relaxed), 0, "the retired generation's obligation is cleared");
        assert!(p.is_running(), "delayed cleanup of the first connection must not retire its replacement");
        p.stop();
    }

    #[test]
    fn re_enabling_clears_deferred_lock_timeouts() {
        let loaded = load_script("pending-reset", RESPONDER);
        let p = &loaded.plugin;
        p.pending_failures.store(crate::MAX_FAILURES, Ordering::Relaxed);
        crate::set_enabled(&loaded.id, false).unwrap();
        crate::set_enabled(&loaded.id, true).unwrap();
        assert_eq!(p.pending_failures.load(Ordering::Relaxed), 0);
        assert_eq!(p.state(), "loaded");
        assert!(!p.failed(), "deferred failures from before the toggle quarantined the fresh start");
    }

    #[test]
    fn deferred_failures_stop_startup_before_ensure_running_reports_success() {
        let loaded = load_script("pending-start", BLOCKED_INIT);
        let plugin = loaded.plugin.clone();
        let scratch = loaded.scratch.path().to_path_buf();
        let worker = std::thread::spawn(move || plugin.ensure_running());
        wait_for(&scratch.join("started"));
        loaded.plugin.pending_failures.store(crate::MAX_FAILURES, Ordering::Relaxed);
        let mut go = std::fs::OpenOptions::new().write(true).open(scratch.join("go.fifo")).unwrap();
        go.write_all(b"go\n").unwrap();
        let result = worker.join().unwrap();
        assert!(result.is_err(), "ensure_running reported success after deferred failures stopped the plugin");
        assert!(loaded.plugin.failed());
        assert!(!loaded.plugin.is_running());
        assert_eq!(loaded.plugin.state(), "failed");
    }

    #[test]
    fn stopping_terminates_a_child_before_waiting_for_its_busy_state_lock() {
        let loaded = load_script("stop-busy", BLOCKED_INIT);
        let plugin = loaded.plugin.clone();
        let scratch = loaded.scratch.path().to_path_buf();
        let worker = std::thread::spawn(move || plugin.ensure_running());
        wait_for(&scratch.join("started"));
        let start = Instant::now();
        crate::set_enabled(&loaded.id, false).unwrap();
        let took = start.elapsed();
        let result = worker.join().unwrap();
        assert!(result.is_err(), "the disabled plugin's startup still reported success");
        assert!(took < Duration::from_secs(1), "turning the plugin off waited for startup: {took:?}");
        assert_eq!(loaded.plugin.status(), "off");
        assert!(!loaded.plugin.is_running());
    }

    #[test]
    fn a_start_waiting_for_the_retirement_handoff_does_not_spawn() {
        let loaded = load_script("retire-handoff", RESPONDER);
        loaded.plugin.enabled.store(false, Ordering::Relaxed);
        let kill_guard = crate::lock(&loaded.plugin.kill);
        let plugin = loaded.plugin.clone();
        let worker = std::thread::spawn(move || {
            let mut failures = 0;
            let result = plugin.start(&mut failures, None).map(drop);
            (result, failures)
        });
        std::thread::sleep(Duration::from_millis(50));
        drop(kill_guard);
        let (result, failures) = worker.join().unwrap();
        assert!(result.is_err(), "a retired plugin still spawned its process");
        assert_eq!(failures, 0, "retirement is not a plugin failure");
        assert!(crate::lock(&loaded.plugin.kill).is_none());
    }

    #[test]
    fn an_expired_startup_deadline_counts_a_failure_and_restores_the_update() {
        let scratch = Scratch::new("expired-start");
        let root = scratch.path().to_path_buf();
        let target = root.join("t.expired");
        let backup = root.join(".replaced-t.expired-999998");
        std::fs::create_dir_all(&target).unwrap();
        std::fs::create_dir_all(&backup).unwrap();
        let new = json!({"id": "t.expired", "name": "New", "run": {"command": "true"}});
        let old = json!({"id": "t.expired", "name": "Old", "run": {"command": "true"}});
        std::fs::write(target.join("plugin.json"), new.to_string()).unwrap();
        std::fs::write(target.join(".publication"), "test-expired\t.replaced-t.expired-999998").unwrap();
        std::fs::write(backup.join("plugin.json"), old.to_string()).unwrap();
        let p = crate::load(&target).unwrap();
        let mut failures = 0;
        let result = p.start(&mut failures, Some(Instant::now()));
        assert!(result.is_err());
        assert_eq!(failures, 1, "an expired startup deadline counts as a failure");
        assert!(!backup.exists(), "the failed update restored its predecessor");
        let restored = std::fs::read_to_string(target.join("plugin.json")).unwrap();
        assert!(restored.contains("\"Old\""), "restored the working version: {restored}");
        let _ = crate::unload("t.expired");
    }
}

#[test]
fn multiline_fields_are_bounded() {
    use crate::dialog::{MAX_MULTILINE_VALUE, MAX_VALUE, parse_dialog};
    let long = "x".repeat(MAX_MULTILINE_VALUE + 10);
    let d = parse_dialog(&json!({"kind": "form", "command": "go", "fields": [
        {"id": "code", "code": true, "value": long, "rows": 1},
        {"id": "one", "value": long},
        {"id": "secret", "kind": "secret", "multiline": true},
        {"id": "tall", "multiline": true, "rows": 12.6},
    ]}))
    .unwrap();
    let f = &d.fields;
    assert!(f[0].multiline && f[0].code, "code implies multi-line");
    assert_eq!(f[0].rows, Some(2), "rows are bounded");
    assert_eq!(f[0].value.as_str().unwrap().chars().count(), MAX_MULTILINE_VALUE);
    assert!(!f[1].multiline && f[1].rows.is_none());
    assert_eq!(f[1].value.as_str().unwrap().chars().count(), MAX_VALUE);
    assert!(!f[2].multiline, "a password box stays on one line");
    assert_eq!(f[3].rows, Some(13));
    for bad in [json!({"id": "a", "multiline": "yes"}), json!({"id": "a", "code": 1}), json!({"id": "a", "rows": "many"})] {
        assert!(parse_dialog(&json!({"kind": "form", "command": "go", "fields": [bad]})).is_err(), "{bad}");
    }
}
