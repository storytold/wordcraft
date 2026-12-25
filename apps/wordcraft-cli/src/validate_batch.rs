//! Batch validation for `wordcraft-cli validate` (#8120, RFC-0018).
//!
//! Multiple operands, directory operands, `--jobs`, or `--quiet` run in batch mode with one shared
//! [`wordcraft_validate::PartCache`], a bounded-concurrency worker pool, deterministic path-sorted
//! streaming output, and RFC-0018 rule 1.2 exit codes (0 iff every file PASSes; 1 if any file is
//! FAIL, INCOMPLETE, or unreadable; 2 for usage errors detected during argument parsing).

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Condvar, Mutex};

use serde::Serialize;

use crate::Io;
use crate::args::ValidateArgs;
use crate::commands::{escape_report_text, verdict_label};
use crate::error::CliError;

type Result<T> = std::result::Result<T, CliError>;

/// Heuristic per-worker sizing baseline in MiB (`input_bytes` 512 MiB + `total_bytes` 512 MiB —
/// the validator's two raw byte limits, not a hard ceiling on total live heap across input bytes,
/// inflated buffers, decoded UTF-8 strings, scan facts, and queued output).
pub(crate) const VALIDATE_PER_FILE_BUDGET_MIB: usize = 1024;

/// Nominal worker-pool sizing target in MiB (excluding the 256 MiB shared `PartCache` budget):
/// yields a default concurrency heuristic of `4096 / 1024 = 4` workers so default parallelism
/// stays modest instead of scaling unboundedly with core count (#8120).
pub(crate) const VALIDATE_DEFAULT_MEMORY_MIB: usize = 4096;

/// Upper bound on default batch worker count derived from the concurrency heuristic above.
pub(crate) const VALIDATE_MAX_DEFAULT_JOBS: usize = VALIDATE_DEFAULT_MEMORY_MIB / VALIDATE_PER_FILE_BUDGET_MIB;

/// Whether `validate` arguments enter batch mode rather than the unchanged single-file path.
pub(crate) fn is_batch_invocation(a: &ValidateArgs) -> bool {
    a.files.len() > 1
        || a.jobs.is_some()
        || a.quiet
        || a.files.iter().any(|p| matches!(classify_path(p), Ok(PathKind::RealDir | PathKind::DirSymlink)))
}

/// Default batch worker count bounded by the concurrency heuristic (`min(cores, 4)`), not core
/// count alone.
pub(crate) fn default_jobs_for(cores: usize) -> usize {
    cores.clamp(1, VALIDATE_MAX_DEFAULT_JOBS)
}

/// Host logical core count for default batch concurrency (falls back to `VALIDATE_MAX_DEFAULT_JOBS`).
fn available_cores() -> usize {
    std::thread::available_parallelism().map_or(VALIDATE_MAX_DEFAULT_JOBS, std::num::NonZeroUsize::get)
}

/// Resolve batch concurrency: an explicit `--jobs N` overrides the four-worker default cap; when
/// omitted, default concurrency is `default_jobs_for(default_cores())`.
pub(crate) fn resolve_batch_jobs(explicit: Option<usize>, default_cores: impl FnOnce() -> usize) -> usize {
    explicit.unwrap_or_else(|| default_jobs_for(default_cores()))
}

/// Whether batch validation uses a shared part cache, given `WORDCRAFT_VALIDATE_PART_CACHE`: on
/// unless explicitly `off` or `0` (for cached-vs-uncached equivalence testing).
pub(crate) fn part_cache_enabled(setting: Option<&OsStr>) -> bool {
    !matches!(setting.and_then(|v| v.to_str()), Some("off" | "0"))
}

/// Buffered writer wrapper that never flushes implicitly on drop.
///
/// [`BatchSink::finish`] performs the only intended flush on the healthy path. Discarding any
/// remaining buffered bytes with [`std::io::BufWriter::into_parts`] in `Drop` guarantees that:
/// - after a `BrokenPipe` or other write error, drop never retries writing to the underlying sink;
/// - if the underlying `Write` panics, unwinding never triggers a second write.
struct ExplicitFlushBufWriter<W: Write> {
    inner: Option<std::io::BufWriter<W>>,
}

