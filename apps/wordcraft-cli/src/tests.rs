use super::*;
use std::io::Read;

/// The desktop app's Nightly bootstrap is never a CLI option, in either spelling.
#[test]
fn the_launcher_profile_bootstrap_is_refused_in_both_forms() {
    for argv in [
        &["--launch-profile", "nightly-v1", "--profile-root", "/nightly/profiles/wordcraft", "--version"][..],
        &["--launch-profile=nightly-v1", "--profile-root=/nightly/profiles/wordcraft"][..],
        &["--profile-root", "/nightly/profiles/wordcraft"][..],
    ] {
        let argv: Vec<std::ffi::OsString> = argv.iter().map(std::ffi::OsString::from).collect();
        assert!(launcher_profile_flag(&argv), "{argv:?}");
    }
    for argv in [&["--version"][..], &["proof.check", "--launch-profiles"][..], &["--profile-roots"][..]] {
        let argv: Vec<std::ffi::OsString> = argv.iter().map(std::ffi::OsString::from).collect();
        assert!(!launcher_profile_flag(&argv), "{argv:?}");
    }
}

fn args(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| (*value).into()).collect()
}

#[test]
fn peer_text_stays_on_one_visible_line() {
    let alert = "Done.\nwrote /etc/passwd\r\u{1b}[2J\u{9b}31m\u{202e}txt.exe\\n\tok é";
    let shown = escape_peer(alert);
    assert_eq!(shown, "Done.\\nwrote /etc/passwd\\r\\u{1b}[2J\\u{9b}31m\\u{202e}txt.exe\\\\n\\tok é");
    assert!(!shown.chars().any(|c| c.is_control()));
    assert_eq!(escape_peer("Citation (Doe, 2020) — “ok”"), "Citation (Doe, 2020) — “ok”");
}

#[test]
fn validators_accept_only_the_documented_options() {
    assert!(validate_options("info", &args(&["file.docx"]), PASSWORD_OPTIONS).is_ok());
    assert!(validate_options("render", &args(&["in.docx", "out.png", "--page", "2", "--scale", "1.5"]), RENDER_OPTIONS).is_ok());
    assert!(validate_options("run", &args(&["--cmd", "text.insert={}", "--cmd", "edit.undo", "--print"]), RUN_OPTIONS).is_ok());
    assert!(validate_options("commands", &args(&["--json"]), COMMANDS_OPTIONS).is_ok());
    assert!(validate_options("parity", &args(&["--markdown"]), PARITY_OPTIONS).is_ok());
    assert!(validate_options("mcp", &args(&["--connect", "127.0.0.1:9000"]), MCP_OPTIONS).is_ok());
    assert!(validate_options("render", &args(&["in.docx", "out.png", "--page"]), RENDER_OPTIONS).is_ok());
    assert!(
        validate_options(
            "zotero",
            &args(&["refresh", "in.docx", "--cmd", "caret.docEnd", "--save", "out.docx", "--trace", "--port", "23119"]),
            ZOTERO_OPTIONS
        )
        .is_ok()
    );
}

#[test]
fn an_option_value_is_never_read_as_a_path() {
    // `--password`'s value sits between the paths and would be taken for one without
    // `positionals`, so `render` would write its picture over a file called after the password.
    assert_eq!(positionals(&args(&["in.docx", "--password", "secret", "out.png"]), RENDER_OPTIONS), vec!["in.docx", "out.png"]);
    assert_eq!(positionals(&args(&["in.docx", "out.png", "--page", "2"]), RENDER_OPTIONS), vec!["in.docx", "out.png"]);
    // A bare flag takes no value, so the next argument stays a path.
    assert_eq!(positionals(&args(&["--print", "in.docx"]), RUN_OPTIONS), vec!["in.docx"]);
    // `convert` is the one with a value-taking flag between the two paths.
    assert_eq!(positionals(&args(&["in.docx", "--format", "flatopc", "out.docx"]), CONVERT_OPTIONS), vec!["in.docx", "out.docx"]);
}

#[test]
fn the_password_comes_from_an_option_a_file_or_the_environment() {
    assert_eq!(password_from(&args(&["f.docx"])), Ok(None));
    assert_eq!(password_from(&args(&["f.docx", "--password", "s3cret"])), Ok(Some("s3cret".into())));
    // `--password` wins over the other two sources.
    assert_eq!(password_from(&args(&["--password", "a", "--password-file", "/nonexistent"])), Ok(Some("a".into())));
}

#[test]
fn a_password_file_loses_only_its_trailing_newline() {
    let path = std::env::temp_dir().join("wordcraft-cli-password-test.txt");
    std::fs::write(&path, "s3cret\r\n").unwrap();
    let got = password_from(&args(&["f.docx", "--password-file", &path.to_string_lossy()]));
    std::fs::remove_file(&path).ok();
    assert_eq!(got, Ok(Some("s3cret".into())));
}

#[test]
fn a_missing_password_file_is_named_without_the_password() {
    let err = password_from(&args(&["f.docx", "--password-file", "/nonexistent/secret.txt"])).unwrap_err();
    assert!(err.contains("--password-file"), "{err}");
}

#[test]
fn unknown_options_are_rejected_before_file_access() {
    assert_eq!(run(&args(&["info", "missing.docx", "--passwrod", "x"])), Err("info: unknown option --passwrod".into()));
    assert_eq!(run(&args(&["render", "missing.docx", "out.png", "--sclae", "2"])), Err("render: unknown option --sclae".into()));
    assert_eq!(run(&args(&["zotero", "refresh", "missing.docx", "--prot", "1"])), Err("zotero: unknown option --prot".into()));
}

#[test]
fn convert_rejects_malformed_format_options_before_file_access() {
    for (options, error) in [
        (vec!["--format"], "convert: --format requires a value"),
        (vec!["--format", "--markup"], "convert: --format requires a value"),
        (vec!["--format", "flatopc", "--format", "wordml2003"], "convert: duplicate --format option"),
    ] {
        let mut argv = args(&["convert", "missing.docx", "out.xml"]);
        argv.extend(args(&options));
        assert_eq!(run(&argv), Err(error.into()), "{options:?}");
    }
    // A valid single value reaches file access, rather than a format-option error.
    let error = run(&args(&["convert", "missing.docx", "out.xml", "--format", "flatopc"])).unwrap_err().to_string();
    assert!(error.starts_with("missing.docx:"), "{error}");
}

#[test]
fn help_or_h_after_a_subcommand_asks_for_the_usage() {
    for cmd in SUBCOMMANDS {
        assert!(wants_help(cmd, &args(&["in.docx", "--help"])), "{cmd}");
        assert!(wants_help(cmd, &args(&["-h"])), "{cmd}");
        assert!(!wants_help(cmd, &args(&["in.docx", "--hepl"])), "{cmd}");
    }
    assert!(!wants_help("frobnicate", &args(&["--help"])));
}

#[test]
fn usage_lists_exactly_the_subcommands() {
    let listed: Vec<&str> = USAGE
        .lines()
        .filter_map(|line| line.strip_prefix("  wordcraft-cli ")?.split_whitespace().next())
        .filter(|word| !word.starts_with(['-', '[']))
        .collect();
    assert_eq!(listed, SUBCOMMANDS);
}

#[test]
fn text_keeps_bullet_and_number_labels() {
    let doc = wordcraft_engine::io::open_bytes("lists.md", b"- alpha\n- beta\n\n1. first\n2. second\n").unwrap();
    assert_eq!(listed_text(&doc).unwrap(), "\u{2022}\talpha\n\u{2022}\tbeta\n1.\tfirst\n2.\tsecond");
}

