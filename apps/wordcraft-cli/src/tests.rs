use super::*;
use crate::launcher_profile_flag;
use std::ffi::{OsStr, OsString};
use std::io::Read;
use std::path::PathBuf;

/// A failed in-process run: the exit code and what stderr said (without its `error: ` prefix).
#[derive(Debug, PartialEq)]
struct Fail {
    code: i32,
    text: String,
}

impl std::fmt::Display for Fail {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.text)
    }
}

/// Run the whole CLI in this process, as the binary does.
fn exec<S: AsRef<OsStr>>(args: &[S]) -> (i32, String, String) {
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let code = crate::run_program(args.iter().map(|a| a.as_ref().to_owned()), &mut out, &mut err);
    (code, String::from_utf8_lossy(&out).into_owned(), String::from_utf8_lossy(&err).into_owned())
}

/// `Ok` for exit 0, else the exit code and message.
fn run<S: AsRef<OsStr>>(args: &[S]) -> std::result::Result<(), Fail> {
    let (code, _, err) = exec(args);
    if code == 0 { Ok(()) } else { Err(Fail { code, text: err.trim_end().strip_prefix("error: ").unwrap_or(err.trim_end()).to_owned() }) }
}

fn args(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| (*value).into()).collect()
}

/// A usage error: exit 2, the message on stderr, nothing on stdout, and no work done.
fn usage(argv: &[&str]) -> String {
    let (code, out, err) = exec(argv);
    assert_eq!((code, out.as_str()), (2, ""), "{argv:?}: {err}");
    err
}

#[test]
fn page_and_scale_are_checked_before_any_file_is_opened() {
    for sub in [vec!["render", "missing.docx", "out.png"], vec!["run", "--template", "sample", "--save", "out.png"]] {
        let with = |extra: &[&str]| usage(&[&sub[..], extra].concat());
        for missing in [&["--page"][..], &["--scale"], &["--page", "--scale", "2"], &["--scale", "--page", "1"]] {
            with(missing);
        }
        assert!(with(&["--page", "banana"]).contains("invalid --page `banana`: not a valid integer"));
        assert!(with(&["--page", "0"]).contains("invalid --page `0`: page numbers start at 1"));
        with(&["--page", "-1"]);
        assert!(with(&["--scale", "banana"]).contains("invalid --scale `banana`: not a number"));
        for bad in ["0", "-2", "NaN", "inf"] {
            assert!(with(&["--scale", bad]).contains(&format!("invalid --scale `{bad}`: scale must be a finite positive number")));
        }
        with(&["--page", "1", "--page", "2"]);
        with(&["--scale", "1", "--scale", "2"]);
    }
}

#[test]
fn unknown_repeated_and_conflicting_options_are_usage_errors_before_file_access() {
    assert!(usage(&["info", "missing.docx", "--passwrod", "x"]).contains("--passwrod"));
    assert!(usage(&["render", "missing.docx", "out.png", "--sclae", "2"]).contains("--sclae"));
    assert!(usage(&["zotero", "refresh", "missing.docx", "--prot", "1"]).contains("--prot"));
    usage(&["convert", "missing.docx", "out.xml", "--format"]);
    usage(&["convert", "missing.docx", "out.xml", "--format", "--markup"]);
    usage(&["convert", "missing.docx", "out.xml", "--format", "flatopc", "--format", "wordml2003"]);
    assert!(usage(&["convert", "missing.docx", "out.xml", "--format", "docx"]).contains("wordml2003"));
    usage(&["convert", "missing.docx"]);
    usage(&["convert", "a.docx", "b.docx", "c.docx"]);
    usage(&["run", "--file", "a.docx", "--template", "blank"]);
    usage(&["info"]);
    usage(&["frobnicate"]);
    assert!(usage(&["convert", "missing.docx", "out.docx", "--strict"]).contains("--strict needs a .pdf or .png output"));
    // A valid single value reaches file access, rather than an option error.
    let (code, _, err) = exec(&["convert", "missing.docx", "out.xml", "--format", "flatopc"]);
    assert_eq!(code, 1);
    assert!(err.starts_with("error: missing.docx:"), "{err}");
}