impl<W: Write> ExplicitFlushBufWriter<W> {
    fn new(inner: W) -> Self {
        Self { inner: Some(std::io::BufWriter::new(inner)) }
    }
}

impl<W: Write> Write for ExplicitFlushBufWriter<W> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        match self.inner.as_mut() {
            Some(writer) => writer.write(buf),
            None => Ok(buf.len()),
        }
    }

    fn write_all(&mut self, buf: &[u8]) -> std::io::Result<()> {
        match self.inner.as_mut() {
            Some(writer) => writer.write_all(buf),
            None => Ok(()),
        }
    }

    fn flush(&mut self) -> std::io::Result<()> {
        match self.inner.as_mut() {
            Some(writer) => writer.flush(),
            None => Ok(()),
        }
    }
}

impl<W: Write> Drop for ExplicitFlushBufWriter<W> {
    fn drop(&mut self) {
        if let Some(writer) = self.inner.take() {
            let _ = writer.into_parts();
        }
    }
}

/// Entry point from `commands::validate` for batch mode.
pub(crate) fn run(a: ValidateArgs, io: &mut Io) -> Result<u8> {
    let jobs = resolve_batch_jobs(a.jobs, available_cores);
    let config = BatchConfig {
        jobs,
        quiet: a.quiet,
        json: a.json,
        use_cache: part_cache_enabled(std::env::var_os("WORDCRAFT_VALIDATE_PART_CACHE").as_deref()),
        #[cfg(test)]
        spawn_error_at: None,
    };
    let mut writer = ExplicitFlushBufWriter::new(&mut *io.out);
    run_batch_to(&a.files, config, &mut writer)
}

/// Configuration for one streaming batch validation run.
#[derive(Clone, Copy)]
pub(crate) struct BatchConfig {
    pub(crate) jobs: usize,
    pub(crate) quiet: bool,
    pub(crate) json: bool,
    pub(crate) use_cache: bool,
    #[cfg(test)]
    pub(crate) spawn_error_at: Option<usize>,
}

/// Classification of a filesystem operand or walked entry under one shared link policy:
/// - Real directories are traversed recursively.
/// - Directory symlinks are skipped when they are an operand's final component (after stripping
///   trailing separators and `.`) or when discovered during recursive walks; explicitly supplied
///   ancestor path components (for example `/tmp/...` or `link/nested`) undergo normal OS
///   resolution.
/// - Regular files and symlinks to regular files are validated.
/// - Broken symlinks and metadata failures yield per-path IO errors.
enum PathKind {
    RealDir,
    DirSymlink,
    File,
    Other,
}

/// Strip trailing path separators and trailing `.` components without altering parent segments, so
/// `symlink_metadata` inspects the final component itself for spellings like `link/`, `link///`,
/// `link/.`, and `link/./.` rather than following the symlink via POSIX trailing-slash resolution.
fn strip_trailing_dot_and_sep(path: &Path) -> PathBuf {
    let normalized: PathBuf = path.components().collect();
    if normalized.as_os_str().is_empty() { path.to_path_buf() } else { normalized }
}

/// Classify `path`'s final component without following a final directory symlink regardless of
/// trailing `/` or `/.` spelling (using `symlink_metadata` on the normalized final component, and
/// only resolving symlink targets to distinguish regular-file links from directory links).
/// Explicitly supplied ancestor components undergo normal OS path resolution.
fn classify_path(path: &Path) -> std::io::Result<PathKind> {
    let probe = strip_trailing_dot_and_sep(path);
    let lmd = std::fs::symlink_metadata(&probe)?;
    let ft = lmd.file_type();
    if ft.is_symlink() {
        let md = std::fs::metadata(path)?;
        return Ok(if md.is_dir() {
            PathKind::DirSymlink
        } else if md.is_file() {
            PathKind::File
        } else {
            PathKind::Other
        });
    }
    let final_ft = if probe.as_os_str() != path.as_os_str() {
        // Re-check the caller's exact spelling so trailing `/` or `/.` on a regular file still
        // yields the OS's `ENOTDIR` error instead of classifying it as a readable file.
        std::fs::symlink_metadata(path)?.file_type()
    } else {
        ft
    };
    Ok(if final_ft.is_dir() {
        PathKind::RealDir
    } else if final_ft.is_file() {
        PathKind::File
    } else {
        PathKind::Other
    })
}

