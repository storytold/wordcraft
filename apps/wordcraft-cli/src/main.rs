//! `wordcraft-cli`: WordCraft from the command line.
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

mod automation_args;
mod script;

use std::ffi::{OsStr, OsString};
use std::fmt;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use serde_json::{Value, json};
use wordcraft_engine::{CmdError, Session};

const USAGE: &str = "\
wordcraft-cli — WordCraft from the command line

USAGE:
  wordcraft-cli convert <in> <out> [--markup] [--update-fields] [--strict] [--format wordml2003|flatopc]
                                              convert between formats (docx, doc [read], pdf, odt, rtf, html, md, tex, txt, json, png,
                                              xml); --update-fields refreshes unlocked fields before saving
                                              (if protection blocks updates, they are skipped with a warning);
                                              an .xml file is a Word XML Document (Flat OPC), or with
                                              --format wordml2003 a Word 2003 XML Document;
                                              --markup (Print Markup): comments beside each page and
                                              tracked changes in pdf/png, a comment list in html/md/txt;
                                              --strict (pdf or png output only) writes nothing and exits 3
                                              if a character can't be drawn or a picture is missing or
                                              undecodable; the report is on stderr, with one JSON line
  wordcraft-cli info <file>                   pages, words, paragraphs, properties (JSON)
  wordcraft-cli text <file>                   plain text
  wordcraft-cli inspect <file>                document structure (JSON)
  wordcraft-cli render <file> <out.png> [--page N] [--scale S] [--strict]
                                              --strict writes nothing and exits 3 if a character on the
                                              page can't be drawn or a picture is missing or undecodable
                                              (report on stderr, as for convert --strict)
  wordcraft-cli run [--file F | --template T] [--script FILE|-] [--cmd 'id={json}' …]
                    [--save OUT] [--page N] [--scale S] [--print] [--author NAME]
                                              run commands headlessly, then save (--author names
                                              who tracked changes and comments are by).
                                              PNG saves use --page (1-based, default 1) and --scale (default 2).
                                              --script runs a JSON file (- is stdin) first:
                                              {\"file\"?, \"template\"?, \"commands\": [{\"command\": id,
                                              \"params\"?: {…}} | id, …], \"save\"?: [OUT, …]}; save
                                              formats follow the extension (docx and pdf in one run);
                                              relative paths resolve against the script's folder.
                                              file.new and file.open open another document and
                                              make it active; later commands and the saves work on
                                              the active one; view.switchWindows lists the open
                                              documents and with {\"id\": N} makes one active
  wordcraft-cli commands [--json]             list every command
  wordcraft-cli parity [--markdown]           feature-catalog parity
  wordcraft-cli validate <file>... [--json] [--jobs N] [--quiet]
                                              structural integrity check; multiple files, a directory,
                                              --jobs, or --quiet run as a batch (exit 0 pass, 1 fail,
                                              2 incomplete, 3 usage/IO).
                                              Batch workers default to min(available parallelism, 4)
                                              (falling back to 4; derived from a 4 GiB worker memory
                                              envelope at 1 GiB per file). An explicit positive
                                              --jobs N overrides the four-worker default cap and is
                                              still bounded by the number of collected files.
  wordcraft-cli mcp --automation-read-root DIR --automation-write-root DIR [--author NAME]
                                              MCP server on stdio, with a headless session.
                                              Both roots are required: the agent's commands read
                                              files (open, insert text or picture, mail-merge data,
                                              templates…) only inside the read root and write them
                                              (save, export, merge output…) only inside the write
                                              root, links followed; the same folder may be both.
                                              --connect HOST:PORT (bridge to the running app) is
                                              refused until the app confines its control channel
                                              (#3695, #5819).
  wordcraft-cli zotero <command> <file> [--cmd 'id={json}' …] [--save OUT] [--trace] [--port P]
                                              run a Zotero command on a document (Zotero must be
                                              running): addEditCitation, addEditBibliography,
                                              addNote, refresh, removeCodes, setDocPrefs
                                              (--cmd runs first, e.g. --cmd caret.docEnd)
  wordcraft-cli [<command>] -h | --help       this help
  wordcraft-cli --version

A password-protected Word file is opened with --password PASS, --password-file PATH or the
WORDCRAFT_PASSWORD environment variable; a password given on the command line is readable by
every other process, so the other two are better. A file opened with a password is written with
it again, as the app does. Exports that cannot carry a password (pdf, html, txt) stay plain.

Paper: documents created here, and HTML, Markdown and text files (which give no page size), use
the system region's paper (A4, or Letter in the US and other Letter regions), read from
LC_ALL / LC_PAPER / LANG or the platform. Set WORDCRAFT_REGION=en-US (or another tag) for the
same output on every machine.
";

/// The subcommands, in `USAGE` order; `--help` or `-h` after any of them prints `USAGE` (#968).
const SUBCOMMANDS: &[&str] = &["convert", "info", "text", "inspect", "render", "run", "commands", "parity", "validate", "mcp", "zotero"];

fn wants_help(cmd: &str, rest: &[String]) -> bool {
    SUBCOMMANDS.contains(&cmd) && rest.iter().any(|a| a == "--help" || a == "-h")
}

/// A failure whose message may carry text from a file or from the engine's reading of one (a
/// picture's part name, a parse error quoting the input): control, bidi and invisible characters
/// are escaped, so it can't forge or spoof a line (the CLI's own messages, which have line breaks
/// on purpose, are not routed through here). Backslashes stay: messages quote Windows paths.
fn engine_error(e: impl fmt::Display) -> Failure {
    Failure::Error(escape_text(&e.to_string(), false))
}

/// The error every subcommand gives when a required path is not there.
fn missing_argument() -> Failure {
    format!("missing argument\n\n{USAGE}").into()
}

/// Open a document for a subcommand. A password-protected Word file needs its password
/// ([`password_from`]). As in the app, a document opened with one is saved with it again, so
/// `convert` does not quietly write a copy the password no longer protects.
fn open(path: &Path, password: Option<&str>) -> Result<Session, Failure> {
    // A file that gives no page size (HTML, Markdown, plain text) opens on the system region's
    // paper, as in the app: A4 in Italy, Letter in the US (#1381).
    let region = system_region();
    let (doc, encrypted) = wordcraft_engine::io::open_path_in(path, password, &region).map_err(engine_error)?;
    let mut s = session(doc);
    s.path = Some(path.into());
    if encrypted {
        s.password = password.map(wordcraft_engine::io::Password::new);
    }
    Ok(s)
}

/// The commands that open a file, and which positional argument it is, excluding option values.
/// `run` opens the value of `--file`.
const OPENS_FILE: &[(&str, usize)] = &[("convert", 0), ("info", 0), ("text", 0), ("inspect", 0), ("render", 0), ("validate", 0), ("zotero", 1)];

/// The arguments as text. Only the file the command opens may have a name that isn't valid Unicode,
/// such as a Latin-1 one (#1440): it comes back as the path to open, and lossy among the arguments.
/// Any other such argument is an error naming it.
fn text_args<S: AsRef<OsStr>>(raw: &[S]) -> Result<(Vec<String>, Option<PathBuf>), String> {
    let args: Vec<String> = raw.iter().map(|a| a.as_ref().to_string_lossy().into_owned()).collect();
    let cmd = args.first().map(String::as_str).unwrap_or("");
    let specs = match cmd {
        "convert" => CONVERT_OPTIONS,
        "render" => RENDER_OPTIONS,
        "validate" => VALIDATE_OPTIONS,
        "zotero" => ZOTERO_OPTIONS,
        _ => PASSWORD_OPTIONS,
    };
    let pos_indices: Vec<usize> = positional_indices(args.get(1..).unwrap_or_default(), specs).into_iter().map(|i| i + 1).collect();
    let file_at = match OPENS_FILE.iter().find(|(c, _)| *c == cmd) {
        Some((_, n)) => pos_indices.get(*n).copied(),
        None if cmd == "run" => args.iter().position(|a| a == "--file").map(|i| i + 1),
        None => None,
    };
    // `run --script FILE` may also name its script with such a file name.
    let script_at = if cmd == "run" { args.iter().position(|a| a == "--script").map(|i| i + 1) } else { None };
    let mut file = None;
    for (i, a) in raw.iter().map(AsRef::as_ref).enumerate() {
        if a.to_str().is_none() {
            let allowed_validate_operand = cmd == "validate" && pos_indices.contains(&i);
            if Some(i) != file_at && Some(i) != script_at && !allowed_validate_operand {
                return Err(format!("argument {} is not valid Unicode: {}", i + 1, a.to_string_lossy()));
            }
            if Some(i) == file_at {
                file = Some(PathBuf::from(a));
            }
        }
    }
    Ok((args, file))
}

/// The password for a protected Word file: `--password`, `--password-file`, or
/// `WORDCRAFT_PASSWORD`, in that order. The file form exists because a password on a command line
/// is readable by every other process on the machine; a trailing newline is dropped so a file
/// written by `echo` works. Never logged, and never named in an error.
fn password_from(args: &[String]) -> Result<Option<String>, String> {
    if let Some(password) = arg_value(args, "--password") {
        return Ok(Some(password));
    }
    if let Some(path) = arg_value(args, "--password-file") {
        let raw = std::fs::read_to_string(&path).map_err(|e| format!("--password-file {path}: {e}"))?;
        return Ok(Some(raw.trim_end_matches(['\r', '\n']).to_string()));
    }
    Ok(std::env::var("WORDCRAFT_PASSWORD").ok().filter(|p| !p.is_empty()))
}

/// The positional arguments, skipping every option's value so an option value is never read as a
/// path. Uses the same option specifications as [`validate_options`].
fn positionals<'a>(args: &'a [String], specs: &[OptionSpec]) -> Vec<&'a String> {
    positional_indices(args, specs).into_iter().filter_map(|i| args.get(i)).collect()
}

/// Keep the original indices too, so [`text_args`] can open a positional path by its native name.
fn positional_indices(args: &[String], specs: &[OptionSpec]) -> Vec<usize> {
    let mut out = Vec::new();
    let mut i = 0;
    while let Some(arg) = args.get(i) {
        let takes_value =
            arg.starts_with("--") && specs.iter().any(|s| s.name == arg && s.takes_value) && args.get(i + 1).is_some_and(|v| !v.starts_with("--"));
        if takes_value {
            i += 2;
        } else {
            if !arg.starts_with("--") {
                out.push(i);
            }
            i += 1;
        }
    }
    out
}

/// A headless session in the system region: every way the CLI starts one gives `file.new` the
/// same paper (#1381).
fn session(doc: wordcraft_doc::Document) -> Session {
    let mut s = Session::new(doc);
    s.system_region = system_region();
    s
}

/// The system region, read as the app reads it (locale variables, else the platform's locale).
fn system_region() -> wordcraft_engine::Region {
    wordcraft_engine::Region::from_locale_vars(|name| std::env::var(name).ok(), sys_locale::get_locale)
}

/// The body text for `text`: the plain-text export, so list items keep their bullet or number label.
fn listed_text(doc: &wordcraft_doc::Document) -> Result<String, String> {
    let bytes = wordcraft_engine::io::save_bytes("out.txt", doc)?;
    Ok(String::from_utf8_lossy(&bytes).replace("\r\n", "\n"))
}

/// `--author NAME`: the author recorded on tracked changes and comments (`file.setAuthor`).
/// The command also checks whether the open document is protected: this name determines which
/// named editing exceptions the session can use, so the flag must not bypass that check.
fn set_author(s: &mut Session, name: &str) -> Result<(), String> {
    s.run("file.setAuthor", &json!({"name": name})).map(|_| ()).map_err(|e| escape_text(&format!("--author: {e}"), false))
}

/// `mcp`'s headless backend: a session confined to `roots`, its author `author` when given. The caller confines the
/// process to the same roots first (`confine_process`), which a test must not do.
fn headless_mcp(
    roots: std::sync::Arc<wordcraft_engine::file_access::AutomationRoots>,
    author: Option<&str>,
) -> Result<wordcraft_mcp::Headless, String> {
    let mut headless = wordcraft_mcp::Headless::default().with_automation_roots(Some(roots));
    if let Some(name) = author {
        set_author(&mut headless.session, name)?;
    }
    Ok(headless)
}

fn arg_value(args: &[String], name: &str) -> Option<String> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned()
}