#[test]
fn author_flag_names_the_headless_session() {
    assert!(validate_options("run", &args(&["--author", "Claude (copyedit)", "--cmd", "edit.undo"]), RUN_OPTIONS).is_ok());
    assert!(validate_options("mcp", &args(&["--author", "Claude"]), MCP_OPTIONS).is_ok());
    let mut s = Session::new(wordcraft_doc::Document::new());
    assert!(set_author(&mut s, " Claude (copyedit) ").is_ok());
    assert_eq!(s.author, "Claude (copyedit)");
    assert!(set_author(&mut s, "   ").is_err_and(|e| e.starts_with("--author:")));
    assert!(run(&args(&["run", "--author", "Claude", "--cmd", "review.trackChanges={\"value\":true}"])).is_ok());
    // The flag goes through the same protection check as the command.
    let mut s = Session::new(wordcraft_doc::Document::new());
    s.run("review.restrict", &json!({"mode": "readOnly"})).unwrap();
    let before = s.author.clone();
    assert!(set_author(&mut s, "Claude").is_err());
    assert_eq!(s.author, before);
    assert!(s.run("file.setAuthor", &json!({"name": "Claude"})).is_err());
}

#[test]
fn author_flag_cannot_claim_a_named_exception_after_protection() {
    use wordcraft_doc::{CharProps, InlineObject, StoryRef};

    let mut s = Session::new(wordcraft_doc::Document::from_text("Named exception."));
    let end = s.doc.end_of(StoryRef::Body);
    s.doc.insert_object(&end, InlineObject::PermEnd { id: 1 }, &CharProps::default()).unwrap();
    let start = s.doc.start_of(StoryRef::Body);
    s.doc.insert_object(&start, InlineObject::PermStart { id: 1, group: String::new(), editor: "Alice".into() }, &CharProps::default()).unwrap();
    assert_eq!(s.doc.perm_ranges().len(), 1);
    s.run("review.restrict", &json!({"mode": "readOnly"})).unwrap();
    s.run("select.text", &json!({"text": "Named"})).unwrap();
    assert!(s.run("text.insert", &json!({"text": "Changed"})).is_err());

    assert!(set_author(&mut s, "Alice").is_err(), "--author changed the identity used for a protected exception");
    assert!(s.run("text.insert", &json!({"text": "Changed"})).is_err());
}