/// Render a native filesystem path as an injective UTF-8 identifier for batch text and JSONL rows:
/// - Literal `\` is always escaped as `\\` (even on valid UTF-8 paths) so a valid filename
///   containing literal `\xfe` or `\u{d800}` never collides with an escaped invalid byte or
///   unpaired surrogate, and never collides with control-character escapes in text mode.
/// - Valid UTF-8 paths without `\` are returned verbatim.
/// - On Unix, each invalid UTF-8 byte is escaped as `\xHH`.
/// - On Windows, each unpaired UTF-16 surrogate code unit is escaped as `\u{HHHH}`.
pub(crate) fn format_native_path(path: &Path) -> String {
    #[cfg(unix)]
    {
        use std::fmt::Write as _;
        use std::os::unix::ffi::OsStrExt;
        let bytes = path.as_os_str().as_bytes();
        if let Ok(s) = std::str::from_utf8(bytes) {
            return if s.contains('\\') { s.replace('\\', "\\\\") } else { s.to_string() };
        }
        let mut out = String::with_capacity(bytes.len());
        for chunk in bytes.utf8_chunks() {
            for ch in chunk.valid().chars() {
                if ch == '\\' {
                    out.push_str("\\\\");
                } else {
                    out.push(ch);
                }
            }
            for &b in chunk.invalid() {
                let _ = write!(out, "\\x{b:02x}");
            }
        }
        out
    }
    #[cfg(windows)]
    {
        use std::fmt::Write as _;
        use std::os::windows::ffi::OsStrExt;
        if let Some(s) = path.to_str() {
            return if s.contains('\\') { s.replace('\\', "\\\\") } else { s.to_string() };
        }
        let mut out = String::new();
        for decoded in std::char::decode_utf16(path.as_os_str().encode_wide()) {
            match decoded {
                Ok('\\') => out.push_str("\\\\"),
                Ok(c) => out.push(c),
                Err(unpaired) => {
                    let _ = write!(out, "\\u{{{:04x}}}", unpaired.unpaired_surrogate());
                }
            }
        }
        out
    }
    #[cfg(not(any(unix, windows)))]
    {
        path.display().to_string()
    }
}

/// One batch file's outcome: its report, or the IO error that kept it from being validated.
#[cfg(test)]
pub(crate) type BatchOutcome = (PathBuf, std::result::Result<wordcraft_validate::Report, String>);

/// A per-path collection error captured before validation begins.
pub(crate) type BatchError = (PathBuf, String);

/// Expand batch operands into the sorted work list plus per-operand errors under the single
/// directory-link policy ([`classify_path`]): real directories contribute every `*.docx` under
/// them recursively (case-insensitive extension); directory symlinks are skipped as an operand's
/// final target and during walks (explicitly supplied ancestor components undergo normal OS
/// resolution); regular files and symlinks to regular files contribute themselves; unreadable,
/// broken-symlink, or missing operands become error entries that never abort the batch.
pub(crate) fn collect_batch_files(operands: &[PathBuf]) -> (Vec<PathBuf>, Vec<BatchError>) {
    let mut files = Vec::new();
    let mut errors: Vec<BatchError> = Vec::new();
    for op in operands {
        match classify_path(op) {
            Ok(PathKind::RealDir) => collect_docx(op, 0, &mut files, &mut errors),
            Ok(PathKind::DirSymlink) => {}
            Ok(PathKind::File) => files.push(op.clone()),
            Ok(PathKind::Other) => errors.push((op.clone(), "not a regular file or directory".to_string())),
            Err(e) => errors.push((op.clone(), e.to_string())),
        }
    }
    files.sort();
    errors.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    (files, errors)
}

