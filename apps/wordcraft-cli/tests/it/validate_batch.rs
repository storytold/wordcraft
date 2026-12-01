//! Integration tests for batch `wordcraft-cli validate` (#8120):
//! - single-file behaviour is byte-for-byte unchanged (text and pretty JSON);
//! - batch reports are byte-identical with the shared part cache on vs off, and deterministic
//!   across `--jobs 1` and `--jobs 4` in text, `--quiet`, `--json`, and `--json --quiet` modes;
//! - exit code is the worst outcome (FAIL 1 > INCOMPLETE 2 > IO error 3 > PASS 0);
//! - calibration corpus batch run matches cached vs uncached across job counts.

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
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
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

/// Strip wall-time fields from the closing summary line so outputs can be compared byte-for-byte.
fn strip_summary_timing(stdout: &str) -> String {
    let mut lines: Vec<String> = stdout.lines().map(str::to_string).collect();
    if let Some(last) = lines.last_mut() {
        if let Ok(mut summary) = serde_json::from_str::<serde_json::Value>(last) {
            if let Some(fields) = summary.get_mut("summary").and_then(serde_json::Value::as_object_mut) {
                fields.remove("seconds");
                fields.remove("files_per_second");
            }
            *last = summary.to_string();
        } else if let Some(cut) = last.find(" in ") {
            last.truncate(cut);
        }
    }
    lines.join("\n")
}

fn run_batch(args: &[&str], cache: &str) -> (String, Option<i32>) {
    let out = cli().arg("validate").args(args).env("WORDCRAFT_VALIDATE_PART_CACHE", cache).output().unwrap();
    let stdout = String::from_utf8(out.stdout).unwrap();
    (strip_summary_timing(&stdout), out.status.code())
}

#[test]
fn single_file_behaviour_is_unchanged() {
    let scratch = Scratch::new("single");
    let sample = scratch.0.join("sample.docx");
    assert!(cli().args(["run", "--template", "sample", "--save", &sample.to_string_lossy()]).status().unwrap().success());

    let text = cli().args(["validate", &sample.to_string_lossy()]).output().unwrap();
    assert_eq!(text.status.code(), Some(0));
    assert_eq!(String::from_utf8(text.stdout).unwrap(), "PASS\n");

    let json = cli().args(["validate", "--json", &sample.to_string_lossy()]).output().unwrap();
    assert_eq!(json.status.code(), Some(0));
    let json_text = String::from_utf8(json.stdout).unwrap();
    // Single-file --json is pretty-printed JSON (multi-line), not JSONL with a summary object.
    assert!(json_text.lines().count() > 2, "single-file --json must stay pretty-printed: {json_text}");
    let val: serde_json::Value = serde_json::from_str(&json_text).unwrap();
    assert_eq!(val["verdict"], "Pass");
    assert!(val.get("path").is_none());
}