enum OptionArg<'a> {
    Absent,
    Duplicate,
    MissingValue,
    Value(&'a str),
}

fn find_option_arg<'a>(args: &'a [String], name: &str) -> OptionArg<'a> {
    let mut matches = args.iter().enumerate().filter(|(_, a)| *a == name);
    let Some((i, _)) = matches.next() else {
        return OptionArg::Absent;
    };
    if matches.next().is_some() {
        return OptionArg::Duplicate;
    }
    match args.get(i + 1) {
        None => OptionArg::MissingValue,
        Some(val) if val.starts_with("--") => OptionArg::MissingValue,
        Some(val) => OptionArg::Value(val.as_str()),
    }
}

fn parse_page_arg(command: &str, args: &[String]) -> Result<Option<u64>, String> {
    match find_option_arg(args, "--page") {
        OptionArg::Absent => Ok(None),
        OptionArg::Duplicate => Err(format!("{command}: duplicate --page option")),
        OptionArg::MissingValue => Err(format!("{command}: --page requires a value")),
        OptionArg::Value(val) => {
            let n = val.parse::<u64>().map_err(|_| format!("{command}: invalid --page `{val}`: not a valid integer"))?;
            if n == 0 {
                return Err(format!("{command}: invalid --page `0`: page numbers start at 1"));
            }
            Ok(Some(n))
        }
    }
}

fn parse_scale_arg(command: &str, args: &[String]) -> Result<Option<f64>, String> {
    match find_option_arg(args, "--scale") {
        OptionArg::Absent => Ok(None),
        OptionArg::Duplicate => Err(format!("{command}: duplicate --scale option")),
        OptionArg::MissingValue => Err(format!("{command}: --scale requires a value")),
        OptionArg::Value(val) => {
            let scale = val.parse::<f64>().map_err(|_| format!("{command}: invalid --scale `{val}`: not a number"))?;
            if !scale.is_finite() || scale <= 0.0 {
                return Err(format!("{command}: invalid --scale `{val}`: scale must be a finite positive number"));
            }
            Ok(Some(scale))
        }
    }
}

#[derive(Clone, Copy)]
struct OptionSpec {
    name: &'static str,
    takes_value: bool,
}

fn validate_options(command: &str, args: &[String], specs: &[OptionSpec]) -> Result<(), String> {
    let mut i = 0;
    while let Some(arg) = args.get(i) {
        if let Some(name) = arg.strip_prefix("--") {
            let Some(spec) = specs.iter().find(|spec| spec.name == arg) else {
                return Err(format!("{command}: unknown option --{name}"));
            };
            if spec.takes_value && args.get(i + 1).is_some_and(|value| !value.starts_with("--")) {
                i += 2;
            } else {
                i += 1;
            }
        } else {
            i += 1;
        }
    }
    Ok(())
}

/// Take `--automation-read-root` / `--automation-write-root` (each `--flag DIR` or `--flag=DIR`,
/// once) out of `args`, and open the roots, which must be existing folders. Returns the arguments
/// that are left. A malformed root flag is an error, never a root silently left out.
fn automation_roots(
    command: &str,
    args: &[String],
) -> Result<(Option<std::sync::Arc<wordcraft_engine::file_access::AutomationRoots>>, Vec<String>), String> {
    let mut found = automation_args::AutomationArgs::new(None, None);
    let mut left = Vec::new();
    let mut it = args.iter().cloned();
    while let Some(arg) = it.next() {
        if !found.consume(&arg, &mut it).map_err(|e| format!("{command}: {e}"))? {
            left.push(arg);
        }
    }
    let roots = wordcraft_engine::file_access::AutomationRoots::new(found.read_root.as_deref(), found.write_root.as_deref())
        .map_err(|e| format!("{command}: {e}"))?;
    Ok((roots, left))
}

/// The password a protected Word file is opened with: `--password` (which any other process on
/// the machine can read from the command line), `--password-file`, or `WORDCRAFT_PASSWORD`.
const PASSWORD_OPTIONS: &[OptionSpec] =
    &[OptionSpec { name: "--password", takes_value: true }, OptionSpec { name: "--password-file", takes_value: true }];