/// Recursively collect `*.docx` files under `dir`. Directory symlinks are never followed (so link
/// cycles terminate); a symlinked regular `*.docx` file is collected. Unreadable directories and
/// metadata errors become error outcomes rather than silent skips.
fn collect_docx(dir: &Path, depth: usize, out: &mut Vec<PathBuf>, errors: &mut Vec<BatchError>) {
    if depth > 64 {
        errors.push((dir.to_path_buf(), "directory nesting limit exceeded".to_string()));
        return;
    }
    let read = match std::fs::read_dir(dir) {
        Ok(r) => r,
        Err(e) => {
            errors.push((dir.to_path_buf(), format!("cannot read directory: {e}")));
            return;
        }
    };
    for entry in read {
        let entry = match entry {
            Ok(en) => en,
            Err(e) => {
                errors.push((dir.to_path_buf(), format!("cannot read directory entry: {e}")));
                continue;
            }
        };
        let path = entry.path();
        let kind = match entry.file_type() {
            Ok(k) => k,
            Err(e) => {
                errors.push((path.clone(), format!("cannot read file metadata: {e}")));
                continue;
            }
        };
        if kind.is_dir() {
            collect_docx(&path, depth + 1, out, errors);
        } else if kind.is_symlink() {
            match std::fs::metadata(&path) {
                Ok(md) if md.is_file() && is_docx_path(&path) => out.push(path),
                Ok(_) => {}
                Err(e) => errors.push((path.clone(), format!("cannot read file metadata: {e}"))),
            }
        } else if kind.is_file() && is_docx_path(&path) {
            out.push(path);
        }
    }
}

fn is_docx_path(path: &Path) -> bool {
    path.extension().is_some_and(|e| e.eq_ignore_ascii_case("docx"))
}

/// One deterministic item in the sorted batch emission schedule.
enum BatchItem {
    Error(PathBuf, String),
    File(PathBuf),
}

/// Merge pre-sorted collection errors and files into one deterministic emission order matching
/// stable sorting by native `PathBuf` (with errors before files on an identical path).
fn merge_batch_items(files: Vec<PathBuf>, errors: Vec<BatchError>) -> Vec<BatchItem> {
    let mut items = Vec::with_capacity(files.len() + errors.len());
    let mut f_iter = files.into_iter().peekable();
    let mut e_iter = errors.into_iter().peekable();
    while let (Some(e), Some(f)) = (e_iter.peek(), f_iter.peek()) {
        if e.0 <= *f {
            if let Some((p, msg)) = e_iter.next() {
                items.push(BatchItem::Error(p, msg));
            }
        } else if let Some(p) = f_iter.next() {
            items.push(BatchItem::File(p));
        }
    }
    items.extend(e_iter.map(|(p, msg)| BatchItem::Error(p, msg)));
    items.extend(f_iter.map(BatchItem::File));
    items
}

/// Typed JSONL row for one validated file. Flattening [`wordcraft_validate::Report`] directly
/// preserves its exact recursive field order (`verdict`, `findings`, `coverage_notes`,
/// `checks_run`, and each finding's `rule`, `severity`, `evidence`, `part`, `message`) without
/// passing through a key-sorting `serde_json::Value` map.
#[derive(Serialize)]
struct BatchReportRow<'a> {
    path: &'a str,
    #[serde(flatten)]
    report: &'a wordcraft_validate::Report,
}

/// Typed JSONL row for one unreadable or per-path error operand.
#[derive(Serialize)]
struct BatchErrorRow<'a> {
    path: &'a str,
    error: &'a str,
}

#[derive(Serialize)]
struct BatchSummaryFields {
    files: usize,
    passed: usize,
    failed: usize,
    incomplete: usize,
    errors: usize,
    seconds: f64,
    files_per_second: f64,
}

#[derive(Serialize)]
struct BatchSummaryRow {
    summary: BatchSummaryFields,
}

/// Incremental summary counts and RFC-0018 exit code for a batch run.
#[derive(Default)]
struct BatchSummary {
    passed: usize,
    failed: usize,
    incomplete: usize,
    errors: usize,
}