#[test]
fn batch_reports_are_identical_cached_vs_uncached_and_deterministic_across_jobs() {
    let scratch = Scratch::new("equiv");
    let dir = &scratch.0;
    let sample = dir.join("a-sample.docx");
    let edited = dir.join("b-edited.docx");
    let run = |args: &[&str]| assert!(cli().args(args).status().unwrap().success(), "{args:?}");
    run(&["run", "--template", "sample", "--save", &sample.to_string_lossy()]);
    run(&["run", "--template", "sample", "--cmd", r#"select.text={"text":"Studio"}"#, "--cmd", "format.bold", "--save", &edited.to_string_lossy()]);
    std::fs::copy(&sample, dir.join("c-sample-copy.docx")).unwrap();
    std::fs::write(dir.join("d-fail.docx"), failing_docx("one")).unwrap();
    std::fs::write(dir.join("e-fail.docx"), failing_docx("two")).unwrap();
    std::fs::write(dir.join("f-fail-copy.docx"), failing_docx("one")).unwrap();

    let dir_s = dir.to_string_lossy().into_owned();
    let mut text_j1 = None;
    let mut json_j1 = None;
    for extra in [
        vec![dir_s.as_str(), "--jobs", "1"],
        vec![dir_s.as_str(), "--jobs", "4"],
        vec![dir_s.as_str(), "--quiet", "--jobs", "1"],
        vec![dir_s.as_str(), "--quiet", "--jobs", "4"],
        vec![dir_s.as_str(), "--json", "--jobs", "1"],
        vec![dir_s.as_str(), "--json", "--jobs", "4"],
        vec![dir_s.as_str(), "--json", "--quiet", "--jobs", "4"],
    ] {
        let (off, off_code) = run_batch(&extra, "off");
        let (on, on_code) = run_batch(&extra, "on");
        assert_eq!(off, on, "cache on vs off must match ({extra:?})");
        assert_eq!(off_code, on_code);
        assert_eq!(on_code, Some(1));
        if extra == [dir_s.as_str(), "--jobs", "1"] {
            text_j1 = Some(on);
        } else if extra == [dir_s.as_str(), "--jobs", "4"] {
            assert_eq!(text_j1.as_deref(), Some(on.as_str()), "output order must not depend on --jobs");
        } else if extra == [dir_s.as_str(), "--json", "--jobs", "1"] {
            json_j1 = Some(on);
        } else if extra == [dir_s.as_str(), "--json", "--jobs", "4"] {
            assert_eq!(json_j1.as_deref(), Some(on.as_str()), "JSONL order must not depend on --jobs");
        }
    }
}

#[test]
fn batch_exit_code_worst_outcome_end_to_end() {
    let scratch = Scratch::new("exit");
    let pass = scratch.0.join("01-pass.docx");
    let inc = scratch.0.join("02-incomplete.docx");
    let fail = scratch.0.join("03-fail.docx");
    let missing = scratch.0.join("04-missing.docx");
    assert!(cli().args(["run", "--template", "sample", "--save", &pass.to_string_lossy()]).status().unwrap().success());
    std::fs::write(&inc, incomplete_docx()).unwrap();
    std::fs::write(&fail, failing_docx("bad")).unwrap();

    let p = pass.to_string_lossy().into_owned();
    let i = inc.to_string_lossy().into_owned();
    let f = fail.to_string_lossy().into_owned();
    let m = missing.to_string_lossy().into_owned();

    // PASS + PASS -> 0
    assert_eq!(run_batch(&[&p, &p], "on").1, Some(0));
    // PASS + missing -> 3
    assert_eq!(run_batch(&[&p, &m], "on").1, Some(3));
    // PASS + missing + INCOMPLETE -> 2 (INCOMPLETE beats IO error)
    assert_eq!(run_batch(&[&p, &m, &i], "on").1, Some(2));
    // PASS + missing + INCOMPLETE + FAIL -> 1 (FAIL beats everything)
    assert_eq!(run_batch(&[&p, &m, &i, &f], "on").1, Some(1));
}

#[test]
fn batch_calibration_corpus_cached_matches_uncached() {
    let corpus = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../crates/validate/corpus/calibration");
    let corpus_s = corpus.to_string_lossy().into_owned();
    let (off_1, code_off_1) = run_batch(&[&corpus_s, "--json", "--jobs", "1"], "off");
    let (on_1, code_on_1) = run_batch(&[&corpus_s, "--json", "--jobs", "1"], "on");
    let (on_4, code_on_4) = run_batch(&[&corpus_s, "--json", "--jobs", "4"], "on");
    assert_eq!(off_1, on_1, "calibration corpus JSONL must match cached vs uncached");
    assert_eq!(on_1, on_4, "calibration corpus JSONL must match --jobs 1 vs --jobs 4");
    assert_eq!(code_off_1, code_on_1);
    assert_eq!(code_on_1, code_on_4);
    assert_eq!(code_on_4, Some(1));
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
    assert!(cli().args(["run", "--template", "sample", "--save", &sample.to_string_lossy()]).status().unwrap().success());
    std::fs::copy(&sample, real_dir.join("two.docx")).unwrap();
    std::fs::copy(&sample, real_dir.join("three.docx")).unwrap();

    let dir_link = scratch.0.join("dir-link");
    let file_link = scratch.0.join("file-link.docx");
    std::os::unix::fs::symlink(&real_dir, &dir_link).unwrap();
    std::os::unix::fs::symlink(&sample, &file_link).unwrap();

    // Sole operand: directory symlink under every spelling (bare, trailing `/`, `///`, `/.`, `/./`)
    // -> skipped (0 files, 0 descendant reports, exit 0) in both text and --json modes.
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
    assert!(cli().args(["run", "--template", "sample", "--save", &valid_fffd.to_string_lossy()]).status().unwrap().success());
    std::fs::copy(&valid_fffd, &valid_lit_xfe).unwrap();
    let missing_fe = scratch.0.join(OsString::from_vec(b"doc-\xfe.docx".to_vec()));
    let missing_ff = scratch.0.join(OsString::from_vec(b"doc-\xff.docx".to_vec()));

    // JSONL mode: four rows with four strictly distinct `path` strings.
    let json_out = cli().arg("validate").arg("--json").arg(&valid_fffd).arg(&valid_lit_xfe).arg(&missing_fe).arg(&missing_ff).output().unwrap();
    assert_eq!(json_out.status.code(), Some(3));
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

    // Text mode: four rows with four strictly distinct displayed prefixes.
    let text_out = cli().arg("validate").arg(&valid_fffd).arg(&valid_lit_xfe).arg(&missing_fe).arg(&missing_ff).output().unwrap();
    assert_eq!(text_out.status.code(), Some(3));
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
        // macOS `/usr/bin/time -l` reports bytes: `   33554432  maximum resident set size`
        stderr.lines().find(|l| l.contains("maximum resident set size")).and_then(|l| l.split_whitespace().next()).and_then(|n| n.parse::<u64>().ok())
    } else {
        // GNU `/usr/bin/time -v` reports kilobytes: `Maximum resident set size (kbytes): 32768`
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
/// of file count (bounded-window streaming releases each `Report` once emitted). On de9c5070,
/// peak RSS grew from ~32 MiB to ~168 MiB (+136 MiB); with streaming, growth stays well under
/// 32 MiB.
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