const CONVERT_OPTIONS: &[OptionSpec] = &[
    OptionSpec { name: "--markup", takes_value: false },
    OptionSpec { name: "--format", takes_value: true },
    OptionSpec { name: "--update-fields", takes_value: false },
    OptionSpec { name: "--strict", takes_value: false },
    OptionSpec { name: "--password", takes_value: true },
    OptionSpec { name: "--password-file", takes_value: true },
];
const RENDER_OPTIONS: &[OptionSpec] = &[
    OptionSpec { name: "--strict", takes_value: false },
    OptionSpec { name: "--page", takes_value: true },
    OptionSpec { name: "--scale", takes_value: true },
    OptionSpec { name: "--password", takes_value: true },
    OptionSpec { name: "--password-file", takes_value: true },
];
const RUN_OPTIONS: &[OptionSpec] = &[
    OptionSpec { name: "--file", takes_value: true },
    OptionSpec { name: "--password", takes_value: true },
    OptionSpec { name: "--password-file", takes_value: true },
    OptionSpec { name: "--template", takes_value: true },
    OptionSpec { name: "--cmd", takes_value: true },
    OptionSpec { name: "--script", takes_value: true },
    OptionSpec { name: "--save", takes_value: true },
    OptionSpec { name: "--page", takes_value: true },
    OptionSpec { name: "--scale", takes_value: true },
    OptionSpec { name: "--print", takes_value: false },
    OptionSpec { name: "--author", takes_value: true },
];
const COMMANDS_OPTIONS: &[OptionSpec] = &[OptionSpec { name: "--json", takes_value: false }];
const PARITY_OPTIONS: &[OptionSpec] = &[OptionSpec { name: "--markdown", takes_value: false }];
const VALIDATE_OPTIONS: &[OptionSpec] = &[
    OptionSpec { name: "--json", takes_value: false },
    OptionSpec { name: "--jobs", takes_value: true },
    OptionSpec { name: "--quiet", takes_value: false },
];

/// Why `mcp` won't start unconfined (shared rule 18, #7124).
const MCP_NEEDS_ROOTS: &str = "mcp: give both --automation-read-root DIR and --automation-write-root DIR: an agent's \
     commands may read only inside the read root and write only inside the write root (the same folder may be both)";

/// Why `mcp --connect` is refused: the running app would not confine the agent's file access.
// lean: refused outright; allow it once the app confines its control channel and reports both roots.
const MCP_CONNECT_REFUSED: &str = "mcp: --connect is refused for now: the desktop app does not confine its control \
     channel to automation roots yet (storytold/wordcraft#3695, #5819). Use the headless server: wordcraft-cli mcp \
     --automation-read-root DIR --automation-write-root DIR";

const MCP_OPTIONS: &[OptionSpec] = &[OptionSpec { name: "--connect", takes_value: true }, OptionSpec { name: "--author", takes_value: true }];
const ZOTERO_OPTIONS: &[OptionSpec] = &[
    OptionSpec { name: "--cmd", takes_value: true },
    OptionSpec { name: "--save", takes_value: true },
    OptionSpec { name: "--trace", takes_value: false },
    OptionSpec { name: "--port", takes_value: true },
];

/// Why a CLI run stopped early.
#[derive(Debug, PartialEq)]
enum Failure {
    /// A real error, reported on stderr with a failing exit status.
    Error(String),
    /// Whoever read stdout closed it (`wordcraft-cli commands --json | head`): there is nobody left
    /// to write to. Most commands exit 0; validation retains its verdict status.
    StdoutClosed,
    /// The subcommand has already written its output and decided its own exit status (`validate`).
    Status(u8),
    /// `convert --strict` refused: the text for stderr (the report's lines, then its JSON line).
    /// Exit status 3.
    Strict(String),
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Failure::Error(e) => f.write_str(e),
            Failure::StdoutClosed => f.write_str("stdout closed"),
            Failure::Status(code) => write!(f, "exit {code}"),
            Failure::Strict(report) => f.write_str(report),
        }
    }
}

impl From<String> for Failure {
    fn from(e: String) -> Self {
        Failure::Error(e)
    }
}

impl From<&str> for Failure {
    fn from(e: &str) -> Self {
        Failure::Error(e.into())
    }
}

impl From<std::io::Error> for Failure {
    fn from(e: std::io::Error) -> Self {
        if e.kind() == std::io::ErrorKind::BrokenPipe { Failure::StdoutClosed } else { Failure::Error(e.to_string()) }
    }
}