impl BatchSummary {
    fn total(&self) -> usize {
        self.passed + self.failed + self.incomplete + self.errors
    }

    /// Batch exit code under RFC-0018 rule 1.2: 0 iff every file passed (no FAIL, INCOMPLETE, or
    /// per-file error); 1 otherwise.
    fn exit_code(&self) -> u8 {
        u8::from(self.failed > 0 || self.incomplete > 0 || self.errors > 0)
    }

    fn record_status(&mut self, status: BatchStatus) {
        match status {
            BatchStatus::Verdict(wordcraft_validate::Verdict::Pass) => self.passed += 1,
            BatchStatus::Verdict(wordcraft_validate::Verdict::Fail) => self.failed += 1,
            BatchStatus::Verdict(wordcraft_validate::Verdict::Incomplete) => self.incomplete += 1,
            BatchStatus::Error => self.errors += 1,
        }
    }

    fn write_summary<W: Write>(&self, out: &mut W, json: bool, elapsed: f64) -> std::io::Result<()> {
        let total = self.total();
        let rate = if elapsed > 0.0 { total as f64 / elapsed } else { 0.0 };
        if json {
            let row = BatchSummaryRow {
                summary: BatchSummaryFields {
                    files: total,
                    passed: self.passed,
                    failed: self.failed,
                    incomplete: self.incomplete,
                    errors: self.errors,
                    seconds: (elapsed * 100.0).round() / 100.0,
                    files_per_second: (rate * 10.0).round() / 10.0,
                },
            };
            let summary = serde_json::to_string(&row).unwrap_or_default();
            writeln!(out, "{summary}")
        } else {
            writeln!(
                out,
                "{total} files: {} passed, {} failed, {} incomplete, {} errors in {elapsed:.2}s ({rate:.1} files/s)",
                self.passed, self.failed, self.incomplete, self.errors
            )
        }
    }
}

#[derive(Clone, Copy)]
enum BatchStatus {
    Verdict(wordcraft_validate::Verdict),
    Error,
}

/// Compact per-file output ready for ordered emission; full [`wordcraft_validate::Report`] values
/// are released immediately after formatting so peak batch memory stays independent of file count.
struct PreparedOutcome {
    status: BatchStatus,
    /// Formatted line including trailing `\n`, or `None` when suppressed by `--quiet`.
    line: Option<String>,
}

/// Format one validation outcome into a [`PreparedOutcome`] so the caller can drop the `Report`
/// immediately.
fn format_batch_outcome(path: &Path, outcome: &std::result::Result<wordcraft_validate::Report, String>, quiet: bool, json: bool) -> PreparedOutcome {
    let path_id = format_native_path(path);
    match outcome {
        Ok(report) => {
            let verdict = report.verdict;
            if quiet && verdict == wordcraft_validate::Verdict::Pass {
                return PreparedOutcome { status: BatchStatus::Verdict(verdict), line: None };
            }
            let line = if json {
                let mut row = serde_json::to_string(&BatchReportRow { path: &path_id, report }).unwrap_or_default();
                row.push('\n');
                row
            } else {
                let shown = escape_report_text(&path_id);
                let word = verdict_label(verdict);
                let n = report.findings.len();
                let noun = if n == 1 { "finding" } else { "findings" };
                format!("{shown}: {word} ({n} {noun})\n")
            };
            PreparedOutcome { status: BatchStatus::Verdict(verdict), line: Some(line) }
        }
        Err(e) => format_batch_error(path, e, json),
    }
}

/// Format one pre-collected or validation IO error row.
fn format_batch_error(path: &Path, err: &str, json: bool) -> PreparedOutcome {
    let path_id = format_native_path(path);
    let line = if json {
        let mut row = serde_json::to_string(&BatchErrorRow { path: &path_id, error: err }).unwrap_or_default();
        row.push('\n');
        row
    } else {
        format!("{}: ERROR {}\n", escape_report_text(&path_id), escape_report_text(err))
    };
    PreparedOutcome { status: BatchStatus::Error, line: Some(line) }
}

