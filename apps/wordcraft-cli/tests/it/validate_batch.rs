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
