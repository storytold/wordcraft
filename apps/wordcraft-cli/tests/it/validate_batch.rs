//! Integration tests for batch `wordcraft-cli validate` (#8120, RFC-0018):
//! - single-file behaviour is byte-for-byte unchanged (text, pretty JSON, exit codes, stderr);
//! - batch reports are byte-identical with the shared part cache on vs off, deterministic across
//!   `--jobs 1` and `--jobs 4` in text, `--quiet`, `--json`, and `--json --quiet` modes, and
//!   equivalent to validating each file alone (verdicts, findings, coverage notes, checks_run,
//!   error text, and row order);
//! - exit codes follow RFC-0018 rule 1.2 only (0 iff every file PASSes; 1 for FAIL, INCOMPLETE,
//!   or unreadable; 2 for usage errors detected before any file is opened; no code 3);
//! - calibration corpus batch run matches cached vs uncached vs single-file across job counts.

use std::path::{Path, PathBuf};
use std::process::Command;

fn cli() -> Command {
    Command::new(env!("CARGO_BIN_EXE_wordcraft-cli"))
}

struct Scratch(PathBuf);

impl Scratch {
    fn new(tag: &str) -> Self {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        loop {
            let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!("wc-cli-vbatch-{tag}-{}-{n}", std::process::id()));
            match std::fs::create_dir(&dir) {
                Ok(()) => return Self(dir),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(e) => panic!("scratch dir {}: {e}", dir.display()),
            }
        }
    }

    #[cfg(unix)]
    fn new_compact(root_candidates: &[&'static str]) -> (Self, overlong_fixture::DeepDirCleanup, &'static str) {
        let (dir, cleanup, root_name, _) = overlong_fixture::create_compact_scratch(&std::env::temp_dir(), root_candidates, false, &[]);
        (Self(dir), cleanup, root_name)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A minimal valid `.docx` archive built in memory (no temporary file or CLI `--save` path needed).
#[cfg(unix)]
fn passing_docx() -> Vec<u8> {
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
    w.finish().unwrap()
}

/// A failing `.docx` with an illegal literal character, an undeclared prefix, and a shared header.
fn failing_docx(extra: &str) -> Vec<u8> {
    const W: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
    const REL: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
    let mut w = craft_zip::Writer::new();
    let parts: Vec<(&str, String)> = vec![
        (
            "[Content_Types].xml",
            r#"<?xml version="1.0"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/><Override PartName="/word/header1.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.header+xml"/></Types>"#.to_string(),
        ),
        (
            "_rels/.rels",
            format!(
                r#"<?xml version="1.0"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="{REL}/officeDocument" Target="word/document.xml"/></Relationships>"#
            ),
        ),
        (
            "word/_rels/document.xml.rels",
            format!(
                r#"<?xml version="1.0"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rH" Type="{REL}/header" Target="header1.xml"/></Relationships>"#
            ),
        ),
        (
            "word/document.xml",
            format!(
                "<?xml version=\"1.0\"?><w:document xmlns:w=\"{W}\"><w:body><w:p><w:r><w:t>bad \u{1} {extra}</w:t></w:r><q:x/></w:p></w:body></w:document>"
            ),
        ),
        (
            "word/header1.xml",
            format!("<?xml version=\"1.0\"?><w:hdr xmlns:w=\"{W}\"><w:p><w:r><w:t>&#x2; shared</w:t></w:r></w:p></w:hdr>"),
        ),
    ];
    for (name, body) in parts {
        w.add(name, body.as_bytes(), craft_zip::Compression::Deflated).unwrap();
    }
    w.finish().unwrap()
}

/// An INCOMPLETE `.docx` (Strict OOXML profile — unsupported, no FAIL findings).
fn incomplete_docx() -> Vec<u8> {
    let mut w = craft_zip::Writer::new();
    let parts = [
        (
            "[Content_Types].xml",
            r#"<?xml version="1.0"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/></Types>"#,
        ),
        (
            "_rels/.rels",
            r#"<?xml version="1.0"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://purl.oclc.org/ooxml/officeDocument/relationships/officeDocument" Target="word/document.xml"/></Relationships>"#,
        ),
        (
            "word/document.xml",
            r#"<?xml version="1.0"?><w:document xmlns:w="http://purl.oclc.org/ooxml/wordprocessingml/main"><w:body><w:p/></w:body></w:document>"#,
        ),
    ];
    for (name, body) in parts {
        w.add(name, body.as_bytes(), craft_zip::Compression::Deflated).unwrap();
    }
    w.finish().unwrap()
}

/// Strip ONLY the wall-clock timing suffix from the closing summary line, keeping every preceding
/// row byte and exact `\n` line endings completely untouched (no JSON parsing or key reordering).
fn strip_summary_timing_bytes(stdout: &[u8]) -> Vec<u8> {
    assert!(stdout.ends_with(b"\n"), "batch stdout must end with LF: {:?}", String::from_utf8_lossy(stdout));
    let body = &stdout[..stdout.len() - 1];
    let split = body.iter().rposition(|&b| b == b'\n').map_or(0, |i| i + 1);
    let (prefix, last) = (&body[..split], &body[split..]);
    let mut out = Vec::with_capacity(stdout.len());
    out.extend_from_slice(prefix);
    if last.starts_with(b"{\"summary\":") {
        let cut = last
            .windows(b",\"seconds\":".len())
            .position(|w| w == b",\"seconds\":")
            .unwrap_or_else(|| panic!("expected `,\"seconds\":` in JSON summary: {}", String::from_utf8_lossy(last)));
        assert!(last.ends_with(b"}}"), "JSON summary must end with `}}}}`: {}", String::from_utf8_lossy(last));
        out.extend_from_slice(&last[..cut]);
        out.extend_from_slice(b"}}\n");
    } else {
        let cut = last
            .windows(b" in ".len())
            .position(|w| w == b" in ")
            .unwrap_or_else(|| panic!("expected ` in ` in text summary: {}", String::from_utf8_lossy(last)));
        out.extend_from_slice(&last[..cut]);
        out.push(b'\n');
    }
    out
}

/// Remove only insignificant JSON whitespace (space, tab, CR, LF) outside `"..."` string literals,
/// preserving exact recursive key order, array order, and every byte/escape inside string literals.
fn strip_json_pretty_whitespace(raw: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(raw.len());
    let mut in_string = false;
    let mut escaped = false;
    for &b in raw {
        if in_string {
            out.push(b);
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_string = false;
            }
        } else {
            match b {
                b'"' => {
                    in_string = true;
                    out.push(b);
                }
                b' ' | b'\t' | b'\r' | b'\n' => {}
                _ => out.push(b),
            }
        }
    }
    out
}

/// Independent expectation of the batch path-identifier encoding for valid UTF-8 paths: on Unix,
/// literal `\` in filenames is doubled before JSON encoding or text formatting; on Windows, real
/// single-backslash path separators are preserved.
fn expected_batch_path_id(path: &Path) -> String {
    let raw = path.to_str().expect("test path is valid UTF-8");
    if cfg!(unix) { raw.replace('\\', "\\\\") } else { raw.to_string() }
}

/// Assert that one raw batch JSONL row equals the standalone single-file `--json` output at the
/// RAW-BYTE level after removing ONLY the batch `"path"` framing (`{"path":<encoded>,`) and
/// standalone pretty-print whitespace outside JSON strings — preserving recursive field order and
/// every string escape sequence verbatim.
fn assert_batch_json_row_matches_single_file_raw(row_bytes: &[u8], single_stdout: &[u8], path: &Path) {
    let expected_path_json = serde_json::to_string(&expected_batch_path_id(path)).unwrap();
    let expected_prefix = format!("{{\"path\":{expected_path_json},");
    assert!(
        row_bytes.starts_with(expected_prefix.as_bytes()),
        "batch JSONL row must start with exact framed path `{expected_prefix}`, got `{}`",
        String::from_utf8_lossy(row_bytes)
    );
    let mut batch_report_bytes = Vec::with_capacity(row_bytes.len() - expected_prefix.len() + 1);
    batch_report_bytes.push(b'{');
    batch_report_bytes.extend_from_slice(&row_bytes[expected_prefix.len()..]);

    let single_compact = strip_json_pretty_whitespace(single_stdout);
    assert!(
        batch_report_bytes.starts_with(b"{\"verdict\":"),
        "batch JSONL report must preserve Report field order starting with `verdict`, got `{}`",
        String::from_utf8_lossy(&batch_report_bytes)
    );
    assert_eq!(
        batch_report_bytes,
        single_compact,
        "batch JSONL report bytes diverged from standalone single-file JSON for {}:\n  batch:  {}\n  single: {}",
        path.display(),
        String::from_utf8_lossy(&batch_report_bytes),
        String::from_utf8_lossy(&single_compact)
    );
}

fn split_lf_lines(raw: &[u8]) -> Vec<&[u8]> {
    assert!(raw.ends_with(b"\n"), "output must end with LF");
    raw[..raw.len() - 1].split(|&b| b == b'\n').collect()
}

fn run_batch(args: &[&str], cache: &str) -> (Vec<u8>, String, Option<i32>) {
    let out = cli().arg("validate").args(args).env("WORDCRAFT_VALIDATE_PART_CACHE", cache).output().unwrap();
    let stderr = String::from_utf8(out.stderr).unwrap();
    (strip_summary_timing_bytes(&out.stdout), stderr, out.status.code())
}

#[test]
fn single_file_behaviour_is_unchanged() {
    let scratch = Scratch::new("single");
    let sample = scratch.0.join("sample.docx");
    assert!(cli().args(["run", "--template", "sample", "--save", &sample.to_string_lossy()]).output().unwrap().status.success());

    let text = cli().args(["validate", &sample.to_string_lossy()]).output().unwrap();
    assert_eq!(text.status.code(), Some(0));
    assert_eq!(String::from_utf8(text.stdout).unwrap(), "PASS\n");
    assert!(text.stderr.is_empty());

    let json = cli().args(["validate", "--json", &sample.to_string_lossy()]).output().unwrap();
    assert_eq!(json.status.code(), Some(0));
    assert!(json.stderr.is_empty());
    let json_text = String::from_utf8(json.stdout).unwrap();
    // Single-file --json is pretty-printed JSON (multi-line), not JSONL with a summary object.
    assert!(json_text.lines().count() > 2, "single-file --json must stay pretty-printed: {json_text}");
    let val: serde_json::Value = serde_json::from_str(&json_text).unwrap();
    assert_eq!(val["verdict"], "Pass");
    assert!(val.get("path").is_none());

    let missing = scratch.0.join("missing.docx");
    let miss_out = cli().args(["validate", &missing.to_string_lossy()]).output().unwrap();
    assert_eq!(miss_out.status.code(), Some(1));
    assert!(miss_out.stdout.is_empty());
    let miss_err = String::from_utf8(miss_out.stderr).unwrap();
    assert!(miss_err.starts_with(&format!("error: {}:", missing.display())), "{miss_err}");
}

#[test]
fn batch_reports_are_identical_cached_vs_uncached_single_file_and_across_jobs() {
    let scratch = Scratch::new("equiv");
    let dir = &scratch.0;
    let sample = dir.join("a-sample.docx");
    let edited = dir.join("b-edited.docx");
    let run = |args: &[&str]| assert!(cli().args(args).output().unwrap().status.success(), "{args:?}");
    run(&["run", "--template", "sample", "--save", &sample.to_string_lossy()]);
    run(&["run", "--template", "sample", "--cmd", r#"select.text={"text":"Studio"}"#, "--cmd", "format.bold", "--save", &edited.to_string_lossy()]);
    let copy_sample = dir.join("c-sample-copy.docx");
    std::fs::copy(&sample, &copy_sample).unwrap();
    let fail1 = dir.join("d-fail.docx");
    let fail2 = dir.join("e-fail.docx");
    let fail3 = dir.join("f-fail-copy.docx");
    let inc = dir.join("g-incomplete.docx");
    let missing = dir.join("z-missing.docx");
    std::fs::write(&fail1, failing_docx("one")).unwrap();
    std::fs::write(&fail2, failing_docx("two")).unwrap();
    std::fs::write(&fail3, failing_docx("one")).unwrap();
    std::fs::write(&inc, incomplete_docx()).unwrap();

    let dir_s = dir.to_string_lossy().into_owned();
    let missing_s = missing.to_string_lossy().into_owned();
    let mut text_j1 = None;
    let mut quiet_j1 = None;
    let mut json_j1 = None;
    let mut json_quiet_j1 = None;
    for extra in [
        vec![dir_s.as_str(), missing_s.as_str(), "--jobs", "1"],
        vec![dir_s.as_str(), missing_s.as_str(), "--jobs", "4"],
        vec![dir_s.as_str(), missing_s.as_str(), "--quiet", "--jobs", "1"],
        vec![dir_s.as_str(), missing_s.as_str(), "--quiet", "--jobs", "4"],
        vec![dir_s.as_str(), missing_s.as_str(), "--json", "--jobs", "1"],
        vec![dir_s.as_str(), missing_s.as_str(), "--json", "--jobs", "4"],
        vec![dir_s.as_str(), missing_s.as_str(), "--json", "--quiet", "--jobs", "1"],
        vec![dir_s.as_str(), missing_s.as_str(), "--json", "--quiet", "--jobs", "4"],
    ] {
        let (off, off_err, off_code) = run_batch(&extra, "off");
        let (on, on_err, on_code) = run_batch(&extra, "on");
        assert_eq!(off, on, "cache on vs off must match ({extra:?})");
        assert_eq!(off_err, "", "unexpected stderr with cache off ({extra:?})");
        assert_eq!(on_err, "", "unexpected stderr with cache on ({extra:?})");
        assert_eq!(off_code, on_code);
        assert_eq!(on_code, Some(1));
        if extra == [dir_s.as_str(), missing_s.as_str(), "--jobs", "1"] {
            text_j1 = Some(on);
        } else if extra == [dir_s.as_str(), missing_s.as_str(), "--jobs", "4"] {
            assert_eq!(text_j1.as_deref(), Some(on.as_slice()), "text output bytes must not depend on --jobs");
        } else if extra == [dir_s.as_str(), missing_s.as_str(), "--quiet", "--jobs", "1"] {
            quiet_j1 = Some(on);
        } else if extra == [dir_s.as_str(), missing_s.as_str(), "--quiet", "--jobs", "4"] {
            assert_eq!(quiet_j1.as_deref(), Some(on.as_slice()), "--quiet output bytes must not depend on --jobs");
        } else if extra == [dir_s.as_str(), missing_s.as_str(), "--json", "--jobs", "1"] {
            json_j1 = Some(on);
        } else if extra == [dir_s.as_str(), missing_s.as_str(), "--json", "--jobs", "4"] {
            assert_eq!(json_j1.as_deref(), Some(on.as_slice()), "JSONL output bytes must not depend on --jobs");
        } else if extra == [dir_s.as_str(), missing_s.as_str(), "--json", "--quiet", "--jobs", "1"] {
            json_quiet_j1 = Some(on);
        } else if extra == [dir_s.as_str(), missing_s.as_str(), "--json", "--quiet", "--jobs", "4"] {
            assert_eq!(json_quiet_j1.as_deref(), Some(on.as_slice()), "--json --quiet output bytes must not depend on --jobs");
        }
    }

    // Batch-vs-single-file raw-byte equivalence: every existing file's JSONL row matches its
    // standalone single-file `--json` output byte-for-byte after stripping only the `"path"`
    // framing and standalone pretty-print whitespace (preserving recursive field order and string
    // escapes); every text row matches the independently encoded batch path, verdict, and finding
    // count; and the missing-file error text matches standalone stderr (which keeps the raw path).
    let expected_order = [&sample, &edited, &copy_sample, &fail1, &fail2, &fail3, &inc, &missing];
    let json_rows = json_j1.unwrap();
    let json_lines = split_lf_lines(&json_rows);
    assert_eq!(json_lines.len(), expected_order.len() + 1, "{}", String::from_utf8_lossy(&json_rows));
    let text_rows = text_j1.unwrap();
    let text_lines = split_lf_lines(&text_rows);
    assert_eq!(text_lines.len(), expected_order.len() + 1, "{}", String::from_utf8_lossy(&text_rows));

    for (idx, path) in expected_order.iter().enumerate() {
        let expected_path = expected_batch_path_id(path);
        let single = cli().args(["validate", "--json", &path.to_string_lossy()]).output().unwrap();
        if path.exists() {
            assert_batch_json_row_matches_single_file_raw(json_lines[idx], &single.stdout, path);
            let single_val: serde_json::Value = serde_json::from_slice(&single.stdout).unwrap();
            let verdict = single_val["verdict"].as_str().unwrap().to_ascii_uppercase();
            let count = single_val["findings"].as_array().unwrap().len();
            let noun = if count == 1 { "finding" } else { "findings" };
            assert_eq!(text_lines[idx], format!("{expected_path}: {verdict} ({count} {noun})").as_bytes());
        } else {
            assert_eq!(single.status.code(), Some(1));
            let single_err = String::from_utf8(single.stderr).unwrap();
            // Standalone single-file stderr retains the raw path display (not doubled backslashes).
            let expected_msg = single_err.trim_end().strip_prefix(&format!("error: {}: ", path.display())).unwrap();
            let expected_err_row =
                format!("{{\"path\":{},\"error\":{}}}", serde_json::to_string(&expected_path).unwrap(), serde_json::to_string(expected_msg).unwrap());
            assert_eq!(json_lines[idx], expected_err_row.as_bytes(), "batch JSONL error row must match raw contract");
            assert_eq!(text_lines[idx], format!("{expected_path}: ERROR {expected_msg}").as_bytes());
        }
    }
}

#[test]
fn batch_exit_code_follows_rfc0018_end_to_end() {
    let scratch = Scratch::new("exit");
    let pass = scratch.0.join("01-pass.docx");
    let inc = scratch.0.join("02-incomplete.docx");
    let fail = scratch.0.join("03-fail.docx");
    let missing = scratch.0.join("04-missing.docx");
    assert!(cli().args(["run", "--template", "sample", "--save", &pass.to_string_lossy()]).output().unwrap().status.success());
    std::fs::write(&inc, incomplete_docx()).unwrap();
    std::fs::write(&fail, failing_docx("bad")).unwrap();

    let p = pass.to_string_lossy().into_owned();
    let i = inc.to_string_lossy().into_owned();
    let f = fail.to_string_lossy().into_owned();
    let m = missing.to_string_lossy().into_owned();

    // RFC-0018 rule 1.2: 0 iff every file PASSes; 1 for any FAIL, INCOMPLETE, or unreadable file;
    // 2 for usage errors (detected before any file is opened). No exit code 3.
    let (_, err, code) = run_batch(&[&p, &p], "on");
    assert_eq!((code, err.as_str()), (Some(0), ""));

    for case in [vec![&p, &m], vec![&p, &i], vec![&p, &m, &i], vec![&p, &m, &i, &f]] {
        let argv: Vec<&str> = case.iter().map(|s| s.as_str()).collect();
        let (_, err, code) = run_batch(&argv, "on");
        assert_eq!((code, err.as_str()), (Some(1), ""), "case {argv:?}");
    }

    // Usage errors exit 2 with `error: ` on stderr and empty stdout, before any file is opened.
    for bad in [
        vec![],
        vec!["--bogus", &m],
        vec!["--jobs", "0", &m],
        vec!["--jobs", "-1", &m],
        vec!["--jobs", "abc", &m],
        vec!["--jobs", "1", "--jobs", "2", &p],
        vec!["--quiet", "--quiet", &p],
        vec!["--json", "--json", &p],
    ] {
        let out = cli().arg("validate").args(&bad).output().unwrap();
        let stdout = String::from_utf8(out.stdout).unwrap();
        let stderr = String::from_utf8(out.stderr).unwrap();
        assert_eq!(out.status.code(), Some(2), "{bad:?}: stderr={stderr}");
        assert!(stdout.is_empty(), "{bad:?}: stdout={stdout}");
        assert!(stderr.starts_with("error: "), "{bad:?}: stderr={stderr}");
    }
}

#[test]
fn batch_calibration_corpus_cached_matches_uncached_and_single_file() {
    let corpus = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../crates/validate/corpus/calibration");
    let corpus_s = corpus.to_string_lossy().into_owned();
    let (off_1, err_off_1, code_off_1) = run_batch(&[&corpus_s, "--json", "--jobs", "1"], "off");
    let (on_1, err_on_1, code_on_1) = run_batch(&[&corpus_s, "--json", "--jobs", "1"], "on");
    let (on_4, err_on_4, code_on_4) = run_batch(&[&corpus_s, "--json", "--jobs", "4"], "on");
    assert_eq!(off_1, on_1, "calibration corpus JSONL must match cached vs uncached");
    assert_eq!(on_1, on_4, "calibration corpus JSONL must match --jobs 1 vs --jobs 4");
    assert_eq!((err_off_1, err_on_1, err_on_4), (String::new(), String::new(), String::new()));
    assert_eq!((code_off_1, code_on_1, code_on_4), (Some(1), Some(1), Some(1)));

    // Text and --quiet modes also match across --jobs 1 vs --jobs 4 and cache on vs off.
    let (text_off, _, c1) = run_batch(&[&corpus_s, "--jobs", "1"], "off");
    let (text_on_4, _, c2) = run_batch(&[&corpus_s, "--jobs", "4"], "on");
    assert_eq!(text_off, text_on_4);
    assert_eq!((c1, c2), (Some(1), Some(1)));
    let (quiet_off, _, c3) = run_batch(&[&corpus_s, "--quiet", "--jobs", "1"], "off");
    let (quiet_on_4, _, c4) = run_batch(&[&corpus_s, "--quiet", "--jobs", "4"], "on");
    assert_eq!(quiet_off, quiet_on_4);
    assert_eq!((c3, c4), (Some(1), Some(1)));

    // Every single fixture row in batch JSONL matches standalone single-file `--json` at the
    // RAW-BYTE level (preserving recursive key order and string escapes) after stripping only the
    // `"path"` framing and standalone pretty-print whitespace.
    let mut fixtures: Vec<PathBuf> = std::fs::read_dir(&corpus)
        .unwrap()
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("docx")))
        .collect();
    fixtures.sort();
    assert!(fixtures.len() >= 27, "expected calibration fixtures, found {}", fixtures.len());
    let json_lines = split_lf_lines(&on_4);
    assert_eq!(json_lines.len(), fixtures.len() + 1);
    for (idx, fixture) in fixtures.iter().enumerate() {
        let single = cli().args(["validate", "--json", &fixture.to_string_lossy()]).output().unwrap();
        assert_batch_json_row_matches_single_file_raw(json_lines[idx], &single.stdout, fixture);
        if fixture.file_name().is_some_and(|n| n == "00-control.docx") {
            let row_str = std::str::from_utf8(json_lines[idx]).unwrap();
            assert!(
                row_str.contains(r#""findings":[{"rule":"#),
                "00-control.docx batch row must preserve nested Finding field order (`rule` first): {row_str}"
            );
        }
    }
}

/// A Unix path containing a literal backslash doubles each `\` in batch JSONL and text identifiers
/// while standalone single-file stderr retains the raw path spelling.
#[cfg(unix)]
#[test]
fn batch_unix_path_with_literal_backslash_matches_encoded_batch_and_raw_standalone_contract() {
    let scratch = Scratch::new("backslash");
    let sub = scratch.0.join(r"dir\with\slash");
    std::fs::create_dir_all(&sub).unwrap();
    let pass = sub.join(r"a\pass.docx");
    let fail = sub.join(r"b\fail.docx");
    let missing = sub.join(r"c\missing.docx");
    assert!(cli().args(["run", "--template", "sample", "--save", &pass.to_string_lossy()]).output().unwrap().status.success());
    std::fs::write(&fail, failing_docx("bs")).unwrap();

    let sub_s = sub.to_string_lossy().into_owned();
    let miss_s = missing.to_string_lossy().into_owned();
    let (json_bytes, json_err, json_code) = run_batch(&[&sub_s, &miss_s, "--json", "--jobs", "1"], "on");
    let (text_bytes, text_err, text_code) = run_batch(&[&sub_s, &miss_s, "--jobs", "1"], "on");
    assert_eq!((json_code, json_err.as_str()), (Some(1), ""));
    assert_eq!((text_code, text_err.as_str()), (Some(1), ""));

    let expected_order = [&pass, &fail, &missing];
    let json_lines = split_lf_lines(&json_bytes);
    let text_lines = split_lf_lines(&text_bytes);
    assert_eq!(json_lines.len(), expected_order.len() + 1);
    assert_eq!(text_lines.len(), expected_order.len() + 1);

    for (idx, path) in expected_order.iter().enumerate() {
        let encoded = expected_batch_path_id(path);
        assert!(encoded.contains(r"\\"), "expected doubled backslash in {encoded}");
        let single = cli().args(["validate", "--json", &path.to_string_lossy()]).output().unwrap();
        if path.exists() {
            assert_batch_json_row_matches_single_file_raw(json_lines[idx], &single.stdout, path);
            let single_val: serde_json::Value = serde_json::from_slice(&single.stdout).unwrap();
            let verdict = single_val["verdict"].as_str().unwrap().to_ascii_uppercase();
            let count = single_val["findings"].as_array().unwrap().len();
            let noun = if count == 1 { "finding" } else { "findings" };
            assert_eq!(text_lines[idx], format!("{encoded}: {verdict} ({count} {noun})").as_bytes());
        } else {
            assert_eq!(single.status.code(), Some(1));
            let single_err = String::from_utf8(single.stderr).unwrap();
            // Standalone stderr keeps the raw single-backslash path.
            let expected_msg = single_err
                .trim_end()
                .strip_prefix(&format!("error: {}: ", path.display()))
                .unwrap_or_else(|| panic!("standalone stderr must retain raw path `{}`: {single_err}", path.display()));
            let expected_err_row =
                format!("{{\"path\":{},\"error\":{}}}", serde_json::to_string(&encoded).unwrap(), serde_json::to_string(expected_msg).unwrap());
            assert_eq!(json_lines[idx], expected_err_row.as_bytes());
            assert_eq!(text_lines[idx], format!("{encoded}: ERROR {expected_msg}").as_bytes());
        }
    }
}

/// If a host-supplied `Write` panics during batch output emission, `wordcraft_cli::run` must
/// signal workers to stop, join them cleanly, and unwind to the caller without hanging or
/// double-panicking on buffered-writer drop.
#[test]
fn batch_writer_panic_unwinds_without_hanging() {
    const CHILD_ENV: &str = "WORDCRAFT_CLI_TEST_WRITER_PANIC_CHILD";
    if std::env::var_os(CHILD_ENV).is_some() {
        struct PanicOnWrite {
            write_calls: usize,
        }
        impl std::io::Write for PanicOnWrite {
            fn write(&mut self, _buf: &[u8]) -> std::io::Result<usize> {
                self.write_calls += 1;
                panic!("simulated host writer panic");
            }
            fn flush(&mut self) -> std::io::Result<()> {
                panic!("simulated host writer flush panic");
            }
        }

        let control = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../crates/validate/corpus/calibration/00-control.docx");
        let control_s = control.to_string_lossy().into_owned();
        let mut argv = vec!["validate".to_string(), "--json".to_string(), "--jobs".to_string(), "1".to_string()];
        argv.extend(std::iter::repeat_n(control_s, 32));

        let mut writer = PanicOnWrite { write_calls: 0 };
        let mut err = Vec::new();
        let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| wordcraft_cli::run(&argv, &mut writer, &mut err)));
        assert!(caught.is_err(), "host writer panic must propagate to caller's catch_unwind");
        assert_eq!(writer.write_calls, 1, "unwinding must not retry writing on BufWriter drop");
        assert!(err.is_empty(), "stderr should stay empty on writer panic: {}", String::from_utf8_lossy(&err));
        return;
    }

    let exe = std::env::current_exe().expect("test executable path");
    let mut child = Command::new(exe)
        .args(["--exact", "validate_batch::batch_writer_panic_unwinds_without_hanging"])
        .env(CHILD_ENV, "1")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("spawn writer-panic unwind subprocess");

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    let status = loop {
        if let Some(status) = child.try_wait().expect("poll child status") {
            break status;
        }
        if std::time::Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("wordcraft_cli::run hung past 15s when host Write::write panicked during batch emission");
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    };
    let mut stderr = String::new();
    if let Some(mut pipe) = child.stderr.take() {
        let _ = std::io::Read::read_to_string(&mut pipe, &mut stderr);
    }
    assert!(status.success(), "writer-panic unwind subprocess failed ({status}):\n{stderr}");
}