/// Bounded-window coordination between worker threads and the ordered emitter.
struct WindowState {
    next_dispatch: usize,
    next_emit: usize,
    ready: BTreeMap<usize, PreparedOutcome>,
    aborted: bool,
}

/// Shared synchronization primitives for one streaming batch pool.
struct PoolSync {
    state: Mutex<WindowState>,
    can_dispatch: Condvar,
    can_emit: Condvar,
    window: usize,
}

impl PoolSync {
    fn new(window: usize) -> Self {
        Self {
            state: Mutex::new(WindowState { next_dispatch: 0, next_emit: 0, ready: BTreeMap::new(), aborted: false }),
            can_dispatch: Condvar::new(),
            can_emit: Condvar::new(),
            window,
        }
    }

    fn claim_next_file(&self, items: &[BatchItem]) -> Option<usize> {
        let mut st = self.state.lock().ok()?;
        loop {
            if st.aborted {
                return None;
            }
            if st.next_dispatch < st.next_emit {
                st.next_dispatch = st.next_emit;
            }
            while st.next_dispatch < items.len() && matches!(items[st.next_dispatch], BatchItem::Error(..)) {
                st.next_dispatch += 1;
            }
            if st.next_dispatch >= items.len() {
                return None;
            }
            if st.next_dispatch < st.next_emit.saturating_add(self.window) {
                let claimed = st.next_dispatch;
                st.next_dispatch += 1;
                return Some(claimed);
            }
            st = self.can_dispatch.wait(st).ok()?;
        }
    }

    fn publish_ready(&self, idx: usize, prepared: PreparedOutcome) {
        if let Ok(mut st) = self.state.lock() {
            st.ready.insert(idx, prepared);
            self.can_emit.notify_one();
        }
    }

    fn take_next_emit(&self, items: &[BatchItem], json: bool) -> Option<PreparedOutcome> {
        let mut st = self.state.lock().ok()?;
        loop {
            let item = items.get(st.next_emit)?;
            match item {
                BatchItem::Error(path, msg) => {
                    let prepared = format_batch_error(path, msg, json);
                    st.next_emit += 1;
                    self.can_dispatch.notify_all();
                    return Some(prepared);
                }
                BatchItem::File(_) => {
                    let idx = st.next_emit;
                    if let Some(prepared) = st.ready.remove(&idx) {
                        st.next_emit += 1;
                        self.can_dispatch.notify_all();
                        return Some(prepared);
                    }
                    if st.aborted {
                        return None;
                    }
                    st = self.can_emit.wait(st).ok()?;
                }
            }
        }
    }
}

/// Releases waiters if a worker or startup sequence unwinds or fails early.
struct AbortGuard<'a> {
    sync: &'a PoolSync,
    armed: bool,
}

impl Drop for AbortGuard<'_> {
    fn drop(&mut self) {
        if self.armed {
            if let Ok(mut st) = self.sync.state.lock() {
                st.aborted = true;
            }
            self.sync.can_dispatch.notify_all();
            self.sync.can_emit.notify_all();
        }
    }
}

/// Buffered sink state that stops writing on `BrokenPipe` while recording any other I/O error.
struct BatchSink<'a, W: Write> {
    out: &'a mut W,
    summary: BatchSummary,
    stdout_closed: bool,
    io_error: Option<std::io::Error>,
}

impl<'a, W: Write> BatchSink<'a, W> {
    fn new(out: &'a mut W) -> Self {
        Self { out, summary: BatchSummary::default(), stdout_closed: false, io_error: None }
    }

    fn emit(&mut self, prepared: PreparedOutcome) {
        self.summary.record_status(prepared.status);
        if let Some(line) = prepared.line
            && !self.stdout_closed
            && self.io_error.is_none()
            && let Err(e) = self.out.write_all(line.as_bytes())
        {
            if e.kind() == std::io::ErrorKind::BrokenPipe {
                self.stdout_closed = true;
            } else {
                self.io_error = Some(e);
            }
        }
    }

