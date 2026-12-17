//! `WORDCRAFT_PASSWORD` through the binary: a password file named on the command line beats the variable, and the
//! variable's value never reaches the help text.

use std::process::Command;

fn cli() -> Command {
    Command::new(env!("CARGO_BIN_EXE_wordcraft-cli"))
}

#[test]
fn a_password_file_beats_the_variable() {
    // Both files are missing, so the run can only fail on reading the password file. Had the variable won, the run would
    // fail on the document instead, and the variable's value would not be read from a file at all.
    let out = cli()
        .args(["info", "/nonexistent/wordcraft-doc.docx", "--password-file", "/nonexistent/wordcraft-pass.txt"])
        .env("WORDCRAFT_PASSWORD", "from-env")
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "{stderr}");
    assert!(stderr.contains("--password-file"), "{stderr}");
    assert!(!stderr.contains("from-env"), "the variable's value reached stderr: {stderr}");
}

#[test]
fn the_password_variable_value_is_hidden_in_help() {
    let out = cli().args(["info", "--help"]).env("WORDCRAFT_PASSWORD", "from-env").output().unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("WORDCRAFT_PASSWORD"), "{stdout}");
    assert!(!stdout.contains("from-env"), "the variable's value reached the help: {stdout}");
}

/// A variable that isn't valid Unicode is refused only where a password is used: a run that opens no document never reads
/// it, so it saves the blank document as it would with no variable.
#[cfg(unix)]
#[test]
fn a_non_unicode_variable_is_read_only_when_a_document_is_opened() {
    use std::os::unix::ffi::OsStrExt;
    let dir = std::env::temp_dir().join(format!("wc-cli-password-env-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let out = dir.join("blank.docx");
    let blank = cli()
        .args(["run", "--template", "blank", "--save"])
        .arg(&out)
        .env("WORDCRAFT_PASSWORD", std::ffi::OsStr::from_bytes(b"pass\xff"))
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&blank.stderr);
    assert!(blank.status.success(), "status {:?}, stderr: {stderr}", blank.status);
    assert!(out.is_file(), "{} was not saved: {stderr}", out.display());
    let _ = std::fs::remove_dir_all(&dir);
}
