//! A write's `wrote <path>` confirmation is a result, so it goes to stdout, where a script that
//! captures the output finds it; stderr keeps errors and diagnostics (#7070).

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn dir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("wc-cli-wrote-{name}-{}", std::process::id()));
    // A failed run leaves its directory behind (cleanup runs only after the assertions), and a
    // later process can reuse the PID: start clean so a stale file cannot pass a check.
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// Escape an expected path the same way `wordcraft-cli` formats `wrote <path>` confirmations.
fn escape_expected_path(s: &str) -> String {
    let backslash = !cfg!(windows);
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\\' if backslash => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control()
                || matches!(
                    c,
                    '\u{00ad}'
                        | '\u{061c}'
                        | '\u{180e}'
                        | '\u{200b}'..='\u{200f}'
                        | '\u{2028}'..='\u{202e}'
                        | '\u{2060}'..='\u{206f}'
                        | '\u{feff}'
                        | '\u{e0000}'..='\u{e007f}'
                ) =>
            {
                out.extend(c.escape_unicode())
            }
            c => out.push(c),
        }
    }
    out
}

/// The confirmation is on stdout and not on stderr, and the file is there.
fn assert_wrote_on_stdout(run: &Output, out: &Path) {
    let (stdout, stderr) = (String::from_utf8_lossy(&run.stdout), String::from_utf8_lossy(&run.stderr));
    assert!(run.status.success(), "status {:?}, stderr: {stderr}", run.status);
    assert!(out.is_file(), "{} was not written", out.display());
    let line = format!("wrote {}", escape_expected_path(&out.display().to_string()));
    assert!(stdout.lines().any(|l| l == line), "stdout lacks `{line}`: {stdout:?}");
    assert!(!stderr.contains("wrote "), "the confirmation is on stderr too: {stderr:?}");
}

#[test]
fn convert_confirms_the_write_on_stdout() {
    let d = dir("convert");
    let (input, out) = (d.join("in.txt"), d.join("out.docx"));
    std::fs::write(&input, "Hello").unwrap();
    let run = Command::new(env!("CARGO_BIN_EXE_wordcraft-cli")).arg("convert").arg(&input).arg(&out).output().unwrap();
    assert_wrote_on_stdout(&run, &out);
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn run_confirms_each_save_on_stdout() {
    let d = dir("run");
    let out = d.join("out.docx");
    let run = Command::new(env!("CARGO_BIN_EXE_wordcraft-cli"))
        .args(["run", "--template", "blank", "--cmd", r#"text.insert={"text":"x"}"#, "--save"])
        .arg(&out)
        .output()
        .unwrap();
    assert_wrote_on_stdout(&run, &out);
    let _ = std::fs::remove_dir_all(&d);
}

/// A reader that has already hung up does not stop the job: every save still runs, though its
/// confirmation has nowhere to go. A PNG is written only in the confirming loop, so it shows a
/// save that was skipped.
#[test]
fn run_keeps_saving_after_stdout_closes() {
    let d = dir("closed");
    let job = d.join("job.json");
    std::fs::write(
        &job,
        r#"{"template": "blank", "commands": [{"command": "text.insert", "params": {"text": "x"}}], "save": ["first.docx", "second.png"]}"#,
    )
    .unwrap();
    let (reader, writer) = std::io::pipe().unwrap();
    drop(reader);
    let run = Command::new(env!("CARGO_BIN_EXE_wordcraft-cli")).args(["run", "--script"]).arg(&job).stdout(writer).output().unwrap();
    let stderr = String::from_utf8_lossy(&run.stderr);
    assert!(run.status.success(), "status {:?}, stderr: {stderr}", run.status);
    for out in ["first.docx", "second.png"] {
        assert!(d.join(out).is_file(), "{out} was not written; stderr: {stderr}");
    }
    let _ = std::fs::remove_dir_all(&d);
}
#[cfg(unix)]
#[test]
fn wrote_confirmation_escapes_newlines_and_control_chars_in_paths() {
    let d = dir("escape").join("sub\x1bdir");
    std::fs::create_dir_all(&d).unwrap();
    let dir_prefix = escape_expected_path(&d.display().to_string());

    let out_ctrl = d.join("evil\nline\x1b\u{180e}.docx");
    let run_ctrl = Command::new(env!("CARGO_BIN_EXE_wordcraft-cli"))
        .args(["run", "--template", "blank", "--cmd", r#"text.insert={"text":"x"}"#, "--save"])
        .arg(&out_ctrl)
        .output()
        .unwrap();
    assert_wrote_on_stdout(&run_ctrl, &out_ctrl);
    let expected_ctrl = format!("wrote {dir_prefix}/evil\\nline\\u{{1b}}\\u{{180e}}.docx");
    assert_eq!(String::from_utf8_lossy(&run_ctrl.stdout).lines().collect::<Vec<_>>(), vec![expected_ctrl.as_str()]);

    let out_backslash = d.join("evil\\nline.docx");
    let run_backslash = Command::new(env!("CARGO_BIN_EXE_wordcraft-cli"))
        .args(["run", "--template", "blank", "--cmd", r#"text.insert={"text":"x"}"#, "--save"])
        .arg(&out_backslash)
        .output()
        .unwrap();
    assert_wrote_on_stdout(&run_backslash, &out_backslash);
    let expected_backslash = format!("wrote {dir_prefix}/evil\\\\nline.docx");
    assert_eq!(String::from_utf8_lossy(&run_backslash.stdout).lines().collect::<Vec<_>>(), vec![expected_backslash.as_str()]);
    assert_ne!(expected_ctrl, expected_backslash);

    let _ = std::fs::remove_dir_all(d.parent().unwrap());
}
