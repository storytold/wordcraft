//! Single-file validation performance benchmark harness for `wordcraft-validate` (#8122).
//!
//! Usage:
//!   cargo run --release -p wordcraft-validate --example perf_bench -- \
//!     [--warmup N] [--iters N] [--mode path|bytes] [--json] <file.docx>...

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Instant;

use serde::Serialize;
use wordcraft_validate::{Report, Verdict};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Path,
    Bytes,
}

struct Config {
    warmup: usize,
    iters: usize,
    mode: Mode,
    json: bool,
    paths: Vec<PathBuf>,
}

#[derive(Serialize)]
struct FileBench {
    name: String,
    path: String,
    bytes: u64,
    verdict: Verdict,
    findings: usize,
    notes: usize,
    iters: usize,
    median_ns: u128,
    min_ns: u128,
    max_ns: u128,
    throughput_mb_s: f64,
}

#[derive(Serialize)]
struct BenchOutput {
    mode: &'static str,
    warmup: usize,
    iters: usize,
    files: Vec<FileBench>,
}

fn parse_args() -> Result<Config, String> {
    let mut warmup = 1usize;
    let mut iters = 5usize;
    let mut mode = Mode::Path;
    let mut json = false;
    let mut paths = Vec::new();
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--warmup" => {
                let raw = args.next().ok_or("--warmup requires an integer")?;
                warmup = raw.parse().map_err(|_| format!("invalid --warmup: {raw}"))?;
            }
            "--iters" => {
                let raw = args.next().ok_or("--iters requires an integer")?;
                iters = raw.parse().map_err(|_| format!("invalid --iters: {raw}"))?;
                if iters == 0 {
                    return Err("--iters must be >= 1".to_string());
                }
            }
            "--mode" => {
                let raw = args.next().ok_or("--mode requires path or bytes")?;
                mode = match raw.as_str() {
                    "path" => Mode::Path,
                    "bytes" => Mode::Bytes,
                    _ => return Err(format!("unknown --mode: {raw}")),
                };
            }
            "--json" => json = true,
            "-h" | "--help" => {
                return Err("usage: perf_bench [--warmup N] [--iters N] [--mode path|bytes] [--json] <file.docx>...".to_string());
            }
            other if other.starts_with("--") => return Err(format!("unknown option: {other}")),
            path => paths.push(PathBuf::from(path)),
        }
    }
    if paths.is_empty() {
        return Err("at least one .docx path is required".to_string());
    }
    Ok(Config { warmup, iters, mode, json, paths })
}

fn run_once(path: &Path, bytes_buf: Option<&[u8]>) -> std::io::Result<Report> {
    match bytes_buf {
        Some(buf) => Ok(wordcraft_validate::validate_bytes(buf)),
        None => wordcraft_validate::validate_path(path),
    }
}

fn median(sorted: &[u128]) -> u128 {
    let n = sorted.len();
    if n % 2 == 1 { sorted[n / 2] } else { (sorted[n / 2 - 1] + sorted[n / 2]) / 2 }
}

fn bench_file(path: &Path, cfg: &Config) -> Result<FileBench, String> {
    let meta = std::fs::metadata(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let bytes = meta.len();
    let preload = if cfg.mode == Mode::Bytes { Some(std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?) } else { None };
    let buf_ref = preload.as_deref();

    for _ in 0..cfg.warmup {
        let _ = run_once(path, buf_ref).map_err(|e| format!("{}: {e}", path.display()))?;
    }

    let mut samples = Vec::with_capacity(cfg.iters);
    let mut last_report = None;
    for _ in 0..cfg.iters {
        let start = Instant::now();
        let report = run_once(path, buf_ref).map_err(|e| format!("{}: {e}", path.display()))?;
        samples.push(start.elapsed().as_nanos());
        last_report = Some(report);
    }
    samples.sort_unstable();
    let med = median(&samples);
    let min_ns = samples[0];
    let max_ns = samples[samples.len() - 1];
    let throughput_mb_s = if med > 0 { (bytes as f64) / ((med as f64) / 1e9) / 1e6 } else { 0.0 };
    let report = last_report.ok_or_else(|| "no samples recorded".to_string())?;
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| path.display().to_string());
    Ok(FileBench {
        name,
        path: path.display().to_string(),
        bytes,
        verdict: report.verdict,
        findings: report.findings.len(),
        notes: report.coverage_notes.len(),
        iters: cfg.iters,
        median_ns: med,
        min_ns,
        max_ns,
        throughput_mb_s,
    })
}

fn main() -> ExitCode {
    let cfg = match parse_args() {
        Ok(cfg) => cfg,
        Err(msg) => {
            eprintln!("{msg}");
            return ExitCode::from(2);
        }
    };
    let mut files = Vec::with_capacity(cfg.paths.len());
    for path in &cfg.paths {
        match bench_file(path, &cfg) {
            Ok(entry) => files.push(entry),
            Err(msg) => {
                eprintln!("perf_bench: {msg}");
                return ExitCode::FAILURE;
            }
        }
    }
    let out = BenchOutput { mode: if cfg.mode == Mode::Path { "path" } else { "bytes" }, warmup: cfg.warmup, iters: cfg.iters, files };
    if cfg.json {
        match serde_json::to_string_pretty(&out) {
            Ok(s) => println!("{s}"),
            Err(e) => {
                eprintln!("perf_bench: json error: {e}");
                return ExitCode::FAILURE;
            }
        }
    } else {
        for f in &out.files {
            println!(
                "{:<34} {:>10} B  {:>9.3} ms  {:>8.2} MB/s  {:?} (findings={}, notes={})",
                f.name,
                f.bytes,
                f.median_ns as f64 / 1e6,
                f.throughput_mb_s,
                f.verdict,
                f.findings,
                f.notes,
            );
        }
    }
    ExitCode::SUCCESS
}