/// Write to stdout through one locked handle and flush. Unlike `println!`, a closed stdout comes
/// back as an error (`Failure::StdoutClosed`) instead of a panic.
fn write_stdout(write: impl FnOnce(&mut std::io::StdoutLock<'static>) -> std::io::Result<()>) -> Result<(), Failure> {
    let mut out = std::io::stdout().lock();
    write(&mut out)?;
    out.flush()?;
    Ok(())
}

/// The operand after `--script`, by its real name (it may not be valid Unicode).
fn script_operand<S: AsRef<OsStr>>(raw: &[S]) -> Option<PathBuf> {
    let at = raw.iter().position(|a| a.as_ref() == OsStr::new("--script"))?;
    raw.get(at + 1).map(|a| PathBuf::from(a.as_ref()))
}

/// All positional operands of `validate`, preserving their native OS paths.
fn validate_operands<S: AsRef<OsStr>>(raw: &[S], rest: &[String]) -> Vec<PathBuf> {
    positional_indices(rest, VALIDATE_OPTIONS).into_iter().filter_map(|i| raw.get(i + 1).map(|a| PathBuf::from(a.as_ref()))).collect()
}

/// A failed `--strict` export: a strict refusal becomes [`Failure::Strict`] carrying what stderr
/// shows (each line of the report as `wordcraft-cli: …`, then its JSON on one line, from
/// `file.strictReport` for `page` of a page image, else the PDF); any other error is an ordinary
/// failure.
fn refusal(s: &mut Session, e: wordcraft_engine::CmdError, markup: bool, page: Option<u64>) -> Failure {
    if !matches!(&e, wordcraft_engine::CmdError::Failed(m) if m.starts_with("strict: ")) {
        return engine_error(e);
    }
    let mut params = json!({"markup": markup});
    if let Some(page) = page {
        params["page"] = json!(page);
    }
    Failure::Strict(match s.run("file.strictReport", &params).map_err(|e| e.to_string()) {
        Ok(json) => {
            let mut text = String::new();
            for line in report_lines(&json) {
                text += &format!("wordcraft-cli: {}\n", escape_peer(&line));
            }
            text + &json_line_safe(&json.to_string())
        }
        Err(e) => format!("wordcraft-cli: strict: refused, and the report could not be made: {}", escape_text(&e, false)),
    })
}

/// The report's human lines, from its JSON (the engine's `StrictReport::lines`).
fn report_lines(json: &Value) -> Vec<String> {
    wordcraft_engine::strict::lines_from_json(json)
}

/// Explicitly update unlocked fields in a session before saving the document.
///
/// If field updates are disabled by document protection (`CmdError::Disabled`), logs a warning to
/// stderr and continues conversion rather than aborting. Other command failures are converted to
/// [`Failure`] via [`engine_error`].
///
/// # Arguments
///
/// * `s` - The active document [`Session`] whose unlocked fields should be refreshed.
///
/// # Errors
///
/// Returns `Err(Failure)` if the command fails with an error other than `CmdError::Disabled`.
fn update_fields(s: &mut Session) -> Result<(), Failure> {
    if let Err(e) = s.run("references.updateFields", &json!({})) {
        if matches!(e, CmdError::Disabled(_)) {
            eprintln!("wordcraft-cli: warning: {e}");
        } else {
            return Err(engine_error(e));
        }
    }
    Ok(())
}

/// `convert <in> <out>`: `rest` is the command line after `convert`, `open` opens the input.
fn run_convert(rest: &[String], open: impl Fn(&str, Option<&str>) -> Result<Session, Failure>) -> Result<(), Failure> {
    validate_options("convert", rest, CONVERT_OPTIONS)?;
    // `--format wordml2003` (or `flatopc`) picks the kind of `.xml` file; its value isn't a path.
    let format = match find_option_arg(rest, "--format") {
        OptionArg::Absent => None,
        OptionArg::Duplicate => return Err("convert: duplicate --format option".into()),
        OptionArg::MissingValue => return Err("convert: --format requires a value".into()),
        OptionArg::Value(value) => Some(value),
    };
    let paths = positionals(rest, CONVERT_OPTIONS);
    let (i, o) = (paths.first().ok_or_else(missing_argument)?.to_string(), paths.get(1).ok_or_else(missing_argument)?.to_string());
    let markup = rest.iter().any(|a| a == "--markup");
    let strict = rest.iter().any(|a| a == "--strict");
    // Before the input is opened: a wrong output type is a usage error, not a file error.
    let to_png = o.to_ascii_lowercase().ends_with(".png");
    if strict && !(to_png || o.to_ascii_lowercase().ends_with(".pdf")) {
        return Err("convert: --strict needs a .pdf or .png output".into());
    }
    let password = password_from(rest)?;
    let mut s = open(&i, password.as_deref())?;
    if rest.iter().any(|a| a == "--update-fields") {
        update_fields(&mut s)?;
    }
    let r = if to_png {
        s.run("file.exportPng", &json!({"path": o, "page": 1, "markup": markup, "strict": strict}))
    } else {
        let mut params = json!({"path": o, "markup": markup, "strict": strict});
        if let Some(f) = format {
            params["format"] = json!(f);
        }
        s.run("file.save", &params)
    };
    if let Err(e) = r {
        return Err(if strict { refusal(&mut s, e, markup, to_png.then_some(1)) } else { engine_error(e) });
    }
    eprintln!("wrote {o}");
    Ok(())
}

fn load_run_script(rest: &[String], script_path: Option<&Path>) -> Result<Option<script::Script>, Failure> {
    match arg_value(rest, "--script") {
        Some(path) if !path.starts_with("--") => {
            let source = script_path.unwrap_or(Path::new(&path));
            Ok(Some(script::load(source).map_err(engine_error)?))
        }
        _ if rest.iter().any(|arg| arg == "--script") => Err("run: --script requires a value".into()),
        _ => Ok(None),
    }
}

fn run_source_paths(rest: &[String], script: Option<&script::Script>) -> (Option<String>, Option<String>) {
    // A source named on the command line wins over both of the script's.
    let (mut from_file, mut from_template) = (arg_value(rest, "--file"), arg_value(rest, "--template"));
    if from_file.is_none() && from_template.is_none() {
        from_file = script.and_then(|loaded| loaded.file.clone());
        from_template = script.and_then(|loaded| loaded.template.clone());
    }
    (from_file, from_template)
}

/// Run the subcommand named by `args` (the command line after the program name). Files named
/// there are opened by their real names, which may not be valid Unicode.
fn run<S: AsRef<OsStr>>(raw: &[S]) -> Result<(), Failure> {
    let script_path = script_operand(raw);
    let (args, file) = text_args(raw)?;
    // Opens the file by its real name, which its text in `args` may have lost, and with the
    // password of a protected document (`password_from`).
    let open = |text: &str, password: Option<&str>| open(file.as_deref().unwrap_or(Path::new(text)), password);
    let cmd = args.first().map(String::as_str).unwrap_or("");
    let rest: Vec<String> = args.iter().skip(1).cloned().collect();
    // Before options are checked or files and folders opened.
    if wants_help(cmd, &rest) {
        return write_stdout(|o| write!(o, "{USAGE}"));
    }
    match cmd {
        "convert" => run_convert(&rest, open),
        "info" => {
            validate_options("info", &rest, PASSWORD_OPTIONS)?;
            let paths = positionals(&rest, PASSWORD_OPTIONS);
            let password = password_from(&rest)?;
            let mut s = open(paths.first().ok_or_else(missing_argument)?, password.as_deref())?;
            let info = serde_json::to_string_pretty(&s.run("file.info", &json!({})).map_err(engine_error)?).unwrap_or_default();
            write_stdout(|o| writeln!(o, "{info}"))
        }
        "text" => {
            validate_options("text", &rest, PASSWORD_OPTIONS)?;
            let paths = positionals(&rest, PASSWORD_OPTIONS);
            let password = password_from(&rest)?;
            let s = open(paths.first().ok_or_else(missing_argument)?, password.as_deref())?;
            let text = listed_text(&s.doc)?;
            write_stdout(|o| writeln!(o, "{text}"))
        }
        "inspect" => {
            validate_options("inspect", &rest, PASSWORD_OPTIONS)?;
            let paths = positionals(&rest, PASSWORD_OPTIONS);
            let password = password_from(&rest)?;
            let mut s = open(paths.first().ok_or_else(missing_argument)?, password.as_deref())?;
            let tree = serde_json::to_string_pretty(&s.run("document.inspect", &json!({})).map_err(engine_error)?).unwrap_or_default();
            write_stdout(|o| writeln!(o, "{tree}"))
        }
        "render" => {
            validate_options("render", &rest, RENDER_OPTIONS)?;
            let paths = positionals(&rest, RENDER_OPTIONS);
            let password = password_from(&rest)?;
            let (Some(i), Some(o)) = (paths.first(), paths.get(1)) else {
                return Err(missing_argument());
            };
            let (i, o) = (i.to_string(), o.to_string());
            let page = parse_page_arg("render", &rest)?.unwrap_or(1);
            let scale = parse_scale_arg("render", &rest)?.unwrap_or(2.0);
            let mut s = open(&i, password.as_deref())?;
            let strict = rest.iter().any(|a| a == "--strict");
            let mut params = json!({"path": o, "page": page, "scale": scale, "strict": strict});
            if strict {
                // The check and its report must see the page as it is written.
                params["markup"] = json!(false);
            }
            let r = match s.run("file.exportPng", &params) {
                Ok(r) => r,
                Err(e) if strict => return Err(refusal(&mut s, e, false, Some(page))),
                Err(e) => return Err(engine_error(e)),
            };
            write_stdout(|o| writeln!(o, "{r}"))
        }
        "run" => {
            for (i, arg) in rest.iter().enumerate() {
                if arg == "--cmd" && rest.get(i + 1).is_none_or(|value| value.starts_with("--")) {
                    return Err("--cmd needs a value".into());
                }
            }
            validate_options("run", &rest, RUN_OPTIONS)?;
            let page = parse_page_arg("run", &rest)?;
            let scale = parse_scale_arg("run", &rest)?;
            let password = password_from(&rest)?;
            let script = load_run_script(&rest, script_path.as_deref())?;
            let (from_file, from_template) = run_source_paths(&rest, script.as_ref());
            let mut s = match (from_file, from_template) {
                (Some(f), _) => open(&f, password.as_deref())?,
                // Both go through `file.new`, which puts a blank document on the region's paper (#3152).
                // `file.new` opens beside the session's first document, which is then closed: the
                // run starts with one open document.
                (None, t) => {
                    let mut s = session(wordcraft_doc::Document::new());
                    let first = s.document_id();
                    let params = t.map_or_else(|| json!({}), |t| json!({"template": t}));
                    s.run("file.new", &params).map_err(engine_error)?;
                    s.close_document(first).map_err(engine_error)?;
                    s
                }
            };
            if let Some(name) = arg_value(&rest, "--author") {
                set_author(&mut s, &name)?;
            }
            let print = rest.iter().any(|a| a == "--print");
            for (n, (id, params)) in script.iter().flat_map(|c| c.commands.iter()).enumerate() {
                let r = s.run(id, params).map_err(|e| engine_error(format!("command {} ({id}): {e}", n + 1)))?;
                if print {
                    write_stdout(|o| writeln!(o, "{id}: {r}"))?;
                }
            }
            let mut i = 0;
            while i < rest.len() {
                if rest.get(i).map(String::as_str) == Some("--cmd") {
                    let spec = rest.get(i + 1).filter(|value| !value.starts_with("--")).ok_or("--cmd needs a value")?;
                    let (id, params) = match spec.split_once('=') {
                        Some((id, p)) => {
                            (id.to_string(), serde_json::from_str::<Value>(p).map_err(|e| engine_error(format!("{id}: bad JSON params: {e}")))?)
                        }
                        None => (spec.clone(), json!({})),
                    };
                    let r = s.run(&id, &params).map_err(|e| engine_error(format!("{id}: {e}")))?;
                    if print {
                        write_stdout(|o| writeln!(o, "{id}: {r}"))?;
                    }
                    i += 2;
                } else {
                    i += 1;
                }
            }
            let outputs: Vec<String> = script.iter().flat_map(|c| c.save.iter().cloned()).chain(arg_value(&rest, "--save")).collect();
            // Check every output can be made before writing any, so a bad one leaves no half-done job.
            for out in &outputs {
                let parent = Path::new(out).parent().filter(|p| !p.as_os_str().is_empty());
                if let Some(p) = parent.filter(|p| !p.is_dir()) {
                    return Err(format!("{out}: folder {} does not exist", p.display()).into());
                }
                if Path::new(out).is_dir() {
                    return Err(format!("{out}: is a folder, not a file").into());
                }
                if !out.to_ascii_lowercase().ends_with(".png") {
                    wordcraft_engine::io::save_bytes(out, &s.doc).map_err(engine_error)?;
                }
            }
            for out in outputs {
                let r = if out.to_ascii_lowercase().ends_with(".png") {
                    let mut v = json!({"path": out});
                    if let Some(n) = page {
                        v["page"] = json!(n);
                    }
                    if let Some(k) = scale {
                        v["scale"] = json!(k);
                    }
                    s.run("file.exportPng", &v)
                } else {
                    s.run("file.save", &json!({"path": out}))
                };
                r.map_err(engine_error)?;
                eprintln!("wrote {out}");
            }
            Ok(())
        }
        "commands" => {
            validate_options("commands", &rest, COMMANDS_OPTIONS)?;
            let s = session(wordcraft_doc::Document::new());
            if rest.iter().any(|a| a == "--json") {
                let list = serde_json::to_string_pretty(&s.registry.describe()).unwrap_or_default();
                write_stdout(|o| writeln!(o, "{list}"))
            } else {
                write_stdout(|o| {
                    for c in s.registry.all() {
                        writeln!(o, "{:<32} {:<36} {:<24} {}", c.id, c.label, c.shortcut, c.location)?;
                    }
                    writeln!(o, "{:<32} Structural integrity check", "validate")
                })
            }
        }
        "parity" => {
            validate_options("parity", &rest, PARITY_OPTIONS)?;
            let s = session(wordcraft_doc::Document::new());
            let p = wordcraft_engine::catalog::parity(&s.registry);
            if rest.iter().any(|a| a == "--markdown") {
                write_stdout(|o| write!(o, "{}", parity_markdown(&p)))
            } else {
                write_stdout(|o| writeln!(o, "{}", serde_json::to_string_pretty(&p).unwrap_or_default()))
            }
        }
        "validate" => run_validate(&validate_operands(raw, &rest), &rest),
        "mcp" => {
            let (roots, rest) = automation_roots("mcp", &rest)?;
            // Refused with or without a value, before the option check, so `--connect=…` gets this refusal rather than
            // "unknown option": a bare trailing `--connect` must not slip past either.
            if rest.iter().any(|a| a == "--connect" || a.starts_with("--connect=")) {
                return Err(MCP_CONNECT_REFUSED.into());
            }
            validate_options("mcp", &rest, MCP_OPTIONS)?;
            // Shared rule 18 (#7124): an agent entry point never runs unconfined.
            let Some(roots) = roots.filter(|r| r.read_root().is_some() && r.write_root().is_some()) else {
                return Err(MCP_NEEDS_ROOTS.into());
            };
            // Every thread of this process, not only the server's: nothing reaches past the roots.
            wordcraft_engine::file_access::confine_process(roots.clone());
            let show = |root: Option<&std::path::Path>| root.map_or_else(|| "none".to_string(), |r| r.display().to_string());
            eprintln!("wordcraft-cli: files confined: read root {}, write root {}", show(roots.read_root()), show(roots.write_root()));
            let backend: Box<dyn wordcraft_mcp::Backend> = Box::new(headless_mcp(roots, arg_value(&rest, "--author").as_deref())?);
            let mut server = wordcraft_mcp::Server::new(backend);
            let stdin = std::io::stdin();
            // A client that closes our stdout has hung up: `serve` returns BrokenPipe and we end cleanly.
            Ok(server.serve(stdin.lock(), std::io::stdout())?)
        }
        "zotero" => {
            validate_options("zotero", &rest, ZOTERO_OPTIONS)?;
            let paths = positionals(&rest, ZOTERO_OPTIONS);
            let (Some(name), Some(file)) = (paths.first(), paths.get(1)) else {
                return Err(missing_argument());
            };
            let command = wordcraft_zotero::Command::from_name(name).ok_or_else(|| format!("unknown Zotero command `{name}`\n\n{USAGE}"))?;
            let mut s = open(file, None)?;
            for spec in rest.iter().zip(rest.iter().skip(1)).filter(|(a, _)| *a == "--cmd").map(|(_, v)| v) {
                let (id, params) = match spec.split_once('=') {
                    Some((id, p)) => {
                        (id.to_string(), serde_json::from_str::<Value>(p).map_err(|e| engine_error(format!("{id}: bad JSON params: {e}")))?)
                    }
                    None => (spec.clone(), json!({})),
                };
                s.run(&id, &params).map_err(|e| engine_error(format!("{id}: {e}")))?;
            }
            let mut opts = wordcraft_zotero::client::Options::default();
            if let Some(p) = arg_value(&rest, "--port") {
                opts.addr.set_port(p.parse().map_err(|_| format!("bad port `{p}`"))?);
            }
            let trace = rest.iter().any(|a| a == "--trace");
            let mut bridge = wordcraft_zotero::Bridge::new();
            let mut host = wordcraft_zotero::Headless::default();
            let out = wordcraft_zotero::client::run_command(&opts, command, &mut |call| {
                let r = bridge.handle(&mut s, &mut host, call);
                if trace {
                    eprintln!("← {} {}", escape_peer(&call.method), escape_peer(&clip(&Value::Array(call.args.clone()).to_string())));
                    eprintln!("→ {}", escape_peer(&clip(&String::from_utf8_lossy(&wordcraft_zotero::wire::encode_reply(&r)))));
                }
                r
            })
            .map_err(engine_error)?;
            for a in &host.alerts {
                eprintln!("Zotero: {}", escape_peer(a));
            }
            eprintln!("{} calls, {}", out.calls, if out.completed { "completed" } else { "ended without completing (cancelled?)" });
            if let Some(o) = arg_value(&rest, "--save") {
                s.run("file.save", &json!({"path": o})).map_err(engine_error)?;
                eprintln!("wrote {o}");
            }
            Ok(())
        }
        "--version" | "-V" => write_stdout(|o| writeln!(o, "wordcraft-cli {}", env!("CARGO_PKG_VERSION"))),
        "" | "help" | "--help" | "-h" => write_stdout(|o| write!(o, "{USAGE}")),
        other => Err(format!("unknown command `{other}`\n\n{USAGE}").into()),
    }
}

/// At most 400 characters of `s`, for traces.
fn clip(s: &str) -> String {
    match s.char_indices().nth(400) {
        Some((i, _)) => format!("{}…", s.get(..i).unwrap_or(s)),
        None => s.to_string(),
    }
}

/// Text from another program (Zotero, or whatever answered on its port) for one diagnostic
/// line: backslashes, control characters (newline, escape, C1…), line separators and bidi
/// overrides are shown as escapes (`\\`, `\n`, `\u{1b}`), so it can't end its line, drive the
/// terminal or pass for other output.
fn escape_peer(s: &str) -> String {
    escape_text(s, true)
}

/// Whether `c` must not reach a terminal as itself: a control character, a line or paragraph
/// separator, a bidi control, or one that shows nothing (soft hyphen, zero-width characters, word
/// joiners, the byte order mark, tag characters), which can hide or reorder what a line says.
fn is_unsafe_char(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{00ad}'
                | '\u{061c}'
                | '\u{200b}'..='\u{200f}'
                | '\u{2028}'..='\u{202e}'
                | '\u{2060}'..='\u{2064}'
                | '\u{2066}'..='\u{2069}'
                | '\u{feff}'
                | '\u{e0000}'..='\u{e007f}'
        )
}

