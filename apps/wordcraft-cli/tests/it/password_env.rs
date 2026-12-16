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