/// An explicit directory symlink passed as the sole operand follows the exact walk policy
/// (skipped with zero descendant reports), while a symlink to a regular `.docx` file keeps
/// single-file validation behaviour.
#[cfg(unix)]
#[test]
fn sole_operand_directory_symlink_is_skipped_and_file_symlink_still_validates() {
    let scratch = Scratch::new("dir-symlink");
    let real_dir = scratch.0.join("real");
    std::fs::create_dir_all(&real_dir).unwrap();
    let sample = real_dir.join("one.docx");
    assert!(cli().args(["run", "--template", "sample", "--save", &sample.to_string_lossy()]).output().unwrap().status.success());
    std::fs::copy(&sample, real_dir.join("two.docx")).unwrap();
    std::fs::copy(&sample, real_dir.join("three.docx")).unwrap();

    let dir_link = scratch.0.join("dir-link");
    let file_link = scratch.0.join("file-link.docx");
    std::os::unix::fs::symlink(&real_dir, &dir_link).unwrap();
    std::os::unix::fs::symlink(&sample, &file_link).unwrap();

    for spelling in [
        dir_link.to_string_lossy().into_owned(),
        format!("{}/", dir_link.display()),
        format!("{}///", dir_link.display()),
        format!("{}/.", dir_link.display()),
        format!("{}/./.", dir_link.display()),
    ] {
        let out = cli().args(["validate", &spelling]).output().unwrap();
        assert_eq!(out.status.code(), Some(0), "spelling `{spelling}` stderr: {}", String::from_utf8_lossy(&out.stderr));
        let stdout = String::from_utf8(out.stdout).unwrap();
        let lines: Vec<&str> = stdout.lines().collect();
        assert_eq!(lines.len(), 1, "spelling `{spelling}` must emit only the 0-file summary line: {stdout}");
        assert!(lines[0].starts_with("0 files: 0 passed, 0 failed, 0 incomplete, 0 errors"), "spelling `{spelling}`: {stdout}");

        let json_out = cli().args(["validate", "--json", &spelling]).output().unwrap();
        assert_eq!(json_out.status.code(), Some(0), "spelling `{spelling}` --json");
        let json_stdout = String::from_utf8(json_out.stdout).unwrap();
        let json_lines: Vec<&str> = json_stdout.lines().collect();
        assert_eq!(json_lines.len(), 1, "spelling `{spelling}` must emit only the JSON summary: {json_stdout}");
        let summary: serde_json::Value = serde_json::from_str(json_lines[0]).unwrap();
        assert_eq!(summary["summary"]["files"], 0, "spelling `{spelling}`: {json_stdout}");
    }

    // File symlink keeps single-file behaviour.
    let single = cli().args(["validate", &file_link.to_string_lossy()]).output().unwrap();
    assert_eq!(single.status.code(), Some(0));
    assert_eq!(String::from_utf8(single.stdout).unwrap(), "PASS\n");
}