/// [`escape_peer`], with backslashes escaped only when `backslash` (error messages quote Windows
/// paths, and a backslash can't forge or hide anything).
fn escape_text(s: &str, backslash: bool) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\\' if backslash => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if is_unsafe_char(c) => out.extend(c.escape_unicode()),
            c => out.push(c),
        }
    }
    out
}

/// A JSON line safe to print: serde escapes control characters below U+0020 but not the other
/// characters [`is_unsafe_char`] names, which a crafted file could put in a report. They become
/// `\uXXXX` escapes (a surrogate pair above U+FFFF), so the line parses to the same value and
/// can't drive or spoof a terminal.
fn json_line_safe(json: &str) -> String {
    let mut out = String::with_capacity(json.len());
    for c in json.chars() {
        if is_unsafe_char(c) {
            for unit in c.encode_utf16(&mut [0u16; 2]) {
                out.push_str(&format!("\\u{unit:04x}"));
            }
        } else {
            out.push(c);
        }
    }
    out
}

fn parity_markdown(p: &Value) -> String {
    let mut s = String::from(
        "# WordCraft feature parity\n\nGenerated by `cargo xtask parity` (`wordcraft-cli parity --markdown`): the word-processor feature catalog (`crates/engine/src/catalog.rs`) compared with the live command registry.\n\n",
    );
    s += &format!(
        "**{} of {} catalog features have commands ({}%).**\n\n| Tab | Live | Total |\n|---|---|---|\n",
        p["live"], p["total"], p["percent"]
    );
    for t in p["tabs"].as_array().cloned().unwrap_or_default() {
        s += &format!("| {} | {} | {} |\n", t["tab"].as_str().unwrap_or(""), t["live"], t["total"]);
    }
    let h = &p["headless"];
    s += &format!(
        "\n**Headless ([RFC-0052](https://github.com/storytold/craft-contrib/blob/main/rfcs/0052-headless-reach.md)): {} yes, {} no (window {}, os {}, engine-gap {}), {} partial, {} unknown.** A feature is `headless: yes` when its command is in the engine registry that `wordcraft-cli` and the MCP server load, so every live feature above is `yes`; the missing ones carry the hand mark from `HEADLESS` in `crates/engine/src/catalog.rs`, or `unknown`.\n",
        h["yes"],
        h["no"]["window"].as_u64().unwrap_or(0) + h["no"]["os"].as_u64().unwrap_or(0) + h["no"]["engine-gap"].as_u64().unwrap_or(0),
        h["no"]["window"],
        h["no"]["os"],
        h["no"]["engine-gap"],
        h["partial"],
        h["unknown"]
    );
    s += "\n## Missing\n\n";
    for t in p["tabs"].as_array().cloned().unwrap_or_default() {
        let m = t["missing"].as_array().cloned().unwrap_or_default();
        if m.is_empty() {
            continue;
        }
        s += &format!("### {}\n\n", t["tab"].as_str().unwrap_or(""));
        for x in m {
            s += &format!("- {}\n", x.as_str().unwrap_or(""));
        }
        s += "\n";
    }
    s
}