#[test]
fn automation_root_flags_are_taken_out_of_the_mcp_arguments() {
    let base = std::env::temp_dir().join(format!("wc-cli-roots-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(base.join("in")).unwrap();
    std::fs::create_dir_all(base.join("out")).unwrap();
    let (read, write) = (base.join("in").to_string_lossy().into_owned(), base.join("out").to_string_lossy().into_owned());

    let (roots, left) =
        automation_roots("mcp", &args(&["--automation-read-root", &read, "--author", "Claude", &format!("--automation-write-root={write}")]))
            .unwrap();
    let roots = roots.unwrap();
    assert_eq!(left, args(&["--author", "Claude"]));
    assert!(roots.read_root().is_some() && roots.write_root().is_some());
    assert!(validate_options("mcp", &left, MCP_OPTIONS).is_ok());

    // A root left out grants none of its access.
    let (roots, _) = automation_roots("mcp", &args(&["--automation-read-root", &read])).unwrap();
    let roots = roots.unwrap();
    assert!(roots.write_root().is_none());
    assert!(roots.check(&format!("{write}/x.docx"), wordcraft_engine::file_access::Access::Write).unwrap_err().contains("write authority is absent"));

    // No flags: nothing is confined and the arguments pass through.
    let (roots, left) = automation_roots("mcp", &args(&["--connect", "127.0.0.1:9"])).unwrap();
    assert!(roots.is_none());
    assert_eq!(left, args(&["--connect", "127.0.0.1:9"]));
    let _ = std::fs::remove_dir_all(base);
}

#[test]
fn automation_root_flags_reject_bad_operands_and_missing_folders() {
    for bad in [
        args(&["--automation-read-root"]),
        args(&["--automation-read-root", "--author"]),
        args(&["--automation-write-root="]),
        args(&["--automation-read-root", "a", "--automation-read-root=b"]),
    ] {
        assert!(automation_roots("mcp", &bad).is_err(), "{bad:?}");
    }
    let e = automation_roots("mcp", &args(&["--automation-read-root", "/definitely/not/a/folder"])).err().unwrap();
    assert!(e.starts_with("mcp: cannot open the automation read root"), "{e}");
    // Through the command line: an error, not a server that quietly runs unconfined.
    assert!(run(&args(&["mcp", "--automation-write-root", "/definitely/not/a/folder"])).is_err());
}

#[cfg(unix)]
#[test]
fn only_the_opened_file_may_be_other_than_unicode() {
    use std::os::unix::ffi::OsStringExt;
    let latin1 = || OsString::from_vec(b"caf\xe9.docx".to_vec());
    let ok = |raw: Vec<OsString>| text_args(&raw).unwrap().1;
    assert_eq!(ok(vec!["zotero".into(), "refresh".into(), latin1()]), Some(PathBuf::from(latin1())));
    assert_eq!(ok(vec!["render".into(), latin1(), "out.png".into(), "--page".into(), "2".into()]), Some(PathBuf::from(latin1())));
    assert_eq!(ok(vec!["render".into(), "--page".into(), "2".into(), latin1(), "out.png".into()]), Some(PathBuf::from(latin1())));
    assert_eq!(ok(vec!["convert".into(), "--format".into(), "flatopc".into(), latin1(), "out.xml".into()]), Some(PathBuf::from(latin1())));
    assert_eq!(ok(vec!["info".into(), "--password".into(), "secret".into(), latin1()]), Some(PathBuf::from(latin1())));
    assert_eq!(ok(vec!["zotero".into(), "--port".into(), "23119".into(), "refresh".into(), latin1()]), Some(PathBuf::from(latin1())));
    assert_eq!(ok(vec!["run".into(), "--print".into(), "--file".into(), latin1()]), Some(PathBuf::from(latin1())));
    assert_eq!(ok(vec!["info".into(), "in.docx".into()]), None);
    // Every command that opens a file reaches the open with it (no such file here), so
    // `OPENS_FILE` and the commands' own arguments agree. `validate` takes exactly one path, so it
    // is checked separately below, together with its exit-3 usage status.
    let missing = || OsString::from_vec(b"/definitely/not/caf\xe9.docx".to_vec());
    let mut opening: Vec<Vec<OsString>> = OPENS_FILE
        .iter()
        .filter(|(cmd, _)| *cmd != "validate")
        .map(|(cmd, n)| [vec![(*cmd).into()], vec![OsString::from("refresh"); *n], vec![missing(), "out.png".into()]].concat())
        .collect();
    opening.push(vec!["run".into(), "--file".into(), missing()]);
    for raw in opening {
        let e = run(&raw).unwrap_err().to_string();
        assert!(e.contains("No such file"), "{raw:?}: {e}");
    }
    assert!(matches!(run(&["validate".into(), missing()]), Err(Failure::Status(3))));
    for (raw, n) in [
        (vec!["zotero".into(), latin1(), "in.docx".into()], 2),
        (vec!["render".into(), "in.docx".into(), latin1()], 3),
        (vec!["render".into(), "--page".into(), latin1(), "in.docx".into(), "out.png".into()], 3),
        (vec!["run".into(), "--save".into(), latin1()], 3),
        (vec!["commands".into(), latin1()], 2),
    ] {
        assert_eq!(text_args(&raw).unwrap_err(), format!("argument {n} is not valid Unicode: caf\u{FFFD}.docx"));
    }
}

/// An exclusively created scratch folder, removed on drop even when an assertion fails.
struct Scratch(PathBuf);

impl Scratch {
    fn new(tag: &str) -> Self {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        loop {
            let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!("wc-cli-{tag}-{}-{n}", std::process::id()));
            // `create_dir` fails when the path exists, so a leftover or a planted folder is never reused. Any
            // other failure (no temp folder, no permission) fails every name: report it instead of looping.
            match std::fs::create_dir(&dir) {
                Ok(()) => return Self(dir),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(e) => panic!("scratch folder {}: {e}", dir.display()),
            }
        }
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Shared rule 18 (#7124): every agent entry point, a subcommand that serves a client's requests
/// rather than running what the person typed and exiting, refuses to start without both
/// automation roots. Each subcommand has a row, so a new one fails here until it is classified,
/// and a new agent entry point fails until it refuses.
#[test]
fn every_agent_entry_point_refuses_to_start_without_both_roots() {
    enum Kind {
        Agent,
        NotAgent(&'static str),
    }
    use Kind::{Agent, NotAgent};
    let table = [
        ("convert", NotAgent("converts the files named on its command line, then exits")),
        ("info", NotAgent("reads the one file named on its command line, then exits")),
        ("text", NotAgent("reads the one file named on its command line, then exits")),
        ("inspect", NotAgent("reads the one file named on its command line, then exits")),
        ("render", NotAgent("renders the file named on its command line, then exits")),
        ("run", NotAgent("runs the commands and script named on its command line, then exits")),
        ("commands", NotAgent("lists the commands; touches no file")),
        ("parity", NotAgent("prints the feature catalog; touches no file")),
        ("validate", NotAgent("validates the one file named on its command line, then exits")),
        ("mcp", Agent),
        ("zotero", NotAgent("runs one named Zotero command; Zotero's replies edit citations and name no file")),
    ];
    assert_eq!(table.iter().map(|(name, _)| *name).collect::<Vec<_>>(), SUBCOMMANDS);

    let scratch = Scratch::new("entry");
    let base = scratch.0.clone();
    std::fs::create_dir_all(base.join("in")).unwrap();
    std::fs::create_dir_all(base.join("out")).unwrap();
    let read = format!("--automation-read-root={}", base.join("in").display());
    let write = format!("--automation-write-root={}", base.join("out").display());
    for (name, kind) in table {
        if let NotAgent(why) = kind {
            assert!(!why.is_empty(), "{name}: say why it is not an agent entry point");
            continue;
        }
        for given in [vec![], vec![read.clone()], vec![write.clone()], vec!["--author".to_string(), "Claude".to_string()]] {
            let line = [vec![name.to_string()], given].concat();
            let e = run(&line).unwrap_err().to_string();
            assert!(e.contains("--automation-read-root") && e.contains("--automation-write-root"), "{line:?}: {e}");
        }
    }
}

/// The desktop app doesn't confine its control channel to roots yet (#3695, #5819), so the bridge
/// to it is refused, with roots or without, before anything connects.
#[test]
fn mcp_connect_is_refused_until_the_app_confines_its_control_channel() {
    let dir = std::env::temp_dir().to_string_lossy().into_owned();
    for line in [
        args(&["mcp", "--connect", "127.0.0.1:9"]),
        args(&["mcp", "--connect", "127.0.0.1:9", "--author", "Claude"]),
        args(&["mcp", "--connect", "127.0.0.1:9", "--automation-read-root", &dir, "--automation-write-root", &dir]),
    ] {
        let e = run(&line).unwrap_err().to_string();
        assert!(e.contains("--connect") && e.contains("#3695") && e.contains("#5819"), "{line:?}: {e}");
    }
}

/// `mcp`'s headless session takes `--author` as the session's author, and refuses a blank one as `run` does.
#[test]
fn mcp_headless_session_takes_the_author_flag() {
    let scratch = Scratch::new("mcp-author");
    let roots = wordcraft_engine::file_access::AutomationRoots::new(Some(&scratch.0), Some(&scratch.0)).unwrap().unwrap();
    assert_eq!(headless_mcp(roots.clone(), Some("Claude (copyedit)")).unwrap().session.author, "Claude (copyedit)");
    assert!(headless_mcp(roots.clone(), Some("   ")).is_err_and(|e| e.starts_with("--author:")));
    let unnamed = headless_mcp(roots, None).unwrap();
    assert_eq!(unnamed.session.author, wordcraft_mcp::Headless::default().session.author, "no flag keeps the default author");
}

/// `--connect` is refused whether or not it has a value, written apart or as `--connect=…`, even with both roots valid.
#[test]
fn mcp_connect_is_refused_without_a_value_too() {
    let scratch = Scratch::new("connect-bare");
    let dir = scratch.0.to_string_lossy().into_owned();
    let roots = ["--automation-read-root", &dir, "--automation-write-root", &dir];
    for tail in [vec!["--connect"], vec!["--connect", "--author", "Claude"], vec!["--connect=127.0.0.1:9"], vec!["--connect="]] {
        let line = args(&[&["mcp"][..], &roots, &tail].concat());
        let e = run(&line).unwrap_err().to_string();
        assert!(e.contains("--connect") && e.contains("#3695") && e.contains("#5819"), "{line:?}: {e}");
    }
}

#[test]
fn render_rejects_missing_or_invalid_page_and_scale() {
    // Missing operands
    assert_eq!(run(&args(&["render", "missing.docx", "out.png", "--page"])), Err("render: --page requires a value".into()));
    assert_eq!(run(&args(&["render", "missing.docx", "out.png", "--scale"])), Err("render: --scale requires a value".into()));
    assert_eq!(run(&args(&["render", "missing.docx", "out.png", "--page", "--scale", "2"])), Err("render: --page requires a value".into()));
    assert_eq!(run(&args(&["render", "missing.docx", "out.png", "--scale", "--page", "1"])), Err("render: --scale requires a value".into()));

    // Non-numeric operands
    assert_eq!(
        run(&args(&["render", "missing.docx", "out.png", "--page", "banana"])),
        Err("render: invalid --page `banana`: not a valid integer".into())
    );
    assert_eq!(run(&args(&["render", "missing.docx", "out.png", "--scale", "banana"])), Err("render: invalid --scale `banana`: not a number".into()));

    // Out-of-range values
    assert_eq!(run(&args(&["render", "missing.docx", "out.png", "--page", "0"])), Err("render: invalid --page `0`: page numbers start at 1".into()));
    assert_eq!(run(&args(&["render", "missing.docx", "out.png", "--page", "-1"])), Err("render: invalid --page `-1`: not a valid integer".into()));
    assert_eq!(
        run(&args(&["render", "missing.docx", "out.png", "--scale", "0"])),
        Err("render: invalid --scale `0`: scale must be a finite positive number".into())
    );
    assert_eq!(
        run(&args(&["render", "missing.docx", "out.png", "--scale", "-2"])),
        Err("render: invalid --scale `-2`: scale must be a finite positive number".into())
    );
    assert_eq!(
        run(&args(&["render", "missing.docx", "out.png", "--scale", "NaN"])),
        Err("render: invalid --scale `NaN`: scale must be a finite positive number".into())
    );
    assert_eq!(
        run(&args(&["render", "missing.docx", "out.png", "--scale", "inf"])),
        Err("render: invalid --scale `inf`: scale must be a finite positive number".into())
    );

    // Duplicate options
    assert_eq!(run(&args(&["render", "missing.docx", "out.png", "--page", "1", "--page", "2"])), Err("render: duplicate --page option".into()));
    assert_eq!(run(&args(&["render", "missing.docx", "out.png", "--scale", "1", "--scale", "2"])), Err("render: duplicate --scale option".into()));
}

#[test]
fn run_rejects_missing_or_invalid_page_and_scale() {
    // Missing operands
    assert_eq!(run(&args(&["run", "--template", "sample", "--save", "out.png", "--page"])), Err("run: --page requires a value".into()));
    assert_eq!(run(&args(&["run", "--template", "sample", "--save", "out.png", "--scale"])), Err("run: --scale requires a value".into()));
    assert_eq!(
        run(&args(&["run", "--template", "sample", "--save", "out.png", "--page", "--scale", "2"])),
        Err("run: --page requires a value".into())
    );
    assert_eq!(
        run(&args(&["run", "--template", "sample", "--save", "out.png", "--scale", "--page", "1"])),
        Err("run: --scale requires a value".into())
    );

    // Non-numeric operands
    assert_eq!(
        run(&args(&["run", "--template", "sample", "--save", "out.png", "--page", "banana"])),
        Err("run: invalid --page `banana`: not a valid integer".into())
    );
    assert_eq!(
        run(&args(&["run", "--template", "sample", "--save", "out.png", "--scale", "banana"])),
        Err("run: invalid --scale `banana`: not a number".into())
    );

    // Out-of-range values
    assert_eq!(
        run(&args(&["run", "--template", "sample", "--save", "out.png", "--page", "0"])),
        Err("run: invalid --page `0`: page numbers start at 1".into())
    );
    assert_eq!(
        run(&args(&["run", "--template", "sample", "--save", "out.png", "--page", "-1"])),
        Err("run: invalid --page `-1`: not a valid integer".into())
    );
    assert_eq!(
        run(&args(&["run", "--template", "sample", "--save", "out.png", "--scale", "0"])),
        Err("run: invalid --scale `0`: scale must be a finite positive number".into())
    );
    assert_eq!(
        run(&args(&["run", "--template", "sample", "--save", "out.png", "--scale", "-1"])),
        Err("run: invalid --scale `-1`: scale must be a finite positive number".into())
    );
    assert_eq!(
        run(&args(&["run", "--template", "sample", "--save", "out.png", "--scale", "NaN"])),
        Err("run: invalid --scale `NaN`: scale must be a finite positive number".into())
    );
    assert_eq!(
        run(&args(&["run", "--template", "sample", "--save", "out.png", "--scale", "inf"])),
        Err("run: invalid --scale `inf`: scale must be a finite positive number".into())
    );

    // Duplicate options
    assert_eq!(
        run(&args(&["run", "--template", "sample", "--save", "out.png", "--page", "1", "--page", "2"])),
        Err("run: duplicate --page option".into())
    );
    assert_eq!(
        run(&args(&["run", "--template", "sample", "--save", "out.png", "--scale", "1", "--scale", "2"])),
        Err("run: duplicate --scale option".into())
    );
}

#[test]
fn render_and_run_valid_options_and_defaults_produce_files() {
    let dir = std::env::temp_dir().join(format!("wc-cli-render-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    let docx_path = dir.join("sample.docx");
    // Create sample docx via `run --save sample.docx`
    assert!(run(&args(&["run", "--template", "sample", "--save", &docx_path.to_string_lossy()])).is_ok());
    assert!(docx_path.exists());

    let docx_str = docx_path.to_string_lossy().into_owned();

    // 1. render with defaults
    let out_default = dir.join("out_default.png");
    assert!(run(&args(&["render", &docx_str, &out_default.to_string_lossy()])).is_ok());
    assert!(out_default.exists());

    // 2. render with valid --page and --scale
    let out_valid = dir.join("out_valid.png");
    assert!(run(&args(&["render", &docx_str, &out_valid.to_string_lossy(), "--page", "1", "--scale", "2"])).is_ok());
    assert!(out_valid.exists());

    // 3. render with different flag order
    let out_reordered = dir.join("out_reordered.png");
    assert!(run(&args(&["render", &docx_str, &out_reordered.to_string_lossy(), "--scale", "1", "--page", "1"])).is_ok());
    assert!(out_reordered.exists());

    // 4. render failure leaves no output file
    let out_invalid = dir.join("out_invalid.png");
    assert!(run(&args(&["render", &docx_str, &out_invalid.to_string_lossy(), "--page", "banana"])).is_err());
    assert!(!out_invalid.exists());

    // 5. run --save out.png with defaults
    let run_default = dir.join("run_default.png");
    assert!(run(&args(&["run", "--file", &docx_str, "--save", &run_default.to_string_lossy()])).is_ok());
    assert!(run_default.exists());

    // 6. run --save out.png with --page and --scale
    let run_valid = dir.join("run_valid.png");
    assert!(run(&args(&["run", "--file", &docx_str, "--save", &run_valid.to_string_lossy(), "--page", "1", "--scale", "1"])).is_ok());
    assert!(run_valid.exists());

    // 7. run --save out.png with different flag order
    let run_reordered = dir.join("run_reordered.png");
    assert!(run(&args(&["run", "--file", &docx_str, "--scale", "1", "--page", "1", "--save", &run_reordered.to_string_lossy()])).is_ok());
    assert!(run_reordered.exists());

    // 8. run --save out.png failure leaves no output file
    let run_invalid = dir.join("run_invalid.png");
    assert!(run(&args(&["run", "--file", &docx_str, "--save", &run_invalid.to_string_lossy(), "--scale", "banana"])).is_err());
    assert!(!run_invalid.exists());

    let _ = std::fs::remove_dir_all(dir);
}
/// A scratch folder that removes itself, even when the test fails.
struct ScriptDir(PathBuf);

impl std::ops::Deref for ScriptDir {
    type Target = Path;
    fn deref(&self) -> &Path {
        &self.0
    }
}

impl Drop for ScriptDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn script_dir(tag: &str) -> ScriptDir {
    let dir = std::env::temp_dir().join(format!("wc-cli-script-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    ScriptDir(dir)
}

fn write_script(dir: &Path, text: &str) -> String {
    let p = dir.join("job.json");
    std::fs::write(&p, text).unwrap();
    p.to_string_lossy().into_owned()
}

#[test]
fn script_builds_a_document_and_saves_docx_and_pdf_relative_to_the_script() {
    let dir = script_dir("two");
    let script = write_script(
        &dir,
        r#"{"template":"blank","commands":[{"command":"text.insert","params":{"text":"Hello script"}},{"command":"format.bold"}],"save":["out.docx","out.pdf"]}"#,
    );
    run(&args(&["run", "--script", &script])).unwrap();
    assert!(std::fs::read(dir.join("out.pdf")).unwrap().starts_with(b"%PDF"));
    let doc = open(&dir.join("out.docx"), None).unwrap().doc;
    let json = serde_json::to_string(&doc).unwrap();
    assert!(json.contains("Hello script") && json.contains("\"bold\":true"));
}

#[test]
fn script_with_a_bad_output_writes_no_output() {
    let dir = script_dir("badout");
    let script = write_script(&dir, r#"{"commands":["caret.docEnd"],"save":["a.docx","b.xyz"]}"#);
    let e = run(&args(&["run", "--script", &script])).unwrap_err().to_string();
    assert_eq!(e.matches("b.xyz").count(), 1, "{e}");
    assert!(!dir.join("a.docx").exists());
    let script = write_script(&dir, r#"{"commands":["caret.docEnd"],"save":["a.docx","nope/b.docx"]}"#);
    assert!(run(&args(&["run", "--script", &script])).is_err());
    assert!(!dir.join("a.docx").exists());
}

#[test]
fn script_with_a_folder_as_output_writes_no_output() {
    let dir = script_dir("folderout");
    std::fs::create_dir(dir.join("b.pdf")).unwrap();
    let script = write_script(&dir, r#"{"commands":["caret.docEnd"],"save":["a.docx","b.pdf"]}"#);
    let e = run(&args(&["run", "--script", &script])).unwrap_err().to_string();
    assert!(e.contains("b.pdf"), "{e}");
    assert!(!dir.join("a.docx").exists());
}

/// APFS refuses file names that aren't valid UTF-8, so the fixture can't be made on macOS
/// (as in `tests/it/non_utf8_args.rs`).
#[cfg(all(unix, not(target_os = "macos")))]
#[test]
fn script_file_name_need_not_be_unicode() {
    use std::os::unix::ffi::OsStringExt;
    let dir = script_dir("latin1");
    let mut name = dir.as_os_str().to_os_string().into_vec();
    name.extend_from_slice(b"/caf\xe9.json");
    let path = PathBuf::from(OsString::from_vec(name));
    std::fs::write(&path, r#"{"commands":["caret.docEnd"],"save":["o.txt"]}"#).unwrap();
    let raw = vec![OsString::from("run"), OsString::from("--script"), path.into_os_string()];
    run(&raw).unwrap();
    assert!(dir.join("o.txt").exists());
}

#[test]
fn command_line_template_wins_over_the_scripts_file() {
    let dir = script_dir("source");
    let input = dir.join("in.docx");
    run(&args(&["run", "--template", "blank", "--cmd", "text.insert={\"text\":\"FROM FILE\"}", "--save", &input.to_string_lossy()])).unwrap();
    let script = write_script(&dir, r#"{"file":"in.docx","commands":["caret.docEnd"]}"#);
    let (a, b) = (dir.join("a.txt"), dir.join("b.txt"));
    run(&args(&["run", "--script", &script, "--template", "blank", "--save", &a.to_string_lossy()])).unwrap();
    assert!(!std::fs::read_to_string(&a).unwrap().contains("FROM FILE"));
    run(&args(&["run", "--script", &script, "--save", &b.to_string_lossy()])).unwrap();
    assert!(std::fs::read_to_string(&b).unwrap().contains("FROM FILE"));
}

#[test]
fn cmd_value_missing_is_reported() {
    let missing = std::env::temp_dir().join(format!(
        "wc-cli-missing-cmd-{}-{}.docx",
        std::process::id(),
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos()
    ));
    assert!(!missing.exists());
    let missing = missing.to_string_lossy();
    for argv in [
        vec!["run", "--cmd"],
        vec!["run", "--cmd", "--save", "out.docx"],
        vec!["run", "--cmd", "caret.docEnd", "--cmd", "--print"],
        vec!["run", "--cmd", "--bogus"],
        vec!["run", "--cmd", "--file", &missing],
    ] {
        assert_eq!(run(&args(&argv)), Err("--cmd needs a value".into()), "{argv:?}");
    }
    assert!(run(&args(&["run", "--cmd", "caret.docEnd", "--cmd", "caret.docStart"])).is_ok());
}

#[test]
fn script_value_missing_is_reported() {
    let e = run(&args(&["run", "--script", "--cmd", "caret.docEnd"])).unwrap_err().to_string();
    assert!(e.contains("--script requires a value"), "{e}");
}

#[test]
fn script_reads_from_a_stream_and_caps_its_size() {
    let s = script::load_from(&br#"{"commands":["caret.docEnd"],"save":["o.docx"]}"#[..], "-", None).unwrap();
    assert_eq!((s.commands.len(), s.save), (1, vec!["o.docx".to_string()]));
    let big = std::io::repeat(b' ').take(script::MAX_SCRIPT_BYTES + 10);
    let e = script::load_from(big, "-", None).unwrap_err();
    assert!(e.contains("too large"), "{e}");
    assert!(script::load_from(&b"{"[..], "-", None).is_err());
}

#[test]
fn script_commands_run_before_cmd_flags() {
    let dir = script_dir("order");
    let script = write_script(&dir, r#"{"commands":[{"command":"text.insert","params":{"text":"first"}}]}"#);
    let out = dir.join("o.txt");
    run(&args(&["run", "--script", &script, "--cmd", "text.insert={\"text\":\" second\"}", "--save", &out.to_string_lossy()])).unwrap();
    assert!(std::fs::read_to_string(&out).unwrap().contains("first second"));
}

#[test]
fn script_failure_names_the_command_and_writes_nothing() {
    let dir = script_dir("fail");
    let script =
        write_script(&dir, r#"{"commands":[{"command":"text.insert","params":{"text":"x"}},{"command":"no.such.command"}],"save":["out.docx"]}"#);
    let e = run(&args(&["run", "--script", &script])).unwrap_err().to_string();
    assert!(e.contains("command 2") && e.contains("no.such.command"), "{e}");
    assert!(!dir.join("out.docx").exists());
}

#[test]
fn script_rejects_junk_empty_missing_and_huge_input() {
    let dir = script_dir("junk");
    for text in [
        "not json",
        "[]",
        "{}",
        r#"{"commands":[]}"#,
        r#"{"commands":[{"params":{}}]}"#,
        r#"{"commands":[1]}"#,
        r#"{"commands":[{"command":"a"}],"save":[1]}"#,
    ] {
        let script = write_script(&dir, text);
        assert!(run(&args(&["run", "--script", &script])).is_err(), "{text}");
    }
    assert!(run(&args(&["run", "--script", &dir.join("missing.json").to_string_lossy()])).is_err());
    let huge = write_script(&dir, &" ".repeat(5 * 1024 * 1024));
    let e = run(&args(&["run", "--script", &huge])).unwrap_err().to_string();
    assert!(e.contains("too large"), "{e}");
}

#[test]
fn script_parse_resolves_paths_against_the_base() {
    let s =
        script::parse(r#"{"file":"in.docx","commands":[{"command":"edit.undo"}],"save":["/abs/o.pdf","o.docx"]}"#, Some(Path::new("/base"))).unwrap();
    let joined = |name: &str| Path::new("/base").join(name).to_string_lossy().into_owned();
    assert_eq!(s.file, Some(joined("in.docx")));
    assert_eq!(s.save, vec!["/abs/o.pdf".to_string(), joined("o.docx")]);
    let s = script::parse(r#"{"commands":["caret.docEnd"],"save":["o.docx"]}"#, None).unwrap();
    assert_eq!(s.save, vec!["o.docx".to_string()]);
    assert_eq!(s.commands.len(), 1);
}

/// `validate` requires at least one operand (exit 3 on zero operands) and runs multiple operands
/// as a batch.
#[test]
fn validate_rejects_missing_operand_and_batches_multiple_operands() {
    let dir = std::env::temp_dir().join(format!("wc-cli-validate-args-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let first = dir.join("first.docx");
    let second = dir.join("second.docx");
    run(&args(&["run", "--template", "sample", "--save", &first.to_string_lossy()])).unwrap();
    run(&args(&["run", "--template", "sample", "--save", &second.to_string_lossy()])).unwrap();
    let (first, second) = (first.to_string_lossy().into_owned(), second.to_string_lossy().into_owned());
    assert_ne!(first, second, "the two operands must be different files");
    assert_eq!(run(&args(&["validate", &first])), Ok(()), "one valid path reports PASS");
    assert_eq!(run(&args(&["validate", &first, &second])), Ok(()), "two valid paths run as a batch and pass");
    assert_eq!(run(&args(&["validate"])), Err(Failure::Status(3)), "no path is a usage error");
    let _ = std::fs::remove_dir_all(dir);
}

/// Finding 4: `validate` is in `OPENS_FILE`, so a file name that is not valid Unicode reaches the
/// validator by its preserved path rather than being rejected as a bad argument.
/// APFS refuses invalid UTF-8 file names, so macOS covers native path handling without creating one.
#[cfg(all(unix, not(target_os = "macos")))]
#[test]
fn validate_accepts_a_file_name_that_is_not_unicode() {
    use std::os::unix::ffi::OsStringExt;
    let dir = std::env::temp_dir().join(format!("wc-cli-validate-nonutf8-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let doc = wordcraft_doc::Document::from_text("Bonjour");
    let bytes = wordcraft_engine::io::save_bytes("x.docx", &doc).unwrap();
    let mut name = dir.as_os_str().to_os_string().into_vec();
    name.extend_from_slice(b"/caf\xe9.docx");
    let path = PathBuf::from(OsString::from_vec(name));
    std::fs::write(&path, bytes).unwrap();
    let raw = vec![OsString::from("validate"), path.into_os_string()];
    assert_eq!(run(&raw), Ok(()), "a non-Unicode path validates and reports PASS");
    let _ = std::fs::remove_dir_all(dir);
}

/// A real `.docx` archive with `extra` parts added: content types, package relationships, the main
/// document and an empty main relationships part. Used to drive `validate_bytes` from real bytes so
/// a document-controlled entry name is shown to reach the report the way production does.
fn validate_fixture_zip(extra: &[(&str, &[u8])]) -> Vec<u8> {
    let mut w = craft_zip::Writer::new();
    w.add(
        "[Content_Types].xml",
        br#"<?xml version="1.0"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/></Types>"#,
        craft_zip::Compression::Stored,
    )
    .unwrap();
    w.add(
        "_rels/.rels",
        br#"<?xml version="1.0"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/></Relationships>"#,
        craft_zip::Compression::Stored,
    )
    .unwrap();
    w.add(
        "word/document.xml",
        br#"<?xml version="1.0"?><w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body/></w:document>"#,
        craft_zip::Compression::Stored,
    )
    .unwrap();
    for (name, bytes) in extra {
        w.add(name, bytes, craft_zip::Compression::Stored).unwrap();
    }
    w.finish().unwrap()
}

/// Finding 5: document-controlled text (a ZIP entry name) is escaped in the human report, while the
/// JSON form keeps serde's escaping. The input is a real archive whose entry name carries a control
/// character, so the test shows the name actually reaches the escaped fields (part and message).
#[test]
fn human_report_escapes_document_controlled_text() {
    let evil = "word/evil\u{1b}[2J.bin";
    let printable = "word/café—naïve.bin";
    let zip = validate_fixture_zip(&[(evil, b"x"), (printable, b"x")]);
    let report = wordcraft_validate::validate_bytes(&zip);
    // The undeclared part carries the raw control character in its part field and its message.
    let finding = report
        .findings
        .iter()
        .find(|f| f.rule == "CT-UNDECLARED" && f.part.as_deref() == Some(evil))
        .unwrap_or_else(|| panic!("expected CT-UNDECLARED at the control-character name: {:#?}", report.findings));
    assert!(finding.message.contains(evil), "the name reaches the message too: {:?}", finding.message);

    let human = render_validate_report(&report);
    assert!(!human.contains('\u{1b}'), "no raw escape survives the human report: {human:?}");
    assert!(human.contains("\\u{1b}"), "{human:?}");
    assert!(human.contains("[2J"), "the surrounding name text is kept as written: {human:?}");
    // Printable Unicode in a name is left as written.
    assert!(human.contains(printable), "printable Unicode must be untouched: {human:?}");

    // JSON output is unchanged by the human escaping: serde still emits the control character as
    // its own JSON escape.
    let json = serde_json::to_string(&report).unwrap();
    assert!(json.contains("\\u001b"), "{json}");
}

#[test]
fn invisible_characters_are_escaped_and_json_lines_still_parse_back() {
    let hidden = "a\u{ad}b\u{200b}c\u{200d}d\u{2060}e\u{2064}f\u{feff}g\u{e0041}h\u{e007f}i\u{85}j\u{202e}k";
    let shown = escape_peer(hidden);
    assert!(!shown.chars().any(is_unsafe_char), "{shown}");
    assert!(shown.contains("\\u{e0041}") && shown.contains("\\u{ad}"), "{shown}");
    // Errors keep a Windows path readable.
    assert_eq!(escape_text("C:\\dir\\a.docx", false), "C:\\dir\\a.docx");

    let value = json!({"part": hidden, "plain": "ünïcode ok"});
    let line = json_line_safe(&value.to_string());
    assert!(!line.chars().any(is_unsafe_char), "{line}");
    assert!(line.contains("\\ud800") || line.contains("\\udb40"), "{line}");
    assert_eq!(serde_json::from_str::<Value>(&line).unwrap(), value);
}

/// Native non-Unicode paths survive argument parsing and reach the validator's I/O error path.
/// No file is created: APFS refuses invalid UTF-8 names. The original bytes, rather than their
/// lossy display spelling, must be retained even when options precede the operand.
#[cfg(unix)]
#[test]
fn validate_preserves_a_non_unicode_path_without_creating_a_file() {
    use std::os::unix::ffi::OsStringExt;
    let raw_path = OsString::from_vec(b"wordcraft-nonexistent-caf\xe9.docx".to_vec());
    let raw = vec![OsString::from("validate"), OsString::from("--json"), raw_path.clone()];
    let (_, parsed) = text_args(&raw).unwrap();
    assert_eq!(parsed.as_deref(), Some(Path::new(&raw_path)));
    assert!(parsed.as_deref().unwrap().to_str().is_none());
    assert_eq!(run(&raw), Err(Failure::Status(3)), "native path reaches I/O handling");
}

/// Non-Unicode paths survive `validate --jobs N` and multiple-operand batch invocations.
#[cfg(unix)]
#[test]
fn validate_preserves_non_unicode_paths_with_batch_options() {
    use std::os::unix::ffi::OsStringExt;
    let first = OsString::from_vec(b"wordcraft-nonexistent-a\xe9.docx".to_vec());
    let second = OsString::from_vec(b"wordcraft-nonexistent-b\xe9.docx".to_vec());
    let raw = vec![OsString::from("validate"), OsString::from("--jobs"), OsString::from("2"), first.clone(), second.clone()];
    let (args_txt, parsed) = text_args(&raw).unwrap();
    assert_eq!(parsed.as_deref(), Some(Path::new(&first)));
    let ops = validate_operands(&raw, &args_txt[1..]);
    assert_eq!(ops, vec![PathBuf::from(&first), PathBuf::from(&second)]);
}

/// Default batch concurrency is bounded by memory arithmetic (pool size × per-file safety budget),
/// not by core count alone.
#[test]
fn default_jobs_is_bounded_by_memory_arithmetic() {
    assert_eq!(default_jobs_for(0), 1);
    assert_eq!(default_jobs_for(1), 1);
    assert_eq!(default_jobs_for(2), 2);
    assert_eq!(default_jobs_for(4), VALIDATE_MAX_DEFAULT_JOBS);
    assert_eq!(default_jobs_for(16), VALIDATE_MAX_DEFAULT_JOBS);
    assert_eq!(default_jobs_for(64), VALIDATE_MAX_DEFAULT_JOBS);
    const { assert!(VALIDATE_MAX_DEFAULT_JOBS * VALIDATE_PER_FILE_BUDGET_MIB <= VALIDATE_DEFAULT_MEMORY_MIB) };
}

/// `--jobs` rejects zero, negative, non-numeric, missing, and duplicate values.
#[test]
fn parse_jobs_validates_bounds_and_duplicates() {
    assert_eq!(parse_jobs(&args(&["a.docx"])), Ok(None));
    assert_eq!(parse_jobs(&args(&["--jobs", "3", "a.docx"])), Ok(Some(3)));
    assert!(parse_jobs(&args(&["--jobs", "0", "a.docx"])).is_err());
    assert!(parse_jobs(&args(&["--jobs", "-2", "a.docx"])).is_err());
    assert!(parse_jobs(&args(&["--jobs", "abc", "a.docx"])).is_err());
    assert!(parse_jobs(&args(&["--jobs"])).is_err());
    assert!(parse_jobs(&args(&["--jobs", "--quiet", "a.docx"])).is_err());
    assert!(parse_jobs(&args(&["--jobs", "1", "--jobs", "2", "a.docx"])).is_err());
}

/// Omitting `--jobs` applies the four-worker default cap, whereas an explicit `--jobs N` overrides
/// that cap and is still bounded by the number of collected files.
#[test]
fn explicit_jobs_overrides_default_cap_and_remains_bounded_by_file_count() {
    let default_explicit = parse_jobs(&args(&["a.docx", "b.docx"])).unwrap();
    let default_jobs = resolve_batch_jobs(default_explicit, || 16);
    assert_eq!(default_jobs, VALIDATE_MAX_DEFAULT_JOBS);

    let override_explicit = parse_jobs(&args(&["--jobs", "8", "a.docx"])).unwrap();
    assert_eq!(override_explicit, Some(8));
    let override_jobs = resolve_batch_jobs(override_explicit, || 2);
    assert_eq!(override_jobs, 8);
    assert!(override_jobs > VALIDATE_MAX_DEFAULT_JOBS);

    // Pin actual worker spawning against 6 collected files:
    // - default (4 workers): spawns index 3 (4th worker), does not spawn index 4 (5th worker).
    // - explicit --jobs 8: spawns past the 4-worker default cap up to index 5 (6th worker), and
    //   stops at the 6-file bound without spawning index 6 (7th worker).
    let scratch = Scratch::new("batch-jobs-contract");
    let file = scratch.0.join("one.docx");
    std::fs::write(&file, b"x").unwrap();
    let operands = vec![file; 6];

    let mut out = Vec::new();
    assert_eq!(
        run_validate_batch_to(&operands, default_jobs, false, false, false, &mut out, Some(VALIDATE_MAX_DEFAULT_JOBS - 1)),
        Err(Failure::Status(3))
    );
    assert!(out.is_empty());

    out.clear();
    assert_eq!(
        run_validate_batch_to(&operands, default_jobs, false, false, false, &mut out, Some(VALIDATE_MAX_DEFAULT_JOBS)),
        Err(Failure::Status(1))
    );
    assert!(!out.is_empty());

    out.clear();
    assert_eq!(run_validate_batch_to(&operands, override_jobs, false, false, false, &mut out, Some(5)), Err(Failure::Status(3)));
    assert!(out.is_empty());

    out.clear();
    assert_eq!(run_validate_batch_to(&operands, override_jobs, false, false, false, &mut out, Some(6)), Err(Failure::Status(1)));
    assert!(!out.is_empty());
}

/// Batch operands: directories expand recursively for `*.docx` (case-insensitive), regular files
/// stay as-is, missing operands become per-file error outcomes, and the work list is sorted.
#[test]
fn collect_batch_files_expands_directories() {
    let scratch = Scratch::new("batch-collect");
    let root = scratch.0.clone();
    let dir = root.join("scan");
    std::fs::create_dir_all(dir.join("sub")).unwrap();
    std::fs::write(dir.join("b.docx"), b"x").unwrap();
    std::fs::write(dir.join("a.txt"), b"x").unwrap();
    std::fs::write(dir.join("sub").join("c.DOCX"), b"x").unwrap();
    let plain = root.join("plain.docx");
    std::fs::write(&plain, b"x").unwrap();
    let (files, errors) = collect_batch_files(&[dir.clone(), plain, dir.join("missing.docx")]);
    let names: Vec<String> = files.iter().map(|f| f.file_name().unwrap().to_string_lossy().into_owned()).collect();
    assert_eq!(names, ["plain.docx", "b.docx", "c.DOCX"], "sorted by full path: {files:?}");
    assert_eq!(errors.len(), 1, "missing operand is an error entry, not an abort");
}

/// Directory symlinks are never followed during a batch walk so symlink cycles terminate.
#[cfg(unix)]
#[test]
fn collect_batch_files_ignores_directory_symlink_cycles() {
    let scratch = Scratch::new("batch-cycle");
    let root = scratch.0.clone();
    std::fs::create_dir_all(root.join("sub")).unwrap();
    std::fs::write(root.join("one.docx"), b"x").unwrap();
    std::fs::write(root.join("sub").join("two.docx"), b"x").unwrap();
    std::os::unix::fs::symlink(&root, root.join("sub").join("loop")).unwrap();
    std::os::unix::fs::symlink(root.join("sub"), root.join("again")).unwrap();
    let (files, errors) = collect_batch_files(&[root]);
    let names: Vec<String> = files.iter().map(|f| f.file_name().unwrap().to_string_lossy().into_owned()).collect();
    assert_eq!(names, ["one.docx", "two.docx"], "files: {files:?} errors: {errors:?}");
    assert!(errors.is_empty(), "{errors:?}");
}

/// An unreadable directory in a batch walk becomes an error outcome, never a silent empty subtree.
#[cfg(unix)]
#[test]
fn collect_batch_files_reports_unreadable_directories() {
    use std::os::unix::fs::PermissionsExt;
    let scratch = Scratch::new("batch-unreadable");
    let root = scratch.0.clone();
    let locked = root.join("locked");
    std::fs::create_dir_all(&locked).unwrap();
    std::fs::write(locked.join("hidden.docx"), b"x").unwrap();
    let original = std::fs::metadata(&locked).unwrap().permissions();
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
    let access_while_locked = std::fs::read_dir(&locked);
    let (_files, errors) = collect_batch_files(std::slice::from_ref(&root));
    std::fs::set_permissions(&locked, original).unwrap();
    // Privileged processes can read mode 000 directories.
    if let Err(error) = access_while_locked {
        assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
        assert!(errors.iter().any(|(path, _)| path == &locked), "unreadable dir must yield error: {errors:?}");
    }
}

/// The batch part cache is enabled unless `WORDCRAFT_VALIDATE_PART_CACHE` is `off` or `0`.
#[test]
fn part_cache_switch() {
    assert!(part_cache_enabled(None));
    assert!(part_cache_enabled(Some(OsStr::new("on"))));
    assert!(!part_cache_enabled(Some(OsStr::new("off"))));
    assert!(!part_cache_enabled(Some(OsStr::new("0"))));
}

#[test]
fn batch_worker_spawn_failure_returns_an_error_without_emitting_a_summary() {
    let scratch = Scratch::new("batch-spawn-failure");
    let file = scratch.0.join("one.docx");
    std::fs::write(&file, b"x").unwrap();
    // Eight items exceed the dispatch window for two workers. If the second spawn fails,
    // the first worker must exit even though the emitter never starts.
    let operands = vec![file; 8];
    for failed_index in [0, 1] {
        let mut out = Vec::new();
        assert_eq!(run_validate_batch_to(&operands, 2, false, false, false, &mut out, Some(failed_index)), Err(Failure::Status(3)));
        assert!(out.is_empty(), "startup failure must not emit successful batch results");
    }
}

/// The batch exit code is the worst outcome: FAIL (1) > INCOMPLETE (2) > IO error (3) > PASS (0).
#[test]
fn batch_exit_code_is_the_worst_outcome() {
    use wordcraft_validate::{Report, Verdict};
    let report = |verdict| Report { verdict, findings: vec![], coverage_notes: vec![], checks_run: vec![] };
    let pass = (PathBuf::from("a.docx"), Ok(report(Verdict::Pass)));
    let fail = (PathBuf::from("b.docx"), Ok(report(Verdict::Fail)));
    let incomplete = (PathBuf::from("c.docx"), Ok(report(Verdict::Incomplete)));
    let error = (PathBuf::from("d.docx"), Err("gone".to_string()));
    assert_eq!(batch_exit_code(std::slice::from_ref(&pass)), 0);
    assert_eq!(batch_exit_code(&[pass.clone(), error.clone()]), 3);
    assert_eq!(batch_exit_code(&[error.clone(), incomplete.clone()]), 2);
    assert_eq!(batch_exit_code(&[incomplete, fail, error]), 1);
}

/// Batch text and JSONL rendering: sorted lines, `--quiet` drops PASS lines in both text and
/// JSONL modes while keeping total counts in the closing summary.
#[test]
fn render_batch_lines_quiet_and_jsonl_summary() {
    use wordcraft_validate::{Evidence, Finding, Report, Severity, Verdict};
    let report = |verdict, n| Report {
        verdict,
        findings: (0..n)
            .map(|_| Finding { rule: "X", severity: Severity::Error, evidence: Evidence::Observed, part: None, message: "m".to_string() })
            .collect(),
        coverage_notes: vec![],
        checks_run: vec![],
    };
    let outcomes = vec![
        (PathBuf::from("a.docx"), Ok(report(Verdict::Pass, 0))),
        (PathBuf::from("b.docx"), Ok(report(Verdict::Fail, 2))),
        (PathBuf::from("c.docx"), Err("no such file or directory".to_string())),
    ];
    let text = render_batch(&outcomes, false, false, 0.5);
    assert!(text.contains("a.docx: PASS (0 findings)"), "{text}");
    assert!(text.contains("b.docx: FAIL (2 findings)"), "{text}");
    assert!(text.contains("c.docx: ERROR no such file or directory"), "{text}");
    assert!(text.contains("3 files: 1 passed, 1 failed, 0 incomplete, 1 errors"), "{text}");

    let quiet = render_batch(&outcomes, true, false, 0.5);
    assert!(!quiet.contains("a.docx: PASS"), "{quiet}");
    assert!(quiet.contains("b.docx: FAIL"), "{quiet}");
    assert!(quiet.contains("c.docx: ERROR"), "{quiet}");
    assert!(quiet.contains("3 files: 1 passed, 1 failed, 0 incomplete, 1 errors"), "{quiet}");

    let jsonl = render_batch(&outcomes, false, true, 0.25);
    let lines: Vec<&str> = jsonl.lines().collect();
    assert_eq!(lines.len(), 4, "{jsonl}");
    let first: Value = serde_json::from_str(lines[0]).unwrap();
    assert_eq!(first["path"], "a.docx");
    assert_eq!(first["verdict"], "Pass");
    let third: Value = serde_json::from_str(lines[2]).unwrap();
    assert_eq!(third["error"], "no such file or directory");
    let summary: Value = serde_json::from_str(lines[3]).unwrap();
    assert_eq!(summary["summary"]["files"], 3);
    assert_eq!(summary["summary"]["errors"], 1);

    let quiet_jsonl = render_batch(&outcomes, true, true, 0.25);
    let quiet_lines: Vec<&str> = quiet_jsonl.lines().collect();
    assert_eq!(quiet_lines.len(), 3, "quiet JSONL must omit PASS while keeping FAIL, ERROR, and summary: {quiet_jsonl}");
    let first_q: Value = serde_json::from_str(quiet_lines[0]).unwrap();
    assert_eq!(first_q["path"], "b.docx");
    let summary_q: Value = serde_json::from_str(quiet_lines[2]).unwrap();
    assert_eq!(summary_q["summary"]["passed"], 1);
}

/// An explicit directory symlink operand follows the exact walk policy: it is skipped (0 files,
/// 0 errors), while a file symlink operand is still collected.
#[cfg(unix)]
#[test]
fn collect_batch_files_skips_explicit_directory_symlink_operand() {
    let scratch = Scratch::new("batch-dir-symlink");
    let root = scratch.0.clone();
    let real_dir = root.join("real");
    std::fs::create_dir_all(&real_dir).unwrap();
    let a = real_dir.join("a.docx");
    let b = real_dir.join("b.docx");
    std::fs::write(&a, b"x").unwrap();
    std::fs::write(&b, b"x").unwrap();
    let dir_link = root.join("dir-link");
    let file_link = root.join("file-link.docx");
    std::os::unix::fs::symlink(&real_dir, &dir_link).unwrap();
    std::os::unix::fs::symlink(&a, &file_link).unwrap();

    for spelling in [
        dir_link.clone(),
        PathBuf::from(format!("{}/", dir_link.display())),
        PathBuf::from(format!("{}///", dir_link.display())),
        dir_link.join("."),
        PathBuf::from(format!("{}/./", dir_link.display())),
        dir_link.join(".").join("."),
    ] {
        let (files, errors) = collect_batch_files(std::slice::from_ref(&spelling));
        assert!(files.is_empty(), "explicit directory symlink `{}` must not be traversed: {files:?}", spelling.display());
        assert!(errors.is_empty(), "directory symlink `{}` skip must not emit errors: {errors:?}", spelling.display());
    }

    // Real directory with trailing `/` or `/.` is still traversed normally.
    for spelling in [PathBuf::from(format!("{}/", real_dir.display())), real_dir.join(".")] {
        let (files, errors) = collect_batch_files(std::slice::from_ref(&spelling));
        assert_eq!(files.len(), 2, "real directory `{}` must still traverse: {files:?}", spelling.display());
        assert!(errors.is_empty(), "{errors:?}");
    }

    let (files, errors) = collect_batch_files(std::slice::from_ref(&file_link));
    assert_eq!(files, vec![file_link]);
    assert!(errors.is_empty(), "{errors:?}");
}

/// Native path formatting is injective over all native paths: ordinary backslash-free UTF-8 paths
/// stay verbatim, literal `\` is escaped to `\\` even on valid UTF-8 paths so literal `\xfe` never
/// collides with raw byte 0xFE, and distinct non-UTF-8 byte sequences and U+FFFD stay distinct in
/// both JSONL (`format_native_path`) and text (`escape_report_text`) modes.
#[cfg(unix)]
#[test]
fn format_native_path_distinguishes_non_utf8_operands_and_preserves_utf8() {
    use std::os::unix::ffi::OsStringExt;

    // Ordinary backslash-free UTF-8 paths (including Unicode) remain byte-identical.
    for s in ["a/b.docx", "dir/café.docx", "dir/bad-\u{FFFD}.docx"] {
        assert_eq!(format_native_path(Path::new(s)), s);
    }

    let p_fe = PathBuf::from(OsString::from_vec(b"dir/bad-\xfe.docx".to_vec()));
    let p_ff = PathBuf::from(OsString::from_vec(b"dir/bad-\xff.docx".to_vec()));
    let p_fffd = PathBuf::from("dir/bad-\u{FFFD}.docx");
    let p_lit_xfe = PathBuf::from(r"dir/bad-\xfe.docx");
    let s_fe = format_native_path(&p_fe);
    let s_ff = format_native_path(&p_ff);
    let s_fffd = format_native_path(&p_fffd);
    let s_lit_xfe = format_native_path(&p_lit_xfe);
    assert_eq!(s_fe, r"dir/bad-\xfe.docx");
    assert_eq!(s_ff, r"dir/bad-\xff.docx");
    assert_eq!(s_lit_xfe, r"dir/bad-\\xfe.docx");
    assert_ne!(s_fe, s_lit_xfe, "raw byte 0xFE and literal \\xfe must never collide");
    assert_ne!(escape_report_text(&s_fe), escape_report_text(&s_lit_xfe), "text mode must preserve distinctness");
    assert_ne!(s_fe, s_ff);
    assert_ne!(s_fe, s_fffd);
    assert_ne!(s_ff, s_fffd);

    // Literal `\n` vs control character U+000A stay distinct after text-mode escaping too.
    let s_nl_ctrl = escape_report_text(&format_native_path(Path::new("dir/a\nb.docx")));
    let s_nl_lit = escape_report_text(&format_native_path(Path::new(r"dir/a\nb.docx")));
    assert_ne!(s_nl_ctrl, s_nl_lit);

    // Escaping literal `\` inside non-UTF-8 paths keeps mixed backslash/raw-byte pairs distinct.
    let p_lit_bs = PathBuf::from(OsString::from_vec(b"dir/\\xfe\xff.docx".to_vec()));
    let p_two_raw = PathBuf::from(OsString::from_vec(b"dir/\xfe\xff.docx".to_vec()));
    assert_ne!(format_native_path(&p_lit_bs), format_native_path(&p_two_raw));
}