/// Distinct non-UTF-8 native operands, a valid UTF-8 file using U+FFFD, and a valid UTF-8 file
/// whose name contains the literal escape characters `\xfe` emit strictly distinct path
/// identifiers in both text and JSONL batch outputs.
#[cfg(unix)]
#[test]
fn non_utf8_native_operands_emit_distinct_report_identifiers() {
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;

    let scratch = Scratch::new("non-utf8");
    let valid_fffd = scratch.0.join("doc-\u{FFFD}.docx");
    let valid_lit_xfe = scratch.0.join(r"doc-\xfe.docx");
    assert!(cli().args(["run", "--template", "sample", "--save", &valid_fffd.to_string_lossy()]).output().unwrap().status.success());
    std::fs::copy(&valid_fffd, &valid_lit_xfe).unwrap();
    let missing_fe = scratch.0.join(OsString::from_vec(b"doc-\xfe.docx".to_vec()));
    let missing_ff = scratch.0.join(OsString::from_vec(b"doc-\xff.docx".to_vec()));

    // JSONL mode: four rows with four strictly distinct `path` strings; exit 1 (RFC-0018).
    let json_out = cli().arg("validate").arg("--json").arg(&valid_fffd).arg(&valid_lit_xfe).arg(&missing_fe).arg(&missing_ff).output().unwrap();
    assert_eq!(json_out.status.code(), Some(1));
    let json_stdout = String::from_utf8(json_out.stdout).unwrap();
    let json_lines: Vec<&str> = json_stdout.lines().collect();
    assert_eq!(json_lines.len(), 5, "4 item rows + summary: {json_stdout}");
    let mut paths: Vec<String> =
        json_lines[..4].iter().map(|l| serde_json::from_str::<serde_json::Value>(l).unwrap()["path"].as_str().unwrap().to_string()).collect();
    paths.sort();
    paths.dedup();
    assert_eq!(
        paths.len(),
        4,
        "all four native operands (including literal \\xfe vs raw 0xFE) must have distinct JSON path identifiers: {json_stdout}"
    );

    // Text mode: four rows with four strictly distinct displayed prefixes; exit 1 (RFC-0018).
    let text_out = cli().arg("validate").arg(&valid_fffd).arg(&valid_lit_xfe).arg(&missing_fe).arg(&missing_ff).output().unwrap();
    assert_eq!(text_out.status.code(), Some(1));
    let text_stdout = String::from_utf8(text_out.stdout).unwrap();
    let text_lines: Vec<&str> = text_stdout.lines().collect();
    assert_eq!(text_lines.len(), 5, "4 item rows + summary: {text_stdout}");
    let mut labels: Vec<&str> = text_lines[..4].iter().map(|l| l.split(": ").next().unwrap()).collect();
    labels.sort_unstable();
    labels.dedup();
    assert_eq!(
        labels.len(),
        4,
        "all four native operands (including literal \\xfe vs raw 0xFE) must have distinct text path identifiers: {text_stdout}"
    );
}