/// Worst-case per-file safety memory budget in MiB (`input_bytes` 512 MiB + `total_bytes` 512 MiB).
const VALIDATE_PER_FILE_BUDGET_MIB: usize = 1024;

/// Default worker memory envelope in MiB (excluding the 256 MiB shared `PartCache` budget):
/// bounds the default worker pool by `4096 / 1024 = 4` workers so total worst-case memory stays
/// bounded by memory arithmetic rather than scaling unboundedly with core count (#8120).
const VALIDATE_DEFAULT_MEMORY_MIB: usize = 4096;

/// Upper bound on default batch worker count derived from the memory arithmetic above.
const VALIDATE_MAX_DEFAULT_JOBS: usize = VALIDATE_DEFAULT_MEMORY_MIB / VALIDATE_PER_FILE_BUDGET_MIB;

/// `validate`: a single non-directory file without batch flags runs the original single-file
/// report byte-for-byte unchanged; multiple operands, a directory operand, `--jobs`, or `--quiet`
/// run batch mode with a shared part cache, deterministic sorted output, and worst-outcome exit
/// status (FAIL 1, else INCOMPLETE 2, else per-file IO error 3, else 0).
fn run_validate(operands: &[PathBuf], rest: &[String]) -> Result<(), Failure> {
    if let Err(e) = validate_options("validate", rest, VALIDATE_OPTIONS) {
        eprintln!("wordcraft-cli: {e}");
        return Err(Failure::Status(3));
    }
    let jobs = match parse_jobs(rest) {
        Ok(j) => j,
        Err(e) => {
            eprintln!("wordcraft-cli: {e}");
            return Err(Failure::Status(3));
        }
    };
    if operands.is_empty() {
        eprintln!("wordcraft-cli: validate takes at least one file\n\n{USAGE}");
        return Err(Failure::Status(3));
    }
    let batch = operands.len() > 1
        || operands.iter().any(|p| matches!(classify_path(p), Ok(PathKind::RealDir | PathKind::DirSymlink)))
        || jobs.is_some()
        || rest.iter().any(|a| a == "--quiet");
    if !batch {
        return run_validate_single(&operands[0], rest);
    }
    run_validate_batch(operands, resolve_batch_jobs(jobs, available_cores), rest)
}

/// Parse `--jobs N`: a single positive worker-pool bound.
fn parse_jobs(rest: &[String]) -> Result<Option<usize>, String> {
    match find_option_arg(rest, "--jobs") {
        OptionArg::Absent => Ok(None),
        OptionArg::Duplicate => Err("validate: duplicate --jobs option".to_string()),
        OptionArg::MissingValue => Err("validate: --jobs requires a positive integer".to_string()),
        OptionArg::Value(raw) => match raw.parse::<usize>() {
            Ok(n) if n >= 1 => Ok(Some(n)),
            _ => Err(format!("validate: --jobs needs a positive number, got '{raw}'")),
        },
    }
}

/// Default batch worker count bounded by memory arithmetic (`min(cores, 4)`), not core count alone.
fn default_jobs_for(cores: usize) -> usize {
    cores.clamp(1, VALIDATE_MAX_DEFAULT_JOBS)
}

/// Host logical core count for default batch concurrency (falls back to `VALIDATE_MAX_DEFAULT_JOBS`).
fn available_cores() -> usize {
    std::thread::available_parallelism().map_or(VALIDATE_MAX_DEFAULT_JOBS, |n| n.get())
}

/// Resolve batch concurrency: an explicit `--jobs N` overrides the four-worker default cap; when
/// omitted, default concurrency is `default_jobs_for(default_cores())`.
fn resolve_batch_jobs(explicit: Option<usize>, default_cores: impl FnOnce() -> usize) -> usize {
    explicit.unwrap_or_else(|| default_jobs_for(default_cores()))
}

/// The original single-file `validate` behaviour, byte-for-byte unchanged.
fn run_validate_single(path: &Path, rest: &[String]) -> Result<(), Failure> {
    let report = match wordcraft_validate::validate_path(path) {
        Ok(report) => report,
        Err(e) => {
            eprintln!("wordcraft-cli: {}: {e}", path.display());
            return Err(Failure::Status(3));
        }
    };
    let written = if rest.iter().any(|a| a == "--json") {
        let json = serde_json::to_string_pretty(&report).unwrap_or_default();
        write_stdout(|o| writeln!(o, "{json}"))
    } else {
        write_stdout(|o| write_validate_report(o, &report))
    };
    match written {
        // A reader closing early must not turn a FAIL or INCOMPLETE verdict into PASS.
        Ok(()) | Err(Failure::StdoutClosed) => {}
        Err(error) => {
            eprintln!("wordcraft-cli: {error}");
            return Err(Failure::Status(3));
        }
    }
    match report.verdict {
        wordcraft_validate::Verdict::Pass => Ok(()),
        wordcraft_validate::Verdict::Fail => Err(Failure::Status(1)),
        wordcraft_validate::Verdict::Incomplete => Err(Failure::Status(2)),
    }
}

/// Classification of a filesystem operand or walked entry under one shared link policy:
/// - Real directories are traversed recursively.
/// - Directory symlinks are never traversed (skipped at both explicit operand and walk sites).
/// - Regular files and symlinks to regular files are validated.
/// - Broken symlinks and metadata failures yield per-path IO errors.
enum PathKind {
    RealDir,
    DirSymlink,
    File,
    Other,
}

/// Strip trailing path separators and trailing `.` components without altering parent segments, so
/// `symlink_metadata` inspects the link itself for spellings like `link/`, `link///`, `link/.`,
/// and `link/./.` rather than following the symlink via POSIX trailing-slash resolution.
fn strip_trailing_dot_and_sep(path: &Path) -> PathBuf {
    let normalized: PathBuf = path.components().collect();
    if normalized.as_os_str().is_empty() { path.to_path_buf() } else { normalized }
}

/// Classify `path` without following directory symlinks regardless of trailing `/` or `/.`
/// spelling (using `symlink_metadata` on the normalized final component, and only resolving
/// symlink targets to distinguish regular-file links from directory links).
fn classify_path(path: &Path) -> std::io::Result<PathKind> {
    let probe = strip_trailing_dot_and_sep(path);
    let lmd = std::fs::symlink_metadata(&probe)?;
    let ft = lmd.file_type();
    if ft.is_symlink() {
        let md = std::fs::metadata(path)?;
        if md.is_dir() {
            Ok(PathKind::DirSymlink)
        } else if md.is_file() {
            Ok(PathKind::File)
        } else {
            Ok(PathKind::Other)
        }
    } else if probe.as_os_str() != path.as_os_str() {
        // Re-check the caller's exact spelling so trailing `/` or `/.` on a regular file still
        // yields the OS's `ENOTDIR` error instead of classifying it as a readable file.
        let md = std::fs::symlink_metadata(path)?;
        let ft = md.file_type();
        if ft.is_dir() {
            Ok(PathKind::RealDir)
        } else if ft.is_file() {
            Ok(PathKind::File)
        } else {
            Ok(PathKind::Other)
        }
    } else if ft.is_dir() {
        Ok(PathKind::RealDir)
    } else if ft.is_file() {
        Ok(PathKind::File)
    } else {
        Ok(PathKind::Other)
    }
}