#[test]
fn cmd_and_script_values_are_checked_by_the_parser() {
    for argv in [
        vec!["run", "--cmd"],
        vec!["run", "--cmd", "--save", "out.docx"],
        vec!["run", "--cmd", "caret.docEnd", "--cmd", "--print"],
        vec!["run", "--cmd", "--bogus"],
        vec!["run", "--script", "--cmd", "caret.docEnd"],
    ] {
        usage(&argv);
    }
    assert!(usage(&["run", "--cmd", "text.insert={nope"]).contains("bad JSON params"));
    assert!(usage(&["run", "--cmd", ""]).contains("empty command id"));
    assert!(usage(&["run", "--cmd", r#"={"text":"Hi"}"#]).contains("empty command id"));
    assert_eq!(run(&args(&["run", "--cmd", "caret.docEnd", "--cmd", "caret.docStart"])), Ok(()));
}

#[test]
fn cmd_and_script_reject_non_object_params_as_usage_error() {
    let dir = std::env::temp_dir().join(format!("wc-cli-cmd-nonobj-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let out = dir.join("out.docx");
    let out_str = out.to_string_lossy().into_owned();

    assert!(
        usage(&["run", "--cmd", r#"file.open="in.docx""#, "--cmd", r#"text.insert={"text":"Hi"}"#, "--save", &out_str])
            .contains("params must be a JSON object")
    );
    assert!(!out.exists(), "must write nothing on non-object --cmd params");

    assert!(usage(&["run", "--cmd", r#"file.new="sample""#, "--save", &out_str]).contains("params must be a JSON object"));
    assert!(!out.exists(), "must write nothing on non-object --cmd params");

    for bad in ["file.open=123", "file.open=[]", "file.open=true", "file.open=null"] {
        assert!(usage(&["run", "--cmd", bad]).contains("params must be a JSON object"), "{bad}");
    }

    let script_err = script::parse(r#"{"commands":[{"command":"file.new","params":"sample"}]}"#, None).unwrap_err();
    assert!(script_err.contains("must be a JSON object"), "{script_err}");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_author_flag_names_the_headless_session() {
    let mut s = Session::new(wordcraft_doc::Document::new());
    assert!(set_author(&mut s, " Claude (copyedit) ").is_ok());
    assert_eq!(s.author, "Claude (copyedit)");
    assert!(set_author(&mut s, "   ").is_err_and(|e| e.starts_with("--author:")));
    assert_eq!(run(&args(&["run", "--author", "Claude", "--cmd", "review.trackChanges={\"value\":true}"])), Ok(()));
    // The flag goes through the same protection check as the command.
    let mut s = Session::new(wordcraft_doc::Document::new());
    s.run("review.restrict", &json!({"mode": "readOnly"})).unwrap();
    let before = s.author.clone();
    assert!(set_author(&mut s, "Claude").is_err());
    assert_eq!(s.author, before);
    assert!(s.run("file.setAuthor", &json!({"name": "Claude"})).is_err());
}

#[test]
fn the_password_comes_from_an_option_or_a_file_and_never_shows_in_an_error() {
    let open = |password: Option<&str>, file: Option<&str>| Password { password: password.map(Into::into), password_file: file.map(PathBuf::from) };
    assert_eq!(password_from(&open(None, None)), Ok(None));
    assert_eq!(password_from(&open(Some("s3cret"), None)), Ok(Some("s3cret".into())));
    // `--password` wins over the file.
    assert_eq!(password_from(&open(Some("a"), Some("/nonexistent"))), Ok(Some("a".into())));
    let path = std::env::temp_dir().join(format!("wordcraft-cli-password-test-{}.txt", std::process::id()));
    std::fs::write(&path, "s3cret\r\n").unwrap();
    let got = password_from(&open(None, path.to_str()));
    std::fs::remove_file(&path).ok();
    assert_eq!(got, Ok(Some("s3cret".into())), "only the trailing newline is lost");
    let err = password_from(&open(None, Some("/nonexistent/secret.txt"))).unwrap_err().to_string();
    assert!(err.contains("--password-file"), "{err}");
}

/// `--help` documents `WORDCRAFT_PASSWORD`. Precedence (a password file beats the variable, a blank one is unset) and the
/// hidden value need the environment, so `tests/it/password_env.rs` checks them through the binary.
#[test]
fn the_password_variable_is_documented_in_help() {
    let parse = |argv: &[&str]| crate::args::parse(&argv.iter().map(OsString::from).collect::<Vec<_>>());
    let help = parse(&["info", "--help"]).unwrap_err().render().to_string();
    assert!(help.contains("WORDCRAFT_PASSWORD"), "{help}");
    let Err(e) = parse(&["info", "--password"]) else { panic!("a missing value must not parse") };
    assert_eq!(e.exit_code(), 2);
    let top = parse(&["--help"]).unwrap_err().render().to_string();
    assert!(top.contains("WORDCRAFT_PASSWORD") && top.contains("WORDCRAFT_REGION") && top.contains("Exit status"), "{top}");
}

#[test]
fn mcp_needs_both_roots_and_refuses_connect() {
    let scratch = Scratch::new("entry");
    let base = scratch.0.clone();
    std::fs::create_dir_all(base.join("in")).unwrap();
    std::fs::create_dir_all(base.join("out")).unwrap();
    let read = format!("--automation-read-root={}", base.join("in").display());
    let write = format!("--automation-write-root={}", base.join("out").display());
    for given in [vec![], vec![read.clone()], vec![write.clone()], vec!["--author".to_string(), "Claude".to_string()]] {
        let line = [vec!["mcp".to_string()], given].concat();
        let err = usage(&line.iter().map(String::as_str).collect::<Vec<_>>());
        assert!(err.contains("--automation-read-root") || err.contains("--automation-write-root"), "{line:?}: {err}");
    }
    let missing = usage(&["mcp", "--automation-read-root", "a", "--automation-read-root=b", "--automation-write-root", "c"]);
    assert!(missing.contains("--automation-read-root"), "{missing}");
    usage(&["mcp", "--automation-read-root=", "--automation-write-root=x"]);
    // A folder that does not exist is an error, not a server that quietly runs unconfined.
    let (code, _, err) = exec(&["mcp", "--automation-read-root", "/definitely/not/a/folder", "--automation-write-root", "/definitely/not/a/folder"]);
    assert_eq!(code, 1);
    assert!(err.starts_with("error: mcp: cannot open the automation read root"), "{err}");
    // `--connect` is deprecated and ignored: it says so, then the roots are still required. The roots-and-connect case
    // would serve stdin here, so the integration tests (`tests/it/mcp_roots.rs`) start it with both roots.
    for line in [
        args(&["mcp", "--connect", "127.0.0.1:9"]),
        args(&["mcp", "--connect=", "--author", "Claude"]),
        args(&["mcp", "--connect", "--author", "Claude"]),
    ] {
        let (code, _, err) = exec(&line);
        assert_eq!(code, 2, "{line:?}: {err}");
        assert!(err.contains("--connect is deprecated") && err.contains("--automation-read-root"), "{line:?}: {err}");
    }
}

/// `mcp`'s plan never runs anything unconfined (shared rule 18): without the suite's AI-MCP flag it needs both roots, and
/// goes to the window only while the person lets agents in (File › Options › Agents) and the roots are its agent folders
/// (RFC-0015 §6). With the flag the live client runs without roots only while the launcher's switch lets agents into the
/// window, which confines them to its agent folders.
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
    // No flag: both roots always (shared rule 18), also with agents let in, or a refusal that says how to work in the window.
    for (switch, same) in [(false, false), (false, true), (true, false), (true, true)] {
        for partial in [None, root(true, false), root(false, true)] {
            assert_eq!(mcp_plan(partial, false, false, switch, same).unwrap_err(), MCP_NEEDS_ROOTS_OR_CONSENT);
        }
    }
    // No flag: the window only while agents are let in and the roots are its agent folders (RFC-0015 §6); otherwise
    // headless in the roots, as before.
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

#[test]
fn every_file_opening_subcommand_reaches_the_open_with_a_non_unicode_name_but_not_an_output() {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStringExt;
        let latin1 = || OsString::from_vec(b"/definitely/not/caf\xe9.docx".to_vec());
        for argv in [
            vec![OsString::from("convert"), latin1(), "out.pdf".into()],
            vec!["info".into(), latin1()],
            vec!["text".into(), latin1()],
            vec!["inspect".into(), latin1()],
            vec!["render".into(), latin1(), "out.png".into()],
            vec!["run".into(), "--file".into(), latin1()],
            vec!["zotero".into(), "refresh".into(), latin1()],
        ] {
            let (code, _, err) = exec(&argv);
            assert_eq!(code, 1, "{argv:?}: {err}");
            assert!(err.contains("No such file"), "{argv:?}: {err}");
        }
        // An output the engine takes as text must be Unicode: a failure, and nothing opened.
        let out = OsString::from_vec(b"caf\xe9.png".to_vec());
        let (code, _, err) = exec(&["render".into(), OsString::from("in.docx"), out]);
        assert_eq!(code, 1);
        assert!(err.contains("not valid Unicode"), "{err}");
        // Elsewhere clap refuses it as usage.
        assert_eq!(exec(&["run".into(), OsString::from("--template"), OsString::from_vec(b"caf\xe9".to_vec())]).0, 2);
    }
}

/// `validate`: PASS is 0; FAIL, INCOMPLETE and a file that can't be read are 1 (RFC-0018 rule 1.2); usage is 2.
#[test]
fn validate_exits_0_for_pass_1_for_anything_else_and_2_for_usage() {
    let dir = script_dir("validate-exit");
    let good = dir.join("good.docx");
    run(&args(&["run", "--template", "sample", "--save", &good.to_string_lossy()])).unwrap();
    let good = good.to_string_lossy().into_owned();
    let (code, out, _) = exec(&["validate", &good]);
    assert_eq!((code, out.lines().next()), (0, Some("PASS")));
    let (code, out, _) = exec(&["validate", "--json", &good]);
    assert_eq!(code, 0);
    assert!(out.contains("\"verdict\""), "{out}");
    let broken = dir.join("broken.docx");
    std::fs::write(&broken, b"not a zip").unwrap();
    let (code, out, _) = exec(&["validate".to_string(), broken.to_string_lossy().into_owned()]);
    assert_eq!(code, 1, "{out}");
    assert!(out.starts_with("FAIL") || out.starts_with("INCOMPLETE"), "{out}");
    let (code, _, err) = exec(&["validate", "/definitely/not/there.docx"]);
    assert_eq!(code, 1);
    assert!(err.starts_with("error: /definitely/not/there.docx:"), "{err}");
    usage(&["validate"]);
    let (code, out, err) = exec(&["validate", &good, &good]);
    assert_eq!((code, err.as_str()), (0, ""), "{out}");
    assert!(out.contains("2 files: 2 passed, 0 failed, 0 incomplete, 0 errors"), "{out}");
    usage(&["validate", &good, "--bogus"]);
    usage(&["validate", "--jobs", "0", &good]);
    usage(&["validate", "--jobs", "-2", &good]);
    usage(&["validate", "--jobs", "abc", &good]);
    usage(&["validate", "--jobs"]);
    usage(&["validate", "--jobs", "--quiet", &good]);
    usage(&["validate", "--jobs", "1", "--jobs", "2", &good]);
    usage(&["validate", "--quiet", "--quiet", &good]);
    usage(&["validate", "--json", "--json", &good]);
}

#[test]
fn help_and_version_go_to_stdout_with_exit_0() {
    for argv in [vec!["--version"], vec!["-V"], vec!["--help"], vec!["-h"], vec!["help"], vec!["convert", "--help"], vec!["help", "validate"]] {
        let (code, out, err) = exec(&argv);
        assert_eq!((code, err.as_str()), (0, ""), "{argv:?}");
        assert!(out.contains("wordcraft-cli"), "{argv:?}: {out}");
    }
    let (_, out, _) = exec(&["--version"]);
    assert_eq!(out.trim(), format!("wordcraft-cli {}", env!("CARGO_PKG_VERSION")));
    // The version is not a subcommand; with no arguments the help is shown as an error, exit 2.
    usage(&["version"]);
    assert_eq!(exec::<&str>(&[]).0, 2);
    // Every subcommand's help ends with the exit status.
    for sub in crate::command().get_subcommands().map(|c| c.get_name().to_owned()).filter(|n| n != "help") {
        let (code, out, _) = exec(&[sub.as_str(), "--help"]);
        assert_eq!(code, 0, "{sub}");
        assert!(out.contains("Exit status"), "{sub}: {out}");
    }
}

#[test]
fn the_launcher_bootstrap_exits_2_before_anything_runs() {
    let err = usage(&["--launch-profile=nightly-v1", "info", "x.docx"]);
    assert!(err.starts_with("error: --launch-profile and --profile-root"), "{err}");
}

#[test]
fn a_closed_stdout_ends_quietly_and_other_write_errors_fail() {
    struct Closed(std::io::ErrorKind);
    impl Write for Closed {
        fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
            Err(self.0.into())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Err(self.0.into())
        }
    }
    let mut err = Vec::new();
    assert_eq!(crate::run(["commands"], &mut Closed(std::io::ErrorKind::BrokenPipe), &mut err), 0);
    assert!(err.is_empty());
    assert_eq!(crate::run(["commands"], &mut Closed(std::io::ErrorKind::PermissionDenied), &mut err), 1);
    assert!(String::from_utf8_lossy(&err).starts_with("error: "));
    // Help and the version are the output: when they can't be written, that is a failure. A usage error keeps 2.
    let mut err = Vec::new();
    assert_eq!(crate::run(["--version"], &mut Closed(std::io::ErrorKind::PermissionDenied), &mut err), 1);
    assert_eq!(crate::run(["--version"], &mut Closed(std::io::ErrorKind::BrokenPipe), &mut err), 0);
    assert_eq!(crate::run(["frobnicate"], &mut Vec::new(), &mut Closed(std::io::ErrorKind::PermissionDenied)), 2);
}

/// Help and the version are flushed before the exit status is given: a buffered writer that accepts the text and then
/// fails to flush it is a failure, not a success.
#[test]
fn help_and_version_that_fail_to_flush_are_failures() {
    struct FlushFails(std::io::ErrorKind);
    impl Write for FlushFails {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Err(self.0.into())
        }
    }
    let mut err = Vec::new();
    assert_eq!(crate::run(["--version"], &mut FlushFails(std::io::ErrorKind::PermissionDenied), &mut err), 1);
    assert_eq!(crate::run(["--version"], &mut FlushFails(std::io::ErrorKind::BrokenPipe), &mut err), 0);
    assert_eq!(crate::run(["frobnicate"], &mut FlushFails(std::io::ErrorKind::PermissionDenied), &mut err), 2);
}

/// A password typed on the command line that isn't valid Unicode is a usage error, before the document is opened.
#[cfg(unix)]
#[test]
fn a_non_unicode_command_line_password_is_a_usage_error() {
    use std::os::unix::ffi::OsStrExt;
    let password = OsStr::from_bytes(b"pass\xff");
    let (code, out, err) = exec(&[OsStr::new("info"), OsStr::new("/nonexistent/doc.docx"), OsStr::new("--password"), password]);
    assert_eq!((code, out.as_str()), (2, ""), "{err}");
    assert!(err.starts_with("error: --password"), "{err}");
    // The value's bytes never reach the diagnostic (it would print as U+FFFD here).
    assert!(!err.contains('\u{fffd}'), "the password reached the diagnostic: {err}");
}

/// `--format` names a kind of .xml file: any other output is a usage error, before the input is opened (the input here
/// does not exist, which would otherwise be a file error).
#[test]
fn convert_format_needs_an_xml_output() {
    for output in ["out.pdf", "out.png", "out.docx"] {
        let err = usage(&["convert", "/nonexistent/doc.docx", output, "--format", "flatopc"]);
        assert!(err.contains("--format needs an .xml output"), "{output}: {err}");
    }
}

/// The library entry point leaves MCP to its own process: an MCP server confines the whole process for good, so a host
/// that calls `run` gets a usage error instead, and nothing is confined.
#[test]
fn the_embedded_entry_point_refuses_mcp() {
    let scratch = Scratch::new("embedded-mcp");
    let root = scratch.0.to_string_lossy().into_owned();
    let mut err = Vec::new();
    let code = crate::run(
        ["mcp", "--headless", "--automation-read-root", root.as_str(), "--automation-write-root", root.as_str()],
        &mut Vec::new(),
        &mut err,
    );
    assert_eq!(code, 2, "{}", String::from_utf8_lossy(&err));
    assert!(String::from_utf8_lossy(&err).contains("mcp runs only as wordcraft-cli's own process"));
}

/// A reader that hangs up on the first result still gets the saves: no later confirmation reaches the writer (which would
/// fail here) and every output is written.
#[test]
fn run_print_saves_everything_after_stdout_closes_and_keeps_the_status() {
    struct BrokenThenDenied(usize);
    impl Write for BrokenThenDenied {
        fn write(&mut self, _bytes: &[u8]) -> std::io::Result<usize> {
            self.0 += 1;
            if self.0 == 1 { Err(std::io::ErrorKind::BrokenPipe.into()) } else { Err(std::io::ErrorKind::PermissionDenied.into()) }
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let dir = script_dir("print-closed-saves");
    let input = dir.join("in.docx");
    run(&args(&["run", "--template", "sample", "--save", &input.to_string_lossy()])).unwrap();
    let (first, second) = (dir.join("first.docx"), dir.join("second.docx"));
    let mut err = Vec::new();
    let argv = args(&[
        "run",
        "--file",
        &input.to_string_lossy(),
        "--print",
        "--cmd",
        "caret.docEnd",
        "--save",
        &first.to_string_lossy(),
        "--save",
        &second.to_string_lossy(),
    ]);
    let code = crate::run(argv, &mut BrokenThenDenied(0), &mut err);
    assert_eq!(code, 0, "{}", String::from_utf8_lossy(&err));
    assert!(first.is_file() && second.is_file(), "a save was skipped");
}

#[test]
fn convert_strict_and_render_strict_refusals_exit_1() {
    // A document whose text can't be drawn is a refusal: exit 1 with the report on stderr and no file.
    let dir = script_dir("strict-exit");
    let out = dir.join("out.pdf");
    let (code, _, err) = exec(&["convert", "/definitely/not/there.docx", &out.to_string_lossy(), "--strict"]);
    assert_eq!(code, 1, "{err}");
    assert!(!out.exists());
}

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
    // After the `--` terminator the flag names a file, which the run then fails to open rather than refusing.
    for argv in [&["--version"][..], &["proof.check", "--launch-profiles"][..], &["--profile-roots"][..], &["text", "--", "--profile-root"][..]] {
        let argv: Vec<std::ffi::OsString> = argv.iter().map(std::ffi::OsString::from).collect();
        assert!(!launcher_profile_flag(&argv), "{argv:?}");
    }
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
fn text_keeps_bullet_and_number_labels() {
    let doc = wordcraft_engine::io::open_bytes("lists.md", b"- alpha\n- beta\n\n1. first\n2. second\n").unwrap();
    assert_eq!(listed_text(&doc).unwrap(), "\u{2022}\talpha\n\u{2022}\tbeta\n1.\tfirst\n2.\tsecond");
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

/// `mcp --author` without a name is a usage error, also when another option follows it.
#[test]
fn mcp_author_needs_a_name() {
    for argv in [&["mcp", "--author"][..], &["mcp", "--author", "--headless"][..], &["mcp", "--headless", "--author"][..]] {
        usage(argv);
    }
}

/// `run --save` takes each path in turn: one save still works, and several are written in order after the script's.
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

/// An ODT with two radio choices in one group, as a file `run --file` can open.
fn odt_with_radios(path: &Path) {
    let content = r#"<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0"
        xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0" xmlns:form="urn:oasis:names:tc:opendocument:xmlns:form:1.0"
        xmlns:draw="urn:oasis:names:tc:opendocument:xmlns:drawing:1.0" office:version="1.3"><office:body><office:text>
        <office:forms><form:form form:name="A">
        <form:radio form:id="North" form:name="Direction" form:label="North" form:selected="true" form:current-selected="false"/>
        <form:radio form:id="South" form:name="Direction" form:label="South" form:selected="false" form:current-selected="true"/>
        </form:form></office:forms>
        <text:p><draw:control text:anchor-type="as-char" draw:control="North"/></text:p>
        <text:p><draw:control text:anchor-type="as-char" draw:control="South"/></text:p>
        </office:text></office:body></office:document-content>"#;
    let mut zip = craft_zip::Writer::new();
    zip.add("mimetype", b"application/vnd.oasis.opendocument.text", craft_zip::Compression::Stored).unwrap();
    zip.add("content.xml", content.as_bytes(), craft_zip::Compression::Stored).unwrap();
    std::fs::write(path, zip.finish().unwrap()).unwrap();
}

/// `run --save` to a Word file refuses ODT radio groups in words of the command line, writing nothing, and
/// `--flatten-radio-controls` writes the locked-label copy.
#[test]
fn run_save_refuses_radio_groups_in_a_word_file_unless_flattened() {
    let dir = script_dir("radio-save");
    let input = dir.join("in.odt");
    odt_with_radios(&input);
    let (input_path, docx, odt) = (input.to_string_lossy(), dir.join("out.docx"), dir.join("out.odt"));
    let (docx_path, odt_path) = (docx.to_string_lossy(), odt.to_string_lossy());

    let e = run(&args(&["run", "--file", &input_path, "--save", &odt_path, "--save", &docx_path])).unwrap_err();
    assert_eq!(e.code, 1);
    assert!(e.text.contains("--flatten-radio-controls") && !e.text.contains("WriteOptions"), "{e}");
    assert!(!docx.exists() && !odt.exists(), "a refusal writes nothing");

    // RTF cannot keep them either (#11444): refused before the ODT ahead of it is written.
    let rtf = dir.join("out.rtf");
    let e = run(&args(&["run", "--file", &input_path, "--save", &odt_path, "--save", &rtf.to_string_lossy()])).unwrap_err();
    assert!(e.text.contains(".rtf file cannot keep editable radio groups"), "{e}");
    assert!(!rtf.exists() && !odt.exists(), "a refusal writes nothing");

    run(&args(&["run", "--file", &input_path, "--flatten-radio-controls", "--save", &odt_path, "--save", &docx_path])).unwrap();
    assert!(docx.is_file() && odt.is_file());
}

/// A `--save` with no path, or one that is empty, is a usage error before any output is written.
#[test]
fn run_rejects_a_missing_or_empty_save_path_before_writing() {
    let dir = script_dir("missing-save");
    let first = dir.join("first.docx");
    let first_path = first.to_string_lossy();
    for tail in [vec!["--save"], vec!["--save", "--print"], vec!["--save", ""]] {
        let mut argv: Vec<&str> = vec!["run", "--save", &first_path];
        argv.extend(tail);
        usage(&argv);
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

/// #9695: a saved .txt holds page and column breaks as control characters; `text` prints them as line ends.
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
fn a_png_page_past_the_end_writes_no_output() {
    // #8497: a .docx listed before a .png is not written when --page names no page.
    let dir = script_dir("page-past-end");
    let (docx, png) = (dir.join("o.docx"), dir.join("o.png"));
    let (docx_path, png_path) = (docx.to_string_lossy(), png.to_string_lossy());
    let e = run(&args(&["run", "--template", "blank", "--save", &docx_path, "--save", &png_path, "--page", "99"])).unwrap_err().to_string();
    assert!(e.contains("no page 99"), "{e}");
    assert!(!docx.exists() && !png.exists());
    let script = write_script(&dir, r#"{"commands":["caret.docEnd"],"save":["a.docx","a.png"]}"#);
    let e = run(&args(&["run", "--script", &script, "--page", "99"])).unwrap_err().to_string();
    assert!(e.contains("no page 99"), "{e}");
    assert!(!dir.join("a.docx").exists() && !dir.join("a.png").exists());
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
fn run_template_rejects_unknown_names_without_writing() {
    let dir = script_dir("bad-template");
    let out = dir.join("out.docx");
    let out_str = out.to_string_lossy().into_owned();
    for bad in ["sampl", "Sample", ""] {
        let err = usage(&["run", "--template", bad, "--save", &out_str]);
        assert!(err.contains("unknown template"), "{bad:?}: {err}");
        assert!(!out.exists(), "{bad:?} should not write {out_str}");
    }

    let script = write_script(&dir, r#"{"template":"sampl","commands":["caret.docEnd"]}"#);
    let (code, _, err) = exec(&["run", "--script", &script, "--save", &out_str]);
    assert_eq!(code, 2, "{err}");
    assert!(err.contains("unknown template `sampl`"), "{err}");
    assert!(!out.exists());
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
    // Output confirmations keep a literal `\n` apart from a newline on Unix, and keep Windows separators.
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

/// #11602: the system's decimal mark applies only when no locale variable names the numbers'
/// locale; a headless session then reports and writes the same mark as the window.
#[test]
fn headless_region_takes_the_system_mark_only_from_the_platform() {
    let vars = |pairs: &'static [(&'static str, &'static str)]| move |n: &str| pairs.iter().find(|(k, _)| *k == n).map(|(_, v)| v.to_string());
    let us = || Some("en-US".to_string());
    // No locale variable: the platform's locale with its customised mark.
    let r = region_from(vars(&[]), us, || Some(','));
    assert_eq!((r.territory.as_str(), r.decimal()), ("US", ','));
    // A locale variable names the numbers' locale: the system mark is not asked for.
    for named in [&[("LANG", "en_US.UTF-8")][..], &[("LC_NUMERIC", "en_US.UTF-8")], &[("LC_ALL", "en_US.UTF-8")], &[("WORDCRAFT_REGION", "en-US")]] {
        let r = region_from(vars(named), us, || panic!("the platform isn't asked when {named:?} is set"));
        assert_eq!((r.decimal_mark, r.decimal()), (None, '.'), "{named:?}");
    }
    // `C` names no locale, so the platform (and its mark) decides; C numerics give a point.
    let r = region_from(vars(&[("LC_ALL", "C")]), || Some("de-DE".to_string()), || Some('.'));
    assert_eq!((r.territory.as_str(), r.decimal()), ("DE", '.'));
    // A locale variable that only sets paper still lets the platform decide the numbers.
    let r = region_from(vars(&[("LC_PAPER", "de_DE.UTF-8")]), us, || Some(','));
    assert_eq!((r.decimal(), r.uses_letter()), (',', false));

    // Headless `file.options` reports the same mark and lengths as the window would.
    let mut s = Session::new(wordcraft_doc::Document::new());
    s.system_region = region_from(vars(&[]), us, || Some(','));
    let o = s.run("file.options", &serde_json::json!({"units": "centimeters"})).unwrap();
    assert_eq!(o["region"]["decimal"], ",");
    assert_eq!(s.format_length(72.0), "2,54 cm");
}

struct BatchScratch(PathBuf);

impl BatchScratch {
    fn new(tag: &str) -> Self {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        loop {
            let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!("wc-cli-unit-vbatch-{tag}-{}-{n}", std::process::id()));
            match std::fs::create_dir(&dir) {
                Ok(()) => return Self(dir),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(e) => panic!("scratch dir {}: {e}", dir.display()),
            }
        }
    }

    #[cfg(unix)]
    fn new_compact(
        root_candidates: &[&'static str],
        child_candidates: &[&'static str],
    ) -> (Self, overlong_fixture::DeepDirCleanup, &'static str, Option<&'static str>) {
        let (dir, cleanup, root_name, child_name) =
            overlong_fixture::create_compact_scratch(&std::env::temp_dir(), root_candidates, true, child_candidates);
        (Self(dir), cleanup, root_name, child_name)
    }
}

impl Drop for BatchScratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Non-Unicode paths survive `validate --jobs N` and multiple-operand batch invocations.
#[cfg(unix)]
#[test]
fn validate_preserves_non_unicode_paths_with_batch_options() {
    use std::os::unix::ffi::OsStringExt;
    let first = OsString::from_vec(b"wordcraft-nonexistent-a\xe9.docx".to_vec());
    let second = OsString::from_vec(b"wordcraft-nonexistent-b\xe9.docx".to_vec());
    let raw = vec![OsString::from("validate"), OsString::from("--jobs"), OsString::from("2"), first.clone(), second.clone()];
    let cli = args::parse(&raw).unwrap();
    let Command::Validate(v) = cli.command else { panic!("expected validate command") };
    assert_eq!(v.jobs, Some(2));
    assert_eq!(v.files, vec![PathBuf::from(&first), PathBuf::from(&second)]);
}

/// Default batch concurrency is bounded by the concurrency heuristic (`min(cores, 4)`),
/// derived from the validator's two raw byte limits, not by core count alone.
#[test]
fn default_jobs_is_bounded_by_memory_arithmetic() {
    use crate::validate_batch::{VALIDATE_DEFAULT_MEMORY_MIB, VALIDATE_MAX_DEFAULT_JOBS, VALIDATE_PER_FILE_BUDGET_MIB, default_jobs_for};
    assert_eq!(default_jobs_for(0), 1);
    assert_eq!(default_jobs_for(1), 1);
    assert_eq!(default_jobs_for(2), 2);
    assert_eq!(default_jobs_for(4), VALIDATE_MAX_DEFAULT_JOBS);
    assert_eq!(default_jobs_for(16), VALIDATE_MAX_DEFAULT_JOBS);
    assert_eq!(default_jobs_for(64), VALIDATE_MAX_DEFAULT_JOBS);
    const { assert!(VALIDATE_MAX_DEFAULT_JOBS * VALIDATE_PER_FILE_BUDGET_MIB <= VALIDATE_DEFAULT_MEMORY_MIB) };
}

/// `--jobs` rejects zero, negative, non-numeric, missing, and duplicate values as usage errors (2)
/// before any file is opened.
#[test]
fn jobs_flag_validates_bounds_and_duplicates() {
    let parse_jobs = |argv: &[&str]| -> std::result::Result<Option<usize>, clap::Error> {
        let mut raw: Vec<OsString> = vec![OsString::from("validate")];
        raw.extend(argv.iter().map(OsString::from));
        let cli = args::parse(&raw)?;
        let Command::Validate(v) = cli.command else { panic!("expected validate") };
        Ok(v.jobs)
    };
    assert_eq!(parse_jobs(&["a.docx"]).unwrap(), None);
    assert_eq!(parse_jobs(&["--jobs", "3", "a.docx"]).unwrap(), Some(3));
    for bad in [
        &["--jobs", "0", "missing.docx"][..],
        &["--jobs", "-2", "missing.docx"],
        &["--jobs", "abc", "missing.docx"],
        &["--jobs"],
        &["--jobs", "--quiet", "missing.docx"],
        &["--jobs", "1", "--jobs", "2", "missing.docx"],
    ] {
        let mut full = vec!["validate"];
        full.extend_from_slice(bad);
        usage(&full);
    }
}

/// Omitting `--jobs` applies the four-worker default cap, whereas an explicit `--jobs N` overrides
/// that cap and is still bounded by the number of collected files.
#[test]
fn explicit_jobs_overrides_default_cap_and_remains_bounded_by_file_count() {
    use crate::validate_batch::{BatchConfig, VALIDATE_MAX_DEFAULT_JOBS, resolve_batch_jobs, run_batch_to};
    let default_jobs = resolve_batch_jobs(None, || 16);
    assert_eq!(default_jobs, VALIDATE_MAX_DEFAULT_JOBS);

    let override_jobs = resolve_batch_jobs(Some(8), || 2);
    assert_eq!(override_jobs, 8);
    assert!(override_jobs > VALIDATE_MAX_DEFAULT_JOBS);

    // Pin actual worker spawning against 6 collected files:
    // - default (4 workers): spawns index 3 (4th worker), does not spawn index 4 (5th worker).
    // - explicit --jobs 8: spawns past the 4-worker default cap up to index 5 (6th worker), and
    //   stops at the 6-file bound without spawning index 6 (7th worker).
    let scratch = BatchScratch::new("jobs-contract");
    let file = scratch.0.join("one.docx");
    std::fs::write(&file, b"x").unwrap();
    let operands = vec![file; 6];

    let cfg = |jobs, spawn_error_at| BatchConfig { jobs, quiet: false, json: false, use_cache: false, spawn_error_at };
    let mut out = Vec::new();
    assert!(matches!(run_batch_to(&operands, cfg(default_jobs, Some(VALIDATE_MAX_DEFAULT_JOBS - 1)), &mut out), Err(CliError::Failed(_))));
    assert!(out.is_empty());

    out.clear();
    assert_eq!(run_batch_to(&operands, cfg(default_jobs, Some(VALIDATE_MAX_DEFAULT_JOBS)), &mut out), Ok(1));
    assert!(!out.is_empty());

    out.clear();
    assert!(matches!(run_batch_to(&operands, cfg(override_jobs, Some(5)), &mut out), Err(CliError::Failed(_))));
    assert!(out.is_empty());

    out.clear();
    assert_eq!(run_batch_to(&operands, cfg(override_jobs, Some(6)), &mut out), Ok(1));
    assert!(!out.is_empty());
}

/// Batch operands: directories expand recursively for `*.docx` (case-insensitive), regular files
/// stay as-is, missing operands become per-file error outcomes, and the work list is sorted.
#[test]
fn collect_batch_files_expands_directories() {
    use crate::validate_batch::collect_batch_files;
    let scratch = BatchScratch::new("collect");
    let root = scratch.0.clone();
    let dir = root.join("scan");
    std::fs::create_dir_all(dir.join("sub")).unwrap();
    std::fs::write(dir.join("b.docx"), b"x").unwrap();
    std::fs::write(dir.join("a.txt"), b"x").unwrap();
    std::fs::write(dir.join("sub").join("c.DOCX"), b"x").unwrap();
    let plain = root.join("plain.docx");
    std::fs::write(&plain, b"x").unwrap();
    let (files, errors) = collect_batch_files(&[dir.clone(), plain, dir.join("missing.docx")]);
    let names: Vec<String> = files.iter().map(|f| f.path.file_name().unwrap().to_string_lossy().into_owned()).collect();
    assert_eq!(names, ["plain.docx", "b.docx", "c.DOCX"], "sorted by full path: {files:?}");
    assert_eq!(errors.len(), 1, "missing operand is an error entry, not an abort");
}

/// Directory symlinks are never followed during a batch walk so symlink cycles terminate.
#[cfg(unix)]
#[test]
fn collect_batch_files_ignores_directory_symlink_cycles() {
    use crate::validate_batch::collect_batch_files;
    let scratch = BatchScratch::new("cycle");
    let root = scratch.0.clone();
    std::fs::create_dir_all(root.join("sub")).unwrap();
    std::fs::write(root.join("one.docx"), b"x").unwrap();
    std::fs::write(root.join("sub").join("two.docx"), b"x").unwrap();
    std::os::unix::fs::symlink(&root, root.join("sub").join("loop")).unwrap();
    std::os::unix::fs::symlink(root.join("sub"), root.join("again")).unwrap();
    let (files, errors) = collect_batch_files(&[root]);
    let names: Vec<String> = files.iter().map(|f| f.path.file_name().unwrap().to_string_lossy().into_owned()).collect();
    assert_eq!(names, ["one.docx", "two.docx"], "files: {files:?} errors: {errors:?}");
    assert!(errors.is_empty(), "{errors:?}");
}

/// An unreadable directory in a batch walk becomes an error outcome, never a silent empty subtree.
#[cfg(unix)]
#[test]
fn collect_batch_files_reports_unreadable_directories() {
    use crate::validate_batch::collect_batch_files;
    use std::os::unix::fs::PermissionsExt;
    let scratch = BatchScratch::new("unreadable");
    let root = scratch.0.clone();
    let locked = root.join("locked");
    std::fs::create_dir_all(&locked).unwrap();
    std::fs::write(locked.join("hidden.docx"), b"x").unwrap();
    let original = std::fs::metadata(&locked).unwrap().permissions();
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
    let access_while_locked = std::fs::read_dir(&locked);
    let (_files, errors) = collect_batch_files(std::slice::from_ref(&root));
    std::fs::set_permissions(&locked, original).unwrap();
    if let Err(error) = access_while_locked {
        assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
        assert!(errors.iter().any(|(path, _)| path == &locked), "unreadable dir must yield error: {errors:?}");
    }
}

/// The batch part cache is enabled unless `WORDCRAFT_VALIDATE_PART_CACHE` is `off` or `0`.
#[test]
fn part_cache_switch() {
    use crate::validate_batch::part_cache_enabled;
    assert!(part_cache_enabled(None));
    assert!(part_cache_enabled(Some(OsStr::new("on"))));
    assert!(!part_cache_enabled(Some(OsStr::new("off"))));
    assert!(!part_cache_enabled(Some(OsStr::new("0"))));
}

#[test]
fn batch_worker_spawn_failure_returns_failed_error_without_emitting_summary() {
    use crate::validate_batch::{BatchConfig, run_batch_to};
    let scratch = BatchScratch::new("spawn-failure");
    let file = scratch.0.join("one.docx");
    std::fs::write(&file, b"x").unwrap();
    let operands = vec![file; 8];
    for failed_index in [0, 1] {
        let mut out = Vec::new();
        let cfg = BatchConfig { jobs: 2, quiet: false, json: false, use_cache: false, spawn_error_at: Some(failed_index) };
        let res = run_batch_to(&operands, cfg, &mut out);
        assert!(matches!(res, Err(CliError::Failed(ref m)) if m.contains("could not start a batch validation worker")), "{res:?}");
        assert!(out.is_empty(), "startup failure must not emit successful batch results");
    }
}

/// Under RFC-0018 rule 1.2, batch exit is 0 iff every file PASSes and 1 if any file is FAIL,
/// INCOMPLETE, or an IO error (there is no exit code 3).
#[test]
fn batch_exit_code_follows_rfc0018_contract() {
    use crate::validate_batch::batch_exit_code;
    let pass_report = wordcraft_validate::validate_bytes(&validate_fixture_zip(&[]));
    let fail_report = wordcraft_validate::validate_bytes(b"not a zip");
    let incomplete_zip = {
        let mut w = craft_zip::Writer::new();
        w.add(
            "[Content_Types].xml",
            br#"<?xml version="1.0"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/></Types>"#,
            craft_zip::Compression::Stored,
        )
        .unwrap();
        w.add(
            "_rels/.rels",
            br#"<?xml version="1.0"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://purl.oclc.org/ooxml/officeDocument/relationships/officeDocument" Target="word/document.xml"/></Relationships>"#,
            craft_zip::Compression::Stored,
        )
        .unwrap();
        w.add(
            "word/document.xml",
            br#"<?xml version="1.0"?><w:document xmlns:w="http://purl.oclc.org/ooxml/wordprocessingml/main"><w:body><w:p/></w:body></w:document>"#,
            craft_zip::Compression::Stored,
        )
        .unwrap();
        w.finish().unwrap()
    };
    let incomplete_report = wordcraft_validate::validate_bytes(&incomplete_zip);
    assert_eq!(pass_report.verdict, wordcraft_validate::Verdict::Pass);
    assert_eq!(fail_report.verdict, wordcraft_validate::Verdict::Fail);
    assert_eq!(incomplete_report.verdict, wordcraft_validate::Verdict::Incomplete);

    let pass = (PathBuf::from("a.docx"), Ok(pass_report));
    let fail = (PathBuf::from("b.docx"), Ok(fail_report));
    let incomplete = (PathBuf::from("c.docx"), Ok(incomplete_report));
    let error = (PathBuf::from("d.docx"), Err("gone".to_string()));
    assert_eq!(batch_exit_code(&[]), 0);
    assert_eq!(batch_exit_code(std::slice::from_ref(&pass)), 0);
    assert_eq!(batch_exit_code(&[pass.clone(), error.clone()]), 1);
    assert_eq!(batch_exit_code(&[pass, incomplete.clone()]), 1);
    assert_eq!(batch_exit_code(&[error.clone(), incomplete.clone()]), 1);
    assert_eq!(batch_exit_code(&[incomplete, fail, error]), 1);
}

/// Batch text and JSONL rendering: sorted lines, `--quiet` drops PASS lines in both text and
/// JSONL modes while keeping total counts in the closing summary.
#[test]
fn render_batch_lines_quiet_and_jsonl_summary() {
    use crate::validate_batch::render_batch;
    let pass_report = wordcraft_validate::validate_bytes(&validate_fixture_zip(&[]));
    let fail_report = wordcraft_validate::validate_bytes(&validate_fixture_zip(&[("word/a.bin", b"x"), ("word/b.bin", b"y")]));
    assert_eq!(pass_report.verdict, wordcraft_validate::Verdict::Pass);
    assert_eq!(fail_report.verdict, wordcraft_validate::Verdict::Fail);
    assert_eq!(fail_report.findings.len(), 2);

    let outcomes = vec![
        (PathBuf::from("a.docx"), Ok(pass_report)),
        (PathBuf::from("b.docx"), Ok(fail_report)),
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
    use crate::validate_batch::collect_batch_files;
    let scratch = BatchScratch::new("dir-symlink");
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

    for spelling in [PathBuf::from(format!("{}/", real_dir.display())), real_dir.join(".")] {
        let (files, errors) = collect_batch_files(std::slice::from_ref(&spelling));
        assert_eq!(files.len(), 2, "real directory `{}` must still traverse: {files:?}", spelling.display());
        assert!(errors.is_empty(), "{errors:?}");
    }

    let (files, errors) = collect_batch_files(std::slice::from_ref(&file_link));
    let paths: Vec<PathBuf> = files.into_iter().map(|f| f.path).collect();
    assert_eq!(paths, vec![file_link]);
    assert!(errors.is_empty(), "{errors:?}");
}

/// Directory symlink policy: a final directory symlink operand and directory symlinks discovered
/// during a walk are skipped, while explicitly supplied ancestor components undergo normal OS
/// resolution (`link/nested` and `link/nested/..`).
#[cfg(unix)]
#[test]
fn collect_batch_files_resolves_explicit_ancestor_symlinks_but_skips_walked_and_final_links() {
    use crate::validate_batch::collect_batch_files;
    let scratch = BatchScratch::new("ancestor-symlink");
    let root = scratch.0.clone();
    let nested = root.join("real").join("nested");
    std::fs::create_dir_all(&nested).unwrap();
    std::fs::write(nested.join("one.docx"), b"x").unwrap();
    std::os::unix::fs::symlink(root.join("real"), nested.join("sub-link")).unwrap();
    let link = root.join("link");
    std::os::unix::fs::symlink(root.join("real"), &link).unwrap();

    // Final component is a directory symlink -> skipped.
    let (files, errors) = collect_batch_files(std::slice::from_ref(&link));
    assert!(files.is_empty(), "{files:?}");
    assert!(errors.is_empty(), "{errors:?}");

    // Ancestor component is a directory symlink, final component is a real directory -> walked,
    // while `sub-link` discovered during the walk is still skipped (no loop or duplicate).
    let through_ancestor = link.join("nested");
    let (files, errors) = collect_batch_files(std::slice::from_ref(&through_ancestor));
    let paths: Vec<PathBuf> = files.into_iter().map(|f| f.path).collect();
    assert_eq!(paths, vec![through_ancestor.join("one.docx")]);
    assert!(errors.is_empty(), "{errors:?}");

    // `link/nested/..` resolves physically to `real` via OS path resolution -> walked without
    // following `sub-link`.
    let through_parent = link.join("nested").join("..");
    let (files, errors) = collect_batch_files(std::slice::from_ref(&through_parent));
    let paths: Vec<PathBuf> = files.into_iter().map(|f| f.path).collect();
    assert_eq!(paths, vec![through_parent.join("nested").join("one.docx")]);
    assert!(errors.is_empty(), "{errors:?}");
}

/// Batch path formatting and JSONL rendering preserve recursive `Report` and `Finding` field order.
/// On Unix, literal `\` in filenames is doubled so identifiers remain injective; on Windows, paths
/// keep real single-backslash separators in both text and decoded JSONL rows.
#[test]
fn format_native_path_and_render_batch_escape_windows_and_backslash_paths() {
    use crate::validate_batch::{format_native_path, render_batch};

    #[cfg(unix)]
    {
        assert_eq!(format_native_path(Path::new(r"C:\Users\alice\report.docx")), r"C:\\Users\\alice\\report.docx");
        assert_eq!(format_native_path(Path::new(r"\\server\share\dir\doc.docx")), r"\\\\server\\share\\dir\\doc.docx");
        assert_eq!(format_native_path(Path::new(r"dir/a\b.docx")), r"dir/a\\b.docx");
    }
    #[cfg(windows)]
    {
        assert_eq!(format_native_path(Path::new(r"C:\Users\alice\report.docx")), r"C:\Users\alice\report.docx");
        assert_eq!(format_native_path(Path::new(r"\\server\share\dir\doc.docx")), r"\\server\share\dir\doc.docx");
        assert_eq!(format_native_path(Path::new(r"dir\a\b.docx")), r"dir\a\b.docx");
    }

    let pass_report = wordcraft_validate::validate_bytes(&validate_fixture_zip(&[]));
    let fail_report = wordcraft_validate::validate_bytes(&validate_fixture_zip(&[("word/a.bin", b"x"), ("word/b.bin", b"y")]));
    let pass_compact = serde_json::to_string(&pass_report).unwrap();
    let fail_compact = serde_json::to_string(&fail_report).unwrap();

    let outcomes = vec![
        (PathBuf::from(r"C:\Users\alice\pass.docx"), Ok(pass_report)),
        (PathBuf::from(r"C:\Users\alice\fail.docx"), Ok(fail_report)),
        (PathBuf::from(r"C:\Users\alice\missing.docx"), Err("not found".to_string())),
    ];

    let text = render_batch(&outcomes, false, false, 0.5);
    let text_lines: Vec<&str> = text.lines().collect();
    let jsonl = render_batch(&outcomes, false, true, 0.25);
    let json_lines: Vec<&str> = jsonl.lines().collect();
    assert_eq!(json_lines.len(), 4, "{jsonl}");

    #[cfg(unix)]
    let (exp_pass, exp_fail, exp_miss, pass_prefix, fail_prefix, exp_err_json) = (
        r"C:\\Users\\alice\\pass.docx: PASS (0 findings)",
        r"C:\\Users\\alice\\fail.docx: FAIL (2 findings)",
        r"C:\\Users\\alice\\missing.docx: ERROR not found",
        r#"{"path":"C:\\\\Users\\\\alice\\\\pass.docx","#,
        r#"{"path":"C:\\\\Users\\\\alice\\\\fail.docx","#,
        r#"{"path":"C:\\\\Users\\\\alice\\\\missing.docx","error":"not found"}"#,
    );
    #[cfg(windows)]
    let (exp_pass, exp_fail, exp_miss, pass_prefix, fail_prefix, exp_err_json) = (
        r"C:\Users\alice\pass.docx: PASS (0 findings)",
        r"C:\Users\alice\fail.docx: FAIL (2 findings)",
        r"C:\Users\alice\missing.docx: ERROR not found",
        r#"{"path":"C:\\Users\\alice\\pass.docx","#,
        r#"{"path":"C:\\Users\\alice\\fail.docx","#,
        r#"{"path":"C:\\Users\\alice\\missing.docx","error":"not found"}"#,
    );
    #[cfg(not(any(unix, windows)))]
    let (exp_pass, exp_fail, exp_miss, pass_prefix, fail_prefix, exp_err_json) = (
        r"C:\Users\alice\pass.docx: PASS (0 findings)",
        r"C:\Users\alice\fail.docx: FAIL (2 findings)",
        r"C:\Users\alice\missing.docx: ERROR not found",
        r#"{"path":"C:\\Users\\alice\\pass.docx","#,
        r#"{"path":"C:\\Users\\alice\\fail.docx","#,
        r#"{"path":"C:\\Users\\alice\\missing.docx","error":"not found"}"#,
    );

    assert_eq!(text_lines[0], exp_pass);
    assert_eq!(text_lines[1], exp_fail);
    assert_eq!(text_lines[2], exp_miss);
    assert!(json_lines[0].starts_with(pass_prefix), "row 0: {}", json_lines[0]);
    assert_eq!(format!("{{{}", &json_lines[0][pass_prefix.len()..]), pass_compact);
    assert!(json_lines[1].starts_with(fail_prefix), "row 1: {}", json_lines[1]);
    assert!(
        json_lines[1].contains(r#""verdict":"Fail","findings":[{"rule":"#),
        "recursive field order must start with verdict and findings[0].rule: {}",
        json_lines[1]
    );
    assert_eq!(format!("{{{}", &json_lines[1][fail_prefix.len()..]), fail_compact);
    assert_eq!(json_lines[2], exp_err_json);
}

/// Finding 7 abstraction-boundary coverage (runs on macOS and Windows): valid Windows UTF-16
/// paths (drive, UNC, extended drive, extended UNC, relative, control-character, and literal
/// U+FFFD) render verbatim with single backslashes through both production row renderers (text and
/// decoded JSONL, including recursive `Report` field order).
#[test]
fn windows_path_rendering_seam_preserves_single_backslashes_in_text_and_jsonl() {
    use crate::validate_batch::{format_windows_wide_path, render_batch_with_path_ids};

    let to_wide = |s: &str| -> Vec<u16> { s.encode_utf16().collect() };
    let pass_report = wordcraft_validate::validate_bytes(&validate_fixture_zip(&[]));
    let fail_report = wordcraft_validate::validate_bytes(&validate_fixture_zip(&[("word/a.bin", b"x"), ("word/b.bin", b"y")]));
    let pass_compact = serde_json::to_string(&pass_report).unwrap();
    let fail_compact = serde_json::to_string(&fail_report).unwrap();

    let cases: [(&str, std::result::Result<wordcraft_validate::Report, String>, &str); 7] = [
        (r"C:\Users\alice\pass.docx", Ok(pass_report.clone()), r"C:\Users\alice\pass.docx: PASS (0 findings)"),
        (r"\\server\share\dir\fail.docx", Ok(fail_report), r"\\server\share\dir\fail.docx: FAIL (2 findings)"),
        (r"\\?\C:\Users\alice\missing.docx", Err("not found".to_string()), r"\\?\C:\Users\alice\missing.docx: ERROR not found"),
        (r"\\?\UNC\server\share\tree\doc.docx", Ok(pass_report.clone()), r"\\?\UNC\server\share\tree\doc.docx: PASS (0 findings)"),
        (r"relative\sub\doc.docx", Ok(pass_report.clone()), r"relative\sub\doc.docx: PASS (0 findings)"),
        ("C:\\Users\\alice\\bad\nname.docx", Err("bad name".to_string()), r"C:\Users\alice\bad\nname.docx: ERROR bad name"),
        ("C:\\dir\\bad-\u{FFFD}.docx", Ok(pass_report), "C:\\dir\\bad-\u{FFFD}.docx: PASS (0 findings)"),
    ];
    let outcomes: Vec<(String, std::result::Result<wordcraft_validate::Report, String>)> = cases
        .iter()
        .map(|(raw, outcome, _)| {
            let rendered = format_windows_wide_path(&to_wide(raw));
            assert_eq!(rendered, *raw, "valid Windows path must render verbatim for `{raw}`");
            (rendered, outcome.clone())
        })
        .collect();

    let text = render_batch_with_path_ids(&outcomes, false, false, 0.5);
    let tlines: Vec<&str> = text.lines().collect();
    assert_eq!(tlines.len(), cases.len() + 1, "{text}");
    for (idx, (_, _, expected_text)) in cases.iter().enumerate() {
        assert_eq!(tlines[idx], *expected_text, "text row {idx}");
    }

    let jsonl = render_batch_with_path_ids(&outcomes, false, true, 0.25);
    let jlines: Vec<&str> = jsonl.lines().collect();
    assert_eq!(jlines.len(), cases.len() + 1, "{jsonl}");
    let pass_prefix = r#"{"path":"C:\\Users\\alice\\pass.docx","#;
    let fail_prefix = r#"{"path":"\\\\server\\share\\dir\\fail.docx","#;
    assert!(jlines[0].starts_with(pass_prefix), "row 0: {}", jlines[0]);
    assert_eq!(format!("{{{}", &jlines[0][pass_prefix.len()..]), pass_compact);
    assert!(jlines[1].starts_with(fail_prefix), "row 1: {}", jlines[1]);
    assert_eq!(format!("{{{}", &jlines[1][fail_prefix.len()..]), fail_compact);

    for (idx, (raw, _, _)) in cases.iter().enumerate() {
        let row: Value = serde_json::from_str(jlines[idx]).unwrap();
        assert_eq!(row["path"], *raw, "decoded JSONL path row {idx}");
    }
}

/// Review §4 abstraction-boundary coverage (runs on macOS and Windows): ill-formed Windows UTF-16
/// names (unpaired surrogates) render through the `<utf16>:` tagged encoding with doubled `\` and
/// `\u{HHHH}` escapes so they cannot collide with any valid path or with a different ill-formed
/// path across both production row renderers (text and decoded JSONL, for both report and error
/// rows). Covers both review §4 collision pairs: (a) `bad-` + U+D800 + `.docx` under `C:\dir` vs
/// valid nested `C:\dir\bad-\u{d800}.docx`, and (b) exchanged escape/separator ill-formed pairs.
#[test]
fn windows_ill_formed_utf16_path_encoding_prevents_collisions_in_text_and_jsonl() {
    use crate::validate_batch::{format_windows_wide_path, render_batch_with_path_ids};

    enum WidePart<'a> {
        Text(&'a str),
        Unit(u16),
    }
    let encode = |parts: &[WidePart<'_>]| -> String {
        let mut wide = Vec::new();
        for part in parts {
            match part {
                WidePart::Text(s) => wide.extend(s.encode_utf16()),
                WidePart::Unit(u) => wide.push(*u),
            }
        }
        format_windows_wide_path(&wide)
    };

    let pass_report = wordcraft_validate::validate_bytes(&validate_fixture_zip(&[]));

    // Every entry below represents a distinct Windows UTF-16 path; all expected rendered IDs and
    // text prefixes must be pairwise distinct.
    let expected: [(String, &str, &str); 9] = [
        // Pair (a): ill-formed filename `bad-<0xD800>.docx` under `C:\dir` vs valid nested path.
        (
            encode(&[WidePart::Text(r"C:\dir\bad-"), WidePart::Unit(0xD800), WidePart::Text(".docx")]),
            r"<utf16>:C:\\dir\\bad-\u{d800}.docx",
            r"<utf16>:C:\\dir\\bad-\u{d800}.docx",
        ),
        (encode(&[WidePart::Text(r"C:\dir\bad-\u{d800}.docx")]), r"C:\dir\bad-\u{d800}.docx", r"C:\dir\bad-\u{d800}.docx"),
        // Pair (b): exchanged escape/separator ill-formed paths (with prefix and adjacent).
        (
            encode(&[WidePart::Text(r"C:\dir\bad-"), WidePart::Unit(0xD800), WidePart::Text(r"\u{d801}.docx")]),
            r"<utf16>:C:\\dir\\bad-\u{d800}\\u{d801}.docx",
            r"<utf16>:C:\\dir\\bad-\u{d800}\\u{d801}.docx",
        ),
        (
            encode(&[WidePart::Text(r"C:\dir\bad-\u{d800}"), WidePart::Unit(0xD801), WidePart::Text(".docx")]),
            r"<utf16>:C:\\dir\\bad-\\u{d800}\u{d801}.docx",
            r"<utf16>:C:\\dir\\bad-\\u{d800}\u{d801}.docx",
        ),
        (
            encode(&[WidePart::Text(r"C:\dir\"), WidePart::Unit(0xD800), WidePart::Text(r"\u{d801}.docx")]),
            r"<utf16>:C:\\dir\\\u{d800}\\u{d801}.docx",
            r"<utf16>:C:\\dir\\\u{d800}\\u{d801}.docx",
        ),
        (
            encode(&[WidePart::Text(r"C:\dir\u{d800}"), WidePart::Unit(0xD801), WidePart::Text(".docx")]),
            r"<utf16>:C:\\dir\\u{d800}\u{d801}.docx",
            r"<utf16>:C:\\dir\\u{d800}\u{d801}.docx",
        ),
        // Distinct unpaired surrogate + control-char vs literal `\n` in ill-formed paths.
        (
            encode(&[WidePart::Text(r"C:\dir\bad-"), WidePart::Unit(0xD801), WidePart::Text(".docx")]),
            r"<utf16>:C:\\dir\\bad-\u{d801}.docx",
            r"<utf16>:C:\\dir\\bad-\u{d801}.docx",
        ),
        (
            encode(&[WidePart::Text(r"C:\dir\"), WidePart::Unit(0xD800), WidePart::Text("\n.docx")]),
            "<utf16>:C:\\\\dir\\\\\\u{d800}\n.docx",
            r"<utf16>:C:\\dir\\\u{d800}\n.docx",
        ),
        (
            encode(&[WidePart::Text(r"C:\dir\"), WidePart::Unit(0xD800), WidePart::Text(r"\n.docx")]),
            r"<utf16>:C:\\dir\\\u{d800}\\n.docx",
            r"<utf16>:C:\\dir\\\u{d800}\\n.docx",
        ),
    ];

    for (idx, (actual, want_id, _)) in expected.iter().enumerate() {
        assert_eq!(actual, *want_id, "helper encoding mismatch at index {idx}");
    }

    // Check every entry through BOTH report-row and error-row renderers in BOTH text and JSONL.
    for is_error in [false, true] {
        let outcomes: Vec<(String, std::result::Result<wordcraft_validate::Report, String>)> =
            expected.iter().map(|(id, _, _)| (id.clone(), if is_error { Err("cannot open".to_string()) } else { Ok(pass_report.clone()) })).collect();

        let text = render_batch_with_path_ids(&outcomes, false, false, 0.2);
        let tlines: Vec<&str> = text.lines().collect();
        assert_eq!(tlines.len(), expected.len() + 1, "is_error={is_error}: {text}");
        let suffix = if is_error { ": ERROR cannot open" } else { ": PASS (0 findings)" };
        for (idx, (_, _, want_text_id)) in expected.iter().enumerate() {
            assert_eq!(tlines[idx], format!("{want_text_id}{suffix}"), "is_error={is_error} text row {idx}");
        }
        let unique_text: std::collections::HashSet<&str> = tlines[..expected.len()].iter().copied().collect();
        assert_eq!(unique_text.len(), expected.len(), "text rows collided (is_error={is_error}): {tlines:?}");

        let jsonl = render_batch_with_path_ids(&outcomes, false, true, 0.2);
        let jlines: Vec<&str> = jsonl.lines().collect();
        assert_eq!(jlines.len(), expected.len() + 1, "is_error={is_error}: {jsonl}");
        let decoded: Vec<String> = jlines[..expected.len()]
            .iter()
            .enumerate()
            .map(|(idx, line)| {
                let row: Value = serde_json::from_str(line).unwrap();
                let path = row["path"].as_str().unwrap().to_string();
                assert_eq!(path, expected[idx].1, "decoded JSONL path mismatch at index {idx} (is_error={is_error})");
                path
            })
            .collect();
        let unique_json: std::collections::HashSet<&str> = decoded.iter().map(String::as_str).collect();
        assert_eq!(unique_json.len(), expected.len(), "decoded JSONL paths collided (is_error={is_error}): {decoded:?}");
    }
}

/// Native path formatting is injective over all native paths.
#[cfg(unix)]
#[test]
fn format_native_path_distinguishes_non_utf8_operands_and_preserves_utf8() {
    use crate::validate_batch::format_native_path;
    use std::os::unix::ffi::OsStringExt;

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

    let s_nl_ctrl = escape_report_text(&format_native_path(Path::new("dir/a\nb.docx")));
    let s_nl_lit = escape_report_text(&format_native_path(Path::new(r"dir/a\nb.docx")));
    assert_ne!(s_nl_ctrl, s_nl_lit);

    let p_lit_bs = PathBuf::from(OsString::from_vec(b"dir/\\xfe\xff.docx".to_vec()));
    let p_two_raw = PathBuf::from(OsString::from_vec(b"dir/\xfe\xff.docx".to_vec()));
    assert_ne!(format_native_path(&p_lit_bs), format_native_path(&p_two_raw));
}

/// Closed stdout (`BrokenPipe`) preserves the batch verdict status and never retries writing when
/// the buffered writer drops; other write errors fail with 1 and write `error: ...` to stderr,
/// also without retrying on drop.
#[test]
fn batch_closed_stdout_preserves_verdict_and_other_write_errors_fail_with_1() {
    struct FailWrite {
        kind: std::io::ErrorKind,
        write_calls: usize,
        flush_calls: usize,
    }
    impl FailWrite {
        fn new(kind: std::io::ErrorKind) -> Self {
            Self { kind, write_calls: 0, flush_calls: 0 }
        }
    }
    impl Write for FailWrite {
        fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
            self.write_calls += 1;
            Err(std::io::Error::new(self.kind, "sink failed"))
        }
        fn flush(&mut self) -> std::io::Result<()> {
            self.flush_calls += 1;
            Err(std::io::Error::new(self.kind, "sink failed"))
        }
    }

    struct BrokenPipeOnceThenAccept {
        write_calls: usize,
        flush_calls: usize,
        accepted_bytes: usize,
    }
    impl Write for BrokenPipeOnceThenAccept {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.write_calls += 1;
            if self.write_calls == 1 {
                return Err(std::io::Error::new(std::io::ErrorKind::BrokenPipe, "pipe closed"));
            }
            self.accepted_bytes += buf.len();
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            self.flush_calls += 1;
            Ok(())
        }
    }

    let scratch = BatchScratch::new("batch-stdout");
    let good = scratch.0.join("good.docx");
    let bad = scratch.0.join("bad.docx");
    std::fs::write(&good, validate_fixture_zip(&[])).unwrap();
    std::fs::write(&bad, b"not a zip").unwrap();
    let good_s = good.to_string_lossy().into_owned();
    let bad_s = bad.to_string_lossy().into_owned();

    // BrokenPipe on all-PASS batch -> exit 0, empty stderr, exactly 1 underlying write attempt.
    let mut out = FailWrite::new(std::io::ErrorKind::BrokenPipe);
    let mut err = Vec::new();
    let code = crate::run(["validate", &good_s, &good_s], &mut out, &mut err);
    assert_eq!((code, String::from_utf8_lossy(&err).as_ref()), (0, ""));
    assert_eq!((out.write_calls, out.flush_calls), (1, 0), "BufWriter drop must not retry after BrokenPipe");

    // BrokenPipe on FAIL batch -> exit 1 (verdict preserved!), empty stderr, 1 write attempt.
    let mut out = FailWrite::new(std::io::ErrorKind::BrokenPipe);
    err.clear();
    let code = crate::run(["validate", &good_s, &bad_s], &mut out, &mut err);
    assert_eq!((code, String::from_utf8_lossy(&err).as_ref()), (1, ""));
    assert_eq!((out.write_calls, out.flush_calls), (1, 0), "BufWriter drop must not retry after BrokenPipe");

    // Non-BrokenPipe write error on all-PASS batch -> exit 1 with `error: ...` on stderr, 1 attempt.
    let mut out = FailWrite::new(std::io::ErrorKind::PermissionDenied);
    err.clear();
    let code = crate::run(["validate", &good_s, &good_s], &mut out, &mut err);
    let err_s = String::from_utf8_lossy(&err);
    assert_eq!(code, 1);
    assert!(err_s.starts_with("error: "), "{err_s}");
    assert_eq!((out.write_calls, out.flush_calls), (1, 0), "BufWriter drop must not retry after write error");

    // Mid-batch BrokenPipe with pending bytes left in BufWriter (32 JSONL rows > 8 KiB buffer):
    // even if a writer would accept later writes, drop must discard the buffer without a 2nd write.
    let control = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../crates/validate/corpus/calibration/00-control.docx");
    let control_s = control.to_string_lossy().into_owned();
    let expected_code = match wordcraft_validate::validate_path(&control).unwrap().verdict {
        wordcraft_validate::Verdict::Pass => 0,
        wordcraft_validate::Verdict::Fail | wordcraft_validate::Verdict::Incomplete => 1,
    };
    let mut argv = vec!["validate".to_string(), "--json".to_string(), "--jobs".to_string(), "1".to_string()];
    argv.extend(std::iter::repeat_n(control_s, 32));
    let mut once = BrokenPipeOnceThenAccept { write_calls: 0, flush_calls: 0, accepted_bytes: 0 };
    err.clear();
    let code = crate::run(&argv, &mut once, &mut err);
    assert_eq!((code, String::from_utf8_lossy(&err).as_ref()), (expected_code, ""));
    assert_eq!(
        (once.write_calls, once.flush_calls, once.accepted_bytes),
        (1, 0, 0),
        "pending BufWriter bytes must be discarded without a second write after BrokenPipe"
    );
}

/// Atomically replace `target` with a newly created file holding `contents` so the replacement is a
/// distinct filesystem object (new inode on Unix).
#[cfg(unix)]
fn atomic_replace_file(scratch: &Path, tag: &str, target: &Path, contents: &[u8]) {
    let tmp = scratch.join(format!(".replacement-{tag}.tmp"));
    std::fs::write(&tmp, contents).unwrap();
    std::fs::rename(&tmp, target).unwrap();
}

/// Atomically replace `target` with a distinct filesystem object holding `contents` of the exact
/// same length while preserving `target`'s exact modification timestamp (`File::set_modified`),
/// proving that Unix verification binds to the inode rather than `(path, len, mtime)`.
#[cfg(unix)]
fn atomic_replace_preserving_mtime(scratch: &Path, tag: &str, target: &Path, contents: &[u8]) {
    use std::os::unix::fs::MetadataExt;
    let before = std::fs::metadata(target).unwrap();
    let orig_mtime = before.modified().unwrap();
    assert_eq!(before.len(), contents.len() as u64, "same-length replacement precondition");

    let tmp = scratch.join(format!(".replacement-{tag}.tmp"));
    std::fs::write(&tmp, contents).unwrap();
    std::fs::File::options().write(true).open(&tmp).unwrap().set_modified(orig_mtime).unwrap();
    std::fs::rename(&tmp, target).unwrap();

    let after = std::fs::metadata(target).unwrap();
    assert_eq!(after.len(), before.len(), "replacement must keep identical byte length");
    assert_eq!(after.modified().unwrap(), orig_mtime, "replacement must keep identical mtime");
    assert_eq!((after.mtime(), after.mtime_nsec()), (before.mtime(), before.mtime_nsec()));
    assert_ne!(after.ino(), before.ino(), "replacement must be a distinct inode");
}

/// Replacing a discovered file with a different filesystem object between collection and worker
/// execution — including an equal-length, equal-mtime replacement at the same path — must yield a
/// per-file IO-error entry on Unix, never a verdict computed from the replacement bytes (with or
/// without the shared part cache, in both text and JSONL modes).
#[cfg(unix)]
#[test]
fn batch_swapped_path_after_collection_emits_io_error_never_replacement_verdict() {
    use crate::validate_batch::{BatchConfig, collect_batch_files, run_batch_collected_to};

    let scratch = BatchScratch::new("swapped-path");
    let tree = scratch.0.join("tree");
    std::fs::create_dir_all(&tree).unwrap();
    let pass_bytes = validate_fixture_zip(&[]);
    let fail_bytes = b"not a zip";
    let mut same_len_fail = vec![b'X'; pass_bytes.len()];
    same_len_fail[..fail_bytes.len()].copy_from_slice(fail_bytes);
    assert_eq!(wordcraft_validate::validate_bytes(&same_len_fail).verdict, wordcraft_validate::Verdict::Fail);

    let pass_swapped = tree.join("a-pass-swapped.docx");
    let fail_swapped = tree.join("b-fail-swapped.docx");
    let same_len_mtime_swapped = tree.join("c-same-len-mtime-swapped.docx");
    let unchanged = tree.join("d-unchanged.docx");
    std::fs::write(&pass_swapped, &pass_bytes).unwrap();
    std::fs::write(&fail_swapped, fail_bytes).unwrap();
    std::fs::write(&same_len_mtime_swapped, &pass_bytes).unwrap();
    std::fs::write(&unchanged, &pass_bytes).unwrap();

    let retargeted_link = tree.join("e-link-retargeted.docx");
    std::os::unix::fs::symlink(&unchanged, &retargeted_link).unwrap();

    let (collected, errors) = collect_batch_files(std::slice::from_ref(&tree));
    assert!(errors.is_empty(), "{errors:?}");
    let expected_errors = 4;
    assert_eq!(collected.len(), expected_errors + 1, "{collected:?}");

    // Swap after discovery: PASS -> FAIL, FAIL -> PASS, equal-length + equal-mtime PASS -> FAIL,
    // and retarget the in-tree link to an outside failing document.
    atomic_replace_file(&scratch.0, "pass-to-fail", &pass_swapped, fail_bytes);
    atomic_replace_file(&scratch.0, "fail-to-pass", &fail_swapped, &pass_bytes);
    atomic_replace_preserving_mtime(&scratch.0, "same-len-mtime", &same_len_mtime_swapped, &same_len_fail);
    let outside = scratch.0.join("outside-fail.docx");
    std::fs::write(&outside, fail_bytes).unwrap();
    std::fs::remove_file(&retargeted_link).unwrap();
    std::os::unix::fs::symlink(&outside, &retargeted_link).unwrap();

    for use_cache in [false, true] {
        let text_cfg = BatchConfig { jobs: 2, quiet: false, json: false, use_cache, spawn_error_at: None };
        let mut text_out = Vec::new();
        let code = run_batch_collected_to(collected.clone(), errors.clone(), text_cfg, &mut text_out).unwrap();
        assert_eq!(code, 1);
        let text = String::from_utf8(text_out).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), expected_errors + 2, "{text}");
        assert!(lines[0].contains("a-pass-swapped.docx: ERROR "), "swapped PASS->FAIL must error: {}", lines[0]);
        assert!(lines[1].contains("b-fail-swapped.docx: ERROR "), "swapped FAIL->PASS must error: {}", lines[1]);
        assert!(lines[2].contains("c-same-len-mtime-swapped.docx: ERROR "), "equal-length equal-mtime replacement must error: {}", lines[2]);
        assert!(lines[3].contains("d-unchanged.docx: PASS (0 findings)"), "unchanged file must still PASS: {}", lines[3]);
        assert!(lines[4].contains("e-link-retargeted.docx: ERROR "), "retargeted symlink must error: {}", lines[4]);
        assert!(
            lines.last().unwrap().starts_with(&format!("{} files: 1 passed, 0 failed, 0 incomplete, {expected_errors} errors", expected_errors + 1)),
            "{text}"
        );

        let json_cfg = BatchConfig { jobs: 2, quiet: false, json: true, use_cache, spawn_error_at: None };
        let mut json_out = Vec::new();
        let code = run_batch_collected_to(collected.clone(), errors.clone(), json_cfg, &mut json_out).unwrap();
        assert_eq!(code, 1);
        let jsonl = String::from_utf8(json_out).unwrap();
        let jlines: Vec<&str> = jsonl.lines().collect();
        assert_eq!(jlines.len(), expected_errors + 2, "{jsonl}");
        for idx in [0, 1, 2] {
            let row: Value = serde_json::from_str(jlines[idx]).unwrap();
            assert!(row.get("error").and_then(Value::as_str).is_some(), "expected error row at {idx}: {row}");
            assert!(row.get("verdict").is_none(), "swapped file must never carry a verdict: {row}");
        }
        let ok_row: Value = serde_json::from_str(jlines[3]).unwrap();
        assert_eq!(ok_row["verdict"], "Pass");
        let link_row: Value = serde_json::from_str(jlines[4]).unwrap();
        assert!(link_row.get("error").and_then(Value::as_str).is_some(), "{link_row}");
        assert!(link_row.get("verdict").is_none(), "{link_row}");
        let summary: Value = serde_json::from_str(jlines.last().unwrap()).unwrap();
        assert_eq!(summary["summary"]["passed"], 1);
        assert_eq!(summary["summary"]["failed"], 0);
        assert_eq!(summary["summary"]["incomplete"], 0);
        assert_eq!(summary["summary"]["errors"], expected_errors);
    }
}

/// Walk-discovered `.docx` file symlinks are admitted only when their canonical target stays inside
/// the canonicalized directory operand tree (including subdirectories); escaping links (including
/// sibling-prefix traps and chains via directory symlinks) are skipped silently without error
/// entries, while explicit file-symlink operands pointing outside remain admitted.
#[cfg(unix)]
#[test]
fn collect_batch_files_enforces_tree_containment_for_walked_symlinks_only() {
    use crate::validate_batch::collect_batch_files;

    let scratch = BatchScratch::new("symlink-containment");
    let root = scratch.0.clone();
    let tree = root.join("tree");
    let sub = tree.join("sub");
    let outside = root.join("outside");
    let prefix_sibling = root.join("tree-sibling");
    std::fs::create_dir_all(&sub).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::create_dir_all(&prefix_sibling).unwrap();

    let real = tree.join("real.docx");
    let nested = sub.join("nested.docx");
    let outside_doc = outside.join("secret.docx");
    let prefix_doc = prefix_sibling.join("trap.docx");
    for f in [&real, &nested, &outside_doc, &prefix_doc] {
        std::fs::write(f, b"x").unwrap();
    }

    // Escaping walk-discovered links: must be skipped silently.
    std::os::unix::fs::symlink(&outside_doc, tree.join("escape-outside.docx")).unwrap();
    std::os::unix::fs::symlink(&prefix_doc, tree.join("escape-prefix.docx")).unwrap();
    std::os::unix::fs::symlink(&outside, tree.join("dir-escape")).unwrap();
    std::os::unix::fs::symlink(tree.join("dir-escape").join("secret.docx"), tree.join("escape-via-dir.docx")).unwrap();

    // In-tree walk-discovered links: must remain admitted.
    let link_sibling = tree.join("in-tree-sibling.docx");
    let link_sub = tree.join("in-tree-sub.docx");
    let link_up = sub.join("in-tree-up.docx");
    std::os::unix::fs::symlink(&real, &link_sibling).unwrap();
    std::os::unix::fs::symlink(&nested, &link_sub).unwrap();
    std::os::unix::fs::symlink(&real, &link_up).unwrap();

    let (files, errors) = collect_batch_files(std::slice::from_ref(&tree));
    let paths: Vec<PathBuf> = files.into_iter().map(|f| f.path).collect();
    assert!(errors.is_empty(), "escaping links must be skipped silently without errors: {errors:?}");
    let mut expected = vec![link_sibling, link_sub, real, link_up, nested];
    expected.sort();
    assert_eq!(paths, expected);

    // Explicit symlink operand pointing to an outside regular file remains admitted.
    let explicit_outside_link = root.join("explicit-outside.docx");
    std::os::unix::fs::symlink(&outside_doc, &explicit_outside_link).unwrap();
    let (explicit_files, explicit_errors) = collect_batch_files(std::slice::from_ref(&explicit_outside_link));
    let explicit_paths: Vec<PathBuf> = explicit_files.into_iter().map(|f| f.path).collect();
    assert_eq!(explicit_paths, vec![explicit_outside_link]);
    assert!(explicit_errors.is_empty(), "{explicit_errors:?}");
}

/// A verified file exceeding the 512 MiB input limit yields the exact same `INCOMPLETE` verdict,
/// text row, and JSONL report bytes in batch mode as `wordcraft_validate::validate_path`, without
/// reading the oversized file into memory.
#[cfg(unix)]
#[test]
fn batch_oversized_file_matches_validate_path_incomplete_report() {
    use crate::validate_batch::{BatchConfig, format_native_path, run_batch_to};

    let scratch = BatchScratch::new("oversized");
    let big = scratch.0.join("oversized.docx");
    let f = std::fs::File::create(&big).unwrap();
    f.set_len((512 << 20) + 1).unwrap();
    drop(f);

    let single = wordcraft_validate::validate_path(&big).unwrap();
    assert_eq!(single.verdict, wordcraft_validate::Verdict::Incomplete);
    let single_compact = serde_json::to_string(&single).unwrap();

    let path_id = format_native_path(&big);
    let expected_prefix = format!("{{\"path\":{},", serde_json::to_string(&path_id).unwrap());

    for use_cache in [false, true] {
        let mut text_out = Vec::new();
        let text_cfg = BatchConfig { jobs: 1, quiet: false, json: false, use_cache, spawn_error_at: None };
        assert_eq!(run_batch_to(std::slice::from_ref(&big), text_cfg, &mut text_out).unwrap(), 1);
        let text = String::from_utf8(text_out).unwrap();
        let text_lines: Vec<&str> = text.lines().collect();
        assert_eq!(text_lines[0], format!("{path_id}: INCOMPLETE (0 findings)"));
        assert!(text_lines[1].starts_with("1 files: 0 passed, 0 failed, 1 incomplete, 0 errors"), "{text}");

        let mut json_out = Vec::new();
        let json_cfg = BatchConfig { jobs: 1, quiet: false, json: true, use_cache, spawn_error_at: None };
        assert_eq!(run_batch_to(std::slice::from_ref(&big), json_cfg, &mut json_out).unwrap(), 1);
        let jsonl = String::from_utf8(json_out).unwrap();
        let json_lines: Vec<&str> = jsonl.lines().collect();
        assert!(json_lines[0].starts_with(&expected_prefix), "{}", json_lines[0]);
        assert_eq!(format!("{{{}", &json_lines[0][expected_prefix.len()..]), single_compact);
    }
}

/// Explicit file and file-symlink operands swapped, retargeted, replaced by a directory, or
/// removed between discovery and worker open all yield per-file IO-error entries rather than a
/// verdict from a different object.
#[cfg(unix)]
#[test]
fn batch_swapped_explicit_operands_and_dir_replacement_emit_io_errors() {
    use crate::validate_batch::{BatchConfig, collect_batch_files, run_batch_collected_to};

    let scratch = BatchScratch::new("swapped-explicit");
    let pass_bytes = validate_fixture_zip(&[]);
    let fail_bytes = b"not a zip";

    let target_a = scratch.0.join("target-a.docx");
    let target_b = scratch.0.join("target-b.docx");
    let op_link = scratch.0.join("01-explicit-link.docx");
    let op_to_dir = scratch.0.join("02-replaced-with-dir.docx");
    let op_deleted = scratch.0.join("03-deleted.docx");
    std::fs::write(&target_a, &pass_bytes).unwrap();
    std::fs::write(&target_b, fail_bytes).unwrap();
    std::os::unix::fs::symlink(&target_a, &op_link).unwrap();
    std::fs::write(&op_to_dir, &pass_bytes).unwrap();
    std::fs::write(&op_deleted, &pass_bytes).unwrap();

    let operands = vec![op_link.clone(), op_to_dir.clone(), op_deleted.clone()];
    let (collected, errors) = collect_batch_files(&operands);
    assert_eq!(collected.len(), 3, "{collected:?}");
    assert!(errors.is_empty(), "{errors:?}");

    // Retarget explicit symlink operand to a failing outside file; replace another with a
    // directory (which File::open succeeds on under Unix); delete the third.
    std::fs::remove_file(&op_link).unwrap();
    std::os::unix::fs::symlink(&target_b, &op_link).unwrap();
    std::fs::remove_file(&op_to_dir).unwrap();
    std::fs::create_dir(&op_to_dir).unwrap();
    std::fs::remove_file(&op_deleted).unwrap();

    let cfg = BatchConfig { jobs: 2, quiet: false, json: true, use_cache: true, spawn_error_at: None };
    let mut out = Vec::new();
    let code = run_batch_collected_to(collected, errors, cfg, &mut out).unwrap();
    assert_eq!(code, 1);
    let jsonl = String::from_utf8(out).unwrap();
    let lines: Vec<&str> = jsonl.lines().collect();
    assert_eq!(lines.len(), 4, "{jsonl}");
    for line in &lines[..3] {
        let row: Value = serde_json::from_str(line).unwrap();
        assert!(row.get("error").and_then(Value::as_str).is_some(), "{row}");
        assert!(row.get("verdict").is_none(), "{row}");
    }
    let summary: Value = serde_json::from_str(lines[3]).unwrap();
    assert_eq!(summary["summary"]["errors"], 3);
    assert_eq!(summary["summary"]["passed"], 0);
    assert_eq!(summary["summary"]["failed"], 0);
}

/// Mutating an intermediate directory into a directory symlink DURING discovery (distinct from
/// post-collection retargeting) must never cause recursion or symlink-containment identity lookups
/// to escape the selected directory handle or validate an outside file.
#[cfg(unix)]
#[test]
fn batch_directory_mutation_during_discovery_cannot_escape_selected_tree() {
    use crate::validate_batch::{BatchConfig, DiscoveryHookPoint, collect_batch_files_with_controls, run_batch_collected_to};

    let pass_bytes = validate_fixture_zip(&[]);
    let fail_bytes = b"not a zip";

    // Case A: `tree/sub` is replaced by a directory symlink to `outside` AFTER `readdir`
    // classified `sub` as a directory and BEFORE recursion opens `sub`.
    {
        let scratch = BatchScratch::new("mid-walk-descend");
        let tree = scratch.0.join("tree");
        let sub = tree.join("sub");
        let outside = scratch.0.join("outside");
        let parked = scratch.0.join("parked-sub");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(sub.join("in-tree.docx"), &pass_bytes).unwrap();
        std::fs::write(outside.join("secret.docx"), fail_bytes).unwrap();

        let mut fired = false;
        let (files, errors) = collect_batch_files_with_controls(std::slice::from_ref(&tree), false, |point| {
            if let DiscoveryHookPoint::DescendDir(path) = point
                && path == sub
            {
                fired = true;
                std::fs::rename(&sub, &parked).unwrap();
                std::os::unix::fs::symlink(&outside, &sub).unwrap();
            }
        });
        assert!(fired, "DescendDir hook must fire on tree/sub");
        assert!(files.is_empty(), "swapped directory symlink must never be descended into: {files:?}");
        assert!(
            errors.iter().any(|(p, msg)| p == &sub && msg.starts_with("cannot read directory:")),
            "swapped subdirectory must fail closed: {errors:?}"
        );
    }

    // Case B: `tree/sub` is replaced by a directory symlink to `outside` AFTER canonical symlink
    // resolution approved `tree/sub/nested.docx` and BEFORE the constrained lookup derives
    // `FileIdentity`. Discovery must fail closed instead of recording `outside/nested.docx`'s id.
    {
        let scratch = BatchScratch::new("mid-walk-symlink");
        let tree = scratch.0.join("tree");
        let sub = tree.join("sub");
        let outside = scratch.0.join("outside");
        let parked = scratch.0.join("parked-sub");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        let nested = sub.join("nested.docx");
        std::fs::write(&nested, &pass_bytes).unwrap();
        std::fs::write(outside.join("nested.docx"), fail_bytes).unwrap();
        let abs_link = tree.join("abs-link.docx");
        std::os::unix::fs::symlink(&nested, &abs_link).unwrap();

        let mut fired = false;
        let (files, errors) = collect_batch_files_with_controls(std::slice::from_ref(&tree), false, |point| {
            if let DiscoveryHookPoint::VerifySymlinkTarget(path) = point
                && path == abs_link
            {
                fired = true;
                std::fs::rename(&sub, &parked).unwrap();
                std::os::unix::fs::symlink(&outside, &sub).unwrap();
            }
        });
        assert!(fired, "VerifySymlinkTarget hook must fire on tree/abs-link.docx");
        assert!(!files.iter().any(|f| f.path == abs_link), "swapped intermediate dir must not admit abs-link.docx: {files:?}");
        assert!(
            errors.iter().any(|(p, msg)| p == &abs_link && msg.starts_with("cannot read file metadata:")),
            "swapped intermediate dir must fail closed on abs-link.docx: {errors:?}"
        );

        let cfg = BatchConfig { jobs: 1, quiet: false, json: true, use_cache: false, spawn_error_at: None };
        let mut out = Vec::new();
        let code = run_batch_collected_to(files, errors, cfg, &mut out).unwrap();
        assert_eq!(code, 1);
        let jsonl = String::from_utf8(out).unwrap();
        assert!(!jsonl.contains("\"verdict\":\"Fail\""), "outside failing file must never receive a verdict: {jsonl}");
    }

    // Case C: while enumerating inside open `sub_fd`, an ancestor (`tree/sub`) is swapped to a
    // symlink `tree/sub -> outside` right before `statat(sub_fd, "nested.docx", NOFOLLOW)`.
    // Discovery binds to the original in-tree object, so the worker rejects the outside file.
    {
        let scratch = BatchScratch::new("mid-walk-regular");
        let tree = scratch.0.join("tree");
        let sub = tree.join("sub");
        let outside = scratch.0.join("outside");
        let parked = scratch.0.join("parked-sub");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        let nested = sub.join("nested.docx");
        std::fs::write(&nested, &pass_bytes).unwrap();
        std::fs::write(outside.join("nested.docx"), fail_bytes).unwrap();

        let mut fired = false;
        let (files, errors) = collect_batch_files_with_controls(std::slice::from_ref(&tree), false, |point| {
            if let DiscoveryHookPoint::StatWalkedFile(path) = point
                && path == nested
            {
                fired = true;
                std::fs::rename(&sub, &parked).unwrap();
                std::os::unix::fs::symlink(&outside, &sub).unwrap();
            }
        });
        assert!(fired, "StatWalkedFile hook must fire on tree/sub/nested.docx");
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(files.len(), 1);

        let cfg = BatchConfig { jobs: 1, quiet: false, json: true, use_cache: false, spawn_error_at: None };
        let mut out = Vec::new();
        let code = run_batch_collected_to(files, errors, cfg, &mut out).unwrap();
        assert_eq!(code, 1);
        let jsonl = String::from_utf8(out).unwrap();
        let lines: Vec<&str> = jsonl.lines().collect();
        assert_eq!(lines.len(), 2, "{jsonl}");
        let row: Value = serde_json::from_str(lines[0]).unwrap();
        assert!(row.get("error").and_then(Value::as_str).is_some(), "outside file must fail identity verification: {row}");
        assert!(row.get("verdict").is_none(), "outside file must never receive a verdict: {row}");
    }
}

/// Root-canonicalization failure must not gate link-free walks, non-candidate links, or relative
/// in-tree links; broken non-`.docx` links are ignored (Finding 5) while broken `.docx` links keep
/// base's metadata error; and unverified absolute or escaping eligible file links fail closed
/// rather than being admitted.
#[cfg(unix)]
#[test]
fn collect_batch_files_keeps_regular_and_non_candidate_walks_independent_of_root_canonicalization() {
    use crate::validate_batch::{BatchConfig, collect_batch_files_with_controls, run_batch_collected_to};

    let pass_bytes = validate_fixture_zip(&[]);

    // 1. Link-free tree under an uncanonicalizable root: behaves identically to base (PASS, 0 errors).
    {
        let scratch = BatchScratch::new("uncanon-link-free");
        let tree = scratch.0.join("tree");
        std::fs::create_dir_all(tree.join("sub")).unwrap();
        let a = tree.join("a.docx");
        let b = tree.join("sub").join("b.docx");
        std::fs::write(&a, &pass_bytes).unwrap();
        std::fs::write(&b, &pass_bytes).unwrap();

        let (files, errors) = collect_batch_files_with_controls(std::slice::from_ref(&tree), true, |_| {});
        assert!(errors.is_empty(), "link-free tree must ignore root-canonicalize failure: {errors:?}");
        let paths: Vec<PathBuf> = files.iter().map(|f| f.path.clone()).collect();
        assert_eq!(paths, vec![a, b]);

        let cfg = BatchConfig { jobs: 1, quiet: false, json: false, use_cache: false, spawn_error_at: None };
        let mut out = Vec::new();
        assert_eq!(run_batch_collected_to(files, errors, cfg, &mut out).unwrap(), 0);
    }

    // 2. Tree whose only links are non-candidates (`other.txt -> item`, `dirlink -> sub`, and a
    // dangling `broken.txt -> missing`), plus relative in-tree link, broken `.docx` link, and
    // escaping absolute link under an uncanonicalizable root.
    {
        let scratch = BatchScratch::new("uncanon-links");
        let tree = scratch.0.join("tree");
        let outside = scratch.0.join("outside");
        std::fs::create_dir_all(tree.join("sub")).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        let doc = tree.join("good.docx");
        let item = tree.join("item");
        std::fs::write(&doc, &pass_bytes).unwrap();
        std::fs::write(&item, &pass_bytes).unwrap();
        std::os::unix::fs::symlink("item", tree.join("other.txt")).unwrap();
        std::os::unix::fs::symlink("sub", tree.join("dirlink")).unwrap();
        let broken_txt = tree.join("broken.txt");
        std::os::unix::fs::symlink("missing", &broken_txt).unwrap();

        let (files, errors) = collect_batch_files_with_controls(std::slice::from_ref(&tree), true, |_| {});
        assert!(errors.is_empty(), "non-candidate links (including dangling) must be ignored silently: {errors:?}");
        let paths: Vec<PathBuf> = files.into_iter().map(|f| f.path).collect();
        assert_eq!(paths, vec![doc.clone()]);

        // A relative in-tree eligible file link stays inside `root_fd` and succeeds without
        // needing root canonicalization.
        let rel_link = tree.join("linked.docx");
        std::os::unix::fs::symlink("item", &rel_link).unwrap();
        let (files, errors) = collect_batch_files_with_controls(std::slice::from_ref(&tree), true, |_| {});
        assert!(errors.is_empty(), "relative in-tree link must not need canonicalize: {errors:?}");
        let paths: Vec<PathBuf> = files.into_iter().map(|f| f.path).collect();
        assert_eq!(paths, vec![doc.clone(), rel_link.clone()]);

        // A broken `.docx` link preserves base's `cannot read file metadata:` error without
        // canonicalizing the root.
        let broken_docx = tree.join("broken.docx");
        std::os::unix::fs::symlink("missing", &broken_docx).unwrap();
        // An absolute or escaping eligible file link under an uncanonicalizable root must FAIL
        // CLOSED (never admitted unverified).
        let outside_doc = outside.join("secret.docx");
        std::fs::write(&outside_doc, b"not a zip").unwrap();
        let abs_escape = tree.join("escape.docx");
        let up_escape = tree.join("up-escape.docx");
        std::os::unix::fs::symlink(&outside_doc, &abs_escape).unwrap();
        std::os::unix::fs::symlink("../outside/secret.docx", &up_escape).unwrap();

        let (files, errors) = collect_batch_files_with_controls(std::slice::from_ref(&tree), true, |_| {});
        let paths: Vec<PathBuf> = files.into_iter().map(|f| f.path).collect();
        assert_eq!(paths, vec![doc, rel_link], "unverified links must never be admitted: {paths:?}");
        assert!(!errors.iter().any(|(p, _)| p == &broken_txt), "dangling non-.docx link must stay ignored: {errors:?}");
        for expected in [&broken_docx, &abs_escape, &up_escape] {
            assert!(
                errors.iter().any(|(p, msg)| p == expected && msg.starts_with("cannot read file metadata:")),
                "expected fail-closed metadata error for {}: {errors:?}",
                expected.display()
            );
        }
    }
}

/// A listable, non-searchable (`chmod 0444`) directory emits the raw OS permission error for a
/// walked regular `.docx` file (matching base) while preserving the `cannot read file metadata: `
/// prefix for a walked symlink failure.
#[cfg(unix)]
#[test]
fn batch_unsearchable_directory_emits_raw_error_for_regular_file_and_prefixed_error_for_symlink() {
    use crate::validate_batch::{BatchConfig, run_batch_to};
    use std::os::unix::fs::PermissionsExt;

    let scratch = BatchScratch::new("unsearchable-dir");
    let list = scratch.0.join("list");
    std::fs::create_dir_all(&list).unwrap();
    let reg = list.join("a-file.docx");
    let link = list.join("b-link.docx");
    std::fs::write(&reg, validate_fixture_zip(&[])).unwrap();
    std::os::unix::fs::symlink(&reg, &link).unwrap();

    let original = std::fs::metadata(&list).unwrap().permissions();
    std::fs::set_permissions(&list, std::fs::Permissions::from_mode(0o444)).unwrap();
    let stat_while_locked = std::fs::symlink_metadata(&reg);

    let text_cfg = BatchConfig { jobs: 1, quiet: false, json: false, use_cache: false, spawn_error_at: None };
    let mut text_out = Vec::new();
    let text_res = run_batch_to(std::slice::from_ref(&list), text_cfg, &mut text_out);

    let json_cfg = BatchConfig { jobs: 1, quiet: false, json: true, use_cache: false, spawn_error_at: None };
    let mut json_out = Vec::new();
    let json_res = run_batch_to(std::slice::from_ref(&list), json_cfg, &mut json_out);

    std::fs::set_permissions(&list, original).unwrap();

    if let Err(os_err) = stat_while_locked {
        let raw_err = os_err.to_string();
        assert_eq!(text_res.unwrap(), 1);
        assert_eq!(json_res.unwrap(), 1);

        let text = String::from_utf8(text_out).unwrap();
        let tlines: Vec<&str> = text.lines().collect();
        assert_eq!(tlines.len(), 3, "{text}");
        assert_eq!(tlines[0], format!("{}: ERROR {raw_err}", reg.display()), "regular file must emit raw OS error");
        assert_eq!(tlines[1], format!("{}: ERROR cannot read file metadata: {raw_err}", link.display()), "walked symlink must keep metadata prefix");
        assert!(tlines[2].starts_with("2 files: 0 passed, 0 failed, 0 incomplete, 2 errors"), "{text}");

        let jsonl = String::from_utf8(json_out).unwrap();
        let jlines: Vec<&str> = jsonl.lines().collect();
        assert_eq!(jlines.len(), 3, "{jsonl}");
        let reg_row: Value = serde_json::from_str(jlines[0]).unwrap();
        let link_row: Value = serde_json::from_str(jlines[1]).unwrap();
        assert_eq!(reg_row["error"], raw_err);
        assert_eq!(link_row["error"], format!("cannot read file metadata: {raw_err}"));
    }
}

/// `validate --help` documents the file-link split (explicit operands vs walk-discovered
/// containment) and that a walk of only outside links exits 0 with 0 files.
#[test]
fn validate_help_documents_symlink_policy_split() {
    let parse = |argv: &[&str]| crate::args::parse(&argv.iter().map(OsString::from).collect::<Vec<_>>());
    let help = parse(&["validate", "--help"]).unwrap_err().render().to_string();
    assert!(help.contains("directory symlinks"), "{help}");
    assert!(help.contains("Explicit") && help.contains("file-symlink"), "{help}");
    assert!(help.contains("walk-discovered") && help.contains("within the walked folder"), "{help}");
    assert!(help.contains("exits") && help.contains("0 files"), "{help}");
}

/// Option (a) Windows abstraction-boundary coverage (runs on macOS and Windows): exercises the
/// exact `windows_compat` discovery and validation path active on Windows under option (a),
/// verifying ordinary files and folders collect and PASS with exit 0, depth > 64 reports the
/// nesting limit, and dangling/looping non-`.docx` symlinks are ignored while dangling `.docx`
/// candidates keep the pushed head's metadata error.
#[test]
fn windows_compat_discovery_and_validation_matches_pushed_head_and_ignores_non_docx_dangling_symlinks() {
    use crate::validate_batch::windows_compat::{RawPathKind, classify_path, collect_docx, is_windows_dangling_or_loop, validate_path};

    // Windows symlink error predicate: ignore only NotFound and ERROR_CANT_RESOLVE_FILENAME (1921);
    // preserve permission denied (5) and filename-too-long (206).
    assert!(is_windows_dangling_or_loop(std::io::ErrorKind::NotFound, Some(2)));
    assert!(is_windows_dangling_or_loop(std::io::ErrorKind::NotFound, Some(3)));
    assert!(is_windows_dangling_or_loop(std::io::ErrorKind::Other, Some(1921)));
    assert!(!is_windows_dangling_or_loop(std::io::ErrorKind::PermissionDenied, Some(5)));
    assert!(!is_windows_dangling_or_loop(std::io::ErrorKind::Other, Some(206)));

    let scratch = BatchScratch::new("win-compat");
    let tree = scratch.0.join("tree");
    let sub = tree.join("sub");
    std::fs::create_dir_all(&sub).unwrap();

    let pass_bytes = validate_fixture_zip(&[]);
    let doc_a = tree.join("a.docx");
    let doc_b = sub.join("b.DOCX");
    let note = tree.join("readme.txt");
    std::fs::write(&doc_a, &pass_bytes).unwrap();
    std::fs::write(&doc_b, &pass_bytes).unwrap();
    std::fs::write(&note, b"ignore me").unwrap();

    assert_eq!(classify_path(&tree).unwrap(), RawPathKind::RealDir);
    assert_eq!(classify_path(&doc_a).unwrap(), RawPathKind::File);
    assert!(classify_path(&scratch.0.join("missing.docx")).is_err());

    #[cfg(unix)]
    {
        // Dangling and looping non-`.docx` symlinks plus directory symlinks must be skipped
        // silently by `windows_compat::collect_docx`.
        std::os::unix::fs::symlink("missing", tree.join("dangling.txt")).unwrap();
        std::os::unix::fs::symlink("loop-b", tree.join("loop-a")).unwrap();
        std::os::unix::fs::symlink("loop-a", tree.join("loop-b")).unwrap();
        std::os::unix::fs::symlink(&sub, tree.join("dir-link")).unwrap();
        std::os::unix::fs::symlink(&sub, tree.join("dir-link.docx")).unwrap();
        assert_eq!(classify_path(&tree.join("dir-link")).unwrap(), RawPathKind::DirSymlink);
    }

    let mut files = Vec::new();
    let mut errors = Vec::new();
    collect_docx(&tree, 0, &mut files, &mut errors);
    files.sort();
    assert!(errors.is_empty(), "stable tree with only non-.docx dangling links must have 0 errors: {errors:?}");
    assert_eq!(files, [doc_a.as_path(), doc_b.as_path()]);

    let cache = wordcraft_validate::PartCache::new();
    for path in &files {
        assert_eq!(validate_path(path, None).unwrap().verdict, wordcraft_validate::Verdict::Pass);
        assert_eq!(validate_path(path, Some(&cache)).unwrap().verdict, wordcraft_validate::Verdict::Pass);
    }

    // Dangling and looping `.docx` candidates keep the pushed head's metadata error, and valid
    // non-`.docx` symlinks whose metadata lookup fails for non-dangling/non-looping reasons (such
    // as traversing a directory without search permission) ALSO keep the pushed head's error.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;

        let broken_docx = tree.join("broken.docx");
        let loop_docx = tree.join("loop.docx");
        std::os::unix::fs::symlink("missing", &broken_docx).unwrap();
        std::os::unix::fs::symlink("loop.docx", &loop_docx).unwrap();

        let locked_dir = scratch.0.join("locked");
        std::fs::create_dir(&locked_dir).unwrap();
        let locked_target = locked_dir.join("target.txt");
        std::fs::write(&locked_target, b"ok").unwrap();
        let blocked_txt = tree.join("blocked.txt");
        std::os::unix::fs::symlink(&locked_target, &blocked_txt).unwrap();
        let orig_perms = std::fs::metadata(&locked_dir).unwrap().permissions();
        std::fs::set_permissions(&locked_dir, std::fs::Permissions::from_mode(0o644)).unwrap();
        let probe = std::fs::metadata(&blocked_txt);

        let mut files2 = Vec::new();
        let mut errors2 = Vec::new();
        collect_docx(&tree, 0, &mut files2, &mut errors2);
        std::fs::set_permissions(&locked_dir, orig_perms).unwrap();

        files2.sort();
        errors2.sort();
        assert_eq!(files2, vec![doc_a, doc_b]);
        assert!(errors2.iter().any(|(p, msg)| p == &broken_docx && msg.starts_with("cannot read file metadata:")), "{errors2:?}");
        assert!(errors2.iter().any(|(p, msg)| p == &loop_docx && msg.starts_with("cannot read file metadata:")), "{errors2:?}");
        if let Err(os_err) = probe {
            assert_eq!(errors2.len(), 3, "{errors2:?}");
            assert!(
                errors2.iter().any(|(p, msg)| p == &blocked_txt && msg == &format!("cannot read file metadata: {os_err}")),
                "windows_compat must preserve non-dangling permission error on valid .txt symlink: {errors2:?}"
            );
        } else {
            assert_eq!(errors2.len(), 2, "{errors2:?}");
        }
    }

    // Depth > 64 reports `directory nesting limit exceeded` before `read_dir`.
    let deep_root = scratch.0.join("deep");
    let mut deepest = deep_root.clone();
    for _ in 0..65 {
        deepest.push("x");
    }
    std::fs::create_dir_all(&deepest).unwrap();
    let mut deep_files = Vec::new();
    let mut deep_errors = Vec::new();
    collect_docx(&deep_root, 0, &mut deep_files, &mut deep_errors);
    assert!(deep_files.is_empty());
    assert_eq!(deep_errors, vec![(deepest, "directory nesting limit exceeded".to_string())]);
}

/// Finding 5 regression (unit): during a walk, dangling or looping symlinks whose name is not a
/// `.docx` candidate are ignored with no ERROR row and no effect on counts or exit status, while
/// dangling/looping `.docx` candidates and explicit broken operands retain per-file errors.
#[cfg(unix)]
#[test]
fn batch_walk_ignores_dangling_and_looping_non_docx_symlinks_but_errors_on_docx_candidates() {
    use crate::validate_batch::{BatchConfig, run_batch_to};

    let scratch = BatchScratch::new("dangling-walk");
    let tree = scratch.0.join("tree");
    let sub = tree.join("sub");
    std::fs::create_dir_all(&sub).unwrap();
    let good = tree.join("a-good.docx");
    std::fs::write(&good, validate_fixture_zip(&[])).unwrap();

    // Dangling and looping non-`.docx` symlinks (plus a directory symlink named `*.docx`).
    std::os::unix::fs::symlink("missing-target", tree.join("dangling.txt")).unwrap();
    std::os::unix::fs::symlink("missing-target", tree.join("dangling-no-ext")).unwrap();
    std::os::unix::fs::symlink("user@host.1234", tree.join(".#lockfile")).unwrap();
    std::os::unix::fs::symlink("loop-b", sub.join("loop-a")).unwrap();
    std::os::unix::fs::symlink("loop-a", sub.join("loop-b")).unwrap();
    std::os::unix::fs::symlink("self-loop", tree.join("self-loop")).unwrap();
    std::os::unix::fs::symlink(&sub, tree.join("dir-link.docx")).unwrap();

    for json in [false, true] {
        let cfg = BatchConfig { jobs: 2, quiet: false, json, use_cache: true, spawn_error_at: None };
        let mut out = Vec::new();
        assert_eq!(run_batch_to(std::slice::from_ref(&tree), cfg, &mut out).unwrap(), 0, "json={json}");
        let text = String::from_utf8(out).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 2, "only good.docx + summary expected (json={json}): {text}");
        if json {
            let row: Value = serde_json::from_str(lines[0]).unwrap();
            assert_eq!(row["verdict"], "Pass");
            let summary: Value = serde_json::from_str(lines[1]).unwrap();
            assert_eq!(
                (summary["summary"]["files"].as_u64(), summary["summary"]["passed"].as_u64(), summary["summary"]["errors"].as_u64()),
                (Some(1), Some(1), Some(0))
            );
        } else {
            assert!(lines[0].contains("a-good.docx: PASS (0 findings)"), "{text}");
            assert!(lines[1].starts_with("1 files: 1 passed, 0 failed, 0 incomplete, 0 errors"), "{text}");
        }
    }

    // Dangling and looping `.docx` candidates inside the same walk keep pushed-head ERROR rows.
    let broken_lower = tree.join("b-broken.docx");
    let broken_upper = sub.join("c-BROKEN.DOCX");
    let loop_docx = tree.join("d-loop.docx");
    std::os::unix::fs::symlink("missing-doc", &broken_lower).unwrap();
    std::os::unix::fs::symlink("missing-doc", &broken_upper).unwrap();
    std::os::unix::fs::symlink("d-loop.docx", &loop_docx).unwrap();

    for json in [false, true] {
        let cfg = BatchConfig { jobs: 2, quiet: false, json, use_cache: true, spawn_error_at: None };
        let mut out = Vec::new();
        assert_eq!(run_batch_to(std::slice::from_ref(&tree), cfg, &mut out).unwrap(), 1, "json={json}");
        let text = String::from_utf8(out).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 5, "1 good + 3 broken .docx + summary (json={json}): {text}");
        assert!(!text.contains("dangling.txt") && !text.contains("loop-a") && !text.contains("self-loop") && !text.contains(".#lockfile"), "{text}");
        if json {
            let summary: Value = serde_json::from_str(lines[4]).unwrap();
            assert_eq!(summary["summary"]["files"], 4);
            assert_eq!(summary["summary"]["passed"], 1);
            assert_eq!(summary["summary"]["errors"], 3);
            for line in &lines[1..4] {
                let row: Value = serde_json::from_str(line).unwrap();
                assert!(row["error"].as_str().is_some_and(|e| e.starts_with("cannot read file metadata:")), "{row}");
            }
        } else {
            assert!(lines[4].starts_with("4 files: 1 passed, 0 failed, 0 incomplete, 3 errors"), "{text}");
        }
    }

    // Explicit broken non-`.docx` symlink operand still yields a per-operand error.
    let explicit_broken = scratch.0.join("explicit-broken.txt");
    std::os::unix::fs::symlink("missing-explicit", &explicit_broken).unwrap();
    let cfg = BatchConfig { jobs: 1, quiet: false, json: true, use_cache: false, spawn_error_at: None };
    let mut out = Vec::new();
    assert_eq!(run_batch_to(&[good, explicit_broken], cfg, &mut out).unwrap(), 1);
    let text = String::from_utf8(out).unwrap();
    assert!(text.contains("explicit-broken.txt") && text.contains("\"error\":"), "{text}");
}

/// Bounded directory-relative fixture helpers for overlong-path tests: derive scratch directory
/// names, per-component name limits, and pathname limits at runtime via `mkdirat`/`statat`/`openat`
/// probes, construct deep trees one short segment at a time (never `cd`-ing through an accumulated
/// path), and record every created entry for bounded-descriptor deepest-first teardown before any
/// creation begins.
#[cfg(unix)]
mod overlong_fixture {
    use std::io::Write;
    use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
    use std::path::{Path, PathBuf};
    use std::rc::Rc;

    use rustix::fs::{AtFlags, CWD, Mode, OFlags, mkdirat, openat, statat, symlinkat, unlinkat};
    use rustix::io::Errno;

    // Match validate_batch's MAX_DIR_DEPTH (64): the walker reads a parent directory at depth 64
    // and reports `ENAMETOOLONG` on a depth-64 child directory or symlink before hitting depth 65.
    const MAX_DIR_DEPTH: usize = 64;
    const INITIAL_SEG_LEN: usize = 180;
    const MAX_SCRATCH_COLLISION_ATTEMPTS: u64 = 4_096;
    // Resource budget for upward component probing so a hypothetical host with neither a component
    // limit nor a pathname limit cannot drive unbounded allocation. This is an explicit resource
    // safeguard, never reported as a measured host limit.
    const UPWARD_PROBE_BYTE_BUDGET: usize = 16 << 20;

    fn encode_base36(mut value: u64) -> String {
        const ALPHABET: &[u8; 36] = b"0123456789abcdefghijklmnopqrstuvwxyz";
        if value == 0 {
            return String::from("0");
        }
        let mut rev = Vec::new();
        while value > 0 {
            rev.push(ALPHABET[(value % 36) as usize]);
            value /= 36;
        }
        rev.reverse();
        String::from_utf8(rev).unwrap()
    }

    fn encode_fixed_base36(mut value: u64, len: usize) -> String {
        const ALPHABET: &[u8; 36] = b"0123456789abcdefghijklmnopqrstuvwxyz";
        let mut buf = vec![b'0'; len];
        for slot in buf.iter_mut().rev() {
            *slot = ALPHABET[(value % 36) as usize];
            value /= 36;
        }
        String::from_utf8(buf).unwrap()
    }

    fn fixed_base36_name(seed: u64, start_n: u64, attempt: u64, len: usize) -> String {
        let slot = match 36u64.checked_pow(u32::try_from(len).unwrap_or(u32::MAX)) {
            Some(space) => (seed.wrapping_add(start_n) % space + attempt % space) % space,
            None => seed.wrapping_add(start_n).wrapping_add(attempt),
        };
        encode_fixed_base36(slot, len)
    }

    fn collision_limit_for_len(len: usize) -> u64 {
        match 36u64.checked_pow(u32::try_from(len).unwrap_or(u32::MAX)) {
            Some(space) => space.min(MAX_SCRATCH_COLLISION_ATTEMPTS),
            None => MAX_SCRATCH_COLLISION_ATTEMPTS,
        }
    }

    fn assert_collision_budget(base: &Path, cap: Option<usize>, attempts: u64) {
        match cap {
            None => assert!(
                attempts < MAX_SCRATCH_COLLISION_ATTEMPTS,
                "exceeded {MAX_SCRATCH_COLLISION_ATTEMPTS} EEXIST collision retries creating scratch directory in {}",
                base.display()
            ),
            Some(len) => {
                let limit = collision_limit_for_len(len);
                if Some(limit) == 36u64.checked_pow(u32::try_from(len).unwrap_or(u32::MAX)) {
                    assert!(attempts < limit, "exhausted all {limit} {len}-byte scratch directory names in {}", base.display());
                } else {
                    assert!(
                        attempts < limit,
                        "exceeded {limit} EEXIST collision retries creating {len}-byte scratch directory in {}",
                        base.display()
                    );
                }
            }
        }
    }

    struct TempDirGuard(Option<PathBuf>);

    impl TempDirGuard {
        fn new(dir: PathBuf) -> Self {
            Self(Some(dir))
        }

        fn path(&self) -> &Path {
            self.0.as_deref().expect("TempDirGuard already disarmed")
        }

        fn disarm(&mut self) -> PathBuf {
            self.0.take().expect("TempDirGuard already disarmed")
        }
    }

    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            if let Some(dir) = &self.0 {
                let _ = unlinkat(CWD, dir, AtFlags::REMOVEDIR);
            }
        }
    }

    enum RootFit {
        Fit { root_name: &'static str, child_name: Option<&'static str> },
        PathTooLong,
        ComponentTooLong,
    }

    fn probe_child_fit(cleanup: &mut DeepDirCleanup, root_fd: BorrowedFd<'_>, root_path: &Path, child_name: &str) -> Result<bool, Errno> {
        match cleanup.mkdir_at(&[], root_fd, child_name) {
            Ok(()) => {
                let fits = dir_path_within_host_limit(CWD, &root_path.join(child_name));
                cleanup.rmdir_last_at(root_fd, child_name).unwrap();
                Ok(fits)
            }
            Err(Errno::NAMETOOLONG) => Err(Errno::NAMETOOLONG),
            Err(other) => panic!("unexpected mkdirat error probing {child_name:?}: {}", std::io::Error::from(other)),
        }
    }

    fn try_fit_absolute_root_with_child(
        cleanup: &mut DeepDirCleanup,
        scratch_dir: &Path,
        root_candidates: &[&'static str],
        child_candidates: &[&'static str],
        allow_fallback_on_path_limit: bool,
    ) -> RootFit {
        let mut saw_path_too_long = false;
        for &child_name in child_candidates {
            for &root_name in root_candidates {
                match cleanup.try_create_root(root_name) {
                    Ok(()) => {}
                    Err(Errno::NAMETOOLONG) => continue,
                    Err(other) => panic!("create root {root_name} in {}: {}", scratch_dir.display(), std::io::Error::from(other)),
                }
                let root_path = scratch_dir.join(root_name);
                if !dir_path_within_host_limit(CWD, &root_path) {
                    cleanup.remove_root().unwrap();
                    saw_path_too_long = true;
                    if !allow_fallback_on_path_limit {
                        return RootFit::PathTooLong;
                    }
                    continue;
                }
                let root_fd = cleanup.open_root_fd().unwrap();
                match probe_child_fit(cleanup, root_fd.as_fd(), &root_path, child_name) {
                    Ok(true) => return RootFit::Fit { root_name, child_name: Some(child_name) },
                    Ok(false) => {
                        drop(root_fd);
                        cleanup.remove_root().unwrap();
                        saw_path_too_long = true;
                        if !allow_fallback_on_path_limit {
                            return RootFit::PathTooLong;
                        }
                    }
                    Err(Errno::NAMETOOLONG) => {
                        drop(root_fd);
                        cleanup.remove_root().unwrap();
                        break;
                    }
                    Err(other) => panic!("unexpected error probing {child_name:?}: {}", std::io::Error::from(other)),
                }
            }
        }
        if saw_path_too_long { RootFit::PathTooLong } else { RootFit::ComponentTooLong }
    }

    fn try_fit_root_in_scratch(
        cleanup: &mut DeepDirCleanup,
        scratch_dir: &Path,
        root_candidates: &[&'static str],
        probe_absolute_root: bool,
        absolute_child_candidates: &[&'static str],
        allow_fallback_on_path_limit: bool,
    ) -> RootFit {
        if !probe_absolute_root {
            return match cleanup.create_root_from(root_candidates) {
                Ok(root_name) => RootFit::Fit { root_name, child_name: None },
                Err(e) if e.raw_os_error() == Some(Errno::NAMETOOLONG.raw_os_error()) => RootFit::ComponentTooLong,
                Err(other) => panic!("create root in {}: {other}", scratch_dir.display()),
            };
        }
        if !absolute_child_candidates.is_empty() {
            return try_fit_absolute_root_with_child(cleanup, scratch_dir, root_candidates, absolute_child_candidates, allow_fallback_on_path_limit);
        }
        let mut saw_path_too_long = false;
        for &root_name in root_candidates {
            match cleanup.try_create_root(root_name) {
                Ok(()) => {}
                Err(Errno::NAMETOOLONG) => continue,
                Err(other) => panic!("create root {root_name} in {}: {}", scratch_dir.display(), std::io::Error::from(other)),
            }
            if dir_path_within_host_limit(CWD, &scratch_dir.join(root_name)) {
                return RootFit::Fit { root_name, child_name: None };
            }
            cleanup.remove_root().unwrap();
            saw_path_too_long = true;
            if !allow_fallback_on_path_limit {
                return RootFit::PathTooLong;
            }
        }
        if saw_path_too_long { RootFit::PathTooLong } else { RootFit::ComponentTooLong }
    }

    /// Create a compact unique scratch directory inside `base` and its root directory relative to
    /// the scratch descriptor. Retries on `EEXIST` with a strict retry budget on every branch,
    /// shrinks the scratch name on `ENAMETOOLONG`, and when `probe_absolute_root` is true ensures
    /// the complete root (and optional immediate child) path fits from `CWD`.
    pub(super) fn create_compact_scratch(
        base: &Path,
        root_candidates: &[&'static str],
        probe_absolute_root: bool,
        absolute_child_candidates: &[&'static str],
    ) -> (PathBuf, DeepDirCleanup, &'static str, Option<&'static str>) {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        assert!(!root_candidates.is_empty(), "at least one root candidate is required");
        let pid = std::process::id();
        let pid36 = encode_base36(u64::from(pid));
        // Spread initial shortened names across concurrent processes while preserving a full-period
        // step (+1 per retry) so collision retries visit every candidate before exhausting the space.
        let seed = u64::from(pid).wrapping_mul(0x9e37_79b9_7f4a_7c15);
        let mut cap: Option<(usize, u64)> = None;
        let mut attempts: u64 = 0;
        loop {
            let name = match cap {
                None => {
                    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed) as u64;
                    format!("w{pid36}-{}", encode_base36(n))
                }
                Some((len, start_n)) => fixed_base36_name(seed, start_n, attempts, len),
            };
            let tried_len = name.len();
            let dir = base.join(&name);
            match mkdirat(CWD, &dir, Mode::RWXU) {
                Ok(()) => {
                    let mut guard = TempDirGuard::new(dir);
                    let mut cleanup = DeepDirCleanup::new(guard.path().to_path_buf());
                    let allow_fallback = tried_len == 1;
                    match try_fit_root_in_scratch(
                        &mut cleanup,
                        guard.path(),
                        root_candidates,
                        probe_absolute_root,
                        absolute_child_candidates,
                        allow_fallback,
                    ) {
                        RootFit::Fit { root_name, child_name } => return (guard.disarm(), cleanup, root_name, child_name),
                        RootFit::PathTooLong => {
                            assert!(
                                tried_len > 1,
                                "temporary directory {} leaves no pathname room for scratch + root ({root_candidates:?}) and child ({absolute_child_candidates:?}) within host pathname limit",
                                base.display()
                            );
                            let start_n = match cap {
                                Some((_, start_n)) => start_n,
                                None => NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed) as u64,
                            };
                            cap = Some((tried_len - 1, start_n));
                            attempts = 0;
                        }
                        RootFit::ComponentTooLong => panic!(
                            "host component name limit rejected all root/child candidates ({root_candidates:?}, {absolute_child_candidates:?})"
                        ),
                    }
                }
                Err(Errno::EXIST) => {
                    attempts += 1;
                    assert_collision_budget(base, cap.map(|(len, _)| len), attempts);
                }
                Err(Errno::NAMETOOLONG) => {
                    assert!(tried_len > 1, "temporary directory {} rejected even a 1-byte scratch directory name with ENAMETOOLONG", base.display());
                    let start_n = match cap {
                        Some((_, start_n)) => start_n,
                        None => NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed) as u64,
                    };
                    cap = Some((tried_len - 1, start_n));
                    attempts = 0;
                }
                Err(other) => panic!("scratch dir {}: {}", dir.display(), std::io::Error::from(other)),
            }
        }
    }

    #[derive(Clone, Copy)]
    enum EntryKind {
        Dir,
        NonDir,
    }

    struct CreatedEntry {
        components: Vec<Rc<str>>,
        kind: EntryKind,
    }

    pub(super) struct DeepDirCleanup {
        scratch: PathBuf,
        root_name: Option<String>,
        entries: Vec<CreatedEntry>,
    }

    impl DeepDirCleanup {
        pub(super) fn new(scratch: PathBuf) -> Self {
            Self { scratch, root_name: None, entries: Vec::new() }
        }

        fn try_create_root(&mut self, name: &str) -> rustix::io::Result<()> {
            assert!(self.root_name.is_none(), "DeepDirCleanup root already created");
            let scratch_fd = open_dir_fd(CWD, &self.scratch)?;
            mkdirat(&scratch_fd, name, Mode::RWXU)?;
            self.root_name = Some(name.to_owned());
            Ok(())
        }

        pub(super) fn create_root_from<'a>(&mut self, candidates: &[&'a str]) -> std::io::Result<&'a str> {
            for &candidate in candidates {
                match self.try_create_root(candidate) {
                    Ok(()) => return Ok(candidate),
                    Err(Errno::NAMETOOLONG) => continue,
                    Err(other) => return Err(std::io::Error::from(other)),
                }
            }
            Err(std::io::Error::from(Errno::NAMETOOLONG))
        }

        fn remove_root(&mut self) -> rustix::io::Result<()> {
            self.clear_entries();
            if let Some(root_name) = self.root_name.as_deref() {
                let scratch_fd = open_dir_fd(CWD, &self.scratch)?;
                unlinkat(&scratch_fd, root_name, AtFlags::REMOVEDIR)?;
                self.root_name = None;
            }
            Ok(())
        }

        pub(super) fn open_root_fd(&self) -> rustix::io::Result<OwnedFd> {
            let root_name = self.root_name.as_deref().expect("DeepDirCleanup root not created");
            let scratch_fd = open_dir_fd(CWD, &self.scratch)?;
            open_dir_fd(&scratch_fd, root_name)
        }

        fn record(&mut self, parent_components: &[Rc<str>], name: Rc<str>, kind: EntryKind) {
            let mut components = Vec::with_capacity(parent_components.len() + 1);
            components.extend(parent_components.iter().cloned());
            components.push(name);
            self.entries.push(CreatedEntry { components, kind });
        }

        fn mkdir_at(&mut self, parent_components: &[Rc<str>], parent_fd: BorrowedFd<'_>, name: &str) -> rustix::io::Result<()> {
            mkdirat(parent_fd, name, Mode::RWXU)?;
            self.record(parent_components, Rc::from(name), EntryKind::Dir);
            Ok(())
        }

        fn mkdir_rc_at(&mut self, parent_components: &[Rc<str>], parent_fd: BorrowedFd<'_>, name: &Rc<str>) -> rustix::io::Result<()> {
            mkdirat(parent_fd, name.as_ref(), Mode::RWXU)?;
            self.record(parent_components, Rc::clone(name), EntryKind::Dir);
            Ok(())
        }

        fn rmdir_last_at(&mut self, parent_fd: BorrowedFd<'_>, name: &str) -> rustix::io::Result<()> {
            unlinkat(parent_fd, name, AtFlags::REMOVEDIR)?;
            let popped = self.entries.pop();
            debug_assert!(popped.as_ref().is_some_and(|e| matches!(e.kind, EntryKind::Dir) && e.components.last().map(Rc::as_ref) == Some(name)));
            Ok(())
        }

        fn clear_entries(&mut self) {
            if let Some(root_name) = self.root_name.as_deref() {
                while let Some(entry) = self.entries.last() {
                    remove_recorded_entry(&self.scratch, root_name, entry).unwrap();
                    self.entries.pop();
                }
            }
        }

        pub(super) fn try_write_file_at(
            &mut self,
            parent_components: &[Rc<str>],
            dir_fd: BorrowedFd<'_>,
            name: &str,
            bytes: &[u8],
        ) -> rustix::io::Result<()> {
            let fd = openat(dir_fd, name, OFlags::WRONLY | OFlags::CREATE | OFlags::TRUNC | OFlags::CLOEXEC, Mode::RUSR | Mode::WUSR)?;
            self.record(parent_components, Rc::from(name), EntryKind::NonDir);
            let mut file = std::fs::File::from(fd);
            file.write_all(bytes).unwrap();
            Ok(())
        }

        pub(super) fn write_file_at(&mut self, parent_components: &[Rc<str>], dir_fd: BorrowedFd<'_>, name: &str, bytes: &[u8]) {
            self.try_write_file_at(parent_components, dir_fd, name, bytes).unwrap();
        }

        pub(super) fn symlink_at(&mut self, parent_components: &[Rc<str>], dir_fd: BorrowedFd<'_>, target: &str, link_name: &str) {
            symlinkat(target, dir_fd, link_name).unwrap();
            self.record(parent_components, Rc::from(link_name), EntryKind::NonDir);
        }
    }

    impl Drop for DeepDirCleanup {
        fn drop(&mut self) {
            if let Some(root_name) = self.root_name.as_deref() {
                for entry in self.entries.iter().rev() {
                    let _ = remove_recorded_entry(&self.scratch, root_name, entry);
                }
                if let Ok(scratch_fd) = open_dir_fd(CWD, &self.scratch) {
                    let _ = unlinkat(&scratch_fd, root_name, AtFlags::REMOVEDIR);
                }
            }
        }
    }

    fn remove_recorded_entry(scratch: &Path, root_name: &str, entry: &CreatedEntry) -> rustix::io::Result<()> {
        let Some((leaf, parents)) = entry.components.split_last() else {
            return Ok(());
        };
        let mut dir_fd = open_dir_fd(CWD, scratch)?;
        let root_fd = open_dir_fd(&dir_fd, root_name)?;
        dir_fd = root_fd;
        for parent in parents {
            let next_fd = open_dir_fd(&dir_fd, parent.as_ref())?;
            dir_fd = next_fd;
        }
        let flags = match entry.kind {
            EntryKind::Dir => AtFlags::REMOVEDIR,
            EntryKind::NonDir => AtFlags::empty(),
        };
        unlinkat(&dir_fd, leaf.as_ref(), flags)
    }

    pub(super) fn open_dir_fd<P: rustix::path::Arg, Fd: AsFd>(dir_fd: Fd, path: P) -> rustix::io::Result<OwnedFd> {
        openat(dir_fd, path, OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC, Mode::empty())
    }

    fn choose_fitting_name(max_component_len: usize, candidates: &[&'static str], kind: &str) -> &'static str {
        candidates
            .iter()
            .copied()
            .find(|name| name.len() <= max_component_len)
            .unwrap_or_else(|| panic!("host component name limit ({max_component_len}) cannot fit any {kind} candidate ({candidates:?})"))
    }

    pub(super) struct PopulatedTailNames {
        pub(super) doc_one: &'static str,
        pub(super) doc_two: &'static str,
        pub(super) dangling_target: &'static str,
        pub(super) dangling_link: &'static str,
    }

    /// Choose populated-tail entry names that fit the probed host component limit while preserving
    /// file types (two `.docx` documents and a dangling non-`.docx` symlink). A host whose
    /// component limit is below 6 bytes cannot represent any `.docx` filename (`1.docx`).
    pub(super) fn choose_populated_tail_names(max_component_len: usize) -> PopulatedTailNames {
        let (doc_one, doc_two) = if max_component_len >= "one.docx".len() {
            ("one.docx", "two.docx")
        } else if max_component_len >= "1.docx".len() {
            ("1.docx", "2.docx")
        } else {
            panic!("host component name limit ({max_component_len}) cannot represent a .docx filename (minimum 6 bytes)");
        };
        let dangling_link = choose_fitting_name(max_component_len, &["dangling.txt", "d.txt", "d"], "dangling symlink");
        let dangling_target = choose_fitting_name(max_component_len, &["missing-target", "missing", "m"], "dangling target");
        PopulatedTailNames { doc_one, doc_two, dangling_target, dangling_link }
    }

    /// Probe the largest usable single-component directory name length in `1..=max_len` relative
    /// to `dir_fd`, so hosts with a per-component name limit below `max_len` never fail on the
    /// first `mkdirat`.
    fn probe_max_component_len(
        cleanup: &mut DeepDirCleanup,
        parent_components: &[Rc<str>],
        dir_fd: BorrowedFd<'_>,
        seg_byte: &str,
        max_len: usize,
    ) -> usize {
        let probe_buf = seg_byte.repeat(max_len);
        let mut try_len = |len: usize| -> bool {
            let probe = &probe_buf[..len];
            match cleanup.mkdir_at(parent_components, dir_fd, probe) {
                Ok(()) => {
                    cleanup.rmdir_last_at(dir_fd, probe).unwrap();
                    true
                }
                Err(Errno::NAMETOOLONG) => false,
                Err(other) => panic!("unexpected mkdirat error probing {len}-byte component: {}", std::io::Error::from(other)),
            }
        };

        if try_len(max_len) {
            return max_len;
        }
        let mut lo = 1usize;
        let mut hi = max_len.saturating_sub(1);
        let mut best = 0usize;
        while lo <= hi {
            let mid = lo + (hi - lo) / 2;
            if try_len(mid) {
                best = mid;
                lo = mid + 1;
            } else {
                hi = mid - 1;
            }
        }
        assert!(best > 0, "host rejected even a 1-byte directory name with ENAMETOOLONG");
        best
    }

    enum UpwardProbe {
        /// Host rejected `len + 1` on `mkdirat` with `ENAMETOOLONG`.
        ComponentLimit(usize),
        /// A single `len`-byte component already crosses the host pathname limit.
        ExceedsPath(usize),
        /// Upward probing exhausted its resource budget before observing either host limit.
        BudgetExhausted { largest_probed: usize, budget: usize },
    }

    /// Probe upward beyond `known_ok` when `MAX_DIR_DEPTH` levels of `known_ok`-byte segments did
    /// not cross the host's pathname limit. Stops on the host's response (single component crossing
    /// the pathname limit or `ENAMETOOLONG` component boundary) or reports `BudgetExhausted` if
    /// the resource budget is reached before either host limit is observed.
    fn probe_longer_component_len(
        cleanup: &mut DeepDirCleanup,
        probe_base_fd: BorrowedFd<'_>,
        dir_fd: BorrowedFd<'_>,
        dir_path: &Path,
        seg_byte: &str,
        known_ok: usize,
    ) -> UpwardProbe {
        probe_longer_component_len_with_budget(cleanup, probe_base_fd, dir_fd, dir_path, seg_byte, known_ok, UPWARD_PROBE_BYTE_BUDGET)
    }

    fn probe_longer_component_len_with_budget(
        cleanup: &mut DeepDirCleanup,
        probe_base_fd: BorrowedFd<'_>,
        dir_fd: BorrowedFd<'_>,
        dir_path: &Path,
        seg_byte: &str,
        known_ok: usize,
        budget: usize,
    ) -> UpwardProbe {
        enum ProbeOutcome {
            FitsPath,
            ExceedsPath,
            NameTooLong,
            OutOfBudget,
        }

        assert_eq!(seg_byte.len(), 1, "segment byte must be a 1-byte ASCII string");
        let fill = seg_byte.as_bytes()[0];
        let mut buf: Vec<u8> = Vec::new();

        let mut probe_len = |len: usize| -> ProbeOutcome {
            if len > budget {
                return ProbeOutcome::OutOfBudget;
            }
            if buf.len() < len {
                if buf.try_reserve(len - buf.len()).is_err() {
                    return ProbeOutcome::OutOfBudget;
                }
                buf.resize(len, fill);
            }
            let probe = std::str::from_utf8(&buf[..len]).unwrap();
            match cleanup.mkdir_at(&[], dir_fd, probe) {
                Ok(()) => {
                    let fits_path = dir_path_within_host_limit(probe_base_fd, &dir_path.join(probe));
                    cleanup.rmdir_last_at(dir_fd, probe).unwrap();
                    if fits_path { ProbeOutcome::FitsPath } else { ProbeOutcome::ExceedsPath }
                }
                Err(Errno::NAMETOOLONG) => ProbeOutcome::NameTooLong,
                Err(other) => panic!("unexpected mkdirat error probing {len}-byte component: {}", std::io::Error::from(other)),
            }
        };

        if known_ok >= budget {
            return UpwardProbe::BudgetExhausted { largest_probed: known_ok, budget };
        }
        match probe_len(known_ok + 1) {
            ProbeOutcome::NameTooLong => return UpwardProbe::ComponentLimit(known_ok),
            ProbeOutcome::ExceedsPath => return UpwardProbe::ExceedsPath(known_ok + 1),
            ProbeOutcome::OutOfBudget => return UpwardProbe::BudgetExhausted { largest_probed: known_ok, budget },
            ProbeOutcome::FitsPath => {}
        }

        let mut lo = known_ok + 1;
        if lo == budget {
            return UpwardProbe::BudgetExhausted { largest_probed: lo, budget };
        }
        let mut step = known_ok.saturating_mul(2).max(lo + 1).min(budget);
        let mut hi = loop {
            match probe_len(step) {
                ProbeOutcome::ExceedsPath => return UpwardProbe::ExceedsPath(step),
                ProbeOutcome::NameTooLong => break step - 1,
                ProbeOutcome::OutOfBudget => return UpwardProbe::BudgetExhausted { largest_probed: lo, budget },
                ProbeOutcome::FitsPath => {
                    lo = step;
                    if step == budget {
                        return UpwardProbe::BudgetExhausted { largest_probed: lo, budget };
                    }
                    step = step.saturating_mul(2).min(budget);
                }
            }
        };

        let mut best = lo;
        let mut search_lo = lo + 1;
        while search_lo <= hi {
            let mid = search_lo + (hi - search_lo) / 2;
            match probe_len(mid) {
                ProbeOutcome::ExceedsPath => return UpwardProbe::ExceedsPath(mid),
                ProbeOutcome::FitsPath => {
                    best = mid;
                    search_lo = mid + 1;
                }
                ProbeOutcome::NameTooLong => {
                    hi = mid - 1;
                }
                ProbeOutcome::OutOfBudget => return UpwardProbe::BudgetExhausted { largest_probed: best, budget },
            }
        }
        UpwardProbe::ComponentLimit(best)
    }

    pub(super) struct OverlongDescendant {
        pub(super) err_path: PathBuf,
        pub(super) tail_fd: OwnedFd,
        pub(super) tail_components: Vec<Rc<str>>,
        pub(super) enamed: String,
        pub(super) max_component_len: usize,
    }

    fn try_build_overlong_descendant_chain(
        cleanup: &mut DeepDirCleanup,
        probe_base_fd: BorrowedFd<'_>,
        mut cur_fd: OwnedFd,
        mut walk_path: PathBuf,
        seg_len: usize,
    ) -> Result<OverlongDescendant, usize> {
        let seg: Rc<str> = Rc::from("a".repeat(seg_len));
        let mut components = Vec::new();
        for _ in 0..MAX_DIR_DEPTH {
            cleanup.mkdir_rc_at(&components, cur_fd.as_fd(), &seg).unwrap();
            cur_fd = open_dir_fd(&cur_fd, seg.as_ref()).unwrap();
            components.push(Rc::clone(&seg));
            walk_path.push(seg.as_ref());
            match statat(probe_base_fd, &walk_path, AtFlags::SYMLINK_NOFOLLOW) {
                Ok(_) => continue,
                Err(Errno::NAMETOOLONG) => {
                    let open_err = open_dir_fd(probe_base_fd, &walk_path).unwrap_err();
                    assert_eq!(open_err, Errno::NAMETOOLONG, "openat({}) should also fail with ENAMETOOLONG", walk_path.display());
                    let enamed = std::io::Error::from(open_err).to_string();
                    return Ok(OverlongDescendant {
                        err_path: walk_path,
                        tail_fd: cur_fd,
                        tail_components: components,
                        enamed,
                        max_component_len: seg_len,
                    });
                }
                Err(other) => panic!("unexpected statat error probing {}: {}", walk_path.display(), std::io::Error::from(other)),
            }
        }
        Err(walk_path.as_os_str().len())
    }

    pub(super) fn create_overlong_descendant_chain(
        cleanup: &mut DeepDirCleanup,
        probe_base_fd: BorrowedFd<'_>,
        cur_fd: OwnedFd,
        walk_path: PathBuf,
    ) -> OverlongDescendant {
        let initial_path = walk_path.clone();
        let mut seg_len = probe_max_component_len(cleanup, &[], cur_fd.as_fd(), "a", INITIAL_SEG_LEN);
        let reached = match try_build_overlong_descendant_chain(cleanup, probe_base_fd, cur_fd, walk_path, seg_len) {
            Ok(desc) => return desc,
            Err(reached) => reached,
        };
        if seg_len == INITIAL_SEG_LEN {
            cleanup.clear_entries();
            let root_fd = cleanup.open_root_fd().unwrap();
            match probe_longer_component_len(cleanup, probe_base_fd, root_fd.as_fd(), &initial_path, "a", seg_len) {
                UpwardProbe::ComponentLimit(longer_len) | UpwardProbe::ExceedsPath(longer_len) if longer_len > seg_len => {
                    seg_len = longer_len;
                    match try_build_overlong_descendant_chain(cleanup, probe_base_fd, root_fd, initial_path, seg_len) {
                        Ok(desc) => return desc,
                        Err(retry_reached) => panic!(
                            "host pathname limit was not reached within {MAX_DIR_DEPTH} levels of {seg_len}-byte segments (reached {retry_reached} bytes)"
                        ),
                    }
                }
                UpwardProbe::ComponentLimit(_) | UpwardProbe::ExceedsPath(_) => {}
                UpwardProbe::BudgetExhausted { largest_probed, budget } => panic!(
                    "upward component probe exhausted its {budget}-byte resource budget at {largest_probed}-byte segments without observing a host component or pathname limit"
                ),
            }
        }
        panic!("host pathname limit was not reached within {MAX_DIR_DEPTH} levels of {seg_len}-byte segments (reached {reached} bytes)");
    }

    pub(super) struct NearLimitParent {
        pub(super) parent_path: PathBuf,
        pub(super) parent_fd: OwnedFd,
        pub(super) parent_components: Vec<Rc<str>>,
        pub(super) child_name: &'static str,
    }

    struct ParentDir<'a> {
        probe_base_fd: BorrowedFd<'a>,
        fd: BorrowedFd<'a>,
        path: &'a Path,
        components: &'a [Rc<str>],
    }

    struct ParentProbeSpec<'a> {
        child_name: &'static str,
        seg_byte: &'a str,
        coarse_len: usize,
    }

    fn dir_path_within_host_limit(probe_base_fd: BorrowedFd<'_>, path: &Path) -> bool {
        match statat(probe_base_fd, path, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(_) => {}
            Err(Errno::NAMETOOLONG) => return false,
            Err(other) => panic!("unexpected statat error probing {}: {}", path.display(), std::io::Error::from(other)),
        }
        match open_dir_fd(probe_base_fd, path) {
            Ok(_) => true,
            Err(Errno::NAMETOOLONG) => false,
            Err(other) => panic!("unexpected openat error probing {}: {}", path.display(), std::io::Error::from(other)),
        }
    }

    fn probe_max_fitting_segment_len(cleanup: &mut DeepDirCleanup, parent: &ParentDir<'_>, max_len: usize, seg_byte: &str) -> usize {
        if max_len == 0 {
            return 0;
        }
        let probe_buf = seg_byte.repeat(max_len);
        let mut lo = 1usize;
        let mut hi = max_len;
        let mut best = 0usize;
        while lo <= hi {
            let mid = lo + (hi - lo) / 2;
            let seg = &probe_buf[..mid];
            cleanup.mkdir_at(parent.components, parent.fd, seg).unwrap();
            let fits = dir_path_within_host_limit(parent.probe_base_fd, &parent.path.join(seg));
            cleanup.rmdir_last_at(parent.fd, seg).unwrap();
            if fits {
                best = mid;
                lo = mid + 1;
            } else {
                hi = mid - 1;
            }
        }
        best
    }

    fn probe_child_exceeds_host_limit(cleanup: &mut DeepDirCleanup, parent: &ParentDir<'_>, child_name: &str) -> bool {
        match cleanup.mkdir_at(parent.components, parent.fd, child_name) {
            Ok(()) => {
                let fits = dir_path_within_host_limit(parent.probe_base_fd, &parent.path.join(child_name));
                cleanup.rmdir_last_at(parent.fd, child_name).unwrap();
                !fits
            }
            Err(Errno::NAMETOOLONG) => panic!("host component name limit rejected child_name {child_name:?}"),
            Err(other) => panic!("unexpected mkdirat error probing {child_name:?}: {}", std::io::Error::from(other)),
        }
    }

    fn try_build_parent_just_below_path_limit(
        cleanup: &mut DeepDirCleanup,
        probe_base_fd: BorrowedFd<'_>,
        mut cur_fd: OwnedFd,
        mut parent_path: PathBuf,
        spec: &ParentProbeSpec<'_>,
    ) -> Result<NearLimitParent, usize> {
        let coarse_seg: Rc<str> = Rc::from(spec.seg_byte.repeat(spec.coarse_len));
        let mut components = Vec::new();
        let mut hit_limit = false;
        for _ in 0..MAX_DIR_DEPTH {
            cleanup.mkdir_rc_at(&components, cur_fd.as_fd(), &coarse_seg).unwrap();
            let next_path = parent_path.join(coarse_seg.as_ref());
            if dir_path_within_host_limit(probe_base_fd, &next_path) {
                cur_fd = open_dir_fd(&cur_fd, coarse_seg.as_ref()).unwrap();
                components.push(Rc::clone(&coarse_seg));
                parent_path = next_path;
            } else {
                cleanup.rmdir_last_at(cur_fd.as_fd(), coarse_seg.as_ref()).unwrap();
                hit_limit = true;
                break;
            }
        }

        if hit_limit {
            let best = {
                let parent = ParentDir { probe_base_fd, fd: cur_fd.as_fd(), path: &parent_path, components: &components };
                probe_max_fitting_segment_len(cleanup, &parent, spec.coarse_len.saturating_sub(1), spec.seg_byte)
            };
            let headroom = 4usize.min(spec.child_name.len().saturating_sub(1));
            if best > headroom {
                let final_seg: Rc<str> = Rc::from(spec.seg_byte.repeat(best - headroom));
                cleanup.mkdir_rc_at(&components, cur_fd.as_fd(), &final_seg).unwrap();
                cur_fd = open_dir_fd(&cur_fd, final_seg.as_ref()).unwrap();
                components.push(Rc::clone(&final_seg));
                parent_path.push(final_seg.as_ref());
            }
            let parent = ParentDir { probe_base_fd, fd: cur_fd.as_fd(), path: &parent_path, components: &components };
            assert!(
                probe_child_exceeds_host_limit(cleanup, &parent, spec.child_name),
                "derived parent {} + {:?} must exceed host pathname limit",
                parent_path.display(),
                spec.child_name
            );
        } else {
            let parent = ParentDir { probe_base_fd, fd: cur_fd.as_fd(), path: &parent_path, components: &components };
            if !probe_child_exceeds_host_limit(cleanup, &parent, spec.child_name) {
                return Err(parent_path.as_os_str().len());
            }
        }

        assert!(
            dir_path_within_host_limit(probe_base_fd, &parent_path),
            "derived parent {} must remain readable below host pathname limit",
            parent_path.display()
        );
        Ok(NearLimitParent { parent_path, parent_fd: cur_fd, parent_components: components, child_name: spec.child_name })
    }

    pub(super) fn create_parent_just_below_path_limit(
        cleanup: &mut DeepDirCleanup,
        probe_base_fd: BorrowedFd<'_>,
        cur_fd: OwnedFd,
        parent_path: PathBuf,
        child_candidates: &[&'static str],
        seg_byte: &str,
    ) -> NearLimitParent {
        assert!(dir_path_within_host_limit(probe_base_fd, &parent_path), "root {} already exceeds host pathname limit", parent_path.display());

        let initial_path = parent_path.clone();
        let mut coarse_len = probe_max_component_len(cleanup, &[], cur_fd.as_fd(), seg_byte, INITIAL_SEG_LEN);
        let child_name = choose_fitting_name(coarse_len, child_candidates, "symlink");
        let initial_spec = ParentProbeSpec { child_name, seg_byte, coarse_len };
        let reached = match try_build_parent_just_below_path_limit(cleanup, probe_base_fd, cur_fd, parent_path, &initial_spec) {
            Ok(near) => return near,
            Err(reached) => reached,
        };
        if coarse_len == INITIAL_SEG_LEN {
            cleanup.clear_entries();
            let root_fd = cleanup.open_root_fd().unwrap();
            match probe_longer_component_len(cleanup, probe_base_fd, root_fd.as_fd(), &initial_path, seg_byte, coarse_len) {
                UpwardProbe::ComponentLimit(longer_len) | UpwardProbe::ExceedsPath(longer_len) if longer_len > coarse_len => {
                    coarse_len = longer_len;
                    let retry_spec = ParentProbeSpec { child_name, seg_byte, coarse_len };
                    match try_build_parent_just_below_path_limit(cleanup, probe_base_fd, root_fd, initial_path, &retry_spec) {
                        Ok(near) => return near,
                        Err(retry_reached) => panic!(
                            "host pathname limit was not reached within {MAX_DIR_DEPTH} levels of {coarse_len}-byte segments (reached {retry_reached} bytes)"
                        ),
                    }
                }
                UpwardProbe::ComponentLimit(_) | UpwardProbe::ExceedsPath(_) => {}
                UpwardProbe::BudgetExhausted { largest_probed, budget } => panic!(
                    "upward component probe exhausted its {budget}-byte resource budget at {largest_probed}-byte segments without observing a host component or pathname limit"
                ),
            }
        }
        panic!("host pathname limit was not reached within {MAX_DIR_DEPTH} levels of {coarse_len}-byte segments (reached {reached} bytes)");
    }
}

/// Review §7 regression (unit): non-candidate symlinks are ignored ONLY when their target lookup
/// fails as dangling (`ENOENT`) or looping (`ELOOP`); valid `.txt` symlinks that hit other
/// metadata errors — (1) inside a parent pushing the symlink path past the host's pathname limit
/// (`ENAMETOOLONG`) and (2) targeting through a directory without search permission (OS error 13)
/// — must still produce one prefixed metadata error row and exit 1.
#[cfg(unix)]
#[test]
fn batch_walk_preserves_non_dangling_metadata_errors_for_non_docx_symlinks() {
    use crate::validate_batch::{BatchConfig, run_batch_to};
    use std::os::fd::AsFd;

    // Shape 1: valid non-`.docx` link (`long-link.txt` / `l.txt` / `l` -> `a`) inside a parent
    // whose accumulated path stays readable below the host pathname limit while `parent/<link>`
    // crosses it.
    {
        let (scratch, mut cleanup, root_name, _) = BatchScratch::new_compact(&["root", "r"], &[]);
        let root = scratch.0.join(root_name);
        let root_fd = cleanup.open_root_fd().unwrap();
        let near = overlong_fixture::create_parent_just_below_path_limit(
            &mut cleanup,
            rustix::fs::CWD,
            root_fd,
            root.clone(),
            &["long-link.txt", "l.txt", "l"],
            "p",
        );
        let link_name = near.child_name;
        let parent = &near.parent_path;
        assert!(std::fs::read_dir(parent).is_ok(), "parent must stay readable below host pathname limit: len={}", parent.as_os_str().len());
        cleanup.write_file_at(&near.parent_components, near.parent_fd.as_fd(), "a", b"");
        cleanup.symlink_at(&near.parent_components, near.parent_fd.as_fd(), "a", link_name);
        assert!(
            rustix::fs::statat(near.parent_fd.as_fd(), link_name, rustix::fs::AtFlags::empty()).is_ok(),
            "{link_name} must be a valid non-dangling symlink"
        );

        let link_path = parent.join(link_name);
        let link_err = std::fs::metadata(&link_path).unwrap_err();
        assert_eq!(link_err.raw_os_error(), Some(rustix::io::Errno::NAMETOOLONG.raw_os_error()));
        let expected_err = link_err.to_string();
        let want_msg = format!("cannot read file metadata: {expected_err}");

        for json in [false, true] {
            let cfg = BatchConfig { jobs: 1, quiet: false, json, use_cache: false, spawn_error_at: None };
            let mut out = Vec::new();
            assert_eq!(run_batch_to(std::slice::from_ref(&root), cfg, &mut out).unwrap(), 1, "json={json}");
            let rendered = String::from_utf8(out).unwrap();
            let lines: Vec<&str> = rendered.lines().collect();
            assert_eq!(lines.len(), 2, "expected 1 prefixed error row + summary (json={json}): {rendered}");
            if json {
                let row: Value = serde_json::from_str(lines[0]).unwrap();
                assert_eq!(row["path"], link_path.to_string_lossy().as_ref());
                assert_eq!(row["error"], want_msg);
                let summary: Value = serde_json::from_str(lines[1]).unwrap();
                assert_eq!((summary["summary"]["files"].as_u64(), summary["summary"]["errors"].as_u64()), (Some(1), Some(1)));
            } else {
                assert_eq!(lines[0], format!("{}: ERROR {want_msg}", link_path.display()));
                assert!(lines[1].starts_with("1 files: 0 passed, 0 failed, 0 incomplete, 1 errors"), "{rendered}");
            }
        }
    }

    // Shape 2: valid non-`.docx` link targeting a real file through a directory without search
    // permission (OS error 13 / EACCES).
    {
        let (scratch, mut tree_cleanup, tree_name, link_name) = BatchScratch::new_compact(&["tree", "t"], &["blocked.txt", "b.txt", "b"]);
        let link_name = link_name.expect("child candidate selected for permission fixture");
        let tree = scratch.0.join(tree_name);
        let tree_fd = tree_cleanup.open_root_fd().unwrap();

        let mut locked_cleanup = overlong_fixture::DeepDirCleanup::new(scratch.0.clone());
        let locked_name = locked_cleanup.create_root_from(&["locked", "l"]).unwrap();
        let locked_fd = locked_cleanup.open_root_fd().unwrap();
        let target_name = ["real.txt", "r.txt", "r"]
            .into_iter()
            .find(|name| match locked_cleanup.try_write_file_at(&[], locked_fd.as_fd(), name, b"hello") {
                Ok(()) => true,
                Err(rustix::io::Errno::NAMETOOLONG) => false,
                Err(other) => panic!("write {name}: {}", std::io::Error::from(other)),
            })
            .expect("host rejected even a 1-byte target filename");

        let rel_target = format!("../{locked_name}/{target_name}");
        tree_cleanup.symlink_at(&[], tree_fd.as_fd(), &rel_target, link_name);
        let link = tree.join(link_name);
        assert!(
            rustix::fs::statat(rustix::fs::CWD, &link, rustix::fs::AtFlags::SYMLINK_NOFOLLOW).is_ok(),
            "permission-test link path {} must stay below host pathname limit",
            link.display()
        );
        assert!(
            rustix::fs::statat(tree_fd.as_fd(), link_name, rustix::fs::AtFlags::empty()).is_ok(),
            "{link_name} must be a valid non-dangling symlink before locking {locked_name}"
        );

        let original_mode = rustix::fs::Mode::from_raw_mode(rustix::fs::fstat(&locked_fd).unwrap().st_mode);
        struct RestoreMode {
            fd: std::os::fd::OwnedFd,
            original: rustix::fs::Mode,
        }
        impl Drop for RestoreMode {
            fn drop(&mut self) {
                let _ = rustix::fs::fchmod(&self.fd, self.original);
            }
        }
        let locked_no_search = rustix::fs::Mode::RUSR | rustix::fs::Mode::WUSR | rustix::fs::Mode::RGRP | rustix::fs::Mode::ROTH;
        let _restore = RestoreMode { fd: locked_fd, original: original_mode };
        rustix::fs::fchmod(&_restore.fd, locked_no_search).unwrap();

        if let Err(os_errno) = rustix::fs::statat(tree_fd.as_fd(), link_name, rustix::fs::AtFlags::empty()) {
            assert_ne!(os_errno, rustix::io::Errno::NAMETOOLONG, "permission test must hit permission error, not ENAMETOOLONG");
            let os_err = std::io::Error::from(os_errno);
            let want_msg = format!("cannot read file metadata: {os_err}");
            for json in [false, true] {
                let cfg = BatchConfig { jobs: 1, quiet: false, json, use_cache: false, spawn_error_at: None };
                let mut out = Vec::new();
                assert_eq!(run_batch_to(std::slice::from_ref(&tree), cfg, &mut out).unwrap(), 1, "json={json}");
                let rendered = String::from_utf8(out).unwrap();
                let lines: Vec<&str> = rendered.lines().collect();
                assert_eq!(lines.len(), 2, "expected 1 prefixed error row + summary (json={json}): {rendered}");
                if json {
                    let row: Value = serde_json::from_str(lines[0]).unwrap();
                    assert_eq!(row["path"], link.to_string_lossy().as_ref());
                    assert_eq!(row["error"], want_msg);
                    let summary: Value = serde_json::from_str(lines[1]).unwrap();
                    assert_eq!((summary["summary"]["files"].as_u64(), summary["summary"]["errors"].as_u64()), (Some(1), Some(1)));
                } else {
                    assert_eq!(lines[0], format!("{}: ERROR {want_msg}", link.display()));
                    assert!(lines[1].starts_with("1 files: 0 passed, 0 failed, 0 incomplete, 1 errors"), "{rendered}");
                }
            }
        }
    }
}

/// Finding 8 regression: a non-`BrokenPipe` stdout write or flush error aborts remaining workers
/// promptly so remaining files are not validated, while `BrokenPipe` keeps validating quietly and
/// preserves the batch exit verdict.
#[test]
fn batch_non_broken_pipe_write_error_stops_workers_promptly_while_broken_pipe_preserves_verdict() {
    use crate::validate_batch::{BatchConfig, run_batch_to_counting};
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct FailAfterWrites {
        allow_writes: usize,
        fail_on_flush: bool,
        kind: std::io::ErrorKind,
        write_calls: usize,
        flush_calls: usize,
    }
    impl Write for FailAfterWrites {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.write_calls += 1;
            if !self.fail_on_flush && self.write_calls > self.allow_writes {
                return Err(std::io::Error::new(self.kind, "sink write failed"));
            }
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            self.flush_calls += 1;
            if self.fail_on_flush && self.flush_calls > self.allow_writes {
                return Err(std::io::Error::new(self.kind, "sink flush failed"));
            }
            Ok(())
        }
    }

    let scratch = BatchScratch::new("stop-on-write-err");
    let tree = scratch.0.join("tree");
    std::fs::create_dir_all(&tree).unwrap();
    let pass_bytes = validate_fixture_zip(&[]);
    let total = 32usize;
    for i in 0..total - 1 {
        std::fs::write(tree.join(format!("doc-{i:02}.docx")), &pass_bytes).unwrap();
    }
    // Put a failing file last so `BrokenPipe` must validate all 32 to observe exit code 1.
    std::fs::write(tree.join("zz-fail.docx"), b"not a zip").unwrap();

    for (jobs, json) in [(1, false), (1, true), (2, false), (2, true)] {
        let cfg = BatchConfig { jobs, quiet: false, json, use_cache: false, spawn_error_at: None };

        // 1. Immediate non-BrokenPipe write error on row 0: stops promptly within initial window.
        let validated = AtomicUsize::new(0);
        let mut sink =
            FailAfterWrites { allow_writes: 0, fail_on_flush: false, kind: std::io::ErrorKind::PermissionDenied, write_calls: 0, flush_calls: 0 };
        let res = run_batch_to_counting(std::slice::from_ref(&tree), cfg, &mut sink, &validated);
        assert!(matches!(res, Err(CliError::Failed(_))), "jobs={jobs} json={json}: {res:?}");
        assert_eq!((sink.write_calls, sink.flush_calls), (1, 0), "jobs={jobs} json={json}");
        let count = validated.load(Ordering::SeqCst);
        assert!(count <= jobs * 2, "expected prompt stop within dispatch window (jobs={jobs} json={json}), validated {count} of {total}");

        // 2. Non-BrokenPipe write error after 2 rows: stops promptly mid-batch.
        let validated = AtomicUsize::new(0);
        let mut sink = FailAfterWrites { allow_writes: 2, fail_on_flush: false, kind: std::io::ErrorKind::WriteZero, write_calls: 0, flush_calls: 0 };
        let res = run_batch_to_counting(std::slice::from_ref(&tree), cfg, &mut sink, &validated);
        assert!(matches!(res, Err(CliError::Failed(_))), "jobs={jobs} json={json}: {res:?}");
        assert_eq!(sink.write_calls, 3, "jobs={jobs} json={json}");
        let count = validated.load(Ordering::SeqCst);
        assert!(count <= 2 + jobs * 2, "expected prompt mid-batch stop (jobs={jobs} json={json}), validated {count} of {total}");

        // 3. Non-BrokenPipe flush error on row 0: also stops promptly.
        let validated = AtomicUsize::new(0);
        let mut sink =
            FailAfterWrites { allow_writes: 0, fail_on_flush: true, kind: std::io::ErrorKind::PermissionDenied, write_calls: 0, flush_calls: 0 };
        let res = run_batch_to_counting(std::slice::from_ref(&tree), cfg, &mut sink, &validated);
        assert!(matches!(res, Err(CliError::Failed(_))), "jobs={jobs} json={json}: {res:?}");
        assert_eq!((sink.write_calls, sink.flush_calls), (1, 1), "jobs={jobs} json={json}");
        let count = validated.load(Ordering::SeqCst);
        assert!(count <= jobs * 2, "flush error must stop workers promptly (jobs={jobs} json={json}), validated {count} of {total}");

        // 4. BrokenPipe contract unchanged: validates all 32 quietly and preserves exit code 1.
        let validated = AtomicUsize::new(0);
        let mut sink =
            FailAfterWrites { allow_writes: 0, fail_on_flush: false, kind: std::io::ErrorKind::BrokenPipe, write_calls: 0, flush_calls: 0 };
        let code = run_batch_to_counting(std::slice::from_ref(&tree), cfg, &mut sink, &validated).unwrap();
        assert_eq!(code, 1, "BrokenPipe must preserve failing verdict of zz-fail.docx (jobs={jobs} json={json})");
        assert_eq!((sink.write_calls, sink.flush_calls), (1, 0), "jobs={jobs} json={json}");
        assert_eq!(validated.load(Ordering::SeqCst), total, "BrokenPipe must still validate every file for exit verdict");
    }

    // 5. workers == 0 (all pre-collected missing-file errors): stops emitting after first write error.
    let missing_ops: Vec<PathBuf> = (0..16).map(|i| scratch.0.join(format!("missing-{i:02}.docx"))).collect();
    let validated = AtomicUsize::new(0);
    let mut sink =
        FailAfterWrites { allow_writes: 0, fail_on_flush: false, kind: std::io::ErrorKind::PermissionDenied, write_calls: 0, flush_calls: 0 };
    let cfg = BatchConfig { jobs: 2, quiet: false, json: false, use_cache: false, spawn_error_at: None };
    let res = run_batch_to_counting(&missing_ops, cfg, &mut sink, &validated);
    assert!(matches!(res, Err(CliError::Failed(_))));
    assert_eq!((sink.write_calls, sink.flush_calls), (1, 0));
}

/// Finding 9 regression: completed batch rows are flushed as they are produced (not held in an
/// 8 KiB buffer until the end of the run), both through `run_batch_to_counting` and through the
/// top-level `wordcraft_cli::run` entry point.
#[test]
fn batch_flushes_completed_rows_as_produced_not_held_to_end_of_run() {
    use crate::validate_batch::{BatchConfig, run_batch_to_counting};
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct FlushRecorder<'a> {
        buf: Vec<u8>,
        flush_line_counts: Vec<usize>,
        validated_at_flush: Vec<usize>,
        validated_counter: Option<&'a AtomicUsize>,
    }
    impl<'a> FlushRecorder<'a> {
        fn new(validated_counter: Option<&'a AtomicUsize>) -> Self {
            Self { buf: Vec::new(), flush_line_counts: Vec::new(), validated_at_flush: Vec::new(), validated_counter }
        }
    }
    impl Write for FlushRecorder<'_> {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.buf.extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            let lines = self.buf.iter().filter(|&&b| b == b'\n').count();
            self.flush_line_counts.push(lines);
            if let Some(c) = self.validated_counter {
                self.validated_at_flush.push(c.load(Ordering::SeqCst));
            }
            Ok(())
        }
    }

    let scratch = BatchScratch::new("stream-flush");
    let tree = scratch.0.join("tree");
    std::fs::create_dir_all(&tree).unwrap();
    let pass_bytes = validate_fixture_zip(&[]);
    // Five rows stay well below 8 KiB in both text (~500 B) and JSONL (~6 KiB) while leaving
    // remaining files unvalidated past the 2-item `--jobs 1` dispatch window when row 0 flushes.
    let n = 5usize;
    for i in 0..n {
        std::fs::write(tree.join(format!("doc-{i:02}.docx")), &pass_bytes).unwrap();
    }

    // 1. Streaming per-row flush while later files have not yet been validated (total output is
    //    well under 8 KiB).
    for json in [false, true] {
        let validated = AtomicUsize::new(0);
        let mut rec = FlushRecorder::new(Some(&validated));
        let cfg = BatchConfig { jobs: 1, quiet: false, json, use_cache: false, spawn_error_at: None };
        assert_eq!(run_batch_to_counting(std::slice::from_ref(&tree), cfg, &mut rec, &validated).unwrap(), 0);
        assert!(rec.buf.len() < 8192, "test output must sit below 8 KiB so buffering would have hidden rows: {} bytes", rec.buf.len());
        let expected_lines: Vec<usize> = (1..=n + 1).collect();
        assert_eq!(rec.flush_line_counts, expected_lines, "each row + summary must flush incrementally (json={json})");
        assert!(
            rec.validated_at_flush[0] <= 2,
            "row 0 must flush before remaining files finish validating (json={json}): {:?}",
            rec.validated_at_flush
        );
    }

    // 2. Top-level `wordcraft_cli::run` (exercising `validate_batch::run`) flushes every small
    //    row immediately instead of holding rows in an 8 KiB BufWriter until end of run.
    let tree_s = tree.to_string_lossy().into_owned();
    let expected_lines: Vec<usize> = (1..=n + 1).collect();
    for extra in [&["validate", "--jobs", "1", tree_s.as_str()][..], &["validate", "--json", "--jobs", "1", tree_s.as_str()][..]] {
        let mut rec = FlushRecorder::new(None);
        let mut err = Vec::new();
        assert_eq!(crate::run(extra, &mut rec, &mut err), 0);
        assert!(err.is_empty(), "{}", String::from_utf8_lossy(&err));
        assert!(rec.buf.len() < 8192, "output must stay below 8 KiB: {} bytes", rec.buf.len());
        assert_eq!(rec.flush_line_counts, expected_lines, "validate_batch::run must flush each row as produced ({extra:?})");
    }

    // 3. `--quiet`: suppressed PASS rows do not flush; FAIL rows and summary each flush once.
    std::fs::write(tree.join("doc-09-fail.docx"), b"not a zip").unwrap();
    let mut quiet_rec = FlushRecorder::new(None);
    let mut err = Vec::new();
    assert_eq!(crate::run(["validate", "--quiet", "--jobs", "1", &tree_s], &mut quiet_rec, &mut err), 1);
    assert!(err.is_empty());
    assert_eq!(quiet_rec.flush_line_counts, vec![1, 2], "quiet mode must flush emitted FAIL row and closing summary");
}

/// Item 1 batch-runner seam: when identity verification fails closed as unsupported on a real
/// readable PASS or FAIL document, batch mode emits a per-file I/O error with NO verdict and
/// exits 1 (both text and JSONL, cache on and off).
#[cfg(unix)]
#[test]
fn batch_unsupported_file_identity_fails_closed_with_io_error_and_no_verdict() {
    use crate::validate_batch::{BatchConfig, BatchFile, FileIdentity, run_batch_collected_to};

    let scratch = BatchScratch::new("unsupported-id");
    let good = scratch.0.join("a-good.docx");
    let bad = scratch.0.join("b-bad.docx");
    std::fs::write(&good, validate_fixture_zip(&[])).unwrap();
    std::fs::write(&bad, b"not a zip").unwrap();

    let collected = vec![
        BatchFile { path: good, identity: FileIdentity::simulated_unsupported_for_test() },
        BatchFile { path: bad, identity: FileIdentity::simulated_unsupported_for_test() },
    ];

    for use_cache in [false, true] {
        let text_cfg = BatchConfig { jobs: 2, quiet: false, json: false, use_cache, spawn_error_at: None };
        let mut text_out = Vec::new();
        assert_eq!(run_batch_collected_to(collected.clone(), Vec::new(), text_cfg, &mut text_out).unwrap(), 1);
        let text = String::from_utf8(text_out).unwrap();
        let tlines: Vec<&str> = text.lines().collect();
        assert_eq!(tlines.len(), 3, "{text}");
        assert!(tlines[0].contains("a-good.docx: ERROR cannot verify file identity"), "{}", tlines[0]);
        assert!(tlines[1].contains("b-bad.docx: ERROR cannot verify file identity"), "{}", tlines[1]);
        assert!(tlines[2].starts_with("2 files: 0 passed, 0 failed, 0 incomplete, 2 errors"), "{text}");

        let json_cfg = BatchConfig { jobs: 2, quiet: false, json: true, use_cache, spawn_error_at: None };
        let mut json_out = Vec::new();
        assert_eq!(run_batch_collected_to(collected.clone(), Vec::new(), json_cfg, &mut json_out).unwrap(), 1);
        let jsonl = String::from_utf8(json_out).unwrap();
        let jlines: Vec<&str> = jsonl.lines().collect();
        assert_eq!(jlines.len(), 3, "{jsonl}");
        for line in &jlines[..2] {
            let row: Value = serde_json::from_str(line).unwrap();
            assert!(row.get("error").and_then(Value::as_str).is_some_and(|e| e.contains("cannot verify file identity")), "{row}");
            assert!(row.get("verdict").is_none(), "unsupported identity must never emit a verdict: {row}");
        }
        let summary: Value = serde_json::from_str(jlines[2]).unwrap();
        assert_eq!(summary["summary"]["files"], 2);
        assert_eq!(summary["summary"]["passed"], 0);
        assert_eq!(summary["summary"]["failed"], 0);
        assert_eq!(summary["summary"]["incomplete"], 0);
        assert_eq!(summary["summary"]["errors"], 2);
    }
}

/// Item 3 regression (unit): walking a short root with nested probed directory names crossing
/// the OS pathname limit emits one directory error (`ENAMETOOLONG`) at the first unrepresentable
/// descendant and exits 1 for both empty-tail and populated-tail variants (matching base).
#[cfg(unix)]
#[test]
fn batch_overlong_descendant_reports_single_directory_error_matching_base() {
    use crate::validate_batch::{BatchConfig, run_batch_to};
    use std::os::fd::AsFd;

    let (scratch, mut cleanup, root_name, _) = BatchScratch::new_compact(&["long", "l"], &[]);
    let root = scratch.0.join(root_name);

    // Probe nested directories via `openat` + `mkdirat` (deriving both component and pathname
    // limits from the host) until the host rejects the accumulated pathname with `ENAMETOOLONG`.
    let root_fd = cleanup.open_root_fd().unwrap();
    let chain = overlong_fixture::create_overlong_descendant_chain(&mut cleanup, rustix::fs::CWD, root_fd, root.clone());
    let err_dir = &chain.err_path;
    let base_io_err = std::fs::read_dir(err_dir).unwrap_err();
    assert_eq!(base_io_err.raw_os_error(), Some(rustix::io::Errno::NAMETOOLONG.raw_os_error()));
    let base_err = base_io_err.to_string();
    assert_eq!(base_err, chain.enamed);

    // Variant 1: empty tail directory -> 1 directory error, exit 1 (both text and JSONL).
    let assert_single_dir_error = |label: &str| {
        let mut text_out = Vec::new();
        let text_cfg = BatchConfig { jobs: 2, quiet: false, json: false, use_cache: false, spawn_error_at: None };
        assert_eq!(run_batch_to(std::slice::from_ref(&root), text_cfg, &mut text_out).unwrap(), 1, "{label}");
        let text = String::from_utf8(text_out).unwrap();
        let tlines: Vec<&str> = text.lines().collect();
        assert_eq!(tlines.len(), 2, "{label}: {text}");
        assert_eq!(tlines[0], format!("{}: ERROR cannot read directory: {base_err}", err_dir.display()), "{label}");
        assert!(tlines[1].starts_with("1 files: 0 passed, 0 failed, 0 incomplete, 1 errors"), "{label}: {text}");

        let mut json_out = Vec::new();
        let json_cfg = BatchConfig { jobs: 2, quiet: false, json: true, use_cache: true, spawn_error_at: None };
        assert_eq!(run_batch_to(std::slice::from_ref(&root), json_cfg, &mut json_out).unwrap(), 1, "{label}");
        let jsonl = String::from_utf8(json_out).unwrap();
        let jlines: Vec<&str> = jsonl.lines().collect();
        assert_eq!(jlines.len(), 2, "{label}: {jsonl}");
        let row: Value = serde_json::from_str(jlines[0]).unwrap();
        assert_eq!(row["path"], err_dir.to_string_lossy().as_ref(), "{label}");
        assert_eq!(row["error"], format!("cannot read directory: {base_err}"), "{label}");
        let summary: Value = serde_json::from_str(jlines[1]).unwrap();
        assert_eq!(summary["summary"]["files"], 1, "{label}");
        assert_eq!(summary["summary"]["errors"], 1, "{label}");
    };
    assert_single_dir_error("empty tail");

    // Variant 2: populate the tail directory with two documents and a dangling text symlink;
    // head must STILL emit the exact same single directory error (not three errors).
    let tail = overlong_fixture::choose_populated_tail_names(chain.max_component_len);
    let pass_bytes = validate_fixture_zip(&[]);
    for doc_name in [tail.doc_one, tail.doc_two] {
        cleanup.write_file_at(&chain.tail_components, chain.tail_fd.as_fd(), doc_name, &pass_bytes);
    }
    cleanup.symlink_at(&chain.tail_components, chain.tail_fd.as_fd(), tail.dangling_target, tail.dangling_link);
    assert_single_dir_error("populated tail");
}

/// Item 4 regression (unit): with 65 nested `x` directories and mode `000` on the 65th, depth
/// limit precedence reports `directory nesting limit exceeded` (matching base and fix1) rather
/// than `cannot read directory: Permission denied`; restoring read access gives identical output.
#[cfg(unix)]
#[test]
fn batch_depth_limit_takes_precedence_over_unreadable_65th_directory() {
    use crate::validate_batch::{BatchConfig, run_batch_to};
    use std::os::unix::fs::PermissionsExt;

    let scratch = BatchScratch::new("depth-precedence");
    let root = scratch.0.join("root");
    let mut deepest = root.clone();
    for _ in 0..65 {
        deepest.push("x");
    }
    std::fs::create_dir_all(&deepest).unwrap();

    struct RestorePerms {
        path: PathBuf,
        original: std::fs::Permissions,
    }
    impl Drop for RestorePerms {
        fn drop(&mut self) {
            let _ = std::fs::set_permissions(&self.path, self.original.clone());
        }
    }
    let original = std::fs::metadata(&deepest).unwrap().permissions();
    let restore = RestorePerms { path: deepest.clone(), original: original.clone() };
    std::fs::set_permissions(&deepest, std::fs::Permissions::from_mode(0o000)).unwrap();

    let run_pair = || {
        let mut text_out = Vec::new();
        let text_cfg = BatchConfig { jobs: 1, quiet: false, json: false, use_cache: false, spawn_error_at: None };
        let tcode = run_batch_to(std::slice::from_ref(&root), text_cfg, &mut text_out).unwrap();
        let mut json_out = Vec::new();
        let json_cfg = BatchConfig { jobs: 1, quiet: false, json: true, use_cache: false, spawn_error_at: None };
        let jcode = run_batch_to(std::slice::from_ref(&root), json_cfg, &mut json_out).unwrap();
        (tcode, String::from_utf8(text_out).unwrap(), jcode, String::from_utf8(json_out).unwrap())
    };

    let (tcode_locked, text_locked, jcode_locked, json_locked) = run_pair();
    drop(restore);
    let (tcode_open, text_open, jcode_open, json_open) = run_pair();

    for (label, tcode, text, jcode, jsonl) in
        [("mode 000", tcode_locked, &text_locked, jcode_locked, &json_locked), ("readable", tcode_open, &text_open, jcode_open, &json_open)]
    {
        assert_eq!((tcode, jcode), (1, 1), "{label}");
        let tlines: Vec<&str> = text.lines().collect();
        assert_eq!(tlines.len(), 2, "{label}: {text}");
        assert_eq!(tlines[0], format!("{}: ERROR directory nesting limit exceeded", deepest.display()), "{label}");
        assert!(tlines[1].starts_with("1 files: 0 passed, 0 failed, 0 incomplete, 1 errors"), "{label}: {text}");

        let jlines: Vec<&str> = jsonl.lines().collect();
        assert_eq!(jlines.len(), 2, "{label}: {jsonl}");
        let row: Value = serde_json::from_str(jlines[0]).unwrap();
        assert_eq!(row["path"], deepest.to_string_lossy().as_ref(), "{label}");
        assert_eq!(row["error"], "directory nesting limit exceeded", "{label}");
        let summary: Value = serde_json::from_str(jlines[1]).unwrap();
        assert_eq!(summary["summary"]["files"], 1, "{label}");
        assert_eq!(summary["summary"]["errors"], 1, "{label}");
    }
    assert_eq!(text_locked.lines().next(), text_open.lines().next(), "mode 000 and readable text rows must match");
    assert_eq!(json_locked.lines().next(), json_open.lines().next(), "mode 000 and readable JSONL rows must match");
}
