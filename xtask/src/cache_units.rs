//! The build units a CI run used, for the dependency cache entry the gate saves.
//!
//! In a gate leg that saves the cache, craft-common-actions' `rust-cache` action names a file in
//! `CRAFT_CACHE_UNITS`, and its `cache-trim` action keeps only the build units that file names.
//! Cargo prints a JSON message for every unit a build compiled or found fresh, so each cargo build
//! of `cargo xtask ci` appends its messages there. A build that recorded nothing would lose its
//! restored units from the entry, and the next run would compile them again.
//! Without `CRAFT_CACHE_UNITS` (pull requests, local runs) the commands run as they are.

use std::fs::OpenOptions;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::Stdio;

/// Cargo's messages as JSON on stdout, the diagnostics still as text on stderr.
const FORMAT: &str = "json-render-diagnostics";

/// The record file, when this leg saves the cache.
fn file() -> Option<PathBuf> {
    std::env::var_os("CRAFT_CACHE_UNITS").filter(|v| !v.is_empty()).map(PathBuf::from)
}

/// `args` with the message format flag, which goes before a `--` that starts another program's arguments.
fn with_format<'a>(args: &[&'a str]) -> Vec<&'a str> {
    let flag = if args.first() == Some(&"nextest") { "--cargo-message-format" } else { "--message-format" };
    let end = args.iter().position(|a| *a == "--").unwrap_or(args.len());
    let mut out = args[..end].to_vec();
    out.extend([flag, FORMAT]);
    out.extend(&args[end..]);
    out
}

/// Runs `cargo <args>`, a build shown as `what`, which must exit successfully, and records its units
/// when this leg saves the cache.
pub fn run(args: &[&str], what: &str) -> Result<(), String> {
    let mut cmd = crate::cargo();
    let Some(file) = file() else {
        cmd.args(args);
        return crate::run(cmd, what);
    };
    let recording = |e: std::io::Error| format!("{what}: recording the build units in {}: {e}", file.display());
    // Opened first: a record that cannot be written stops the step before the build, not after it.
    let mut record = OpenOptions::new().create(true).append(true).open(&file).map_err(recording)?;
    eprintln!("$ {what} (recording its build units)");
    let mut child = cmd.args(with_format(args)).stdout(Stdio::piped()).spawn().map_err(|e| format!("{what}: failed to spawn: {e}"))?;
    let routed = match child.stdout.take() {
        Some(stdout) => route(BufReader::new(stdout), &mut record, &mut std::io::stdout().lock()),
        None => Err(std::io::Error::other("no stdout pipe")),
    };
    let status = child.wait().map_err(|e| format!("{what}: {e}"))?;
    match routed {
        routed if status.success() => routed.map_err(recording),
        Ok(()) => Err(format!("{what}: exited with {status}")),
        // The build may have failed only because nobody read its output any more: name both.
        Err(e) => Err(format!("{what}: exited with {status}, and {}", recording(e))),
    }
}

/// Records xtask's own units: `cargo xtask` builds it before xtask can record anything. The build is
/// fresh by now, so this only prints the messages.
pub fn record_xtask() -> Result<(), String> {
    if file().is_none() { Ok(()) } else { run(&["build", "--package", "xtask"], "cargo build --package xtask") }
}

/// Lines that are Cargo's JSON messages go to `record`, every other line (test output) to `out`.
fn route(mut input: impl BufRead, record: &mut impl Write, out: &mut impl Write) -> std::io::Result<()> {
    let mut line = Vec::new();
    while input.read_until(b'\n', &mut line)? != 0 {
        if line.starts_with(b"{\"reason\":") {
            record.write_all(&line)?;
            if !line.ends_with(b"\n") {
                record.write_all(b"\n")?;
            }
        } else {
            out.write_all(&line)?;
        }
        line.clear();
    }
    record.flush()?;
    out.flush()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_format_flag_goes_to_cargo_and_not_past_the_separator() {
        assert_eq!(
            with_format(&["clippy", "--workspace", "--", "-D", "warnings"]),
            ["clippy", "--workspace", "--message-format", FORMAT, "--", "-D", "warnings"]
        );
        assert_eq!(with_format(&["test", "--doc"]), ["test", "--doc", "--message-format", FORMAT]);
        assert_eq!(with_format(&["nextest", "run"]), ["nextest", "run", "--cargo-message-format", FORMAT]);
    }

    #[test]
    fn cargo_messages_are_recorded_and_test_output_passes_through() {
        let input = "{\"reason\":\"compiler-artifact\"}\nrunning 1 test\ntest a ... ok\n{\"reason\":\"build-finished\"}";
        let (mut record, mut out) = (Vec::new(), Vec::new());
        route(input.as_bytes(), &mut record, &mut out).unwrap();
        assert_eq!(record, b"{\"reason\":\"compiler-artifact\"}\n{\"reason\":\"build-finished\"}\n");
        assert_eq!(out, b"running 1 test\ntest a ... ok\n");
    }
}