/// Render a native filesystem path as an injective UTF-8 identifier for batch text and JSONL rows:
/// - Literal `\` is always escaped as `\\` (even on valid UTF-8 paths) so a valid filename
///   containing literal `\xfe` or `\u{d800}` never collides with an escaped invalid byte or
///   unpaired surrogate, and never collides with control-character escapes in text mode.
/// - Valid UTF-8 paths without `\` are returned verbatim.
/// - On Unix, each invalid UTF-8 byte is escaped as `\xHH`.
/// - On Windows, each unpaired UTF-16 surrogate code unit is escaped as `\u{HHHH}`.
fn format_native_path(path: &Path) -> String {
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
type BatchOutcome = (PathBuf, Result<wordcraft_validate::Report, String>);

/// A per-path collection error captured before validation begins.
type BatchError = (PathBuf, String);

/// Expand batch operands into the sorted work list plus per-operand errors under the single
/// directory-link policy ([`classify_path`]): real directories contribute every `*.docx` under
/// them recursively (case-insensitive extension); directory symlinks are skipped without
/// traversal; regular files and symlinks to regular files contribute themselves; unreadable,
/// broken-symlink, or missing operands become error entries that never abort the batch.
fn collect_batch_files(operands: &[PathBuf]) -> (Vec<PathBuf>, Vec<BatchError>) {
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
                Ok(md) if md.is_file() && path.extension().is_some_and(|e| e.eq_ignore_ascii_case("docx")) => out.push(path),
                Ok(_) => {}
                Err(e) => errors.push((path.clone(), format!("cannot read file metadata: {e}"))),
            }
        } else if kind.is_file() && path.extension().is_some_and(|e| e.eq_ignore_ascii_case("docx")) {
            out.push(path);
        }
    }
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
            let (p, msg) = e_iter.next().unwrap_or_default();
            items.push(BatchItem::Error(p, msg));
        } else if let Some(p) = f_iter.next() {
            items.push(BatchItem::File(p));
        }
    }
    items.extend(e_iter.map(|(p, msg)| BatchItem::Error(p, msg)));
    items.extend(f_iter.map(BatchItem::File));
    items
}