/// Build a finding-heavy `.docx` whose `Report` hits the 5,000-finding and 10,000-note limits.
fn finding_heavy_docx() -> Vec<u8> {
    const W: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
    const REL: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
    let mut body = String::with_capacity(15_100 * 32);
    for _ in 0..15_050 {
        body.push_str("<w:p><w:r><w:t>&#x1;</w:t></w:r></w:p>");
    }
    let mut w = craft_zip::Writer::new();
    let parts: Vec<(&str, String)> = vec![
        (
            "[Content_Types].xml",
            r#"<?xml version="1.0"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/></Types>"#.to_string(),
        ),
        (
            "_rels/.rels",
            format!(
                r#"<?xml version="1.0"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="{REL}/officeDocument" Target="word/document.xml"/></Relationships>"#
            ),
        ),
        ("word/document.xml", format!(r#"<?xml version="1.0"?><w:document xmlns:w="{W}"><w:body>{body}</w:body></w:document>"#)),
    ];
    for (name, content) in parts {
        w.add(name, content.as_bytes(), craft_zip::Compression::Deflated).unwrap();
    }
    w.finish().unwrap()
}

/// Measure peak RSS (in bytes) of running `wordcraft-cli validate`. This requires the native
/// `/usr/bin/time` on macOS or GNU `time` at that path on Linux.
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn measure_batch_peak_rss_bytes(args: &[String]) -> (u64, String, Option<i32>) {
    let time = "/usr/bin/time";
    let (flag, profiler) = if cfg!(target_os = "macos") { ("-l", "macOS time") } else { ("-v", "GNU time") };
    let out = Command::new(time)
        .env("LC_ALL", "C")
        .arg(flag)
        .arg(env!("CARGO_BIN_EXE_wordcraft-cli"))
        .arg("validate")
        .args(args)
        .output()
        .unwrap_or_else(|error| panic!("RSS measurement requires {profiler} at {time} ({flag}): {error}"));
    let stderr = String::from_utf8_lossy(&out.stderr);
    let rss_bytes = if cfg!(target_os = "macos") {
        stderr.lines().find(|l| l.contains("maximum resident set size")).and_then(|l| l.split_whitespace().next()).and_then(|n| n.parse::<u64>().ok())
    } else {
        stderr
            .lines()
            .find(|l| l.contains("Maximum resident set size"))
            .and_then(|l| l.split(':').nth(1))
            .and_then(|n| n.trim().parse::<u64>().ok())
            .map(|kb| kb * 1024)
    }
    .unwrap_or_else(|| panic!("{profiler} at {time} ({flag}) did not report maximum resident set size ({}):\n{stderr}", out.status));
    (rss_bytes, String::from_utf8(out.stdout).unwrap(), out.status.code())
}

/// Repeating a finding-heavy file 8× vs 64× in text mode must keep peak RSS bounded independently
/// of file count (bounded-window streaming releases each `Report` once emitted).
#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn many_file_batch_peak_rss_stays_bounded() {
    let scratch = Scratch::new("rss-bound");
    let heavy = scratch.0.join("heavy.docx");
    std::fs::write(&heavy, finding_heavy_docx()).unwrap();
    let heavy_s = heavy.to_string_lossy().into_owned();

    let mut args_8 = vec!["--jobs".to_string(), "4".to_string()];
    args_8.extend(std::iter::repeat_n(heavy_s.clone(), 8));
    let (rss_8, out_8, code_8) = measure_batch_peak_rss_bytes(&args_8);
    assert_eq!(code_8, Some(1));
    assert!(out_8.contains("8 files: 0 passed, 8 failed, 0 incomplete, 0 errors"), "{out_8}");

    let mut args_64 = vec!["--jobs".to_string(), "4".to_string()];
    args_64.extend(std::iter::repeat_n(heavy_s, 64));
    let (rss_64, out_64, code_64) = measure_batch_peak_rss_bytes(&args_64);
    assert_eq!(code_64, Some(1));
    assert!(out_64.contains("64 files: 0 passed, 64 failed, 0 incomplete, 0 errors"), "{out_64}");

    let growth = rss_64.saturating_sub(rss_8);
    let max_allowed_growth = 32 * 1024 * 1024;
    assert!(
        growth <= max_allowed_growth,
        "64-file batch peak RSS ({rss_64} bytes) grew by {growth} bytes over 8-file peak RSS ({rss_8} bytes), exceeding {max_allowed_growth}-byte bound"
    );
}

/// End-to-end symlink containment policy:
/// - a walk-discovered `.docx` symlink pointing outside the selected tree (including through a
///   sibling directory with a matching path prefix) is skipped silently with no row and no error;
/// - a walk-discovered `.docx` symlink pointing inside the selected tree (including subdirectories)
///   is validated;
/// - an explicitly named symlink operand pointing to an outside regular file is still validated.
#[cfg(unix)]
#[test]
fn batch_walk_skips_escaping_file_symlinks_but_validates_in_tree_and_explicit_symlinks() {
    let scratch = Scratch::new("symlink-escape");
    let tree = scratch.0.join("tree");
    let sub = tree.join("sub");
    let outside = scratch.0.join("outside");
    let prefix_sibling = scratch.0.join("tree-sibling");
    std::fs::create_dir_all(&sub).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::create_dir_all(&prefix_sibling).unwrap();

    let good = tree.join("a-good.docx");
    let nested = sub.join("b-nested.docx");
    assert!(cli().args(["run", "--template", "sample", "--save", &good.to_string_lossy()]).output().unwrap().status.success());
    std::fs::copy(&good, &nested).unwrap();

    // Outside targets intentionally FAIL validation: any leak through the walk would change exit
    // status to 1 and add a FAIL row.
    let outside_fail = outside.join("outside-fail.docx");
    let prefix_fail = prefix_sibling.join("prefix-fail.docx");
    std::fs::write(&outside_fail, failing_docx("outside")).unwrap();
    std::fs::write(&prefix_fail, failing_docx("prefix")).unwrap();

    let escape_link = tree.join("c-escape.docx");
    let prefix_link = tree.join("d-prefix-escape.docx");
    let in_tree_link = tree.join("e-in-tree.docx");
    std::os::unix::fs::symlink(&outside_fail, &escape_link).unwrap();
    std::os::unix::fs::symlink(&prefix_fail, &prefix_link).unwrap();
    std::os::unix::fs::symlink(&nested, &in_tree_link).unwrap();

    let tree_s = tree.to_string_lossy().into_owned();
    let (text_bytes, text_err, text_code) = run_batch(&[&tree_s, "--jobs", "2"], "on");
    assert_eq!((text_code, text_err.as_str()), (Some(0), ""), "{}", String::from_utf8_lossy(&text_bytes));
    let text = String::from_utf8(text_bytes).unwrap();
    let text_lines: Vec<&str> = text.lines().collect();
    assert_eq!(text_lines.len(), 4, "3 in-tree rows + summary: {text}");
    assert!(!text.contains("c-escape.docx") && !text.contains("d-prefix-escape.docx"), "{text}");
    assert!(text.contains("a-good.docx: PASS") && text.contains("e-in-tree.docx: PASS") && text.contains("b-nested.docx: PASS"), "{text}");
    assert!(text_lines[3].starts_with("3 files: 3 passed, 0 failed, 0 incomplete, 0 errors"), "{text}");

    let (json_bytes, json_err, json_code) = run_batch(&[&tree_s, "--json", "--jobs", "2"], "on");
    assert_eq!((json_code, json_err.as_str()), (Some(0), ""));
    let json_lines = split_lf_lines(&json_bytes);
    assert_eq!(json_lines.len(), 4, "{}", String::from_utf8_lossy(&json_bytes));
    let expected_walk = [&good, &in_tree_link, &nested];
    for (idx, path) in expected_walk.iter().enumerate() {
        let single = cli().args(["validate", "--json", &path.to_string_lossy()]).output().unwrap();
        assert_batch_json_row_matches_single_file_raw(json_lines[idx], &single.stdout, path);
    }

    // Explicit symlink operand pointing to an outside regular file is still validated (both in
    // batch mode and as a single-file invocation).
    let explicit_outside = scratch.0.join("explicit-outside.docx");
    std::os::unix::fs::symlink(&outside_fail, &explicit_outside).unwrap();
    let explicit_s = explicit_outside.to_string_lossy().into_owned();
    let good_s = good.to_string_lossy().into_owned();

    let single = cli().args(["validate", "--json", &explicit_s]).output().unwrap();
    assert_eq!(single.status.code(), Some(1));
    let single_val: serde_json::Value = serde_json::from_slice(&single.stdout).unwrap();
    assert_eq!(single_val["verdict"], "Fail");

    let (exp_json, exp_err, exp_code) = run_batch(&[&explicit_s, &good_s, "--json", "--jobs", "1"], "on");
    assert_eq!((exp_code, exp_err.as_str()), (Some(1), ""));
    let exp_lines = split_lf_lines(&exp_json);
    assert_eq!(exp_lines.len(), 3, "{}", String::from_utf8_lossy(&exp_json));
    let mut exp_order = [&explicit_outside, &good];
    exp_order.sort();
    for (idx, path) in exp_order.iter().enumerate() {
        let one = cli().args(["validate", "--json", &path.to_string_lossy()]).output().unwrap();
        assert_batch_json_row_matches_single_file_raw(exp_lines[idx], &one.stdout, path);
    }
}

/// Real-OS deep-path regression (Item 3): from a working directory whose absolute path exceeds the
/// OS path limit so `canonicalize("directory")` fails with `File name too long`, a short relative
/// operand `directory` still validates link-free trees, trees with non-candidate links
/// (`other.txt -> item`), and trees with relative in-tree links (`linked.docx -> item`), while
/// failing closed on an unverified escaping absolute link.
#[cfg(target_os = "macos")]
#[test]
fn batch_walk_under_uncanonicalizable_deep_root_handles_regular_and_non_candidate_links() {
    let scratch = Scratch::new("deep-root");
    let sample = scratch.0.join("sample.docx");
    assert!(cli().args(["run", "--template", "sample", "--save", &sample.to_string_lossy()]).output().unwrap().status.success());
    let sample_bytes = std::fs::read(&sample).unwrap();

    // Build a directory chain whose canonical path exceeds macOS PATH_MAX (1024 bytes) using short
    // relative `mkdir` steps via child processes so the test process CWD is never mutated.
    let seg = "d".repeat(120);
    let mut depth = 0usize;
    let mut cur = scratch.0.clone();
    while cur.as_os_str().len() <= 1120 {
        let next = cur.join(&seg);
        if std::fs::create_dir(&next).is_err() {
            // Once `cur` itself approaches PATH_MAX, step one segment at a time with `sh -c` from
            // `cur`? Keep `cur` < 980 first, then add 2 more relative levels via a helper python/sh
            // or openat. Simpler: stop `cur` at ~960 bytes (still valid for Command::current_dir!),
            // then nest `sub/directory` inside it so `cur.join("sub").join("directory")` > 1050.
            break;
        }
        cur = next;
        depth += 1;
    }

    // Ensure `deep_parent` is valid as `current_dir` (< 1024 bytes) while `deep_parent/directory`
    // exceeds macOS MAXPATHLEN (1024 bytes) after `/var` -> `/private/var` canonicalization.
    let canon_cur = std::fs::canonicalize(&cur).unwrap();
    let pad_len = 1015usize.saturating_sub(canon_cur.as_os_str().len());
    let deep_parent = if pad_len > 2 {
        let pad = cur.join("p".repeat(pad_len.min(200)));
        std::fs::create_dir(&pad).unwrap();
        pad
    } else {
        cur.clone()
    };

    // Guard cleanup: shorten all long segment names bottom-up before `Scratch::drop` runs
    // `remove_dir_all`, so cleanup never trips over PATH_MAX.
    struct DeepCleanup {
        base: PathBuf,
        seg: String,
        depth: usize,
        deep_parent: PathBuf,
        dir_name: &'static str,
        pad_name: Option<std::ffi::OsString>,
    }
    impl Drop for DeepCleanup {
        fn drop(&mut self) {
            let _ = Command::new("/bin/rm").args(["-rf", self.dir_name]).current_dir(&self.deep_parent).status();
            let mut chain = vec![self.base.clone()];
            for _ in 0..self.depth {
                let next = chain.last().unwrap().join(&self.seg);
                chain.push(next);
            }
            if let Some(pad) = &self.pad_name {
                let p = chain.last().unwrap().join(pad);
                let _ = std::fs::remove_dir_all(&p);
            }
            for i in (1..chain.len()).rev() {
                let parent = &chain[i - 1];
                let old = &chain[i];
                let short = parent.join("x");
                let _ = std::fs::rename(old, &short);
                let _ = std::fs::remove_dir_all(&short);
            }
        }
    }
    let dir_name = "directory-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    let _cleanup = DeepCleanup {
        base: scratch.0.clone(),
        seg: seg.clone(),
        depth,
        deep_parent: deep_parent.clone(),
        dir_name,
        pad_name: (deep_parent != cur).then(|| deep_parent.file_name().unwrap().to_os_string()),
    };

    // Create `directory` inside `deep_parent` with a name long enough that its canonical path
    // fails `canonicalize` (`os error 63`), yet relative `directory/f.docx` succeeds.
    let dir_in_parent = deep_parent.join(dir_name);
    let make_dir = Command::new("/bin/mkdir").arg(dir_name).current_dir(&deep_parent).status().unwrap();
    assert!(make_dir.success(), "mkdir inside deep_parent failed");
    let canon_probe = std::fs::canonicalize(&dir_in_parent);
    assert!(
        canon_probe.is_err(),
        "expected canonicalize({}) to exceed macOS PATH_MAX (len={}): {canon_probe:?}",
        dir_in_parent.display(),
        dir_in_parent.as_os_str().len()
    );

    // 1. Link-free tree: `directory/f.docx` -> PASS, exit 0.
    let write_file = |rel: &str, bytes: &[u8]| {
        let mut child = Command::new("/bin/sh")
            .args(["-c", "cat > \"$1\"", "sh", rel])
            .current_dir(&deep_parent)
            .stdin(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        use std::io::Write;
        child.stdin.take().unwrap().write_all(bytes).unwrap();
        assert!(child.wait().unwrap().success(), "write {rel}");
    };
    write_file(&format!("{dir_name}/f.docx"), &sample_bytes);

    let out = cli().args(["validate", dir_name]).current_dir(&deep_parent).output().unwrap();
    let stdout = String::from_utf8(out.stdout).unwrap();
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert_eq!((out.status.code(), stderr.as_str()), (Some(0), ""), "link-free deep walk failed: {stdout}");
    assert!(stdout.contains(&format!("{dir_name}/f.docx: PASS (0 findings)")), "{stdout}");
    assert!(stdout.contains("1 files: 1 passed, 0 failed, 0 incomplete, 0 errors"), "{stdout}");

    // 2. Non-candidate link (`other.txt -> item`) only: behaves identically to base (PASS, exit 0).
    write_file(&format!("{dir_name}/item"), &sample_bytes);
    assert!(Command::new("/bin/ln").args(["-s", "item", &format!("{dir_name}/other.txt")]).current_dir(&deep_parent).status().unwrap().success());
    let out = cli().args(["validate", dir_name]).current_dir(&deep_parent).output().unwrap();
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert_eq!(out.status.code(), Some(0), "non-candidate link deep walk failed: {stdout}");
    assert!(stdout.contains("1 files: 1 passed, 0 failed, 0 incomplete, 0 errors"), "{stdout}");

    // 3. Relative in-tree eligible link (`linked.docx -> item`): stays inside root_fd, PASS, exit 0.
    assert!(Command::new("/bin/ln").args(["-s", "item", &format!("{dir_name}/linked.docx")]).current_dir(&deep_parent).status().unwrap().success());
    let out = cli().args(["validate", dir_name]).current_dir(&deep_parent).output().unwrap();
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert_eq!(out.status.code(), Some(0), "relative in-tree link deep walk failed: {stdout}");
    assert!(stdout.contains("2 files: 2 passed, 0 failed, 0 incomplete, 0 errors"), "{stdout}");

    // 4. Absolute escaping link (`escape.docx -> outside_fail`) under uncanonicalizable root:
    // fails closed with an error row rather than admitting an unverified link.
    let outside_fail = scratch.0.join("outside-fail.docx");
    std::fs::write(&outside_fail, failing_docx("deep-escape")).unwrap();
    assert!(
        Command::new("/bin/ln")
            .args(["-s", &outside_fail.to_string_lossy(), &format!("{dir_name}/escape.docx")])
            .current_dir(&deep_parent)
            .status()
            .unwrap()
            .success()
    );
    let out = cli().args(["validate", dir_name]).current_dir(&deep_parent).output().unwrap();
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert_eq!(out.status.code(), Some(1), "unverified escaping link must fail closed: {stdout}");
    assert!(stdout.contains(&format!("{dir_name}/escape.docx: ERROR cannot read file metadata:")), "{stdout}");
    assert!(stdout.contains("3 files: 2 passed, 0 failed, 0 incomplete, 1 errors"), "{stdout}");
}

/// End-to-end check for Item 4: a listable, non-searchable (`chmod 0444`) directory emits the raw
/// OS permission error for a regular `.docx` file while preserving the `cannot read file metadata:`
/// prefix for a walked symlink failure.
#[cfg(unix)]
#[test]
fn batch_unsearchable_directory_matches_base_raw_error_for_regular_file() {
    use std::os::unix::fs::PermissionsExt;

    let scratch = Scratch::new("chmod-0444");
    let list = scratch.0.join("list");
    std::fs::create_dir_all(&list).unwrap();
    let reg = list.join("a-file.docx");
    let link = list.join("b-link.docx");
    assert!(cli().args(["run", "--template", "sample", "--save", &reg.to_string_lossy()]).output().unwrap().status.success());
    std::os::unix::fs::symlink(&reg, &link).unwrap();

    let original = std::fs::metadata(&list).unwrap().permissions();
    std::fs::set_permissions(&list, std::fs::Permissions::from_mode(0o444)).unwrap();
    let probe = std::fs::symlink_metadata(&reg);

    let list_s = list.to_string_lossy().into_owned();
    let (text_bytes, text_err, text_code) = run_batch(&[&list_s, "--jobs", "1"], "on");
    let (json_bytes, json_err, json_code) = run_batch(&[&list_s, "--json", "--jobs", "1"], "on");

    std::fs::set_permissions(&list, original).unwrap();

    if let Err(os_err) = probe {
        let raw_err = os_err.to_string();
        assert_eq!((text_code, text_err.as_str()), (Some(1), ""));
        assert_eq!((json_code, json_err.as_str()), (Some(1), ""));

        let text = String::from_utf8(text_bytes).unwrap();
        let tlines: Vec<&str> = text.lines().collect();
        assert_eq!(tlines.len(), 3, "{text}");
        assert_eq!(tlines[0], format!("{}: ERROR {raw_err}", reg.display()));
        assert_eq!(tlines[1], format!("{}: ERROR cannot read file metadata: {raw_err}", link.display()));

        let json = String::from_utf8(json_bytes).unwrap();
        let jlines: Vec<&str> = json.lines().collect();
        assert_eq!(jlines.len(), 3, "{json}");
        let reg_row: serde_json::Value = serde_json::from_str(jlines[0]).unwrap();
        let link_row: serde_json::Value = serde_json::from_str(jlines[1]).unwrap();
        assert_eq!(reg_row["error"], raw_err);
        assert_eq!(link_row["error"], format!("cannot read file metadata: {raw_err}"));
    }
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

/// End-to-end check for Item 3: walking a short relative root with nested probed directory names
/// crossing the host's pathname limit reports the prior single directory error (`ENAMETOOLONG`)
/// and exits 1 for both the empty-tail and populated-tail (two documents + dangling text symlink)
/// variants across jobs, cache, and output formats.
#[cfg(unix)]
#[test]
fn batch_overlong_descendant_matches_base_single_directory_error() {
    use std::os::fd::AsFd;

    let (scratch, mut cleanup, root_name) = Scratch::new_compact(&["long", "l"]);
    let sample_bytes = passing_docx();

    let scratch_fd = overlong_fixture::open_dir_fd(rustix::fs::CWD, &scratch.0).unwrap();
    let root_fd = overlong_fixture::open_dir_fd(scratch_fd.as_fd(), root_name).unwrap();
    let chain = overlong_fixture::create_overlong_descendant_chain(&mut cleanup, scratch_fd.as_fd(), root_fd, PathBuf::from(root_name));
    drop(scratch_fd);
    let rel_err = &chain.err_path;
    let enamed = &chain.enamed;

    let assert_matches = |label: &str| {
        for (jobs, cache) in [("1", "off"), ("1", "on"), ("4", "off"), ("4", "on")] {
            let text_out = cli()
                .args(["validate", root_name, "--jobs", jobs])
                .current_dir(&scratch.0)
                .env("WORDCRAFT_VALIDATE_PART_CACHE", cache)
                .output()
                .unwrap();
            assert_eq!(text_out.status.code(), Some(1), "{label} text jobs={jobs} cache={cache}");
            assert!(text_out.stderr.is_empty(), "{label}: {}", String::from_utf8_lossy(&text_out.stderr));
            let text = String::from_utf8(text_out.stdout).unwrap();
            let tlines: Vec<&str> = text.lines().collect();
            assert_eq!(tlines.len(), 2, "{label} text: {text}");
            assert_eq!(tlines[0], format!("{}: ERROR cannot read directory: {enamed}", rel_err.display()), "{label}");
            assert!(tlines[1].starts_with("1 files: 0 passed, 0 failed, 0 incomplete, 1 errors"), "{label}: {text}");

            let json_out = cli()
                .args(["validate", root_name, "--json", "--jobs", jobs])
                .current_dir(&scratch.0)
                .env("WORDCRAFT_VALIDATE_PART_CACHE", cache)
                .output()
                .unwrap();
            assert_eq!(json_out.status.code(), Some(1), "{label} json jobs={jobs} cache={cache}");
            assert!(json_out.stderr.is_empty());
            let jsonl = String::from_utf8(json_out.stdout).unwrap();
            let jlines: Vec<&str> = jsonl.lines().collect();
            assert_eq!(jlines.len(), 2, "{label} json: {jsonl}");
            let row: serde_json::Value = serde_json::from_str(jlines[0]).unwrap();
            assert_eq!(row["path"], rel_err.to_string_lossy().as_ref(), "{label}");
            assert_eq!(row["error"], format!("cannot read directory: {enamed}"), "{label}");
            let summary: serde_json::Value = serde_json::from_str(jlines[1]).unwrap();
            assert_eq!(summary["summary"]["files"], 1, "{label}");
            assert_eq!(summary["summary"]["errors"], 1, "{label}");
        }
    };

    // Variant 1: empty tail directory.
    assert_matches("empty tail");

    // Variant 2: populate tail directory directly through the open tail descriptor (no shell
    // cd-chain) with two documents and a dangling text link.
    let tail = overlong_fixture::choose_populated_tail_names(chain.max_component_len);
    cleanup.write_file_at(&chain.tail_components, chain.tail_fd.as_fd(), tail.doc_one, &sample_bytes);
    cleanup.write_file_at(&chain.tail_components, chain.tail_fd.as_fd(), tail.doc_two, &sample_bytes);
    cleanup.symlink_at(&chain.tail_components, chain.tail_fd.as_fd(), tail.dangling_target, tail.dangling_link);
    assert_matches("populated tail");
}

/// End-to-end check for Item 4: 65 nested `x` directories with mode `000` on the last reports
/// `directory nesting limit exceeded` (never `cannot read directory: Permission denied`), and
/// restoring read access yields byte-identical rows, counts, and exit status.
#[cfg(unix)]
#[test]
fn batch_depth_limit_precedence_matches_base_for_mode_000_and_readable_65th_dir() {
    use std::os::unix::fs::PermissionsExt;

    let scratch = Scratch::new("depth-limit-000");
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
    let restore = RestorePerms { path: deepest.clone(), original };
    std::fs::set_permissions(&deepest, std::fs::Permissions::from_mode(0o000)).unwrap();

    let root_s = root.to_string_lossy().into_owned();
    let (text_locked, err_tl, code_tl) = run_batch(&[&root_s, "--jobs", "1"], "on");
    let (json_locked, err_jl, code_jl) = run_batch(&[&root_s, "--json", "--jobs", "1"], "on");

    drop(restore);

    let (text_open, err_to, code_to) = run_batch(&[&root_s, "--jobs", "1"], "on");
    let (json_open, err_jo, code_jo) = run_batch(&[&root_s, "--json", "--jobs", "1"], "on");

    assert_eq!((code_tl, err_tl.as_str(), code_jl, err_jl.as_str()), (Some(1), "", Some(1), ""));
    assert_eq!((code_to, err_to.as_str(), code_jo, err_jo.as_str()), (Some(1), "", Some(1), ""));
    assert_eq!(text_locked, text_open, "mode 000 and readable 65th dir must produce identical text output");
    assert_eq!(json_locked, json_open, "mode 000 and readable 65th dir must produce identical JSONL output");

    let text = String::from_utf8(text_locked).unwrap();
    let tlines: Vec<&str> = text.lines().collect();
    assert_eq!(tlines.len(), 2, "{text}");
    assert_eq!(tlines[0], format!("{}: ERROR directory nesting limit exceeded", deepest.display()));
    assert!(tlines[1].starts_with("1 files: 0 passed, 0 failed, 0 incomplete, 1 errors"), "{text}");

    let jsonl = String::from_utf8(json_locked).unwrap();
    let jlines: Vec<&str> = jsonl.lines().collect();
    assert_eq!(jlines.len(), 2, "{jsonl}");
    let row: serde_json::Value = serde_json::from_str(jlines[0]).unwrap();
    assert_eq!(row["path"], deepest.to_string_lossy().as_ref());
    assert_eq!(row["error"], "directory nesting limit exceeded");
}

/// End-to-end check for Finding 5: dangling or looping non-`.docx` symlinks inside a walked
/// folder are ignored (no ERROR row, exit 0), while a dangling or looping `.docx` candidate keeps
/// the pushed head's `cannot read file metadata:` error and exits 1.
#[cfg(unix)]
#[test]
fn batch_walk_ignores_dangling_and_looping_non_docx_symlinks_end_to_end() {
    let scratch = Scratch::new("dangling-non-docx");
    let tree = scratch.0.join("tree");
    let sub = tree.join("sub");
    std::fs::create_dir_all(&sub).unwrap();
    let sample = tree.join("a-good.docx");
    assert!(cli().args(["run", "--template", "sample", "--save", &sample.to_string_lossy()]).output().unwrap().status.success());

    // Add dangling and looping non-`.docx` symlinks inside the walked tree.
    std::os::unix::fs::symlink("does-not-exist", tree.join("dangling.txt")).unwrap();
    std::os::unix::fs::symlink("does-not-exist", tree.join(".#lock")).unwrap();
    std::os::unix::fs::symlink("loop-b", sub.join("loop-a")).unwrap();
    std::os::unix::fs::symlink("loop-a", sub.join("loop-b")).unwrap();

    let tree_s = tree.to_string_lossy().into_owned();
    for (jobs, cache) in [("1", "off"), ("4", "on")] {
        let (text_bytes, text_err, text_code) = run_batch(&[&tree_s, "--jobs", jobs], cache);
        assert_eq!((text_code, text_err.as_str()), (Some(0), ""), "{}", String::from_utf8_lossy(&text_bytes));
        let text = String::from_utf8(text_bytes).unwrap();
        let tlines: Vec<&str> = text.lines().collect();
        assert_eq!(tlines.len(), 2, "only a-good.docx + summary expected: {text}");
        assert!(tlines[0].contains("a-good.docx: PASS (0 findings)"), "{text}");
        assert!(tlines[1].starts_with("1 files: 1 passed, 0 failed, 0 incomplete, 0 errors"), "{text}");

        let (json_bytes, json_err, json_code) = run_batch(&[&tree_s, "--json", "--jobs", jobs], cache);
        assert_eq!((json_code, json_err.as_str()), (Some(0), ""));
        let jlines = split_lf_lines(&json_bytes);
        assert_eq!(jlines.len(), 2, "{}", String::from_utf8_lossy(&json_bytes));
        let summary: serde_json::Value = serde_json::from_slice(jlines[1]).unwrap();
        assert_eq!(
            (summary["summary"]["files"].as_u64(), summary["summary"]["passed"].as_u64(), summary["summary"]["errors"].as_u64()),
            (Some(1), Some(1), Some(0))
        );
    }

    // Add a dangling `.docx` symlink: must produce an ERROR row and exit 1 while non-`.docx`
    // dangling/looping symlinks remain ignored.
    let broken_docx = tree.join("b-broken.docx");
    std::os::unix::fs::symlink("does-not-exist", &broken_docx).unwrap();
    let (json_bytes, json_err, json_code) = run_batch(&[&tree_s, "--json", "--jobs", "2"], "on");
    assert_eq!((json_code, json_err.as_str()), (Some(1), ""));
    let jsonl = String::from_utf8(json_bytes).unwrap();
    let jlines: Vec<&str> = jsonl.lines().collect();
    assert_eq!(jlines.len(), 3, "{jsonl}");
    assert!(!jsonl.contains("dangling.txt") && !jsonl.contains("loop-a") && !jsonl.contains(".#lock"), "{jsonl}");
    let err_row: serde_json::Value = serde_json::from_str(jlines[1]).unwrap();
    assert_eq!(err_row["path"], broken_docx.to_string_lossy().as_ref());
    assert!(err_row["error"].as_str().is_some_and(|e| e.starts_with("cannot read file metadata:")), "{err_row}");
    let summary: serde_json::Value = serde_json::from_str(jlines[2]).unwrap();
    assert_eq!(
        (summary["summary"]["files"].as_u64(), summary["summary"]["passed"].as_u64(), summary["summary"]["errors"].as_u64()),
        (Some(2), Some(1), Some(1))
    );
}

/// End-to-end check for review §7 (shape 1): a valid `.txt` link (`long-link.txt -> a`) inside a
/// relative parent probed just below the host's pathname limit must produce one prefixed metadata
/// error row (`ENAMETOOLONG`) and exit 1 across jobs, cache, output format, and quiet settings.
#[cfg(unix)]
#[test]
fn batch_walk_preserves_overlong_error_on_valid_non_docx_symlink() {
    use std::os::fd::AsFd;

    let (scratch, mut cleanup, root_name) = Scratch::new_compact(&["root", "r"]);

    let scratch_fd = overlong_fixture::open_dir_fd(rustix::fs::CWD, &scratch.0).unwrap();
    let root_fd = overlong_fixture::open_dir_fd(scratch_fd.as_fd(), root_name).unwrap();
    let near = overlong_fixture::create_parent_just_below_path_limit(
        &mut cleanup,
        scratch_fd.as_fd(),
        root_fd,
        PathBuf::from(root_name),
        &["long-link.txt", "l.txt", "l"],
        "d",
    );
    let link_name = near.child_name;
    cleanup.write_file_at(&near.parent_components, near.parent_fd.as_fd(), "a", b"");
    cleanup.symlink_at(&near.parent_components, near.parent_fd.as_fd(), "a", link_name);
    assert!(
        rustix::fs::statat(near.parent_fd.as_fd(), link_name, rustix::fs::AtFlags::empty()).is_ok(),
        "{link_name} must be a valid non-dangling symlink"
    );

    let rel_link = near.parent_path.join(link_name);
    let lstat_err = rustix::fs::statat(scratch_fd.as_fd(), &rel_link, rustix::fs::AtFlags::SYMLINK_NOFOLLOW).unwrap_err();
    assert_eq!(lstat_err, rustix::io::Errno::NAMETOOLONG, "relative link path {} must exceed host pathname limit", rel_link.display());
    let follow_err = rustix::fs::statat(scratch_fd.as_fd(), &rel_link, rustix::fs::AtFlags::empty()).unwrap_err();
    assert_eq!(follow_err, rustix::io::Errno::NAMETOOLONG);
    drop(scratch_fd);
    let enamed = std::io::Error::from(follow_err).to_string();
    let want_msg = format!("cannot read file metadata: {enamed}");

    for (jobs, cache, quiet) in [("1", "off", false), ("4", "on", false), ("4", "on", true)] {
        let mut text_args = vec!["validate", root_name, "--jobs", jobs];
        if quiet {
            text_args.push("--quiet");
        }
        let text_out = cli().args(&text_args).current_dir(&scratch.0).env("WORDCRAFT_VALIDATE_PART_CACHE", cache).output().unwrap();
        assert_eq!(text_out.status.code(), Some(1), "shape 1 text jobs={jobs} cache={cache} quiet={quiet}");
        assert!(text_out.stderr.is_empty(), "{}", String::from_utf8_lossy(&text_out.stderr));
        let text = String::from_utf8(text_out.stdout).unwrap();
        let tlines: Vec<&str> = text.lines().collect();
        assert_eq!(tlines.len(), 2, "shape 1 text: {text}");
        assert_eq!(tlines[0], format!("{}: ERROR {want_msg}", rel_link.display()));
        assert!(tlines[1].starts_with("1 files: 0 passed, 0 failed, 0 incomplete, 1 errors"), "{text}");

        let mut json_args = vec!["validate", root_name, "--json", "--jobs", jobs];
        if quiet {
            json_args.push("--quiet");
        }
        let json_out = cli().args(&json_args).current_dir(&scratch.0).env("WORDCRAFT_VALIDATE_PART_CACHE", cache).output().unwrap();
        assert_eq!(json_out.status.code(), Some(1), "shape 1 json jobs={jobs} cache={cache} quiet={quiet}");
        assert!(json_out.stderr.is_empty());
        let jsonl = String::from_utf8(json_out.stdout).unwrap();
        let jlines: Vec<&str> = jsonl.lines().collect();
        assert_eq!(jlines.len(), 2, "shape 1 json: {jsonl}");
        let row: serde_json::Value = serde_json::from_str(jlines[0]).unwrap();
        assert_eq!(row["path"], rel_link.to_string_lossy().as_ref());
        assert_eq!(row["error"], want_msg);
        let summary: serde_json::Value = serde_json::from_str(jlines[1]).unwrap();
        assert_eq!((summary["summary"]["files"].as_u64(), summary["summary"]["errors"].as_u64()), (Some(1), Some(1)));
    }
}

/// End-to-end check for review §7 (shape 2): a valid `.txt` link targeting a real file through a
/// directory without search permission (OS error 13 / `EACCES`) must produce one prefixed metadata
/// error row and exit 1 across jobs, cache, output format, and quiet settings.
#[cfg(unix)]
#[test]
fn batch_walk_preserves_permission_error_on_valid_non_docx_symlink() {
    use std::os::unix::fs::PermissionsExt;

    let scratch = Scratch::new("non-docx-no-search");
    let tree = scratch.0.join("tree");
    let locked = scratch.0.join("locked");
    std::fs::create_dir(&tree).unwrap();
    std::fs::create_dir(&locked).unwrap();
    std::fs::write(locked.join("real.txt"), b"ok").unwrap();
    let link = tree.join("blocked.txt");
    std::os::unix::fs::symlink("../locked/real.txt", &link).unwrap();

    let original = std::fs::metadata(&locked).unwrap().permissions();
    struct RestorePerms {
        path: PathBuf,
        original: std::fs::Permissions,
    }
    impl Drop for RestorePerms {
        fn drop(&mut self) {
            let _ = std::fs::set_permissions(&self.path, self.original.clone());
        }
    }
    let _restore = RestorePerms { path: locked.clone(), original };
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o644)).unwrap();

    if let Err(os_err) = std::fs::metadata(&link) {
        let want_msg = format!("cannot read file metadata: {os_err}");
        let tree_s = tree.to_string_lossy().into_owned();
        for (jobs, cache, quiet) in [("1", "off", false), ("4", "on", false), ("4", "on", true)] {
            let mut text_args = vec![tree_s.as_str(), "--jobs", jobs];
            if quiet {
                text_args.push("--quiet");
            }
            let (text_bytes, text_err, text_code) = run_batch(&text_args, cache);
            assert_eq!((text_code, text_err.as_str()), (Some(1), ""), "shape 2 text jobs={jobs} cache={cache} quiet={quiet}");
            let text = String::from_utf8(text_bytes).unwrap();
            let tlines: Vec<&str> = text.lines().collect();
            assert_eq!(tlines.len(), 2, "shape 2 text: {text}");
            assert_eq!(tlines[0], format!("{}: ERROR {want_msg}", link.display()));
            assert!(tlines[1].starts_with("1 files: 0 passed, 0 failed, 0 incomplete, 1 errors"), "{text}");

            let mut json_args = vec![tree_s.as_str(), "--json", "--jobs", jobs];
            if quiet {
                json_args.push("--quiet");
            }
            let (json_bytes, json_err, json_code) = run_batch(&json_args, cache);
            assert_eq!((json_code, json_err.as_str()), (Some(1), ""), "shape 2 json jobs={jobs} cache={cache} quiet={quiet}");
            let jsonl = String::from_utf8(json_bytes).unwrap();
            let jlines: Vec<&str> = jsonl.lines().collect();
            assert_eq!(jlines.len(), 2, "shape 2 json: {jsonl}");
            let row: serde_json::Value = serde_json::from_str(jlines[0]).unwrap();
            assert_eq!(row["path"], link.to_string_lossy().as_ref());
            assert_eq!(row["error"], want_msg);
            let summary: serde_json::Value = serde_json::from_str(jlines[1]).unwrap();
            assert_eq!((summary["summary"]["files"].as_u64(), summary["summary"]["errors"].as_u64()), (Some(1), Some(1)));
        }
    }
}