    fn finish(mut self, json: bool, elapsed: f64) -> Result<u8> {
        if !self.stdout_closed && self.io_error.is_none() {
            let written = self.summary.write_summary(self.out, json, elapsed).and_then(|()| self.out.flush());
            if let Err(e) = written
                && e.kind() != std::io::ErrorKind::BrokenPipe
            {
                self.io_error = Some(e);
            }
        }
        if let Some(error) = self.io_error {
            return Err(CliError::Failed(error.to_string()));
        }
        Ok(self.summary.exit_code())
    }
}

fn worker_loop(sync: &PoolSync, items: &[BatchItem], cache: Option<&wordcraft_validate::PartCache>, quiet: bool, json: bool) {
    let mut guard = AbortGuard { sync, armed: true };
    while let Some(idx) = sync.claim_next_file(items) {
        let BatchItem::File(path) = &items[idx] else { continue };
        let validated = match cache {
            Some(cache) => wordcraft_validate::validate_path_with_cache(path, cache),
            None => wordcraft_validate::validate_path(path),
        };
        let outcome = validated.map_err(|e| e.to_string());
        let prepared = format_batch_outcome(path, &outcome, quiet, json);
        drop(outcome);
        sync.publish_ready(idx, prepared);
    }
    guard.armed = false;
}

/// Core streaming batch runner parameterized over its output sink (used by [`run`] and unit tests).
pub(crate) fn run_batch_to<W: Write>(operands: &[PathBuf], config: BatchConfig, out: &mut W) -> Result<u8> {
    let started = std::time::Instant::now();
    let (files, errors) = collect_batch_files(operands);
    let workers = config.jobs.min(files.len());
    let items = merge_batch_items(files, errors);
    let sync = PoolSync::new(workers.saturating_mul(2).max(1));
    let cache = config.use_cache.then(wordcraft_validate::PartCache::new);
    let mut sink = BatchSink::new(out);

    if workers == 0 {
        for item in &items {
            if let BatchItem::Error(path, msg) = item {
                sink.emit(format_batch_error(path, msg, config.json));
            }
        }
    } else {
        std::thread::scope(|scope| -> std::io::Result<()> {
            // Keep armed across both startup and the ordered emission loop: if worker spawning
            // fails or the output sink panics while emitting, drop marks the pool aborted and
            // wakes blocked workers before `thread::scope` joins them.
            let mut abort = AbortGuard { sync: &sync, armed: true };
            for _index in 0..workers {
                #[cfg(test)]
                if config.spawn_error_at == Some(_index) {
                    return Err(std::io::Error::other("injected worker spawn failure"));
                }
                std::thread::Builder::new().spawn_scoped(scope, || {
                    worker_loop(&sync, &items, cache.as_ref(), config.quiet, config.json);
                })?;
            }

            while let Some(prepared) = sync.take_next_emit(&items, config.json) {
                sink.emit(prepared);
            }
            abort.armed = false;
            Ok(())
        })
        .map_err(|error| CliError::Failed(format!("could not start a batch validation worker: {error}")))?;
    }

    sink.finish(config.json, started.elapsed().as_secs_f64())
}

#[cfg(test)]
pub(crate) fn batch_exit_code(outcomes: &[BatchOutcome]) -> u8 {
    let mut summary = BatchSummary::default();
    for (_, r) in outcomes {
        match r {
            Ok(report) => summary.record_status(BatchStatus::Verdict(report.verdict)),
            Err(_) => summary.record_status(BatchStatus::Error),
        }
    }
    summary.exit_code()
}

#[cfg(test)]
pub(crate) fn render_batch(outcomes: &[BatchOutcome], quiet: bool, json: bool, elapsed: f64) -> String {
    let mut out = Vec::new();
    let mut summary = BatchSummary::default();
    for (path, r) in outcomes {
        let prepared = format_batch_outcome(path, r, quiet, json);
        summary.record_status(prepared.status);
        if let Some(line) = prepared.line {
            let _ = out.write_all(line.as_bytes());
        }
    }
    let _ = summary.write_summary(&mut out, json, elapsed);
    String::from_utf8(out).unwrap_or_default()
}