/// Incremental summary counts and worst-outcome exit code for a batch run.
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

    /// The batch exit code: worst outcome present (FAIL 1 > INCOMPLETE 2 > IO error 3 > PASS 0).
    fn exit_code(&self) -> u8 {
        if self.failed > 0 {
            1
        } else if self.incomplete > 0 {
            2
        } else if self.errors > 0 {
            3
        } else {
            0
        }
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
            let summary = json!({
                "summary": {
                    "files": total,
                    "passed": self.passed,
                    "failed": self.failed,
                    "incomplete": self.incomplete,
                    "errors": self.errors,
                    "seconds": (elapsed * 100.0).round() / 100.0,
                    "files_per_second": (rate * 10.0).round() / 10.0,
                }
            });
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
fn format_batch_outcome(path: &Path, outcome: &Result<wordcraft_validate::Report, String>, quiet: bool, json: bool) -> PreparedOutcome {
    let path_id = format_native_path(path);
    match outcome {
        Ok(report) => {
            let verdict = report.verdict;
            if quiet && verdict == wordcraft_validate::Verdict::Pass {
                return PreparedOutcome { status: BatchStatus::Verdict(verdict), line: None };
            }
            let line = if json {
                let mut value = serde_json::to_value(report).unwrap_or(Value::Null);
                if let Value::Object(map) = &mut value {
                    map.insert("path".to_string(), Value::String(path_id));
                }
                format!("{value}\n")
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
        format!("{}\n", json!({"path": path_id, "error": err}))
    } else {
        format!("{}: ERROR {}\n", escape_report_text(&path_id), escape_report_text(err))
    };
    PreparedOutcome { status: BatchStatus::Error, line: Some(line) }
}

/// Bounded-window coordination between worker threads and the ordered emitter.
struct WindowState {
    next_dispatch: usize,
    next_emit: usize,
    ready: std::collections::BTreeMap<usize, PreparedOutcome>,
    aborted: bool,
}

/// Releases waiters if a worker ever unwinds unexpectedly.
struct WorkerAbortGuard<'a> {
    state: &'a std::sync::Mutex<WindowState>,
    can_dispatch: &'a std::sync::Condvar,
    can_emit: &'a std::sync::Condvar,
    armed: bool,
}

impl Drop for WorkerAbortGuard<'_> {
    fn drop(&mut self) {
        if self.armed {
            if let Ok(mut st) = self.state.lock() {
                st.aborted = true;
            }
            self.can_dispatch.notify_all();
            self.can_emit.notify_all();
        }
    }
}

/// Whether batch validation uses a shared part cache, given `WORDCRAFT_VALIDATE_PART_CACHE`: on
/// unless explicitly `off` or `0` (for cached-vs-uncached equivalence testing).
fn part_cache_enabled(setting: Option<&OsStr>) -> bool {
    !matches!(setting.and_then(|v| v.to_str()), Some("off" | "0"))
}

/// Run batch mode: validate collected files on a bounded worker pool sharing one [`PartCache`],
/// stream deterministic sorted output through a bounded window while releasing each report once
/// emitted, accumulate summary counts incrementally, and return the worst outcome's exit code.
fn run_validate_batch(operands: &[PathBuf], jobs: usize, rest: &[String]) -> Result<(), Failure> {
    let quiet = rest.iter().any(|a| a == "--quiet");
    let json = rest.iter().any(|a| a == "--json");
    let use_cache = part_cache_enabled(std::env::var_os("WORDCRAFT_VALIDATE_PART_CACHE").as_deref());
    let stdout = std::io::stdout();
    let mut writer = std::io::BufWriter::new(stdout.lock());
    run_validate_batch_to(
        operands,
        jobs,
        quiet,
        json,
        use_cache,
        &mut writer,
        #[cfg(test)]
        None,
    )
}

/// Core streaming batch runner parameterized over its output sink (used by `run_validate_batch`
/// and unit tests).
fn run_validate_batch_to<W: Write>(
    operands: &[PathBuf],
    jobs: usize,
    quiet: bool,
    json: bool,
    use_cache: bool,
    out: &mut W,
    #[cfg(test)] spawn_error_at: Option<usize>,
) -> Result<(), Failure> {
    let started = std::time::Instant::now();
    let (files, errors) = collect_batch_files(operands);
    let workers = jobs.min(files.len());
    let items = merge_batch_items(files, errors);
    let window = workers.saturating_mul(2).max(1);
    let cache = use_cache.then(wordcraft_validate::PartCache::new);

    let state = std::sync::Mutex::new(WindowState { next_dispatch: 0, next_emit: 0, ready: std::collections::BTreeMap::new(), aborted: false });
    let can_dispatch = std::sync::Condvar::new();
    let can_emit = std::sync::Condvar::new();

    let mut summary = BatchSummary::default();
    let mut stdout_closed = false;
    let mut io_error: Option<std::io::Error> = None;

    let mut emit_one = |prepared: PreparedOutcome| {
        summary.record_status(prepared.status);
        if let Some(line) = prepared.line
            && !stdout_closed
            && io_error.is_none()
            && let Err(e) = out.write_all(line.as_bytes())
        {
            if e.kind() == std::io::ErrorKind::BrokenPipe {
                stdout_closed = true;
            } else {
                io_error = Some(e);
            }
        }
    };

    if workers == 0 {
        for item in &items {
            if let BatchItem::Error(path, msg) = item {
                emit_one(format_batch_error(path, msg, json));
            }
        }
    } else {
        std::thread::scope(|scope| -> std::io::Result<()> {
            // If startup fails, wake already-started workers before the scope joins them.
            let mut startup = WorkerAbortGuard { state: &state, can_dispatch: &can_dispatch, can_emit: &can_emit, armed: true };
            for _index in 0..workers {
                #[cfg(test)]
                if spawn_error_at == Some(_index) {
                    return Err(std::io::Error::other("injected worker spawn failure"));
                }
                std::thread::Builder::new().spawn_scoped(scope, || {
                    let mut guard = WorkerAbortGuard { state: &state, can_dispatch: &can_dispatch, can_emit: &can_emit, armed: true };
                    loop {
                        let idx = {
                            let Ok(mut st) = state.lock() else { break };
                            loop {
                                if st.aborted {
                                    guard.armed = false;
                                    return;
                                }
                                if st.next_dispatch < st.next_emit {
                                    st.next_dispatch = st.next_emit;
                                }
                                while st.next_dispatch < items.len() && matches!(items[st.next_dispatch], BatchItem::Error(..)) {
                                    st.next_dispatch += 1;
                                }
                                if st.next_dispatch >= items.len() {
                                    guard.armed = false;
                                    return;
                                }
                                if st.next_dispatch < st.next_emit.saturating_add(window) {
                                    let claimed = st.next_dispatch;
                                    st.next_dispatch += 1;
                                    break claimed;
                                }
                                let Ok(next_st) = can_dispatch.wait(st) else { return };
                                st = next_st;
                            }
                        };
                        let BatchItem::File(path) = &items[idx] else { continue };
                        let validated = match &cache {
                            Some(cache) => wordcraft_validate::validate_path_with_cache(path, cache),
                            None => wordcraft_validate::validate_path(path),
                        };
                        let outcome = validated.map_err(|e| e.to_string());
                        let prepared = format_batch_outcome(path, &outcome, quiet, json);
                        drop(outcome);
                        if let Ok(mut st) = state.lock() {
                            st.ready.insert(idx, prepared);
                            can_emit.notify_one();
                        }
                    }
                    guard.armed = false;
                })?;
            }
            startup.armed = false;

            // Single ordered emitter on the main thread: emits each slot in sorted order as soon
            // as it completes, frees the window slot for workers, and releases every report.
            loop {
                let next_ready = {
                    let Ok(mut st) = state.lock() else { break };
                    loop {
                        if st.next_emit >= items.len() {
                            break None;
                        }
                        match &items[st.next_emit] {
                            BatchItem::Error(path, msg) => {
                                let prepared = format_batch_error(path, msg, json);
                                st.next_emit += 1;
                                can_dispatch.notify_all();
                                break Some(prepared);
                            }
                            BatchItem::File(_) => {
                                let idx = st.next_emit;
                                if let Some(prepared) = st.ready.remove(&idx) {
                                    st.next_emit += 1;
                                    can_dispatch.notify_all();
                                    break Some(prepared);
                                }
                                if st.aborted {
                                    break None;
                                }
                                let Ok(next_st) = can_emit.wait(st) else { break None };
                                st = next_st;
                            }
                        }
                    }
                };
                match next_ready {
                    Some(prepared) => emit_one(prepared),
                    None => break,
                }
            }
            Ok(())
        })
        .map_err(|error| {
            eprintln!("wordcraft-cli: could not start a batch validation worker: {error}");
            Failure::Status(3)
        })?;
    }

    let elapsed = started.elapsed().as_secs_f64();
    if !stdout_closed && io_error.is_none() {
        let finish = summary.write_summary(out, json, elapsed).and_then(|()| out.flush());
        if let Err(e) = finish
            && e.kind() != std::io::ErrorKind::BrokenPipe
        {
            io_error = Some(e);
        }
    }
    if let Some(error) = io_error {
        eprintln!("wordcraft-cli: {error}");
        return Err(Failure::Status(3));
    }
    match summary.exit_code() {
        0 => Ok(()),
        code => Err(Failure::Status(code)),
    }
}

#[cfg(test)]
fn batch_exit_code(outcomes: &[BatchOutcome]) -> u8 {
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
fn render_batch(outcomes: &[BatchOutcome], quiet: bool, json: bool, elapsed: f64) -> String {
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

/// Write a `validate` report for people: the verdict, then one line per finding
/// (`SEVERITY RULE [part] message`), then the coverage notes.
fn write_validate_report(o: &mut std::io::StdoutLock<'static>, report: &wordcraft_validate::Report) -> std::io::Result<()> {
    o.write_all(render_validate_report(report).as_bytes())
}

/// Render a `validate` report for people. Document-controlled text — a ZIP entry name flowing into
/// a finding part or coverage note — is escaped so a name cannot end its line or drive the
/// terminal; printable text, including Unicode, is left as written.
///
/// The `--json` form is not escaped by hand; it is the validator's own `serde_json` serialization.
/// `serde_json` escapes `U+0000`–`U+001F`, `"` and `\`; C1 controls such as `U+009B` and the bidi
/// embeddings/overrides (`U+202A`–`U+202E`, `U+2066`–`U+2069`) are emitted raw. So a control or bidi
/// run carried by a ZIP entry name survives into the JSON text; JSON is only safe because a
/// *parser* takes the string value as data. If that text is printed directly to a terminal, the raw
/// C1/bidi run reaches the terminal exactly as it would from any other text, so the JSON form is
/// not a terminal-safe rendering. Only the human report below escapes those characters, and it does
/// so to defend the terminal; keeping the JSON byte-for-byte the validator's own serialization is
/// why its escaping is left to `serde_json`.
fn render_validate_report(report: &wordcraft_validate::Report) -> String {
    let mut out = format!("{}\n", verdict_label(report.verdict));
    for f in &report.findings {
        let severity = severity_label(f.severity);
        match &f.part {
            Some(part) => out.push_str(&format!("{severity} {} [{}] {}\n", f.rule, escape_report_text(part), escape_report_text(&f.message))),
            None => out.push_str(&format!("{severity} {} {}\n", f.rule, escape_report_text(&f.message))),
        }
    }
    for note in &report.coverage_notes {
        out.push_str(&format!("note: {}\n", escape_report_text(note)));
    }
    out
}

/// Escape the control and invisible-formatting characters that could spoof a report line, in the
/// same escape *form* `escape_debug` uses (`\u{1b}`, `\n`); printable characters (including Unicode)
/// are left untouched. The *selection* is a hand-picked set ([`is_invisible_format`] plus
/// `char::is_control`), not `escape_debug`'s full non-printable set: it omits, for example, the
/// U+E0000 tag block, U+FFF9–U+FFFB and the Hangul fillers. None of those can end a line or drive a
/// terminal, which is the threat this guards against. Backslash is not escaped, so a name that
/// literally contains the text `\u{1b}` prints exactly like an escaped ESC and the output is not
/// injective.
fn escape_report_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if c.is_control() || is_invisible_format(c) {
            out.extend(c.escape_debug());
        } else {
            out.push(c);
        }
    }
    out
}

/// Invisible Unicode formatting characters and line/paragraph separators: no glyph, but they can
/// alter how a terminal renders the rest of the line (`char::is_control` covers C0/C1 controls).
fn is_invisible_format(c: char) -> bool {
    matches!(
        c,
        '\u{00ad}' | '\u{061c}' | '\u{180e}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}'
    )
}

/// Map a validation verdict enum to its human-readable uppercase display label.
fn verdict_label(v: wordcraft_validate::Verdict) -> &'static str {
    match v {
        wordcraft_validate::Verdict::Pass => "PASS",
        wordcraft_validate::Verdict::Fail => "FAIL",
        wordcraft_validate::Verdict::Incomplete => "INCOMPLETE",
    }
}

/// Map a validation severity enum to its human-readable uppercase display label.
fn severity_label(s: wordcraft_validate::Severity) -> &'static str {
    match s {
        wordcraft_validate::Severity::Corrupt => "CORRUPT",
        wordcraft_validate::Severity::Error => "ERROR",
        wordcraft_validate::Severity::Warning => "WARNING",
    }
}

/// The Launcher's Nightly bootstrap belongs to the desktop app: a CLI must not accept it, in the
/// separate-token or `=` form, so a mis-routed launch fails loudly instead of editing stable data.
fn launcher_profile_flag(args: &[OsString]) -> bool {
    args.iter().any(|arg| {
        let arg = arg.to_string_lossy();
        arg == "--launch-profile" || arg == "--profile-root" || arg.starts_with("--launch-profile=") || arg.starts_with("--profile-root=")
    })
}

fn main() -> ExitCode {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    if launcher_profile_flag(&args) {
        eprintln!("wordcraft-cli: --launch-profile and --profile-root are the desktop app's Nightly bootstrap, not a CLI option");
        return ExitCode::from(2);
    }
    // Language packs installed in the suite's font store are used; `proof.installPack` installs
    // only while the person has turned downloading on in the app.
    wordcraft_engine::packs::use_font_store(false);
    if let Some(source) = wordcraft_engine::packs::index_override() {
        eprintln!("wordcraft-cli: Language packs come from a test source: {source}");
    }
    match run(&args) {
        Ok(()) | Err(Failure::StdoutClosed) => ExitCode::SUCCESS,
        Err(Failure::Status(code)) => ExitCode::from(code),
        Err(Failure::Error(e)) => {
            eprintln!("wordcraft-cli: {e}");
            ExitCode::FAILURE
        }
        Err(Failure::Strict(report)) => {
            eprintln!("{report}");
            ExitCode::from(3)
        }
    }
}

#[cfg(test)]
mod tests;
