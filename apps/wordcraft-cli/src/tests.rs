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
    assert!(validate_options("mcp", &args(&["--headless", "--when-closed", "launch"]), MCP_OPTIONS).is_ok());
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

/// #9695: a saved .txt holds page and column breaks as control characters; `text` prints to a
/// terminal or a pipe, where each break is a line end.
#[test]
fn text_prints_page_and_column_breaks_as_line_ends() {
    let doc = wordcraft_engine::io::open_bytes("breaks.txt", b"A\x0CB\nC\x0ED").unwrap();
    assert_eq!(listed_text(&doc).unwrap(), "A\nB\nC\nD");
}

/// A page break that starts a line follows a line end already, so it prints no extra blank line.
#[test]
fn text_prints_a_page_break_at_a_line_start_without_a_blank_line() {
    let doc = wordcraft_engine::io::open_bytes("breaks.txt", b"A\n\x0CB").unwrap();
    assert_eq!(listed_text(&doc).unwrap(), "A\nB");
    let doc = wordcraft_engine::io::open_bytes("breaks.txt", b"A\n\x0C\nB").unwrap();
    assert_eq!(listed_text(&doc).unwrap(), "A\n\nB");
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
        ("audit", NotAgent("reads the one file named on its command line, then exits")),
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

/// `mcp`'s plan never runs anything unconfined (shared rule 18): without the suite's AI-MCP flag
/// it needs both roots, and goes to the window only while the person lets agents in (File ›
/// Options › Agents) and the roots are its agent folders (RFC-0015 §6). With the flag the live
/// client runs without roots only while the launcher's switch lets agents into the window, which
/// confines them to its agent folders.
#[test]
fn mcp_never_plans_an_unconfined_session() {
    let scratch = Scratch::new("mcp-plan");
    let root = |read: bool, write: bool| {
        let (r, w) = (read.then_some(scratch.0.as_path()), write.then_some(scratch.0.as_path()));
        wordcraft_engine::file_access::AutomationRoots::new(r, w).unwrap()
    };
    let both = || root(true, true);
    // --headless: both roots or nothing, whatever lets agents in.
    for (flag, switch, same) in [(true, true, true), (true, false, false), (false, true, true), (false, false, false)] {
        assert!(matches!(mcp_plan(both(), true, flag, switch, same), Ok(McpPlan::Headless(_))));
        for partial in [None, root(true, false), root(false, true)] {
            assert_eq!(mcp_plan(partial, true, flag, switch, same).unwrap_err(), MCP_NEEDS_ROOTS);
        }
    }
    // No flag: both roots always (shared rule 18), also with agents let in, or a refusal that says
    // how to work in the window.
    for (switch, same) in [(false, false), (false, true), (true, false), (true, true)] {
        for partial in [None, root(true, false), root(false, true)] {
            assert_eq!(mcp_plan(partial, false, false, switch, same).unwrap_err(), MCP_NEEDS_ROOTS_OR_CONSENT);
        }
    }
    // No flag: the window only while agents are let in and the roots are its agent folders (RFC-0015
    // §6); otherwise headless in the roots, as before.
    assert!(matches!(mcp_plan(both(), false, false, true, true), Ok(McpPlan::Live(Some(_)))));
    for (switch, same) in [(false, false), (false, true), (true, false)] {
        assert!(matches!(mcp_plan(both(), false, false, switch, same), Ok(McpPlan::Headless(_))), "switch {switch}, same {same}");
    }
    // The flag with the launcher's switch: the window, with or without roots.
    for roots in [None, root(true, false), both()] {
        assert!(matches!(mcp_plan(roots, false, true, true, false), Ok(McpPlan::Live(_))));
    }
    // The flag without the switch: only with both roots, which confine its headless sessions.
    assert!(matches!(mcp_plan(both(), false, true, false, false), Ok(McpPlan::Live(Some(_)))));
    for partial in [None, root(true, false), root(false, true)] {
        assert_eq!(mcp_plan(partial, false, true, false, false).unwrap_err(), MCP_NEEDS_ROOTS_OR_AGENTS);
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

/// `mcp --author` without a name is refused, also when another option follows it, instead of
/// starting with the default author or that option as the name.
#[test]
fn mcp_author_needs_a_name() {
    assert_eq!(mcp_author(&args(&["--headless", "--author", "Claude"])), Ok(Some("Claude".to_string())));
    assert_eq!(mcp_author(&args(&["--headless"])), Ok(None));
    for given in [vec!["--author"], vec!["--author", "--headless"], vec!["--author", "A", "--author", "B"]] {
        assert!(mcp_author(&args(&given)).is_err(), "{given:?}");
    }
}

/// The deprecated `--connect` is taken out with its value, whether it has one, written apart or as
/// `--connect=…`, and leaves the other options as they were.
#[test]
fn mcp_connect_is_taken_out_with_its_value() {
    for (given, left) in [
        (vec!["--connect", "127.0.0.1:9", "--author", "Claude"], vec!["--author", "Claude"]),
        (vec!["--connect"], vec![]),
        (vec!["--connect", "--author", "Claude"], vec!["--author", "Claude"]),
        (vec!["--headless", "--connect=127.0.0.1:9"], vec!["--headless"]),
        (vec!["--connect=", "--connect", "x"], vec![]),
    ] {
        let mut rest = args(&given);
        assert!(take_connect(&mut rest), "{given:?}");
        assert_eq!(rest, args(&left), "{given:?}");
        assert!(validate_options("mcp", &rest, MCP_OPTIONS).is_ok());
    }
    let mut rest = args(&["--author", "Claude"]);
    assert!(!take_connect(&mut rest));
    assert_eq!(rest, args(&["--author", "Claude"]));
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
fn run_saves_each_cli_output_and_still_accepts_a_single_save() {
    let dir = script_dir("cli-saves");
    let input = dir.join("in.docx");
    let docx = dir.join("out.docx");
    let pdf = dir.join("out.pdf");
    run(&args(&["run", "--template", "sample", "--save", &input.to_string_lossy()])).unwrap();
    run(&args(&["run", "--file", &input.to_string_lossy(), "--save", &docx.to_string_lossy(), "--save", &pdf.to_string_lossy()])).unwrap();
    assert_eq!(listed_text(&open(&docx, None).unwrap().doc).unwrap(), listed_text(&open(&input, None).unwrap().doc).unwrap());
    assert!(std::fs::read(pdf).unwrap().starts_with(b"%PDF"));
}

#[test]
fn run_saves_script_and_cli_outputs() {
    let dir = script_dir("mixed-saves");
    let script = write_script(&dir, r#"{"commands":["caret.docEnd"],"save":["script.txt","script.docx"]}"#);
    let first = dir.join("cli.txt");
    let second = dir.join("cli.docx");
    run(&args(&["run", "--save", &first.to_string_lossy(), "--script", &script, "--save", &second.to_string_lossy()])).unwrap();
    for path in [dir.join("script.txt"), dir.join("script.docx"), first, second] {
        assert!(path.is_file(), "{} was not written", path.display());
    }
}

#[test]
fn run_rejects_a_missing_second_save_path_before_writing() {
    let dir = script_dir("missing-save");
    let first = dir.join("first.docx");
    let first_path = first.to_string_lossy();
    for tail in [vec!["--save"], vec!["--save", "--print"], vec!["--save", ""]] {
        let mut argv: Vec<&str> = vec!["run", "--save", &first_path];
        argv.extend(tail);
        assert_eq!(run(&args(&argv)), Err("run: --save requires a path".into()));
        assert!(!first.exists());
    }
}

#[test]
fn run_preflights_script_and_cli_outputs_in_order_before_writing() {
    let dir = script_dir("preflight-saves");
    let first = dir.join("first.docx");
    let invalid = dir.join("missing/later.docx");
    let last = dir.join("missing-too/last.docx");
    let mut script = write_script(&dir, r#"{"commands":["caret.docEnd"],"save":["missing-script/script.docx"]}"#);
    let first_path = first.to_string_lossy();
    let invalid_path = invalid.to_string_lossy();
    let last_path = last.to_string_lossy();
    let argv = |script: &str| args(&["run", "--save", &first_path, "--save", &invalid_path, "--script", script, "--save", &last_path]);
    let err = run(&argv(&script)).unwrap_err().to_string();
    assert!(err.contains("script.docx"), "{err}");
    assert!(!first.exists());

    script = write_script(&dir, r#"{"commands":["caret.docEnd"],"save":["script.docx"]}"#);
    let err = run(&argv(&script)).unwrap_err().to_string();
    assert!(err.contains("later.docx"), "{err}");
    assert!(!first.exists() && !dir.join("script.docx").exists());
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
fn run_result_warnings_use_stderr_without_print() {
    use std::process::Command;

    const CHILD_ARGS: &str = "WORDCRAFT_CLI_WARNING_TEST_ARGS";
    const STORE: &str = "WORDCRAFT_CLI_WARNING_TEST_STORE";
    const WARNING: &str = "added for this session only: couldn't store it";
    if let Ok(argv) = std::env::var(CHILD_ARGS) {
        let store = PathBuf::from(std::env::var_os(STORE).unwrap());
        wordcraft_fonts::FontDb::global().load_user_fonts(&store);
        run(&serde_json::from_str::<Vec<String>>(&argv).unwrap()).unwrap();
        // Bypass the test harness summary so the parent sees only the same header and the CLI's
        // output. Each child has its own font database and never configures a real user store.
        std::process::exit(0);
    }

    let dir = script_dir("run-warnings");
    let store = dir.join("not-a-directory");
    std::fs::write(&store, b"blocked font store").unwrap();
    // Like the engine's font.add fixture, rename the bundled JetBrains Mono family in memory
    // so it is treated as a new face. No additional font asset is used.
    let mut font = include_bytes!("../../../assets/fonts/JetBrainsMono-Regular.ttf").to_vec();
    let utf16 = |name: &str| name.encode_utf16().flat_map(u16::to_be_bytes).collect::<Vec<u8>>();
    for (old, new) in [(b"JetBrains Mono".to_vec(), b"Cli Fixture 42".to_vec()), (utf16("JetBrains Mono"), utf16("Cli Fixture 42"))] {
        let mut start = 0;
        while let Some(at) = font[start..].windows(old.len()).position(|bytes| bytes == old) {
            let range = start + at..start + at + old.len();
            start = range.end;
            font[range].copy_from_slice(&new);
        }
    }
    let path = dir.join("fixture.ttf");
    std::fs::write(&path, font).unwrap();
    let params = json!({"path": path.to_string_lossy()});
    let spec = format!("font.add={params}");
    let script = write_script(&dir, &json!({"commands": [{"command": "font.add", "params": params}]}).to_string());

    let child = |argv: &[&str]| {
        let out = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "tests::run_result_warnings_use_stderr_without_print", "--nocapture"])
            .env(CHILD_ARGS, json!(argv).to_string())
            .env(STORE, &store)
            .output()
            .unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        (String::from_utf8(out.stdout).unwrap(), String::from_utf8(out.stderr).unwrap())
    };
    let (header, quiet_stderr) = child(&["run", "--cmd", "caret.docEnd"]);
    assert!(quiet_stderr.is_empty(), "{quiet_stderr}");
    for argv in [["run", "--cmd", &spec], ["run", "--script", &script]] {
        let (stdout, stderr) = child(&argv);
        assert_eq!(stdout, header);
        assert!(stderr.starts_with(&format!("wordcraft-cli: warning: {WARNING}")), "{stderr}");
        assert_eq!(stderr.lines().count(), 1, "{stderr}");

        let (stdout, stderr) = child(&[argv[0], argv[1], argv[2], "--print"]);
        assert!(stderr.is_empty(), "{stderr}");
        let result = stdout.strip_prefix(&header).unwrap().strip_prefix("font.add: ").unwrap();
        let result: Value = serde_json::from_str(result).unwrap();
        let warning = result["warning"].as_str().unwrap();
        assert!(warning.starts_with(WARNING), "{result}");
    }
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

/// The fixture bytes: a synthetic `.docx`; `dirty` selects a tracked
/// change carrying an author name (one finding) versus plain text (clean).
fn audit_fixture_bytes(dirty: bool) -> Vec<u8> {
    use std::io::Write as _;
    let w = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
    let rels = "http://schemas.openxmlformats.org/package/2006/relationships";
    let body = if dirty {
        r#"<w:p><w:ins w:id="1" w:author="Quill Ramsey"><w:r><w:t>x</w:t></w:r></w:ins></w:p>"#
    } else {
        r#"<w:p><w:r><w:t>Just text.</w:t></w:r></w:p>"#
    };
    let entries: &[(&str, String)] = &[
        ("[Content_Types].xml", r#"<?xml version="1.0"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"/>"#.to_string()),
        (
            "_rels/.rels",
            format!(
                r#"<?xml version="1.0"?><Relationships xmlns="{rels}"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/></Relationships>"#
            ),
        ),
        ("word/document.xml", format!(r#"<?xml version="1.0"?><w:document xmlns:w="{w}"><w:body>{body}</w:body></w:document>"#)),
        ("word/_rels/document.xml.rels", format!(r#"<?xml version="1.0"?><Relationships xmlns="{rels}"/>"#)),
    ];
    let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for (name, data) in entries {
        writer.start_file(*name, zip::write::SimpleFileOptions::default()).unwrap();
        writer.write_all(data.as_bytes()).unwrap();
    }
    writer.finish().unwrap().into_inner()
}

/// A synthetic `.docx` on disk for `audit` tests.
fn audit_fixture(dirty: bool) -> std::path::PathBuf {
    let path = std::env::temp_dir().join(format!("wordcraft-audit-test-{}-{}.docx", std::process::id(), if dirty { "dirty" } else { "clean" }));
    std::fs::write(&path, audit_fixture_bytes(dirty)).unwrap();
    path
}

#[test]
fn audit_reports_findings_clean_and_missing_files() {
    // Missing file: the audit cannot run (exit 2), not "a finding".
    let err = run(&args(&["audit", "/definitely/not/a/file.docx"])).unwrap_err();
    assert!(matches!(&err, Failure::AuditError(e) if e.contains("cannot read")), "{err:?}");
    // Unknown options are usage errors: the audit could not run (exit 2),
    // never "findings present" (exit 1).
    let err = run(&args(&["audit", "f.docx", "--bogus"])).unwrap_err();
    assert!(matches!(&err, Failure::AuditError(e) if e.contains("unknown option")), "{err:?}");

    let dirty = audit_fixture(true);
    let clean = audit_fixture(false);
    // Findings present: exit 1.
    let err = run(&args(&["audit", dirty.to_str().unwrap()])).unwrap_err();
    assert!(matches!(&err, Failure::Findings(1)), "{err:?}");
    // Clean file: exit 0.
    assert!(run(&args(&["audit", clean.to_str().unwrap()])).is_ok());
    let _ = std::fs::remove_file(dirty);
    let _ = std::fs::remove_file(clean);
}

#[cfg(unix)]
#[test]
fn audit_opens_non_utf8_paths_by_their_real_name() {
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;
    // A dirty fixture at a Latin-1 path: the lossy text argument would
    // point nowhere, so reaching the findings proves the preserved OS
    // path is used (#1440).
    let raw_name = OsString::from_vec(b"caf\xe9-audit.docx".to_vec());
    let path = std::env::temp_dir().join(&raw_name);
    std::fs::write(&path, audit_fixture_bytes(true)).unwrap();
    let raw: Vec<OsString> = vec!["audit".into(), path.as_os_str().to_os_string()];
    let err = run(&raw).unwrap_err();
    assert!(matches!(&err, Failure::Findings(1)), "{err:?}");
    let _ = std::fs::remove_file(&path);
}

/// Finding 3: a surplus operand is a usage error (exit 3) rejected in the operand check, before any
/// file is validated, so a valid first path can no longer make `validate a.docx b.docx` print PASS.
/// The two paths are DIFFERENT files and validating either one would return `Ok`; the code path
/// returns `Status(3)` from the `paths.len() != 1` check before `validate_path` runs, so no file was
/// validated to produce it. (A `Status(3)` on its own does not prove that — `validate` also returns
/// it for an I/O error after a single valid operand reaches the validator — which is why the
/// operand check, not the status, is what establishes the rejection happened first.)
#[test]
fn validate_rejects_missing_or_surplus_operands_without_validating() {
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
    assert_eq!(
        run(&args(&["validate", &first, &second])),
        Err(Failure::Status(3)),
        "two different paths are a usage error; validating either would return Ok, so it validated neither"
    );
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
    let hidden = "a\u{ad}b\u{180e}c\u{200b}d\u{200d}e\u{2060}f\u{2064}g\u{206a}h\u{feff}i\u{e0041}j\u{e007f}k\u{85}l\u{202e}m";
    let shown = escape_peer(hidden);
    assert!(!shown.chars().any(is_unsafe_char), "{shown}");
    assert!(shown.contains("\\u{e0041}") && shown.contains("\\u{ad}") && shown.contains("\\u{180e}") && shown.contains("\\u{206a}"), "{shown}");
    // Errors keep a Windows path readable.
    assert_eq!(escape_text("C:\\dir\\a.docx", false), "C:\\dir\\a.docx");
    // Output confirmations distinguish literal `\n` from newlines on Unix while preserving Windows separators.
    #[cfg(not(windows))]
    assert_eq!(escape_output_path("evil\\nline.docx"), "evil\\\\nline.docx");
    #[cfg(windows)]
    assert_eq!(escape_output_path("C:\\dir\\a.docx"), "C:\\dir\\a.docx");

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
