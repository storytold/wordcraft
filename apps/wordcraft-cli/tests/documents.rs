//! `wordcraft-cli run` with documents opened along the way: `file.new` and `file.open` open
//! another document and make it active, and `--save` saves the active one.

use std::path::Path;
use std::process::{Command, Output};

fn run(args: &[&str], out: &Path) -> Output {
    let mut cli = Command::new(env!("CARGO_BIN_EXE_wordcraft-cli"));
    cli.arg("run").args(args).arg("--save").arg(out);
    cli.output().unwrap()
}

#[test]
fn run_saves_the_document_opened_last() {
    let dir = std::env::temp_dir().join(format!("wordcraft-cli-documents-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (src, out) = (dir.join("opened.txt"), dir.join("out.txt"));
    std::fs::write(&src, "Opened\n").unwrap();
    let open = format!(r#"file.open={{"path":{}}}"#, serde_json::json!(src.to_string_lossy()));

    // A script that starts a new document and types into it saves that document.
    let made = run(&["--template", "sample", "--cmd", "file.new", "--cmd", r#"text.insert={"text":"Fresh"}"#], &out);
    let fresh = std::fs::read_to_string(&out).unwrap_or_default();
    // A file opened after typing is what is saved; the typed document stays out of it.
    let opened = run(&["--template", "blank", "--cmd", r#"text.insert={"text":"Typed"}"#, "--cmd", &open, "--cmd", "caret.docEnd"], &out);
    let reopened = std::fs::read_to_string(&out).unwrap_or_default();
    // A run starts with one open document.
    let mut cli = Command::new(env!("CARGO_BIN_EXE_wordcraft-cli"));
    let listed = cli.args(["run", "--template", "sample", "--print", "--cmd", "view.switchWindows"]).output().unwrap();
    let _ = std::fs::remove_dir_all(&dir);

    assert!(made.status.success(), "stderr: {}", String::from_utf8_lossy(&made.stderr));
    assert_eq!(fresh.trim(), "Fresh");
    assert!(opened.status.success(), "stderr: {}", String::from_utf8_lossy(&opened.stderr));
    assert_eq!(reopened.trim(), "Opened");
    assert!(listed.status.success(), "stderr: {}", String::from_utf8_lossy(&listed.stderr));
    let stdout = String::from_utf8_lossy(&listed.stdout);
    assert_eq!(stdout.matches("\"id\"").count(), 1, "{stdout}");
}

struct TempFile(std::path::PathBuf);

impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

#[test]
fn failed_run_commands_still_exit_with_an_error() {
    let script = TempFile(std::env::temp_dir().join(format!("wordcraft-cli-run-error-{}.json", std::process::id())));
    std::fs::write(&script.0, r#"{"commands":["no.such.command"]}"#).unwrap();
    let script_path = script.0.to_string_lossy();
    let cases = [(["run", "--cmd", "no.such.command"], "no.such.command:"), (["run", "--script", &script_path], "command 1 (no.such.command):")];
    for (args, expected) in cases {
        let out = Command::new(env!("CARGO_BIN_EXE_wordcraft-cli")).args(args).output().unwrap();
        assert_eq!(out.status.code(), Some(1));
        assert!(out.stdout.is_empty(), "{out:?}");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(stderr.starts_with("wordcraft-cli: ") && stderr.contains(expected), "{stderr}");
        assert!(!stderr.contains("wordcraft-cli: warning:"), "{stderr}");
    }
}

#[test]
fn run_reports_a_link_warning_from_flags_and_scripts() {
    // The sample spans paragraphs, so a link can keep its selection but cannot replace
    // it with a single display label. Both public run modes must report that partial result.
    let params = serde_json::json!({"top": true, "text": "Short label"});
    let link = format!("insert.link={params}");
    let script = TempFile(std::env::temp_dir().join(format!("wordcraft-cli-link-warning-{}.json", std::process::id())));
    let commands = serde_json::json!({"commands": ["select.all", {"command": "insert.link", "params": params}]});
    std::fs::write(&script.0, commands.to_string()).unwrap();
    let script_path = script.0.to_string_lossy();
    let warning = "Text to display was not applied: the selection is linked with its own text.";
    let cases: [&[&str]; 2] = [&["--cmd", "select.all", "--cmd", &link], &["--script", &script_path]];
    for args in cases {
        let mut cli = Command::new(env!("CARGO_BIN_EXE_wordcraft-cli"));
        cli.args(["run", "--template", "sample"]).args(args);
        let quiet = cli.output().unwrap();
        assert!(quiet.status.success(), "{quiet:?}");
        assert!(quiet.stdout.is_empty(), "{quiet:?}");
        assert_eq!(String::from_utf8_lossy(&quiet.stderr).lines().collect::<Vec<_>>(), [format!("wordcraft-cli: warning: {warning}")]);

        let printed = cli.arg("--print").output().unwrap();
        assert!(printed.status.success(), "{printed:?}");
        assert!(printed.stderr.is_empty(), "{printed:?}");
        let stdout = String::from_utf8(printed.stdout).unwrap();
        let mut records = stdout.lines();
        assert!(records.next().unwrap().starts_with("select.all: "), "{stdout}");
        let result = records.next().unwrap().strip_prefix("insert.link: ").unwrap();
        let result: serde_json::Value = serde_json::from_str(result).unwrap();
        assert_eq!(result["warning"], warning);
        assert_eq!(records.next(), None);
    }
}
