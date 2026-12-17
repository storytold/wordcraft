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
                    [--save OUT …] [--page N] [--scale S] [--print] [--author NAME]
                                              run commands headlessly, then save (--author names
                                              who tracked changes and comments are by).
                                              Repeat --save OUT to write multiple outputs in order,
                                              after any outputs from --script.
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
  wordcraft-cli validate <file> [--json]      structural integrity check (exit 0 pass, 1 fail, 2 incomplete, 3 usage/IO)
  wordcraft-cli mcp --automation-read-root DIR --automation-write-root DIR [--headless]
                    [--when-closed launch|headless|error] [--author NAME]
                                              MCP server on stdio. It needs both roots: the
                                              agent's commands read files (open, insert text or
                                              picture, mail-merge data, templates…) only inside
                                              the read root and write them (save, export, merge
                                              output…) only inside the write root, links followed;
                                              the same folder may be both. While File › Options ›
                                              Agents › Let AI agents use this window is on in
                                              WordCraft and the roots are its agent folders, each
                                              tool call goes to the open WordCraft window; while
                                              WordCraft is closed, --when-closed or the Agents
                                              page's choice decides: open it, work without a
                                              window, or ask to open it. Otherwise, and with
                                              --headless, a headless session in the roots. With
                                              the suite's AI-MCP flag, AI agents on in ArtCraft
                                              Launcher › Settings › AI agents send calls to the
                                              window instead, with or without roots. --author
                                              names the author of a headless session's tracked
                                              changes and comments.
                                              --connect HOST:PORT is deprecated and ignored.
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

LawCraft (court profiles, `law.profiles.*`) is an opt-in module: its commands are there when the
app's options turn it on (law.enabled), or with WORDCRAFT_LAW=1 for one run. See docs/law.md.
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
        "zotero" => ZOTERO_OPTIONS,
        _ => PASSWORD_OPTIONS,
    };
    let file_at = match OPENS_FILE.iter().find(|(c, _)| *c == cmd) {
        Some((_, n)) => positional_indices(args.get(1..).unwrap_or_default(), specs).get(*n).map(|i| i + 1),
        None if cmd == "run" => args.iter().position(|a| a == "--file").map(|i| i + 1),
        None => None,
    };
    // `run --script FILE` may also name its script with such a file name.
    let script_at = if cmd == "run" { args.iter().position(|a| a == "--script").map(|i| i + 1) } else { None };
    let mut file = None;
    for (i, a) in raw.iter().map(AsRef::as_ref).enumerate() {
        if a.to_str().is_none() {
            if Some(i) != file_at && Some(i) != script_at {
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
/// A page or column break prints as a line end, not as the control character a saved file holds.
fn listed_text(doc: &wordcraft_doc::Document) -> Result<String, String> {
    let bytes = wordcraft_engine::io::save_bytes("out.txt", doc)?;
    let text = String::from_utf8_lossy(&bytes).replace("\r\n", "\n");
    // A form feed that starts a line follows a line end already (or starts the text), so it adds none.
    let text = text.strip_prefix('\u{000C}').unwrap_or(&text).replace("\n\u{000C}", "\n");
    Ok(text.replace(['\u{000C}', '\u{000E}'], "\n"))
}

/// Whether the LawCraft module (`law.*` commands) is on: the user's setting (`editing.modules.law`
/// in the saved preferences, the same one the app writes), or `WORDCRAFT_LAW=1` for one headless
/// run. Off by default; a run that saves no preferences (`WORDCRAFT_NO_PREFS`) only takes the flag.
fn law_enabled() -> bool {
    if std::env::var_os("WORDCRAFT_LAW").is_some_and(|v| !v.is_empty() && v != "0") {
        return true;
    }
    if std::env::var_os("WORDCRAFT_NO_PREFS").is_some() {
        return false;
    }
    wordcraft_control_key::settings_dir().is_some_and(|dir| law_setting_in(&dir))
}

/// The LawCraft switch saved in settings folder `dir`: the app's settings store (`config.toml`),
/// or, before the app has moved the old file's settings there, `ui.json`.
fn law_setting_in(dir: &Path) -> bool {
    if let Ok(text) = std::fs::read_to_string(dir.join("config.toml")) {
        let saved = toml::from_str::<toml::Table>(&text).ok();
        return saved.as_ref().and_then(|t| t.get("editing")?.get("modules")?.get("law")?.as_bool()) == Some(true);
    }
    let Ok(bytes) = std::fs::read(dir.join("ui.json")) else { return false };
    let Ok(saved) = serde_json::from_slice::<serde_json::Value>(&bytes) else { return false };
    saved.pointer("/editing/modules/law").and_then(serde_json::Value::as_bool) == Some(true)
}

/// Turn the LawCraft module on for a headless session, when it is on.
fn with_law(mut s: Session) -> Session {
    enable_law(&mut s);
    s
}

/// [`with_law`] for a session that already exists (the MCP bridge's headless backend). Either
/// way, `file.options` can turn LawCraft on or off later in the run ([`sync_law`]).
fn enable_law(s: &mut Session) {
    static SYNC: std::sync::Once = std::sync::Once::new();
    SYNC.call_once(|| wordcraft_engine::hooks::register_on_modules_changed(sync_law));
    if law_enabled() {
        // A headless session keeps no saved preferences, so the flag or the setting decides here.
        s.prefs.modules.insert(wordcraft_law::MODULE.into(), true);
        sync_law(s);
    }
}

/// Install LawCraft's commands and proofing in a headless session, or take them away, as its
/// module setting now says: at start, and whenever `file.options` changes the setting.
fn sync_law(s: &mut Session) {
    if s.module_enabled(wordcraft_law::MODULE) {
        // Runs without preferences (`WORDCRAFT_NO_PREFS`) keep profiles in memory only.
        let dir = if std::env::var_os("WORDCRAFT_NO_PREFS").is_some() { None } else { wordcraft_law::settings_dir() };
        wordcraft_law::set_profiles_dir(dir);
    }
    wordcraft_law::install(s);
}

/// Print an export's check findings (an applied court profile's, say) to standard error, one per
/// line; the export itself still went through. A finding's text can come from an imported profile,
/// so it is escaped as any text from outside is; a standard error that refuses the write changes
/// nothing about the export, which has happened.
fn report_findings(r: &serde_json::Value) {
    for f in r.get("findings").and_then(serde_json::Value::as_array).into_iter().flatten() {
        let severity = escape_peer(f.get("severity").and_then(serde_json::Value::as_str).unwrap_or("note"));
        let message = escape_peer(f.get("message").and_then(serde_json::Value::as_str).unwrap_or(""));
        let _ = writeln!(std::io::stderr().lock(), "{severity}: {message}");
    }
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
    // The CLI's region, as every other headless session has it, so the first document and `file.new` share its paper (#4728).
    headless.session.system_region = system_region();
    headless.session.doc = headless.session.normal_document();
    // LawCraft's commands, when the module is on.
    enable_law(&mut headless.session);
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

/// `mcp --author NAME`: absent is the default author; a flag without a name, or given twice, is a
/// usage error, never an unnamed session or the next option taken as the name.
fn mcp_author(args: &[String]) -> Result<Option<String>, String> {
    match find_option_arg(args, "--author") {
        OptionArg::Absent => Ok(None),
        OptionArg::Duplicate => Err("mcp: duplicate --author option".into()),
        OptionArg::MissingValue => Err("mcp: --author requires a name".into()),
        OptionArg::Value(name) => Ok(Some(name.to_string())),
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
const VALIDATE_OPTIONS: &[OptionSpec] = &[OptionSpec { name: "--json", takes_value: false }];

/// Why `mcp` won't start unconfined (shared rule 18, #7124).
const MCP_NEEDS_ROOTS: &str = "mcp: give both --automation-read-root DIR and --automation-write-root DIR: an agent's \
     commands may read only inside the read root and write only inside the write root (the same folder may be both)";

/// Why `mcp` won't start while the suite's AI-MCP flag is on but the launcher's switch keeps agents
/// out of the window: without roots it would have no folders to work in.
const MCP_NEEDS_ROOTS_OR_AGENTS: &str = "mcp: give both --automation-read-root DIR and --automation-write-root DIR, or \
     turn on AI agents in ArtCraft Launcher › Settings › AI agents to work in WordCraft's open window and its agent folder";

/// Why `mcp` won't start without the suite's AI-MCP flag and both roots (shared rule 18), whether or
/// not the person lets agents use the window: the window takes the calls only from a CLI whose roots
/// are its agent folders (RFC-0015 §6).
const MCP_NEEDS_ROOTS_OR_CONSENT: &str = "mcp: give both --automation-read-root DIR and --automation-write-root DIR: an agent's \
     commands may read only inside the read root and write only inside the write root (the same folder may be both). To work in \
     WordCraft's open window, turn on File › Options › Agents › Let AI agents use this window and give its agent folders \
     (Documents/ArtCraft/Agents/WordCraft by default) as both roots";

/// `--connect HOST:PORT`, from before `mcp` found the window by itself: kept for one release,
/// ignored with this note on stderr, then removed.
const MCP_CONNECT_DEPRECATED: &str = "wordcraft-cli: --connect is deprecated and will be removed in the next release: \
     `wordcraft-cli mcp` finds the open WordCraft window by itself while File › Options › Agents › Let AI agents \
     use this window is on and its roots are the window's agent folders (with the suite's AI-MCP flag: while AI agents \
     are on in ArtCraft Launcher › Settings › AI agents). The address given is not used.";

const MCP_OPTIONS: &[OptionSpec] = &[
    OptionSpec { name: "--headless", takes_value: false },
    OptionSpec { name: "--when-closed", takes_value: true },
    OptionSpec { name: "--author", takes_value: true },
];

/// Takes the deprecated `--connect` out of `args`, with its value (written apart, unless it is
/// another option, or as `--connect=…`): whether it was there.
fn take_connect(args: &mut Vec<String>) -> bool {
    let mut found = false;
    let mut i = 0;
    while let Some(arg) = args.get(i) {
        if arg == "--connect" {
            found = true;
            let with_value = args.get(i + 1).is_some_and(|v| !v.starts_with("--"));
            args.drain(i..if with_value { i + 2 } else { i + 1 });
        } else if arg.starts_with("--connect=") {
            found = true;
            args.remove(i);
        } else {
            i += 1;
        }
    }
    found
}

/// The suite's AI-MCP flag and whether the person lets agents use WordCraft's window: with the flag
/// the ArtCraft Launcher's switch, without it File › Options › Agents › Let AI agents use this
/// window, saved in the app's settings folder.
#[cfg(not(test))]
fn agents_state() -> (bool, bool) {
    let flag = wordcraft_mcp::live::mcp_flag();
    let consent = wordcraft_mcp::LiveConfig::installed().is_some_and(|c| wordcraft_mcp::live::read_integrations(&c.config_dir).connect_agents);
    (flag, wordcraft_mcp::live::agents_allowed_now(consent))
}

/// The agent folders the open window confines agents to: its saved folders, the default agent folder
/// for an empty one; `None` without a settings folder.
#[cfg(not(test))]
fn window_agent_folders() -> Option<wordcraft_mcp::live::AgentFolders> {
    let config = wordcraft_mcp::LiveConfig::installed()?;
    Some(wordcraft_mcp::live::read_agent_settings(&config.config_dir).folders_with(config.default_folder.as_deref()))
}

#[cfg(test)]
fn window_agent_folders() -> Option<wordcraft_mcp::live::AgentFolders> {
    None
}

/// Unit tests run `mcp` as without the suite's flag, whatever this machine's flags say; the plan
/// itself is tested for every combination (`mcp_plan`), and the binary's tests set the flag.
#[cfg(test)]
fn agents_state() -> (bool, bool) {
    (false, false)
}

/// How `mcp` runs.
#[derive(Debug)]
enum McpPlan {
    /// A headless session confined to both roots.
    Headless(std::sync::Arc<wordcraft_engine::file_access::AutomationRoots>),
    /// The open window while agents may use it, otherwise a headless session in the given roots
    /// or the app's agent folder ([`wordcraft_mcp::Live`]).
    Live(Option<std::sync::Arc<wordcraft_engine::file_access::AutomationRoots>>),
}

/// `mcp`'s plan. With `--headless`, a headless session that needs both roots (shared rule 18).
/// Without the suite's AI-MCP flag (`flag`), both roots too: the live client while the person lets
/// agents use the window (`switch`: File › Options › Agents) and the roots are the window's agent
/// folders (`same_folders`), so the window enforces the same roots as the CLI (RFC-0015 §6);
/// otherwise a headless session in them. With the flag, the launcher's switch (`switch`) sends calls
/// to the window, which confines them to its agent folders; without the switch, the live client
/// when both roots are given, so nothing it does is unconfined; otherwise a refusal.
fn mcp_plan(
    roots: Option<std::sync::Arc<wordcraft_engine::file_access::AutomationRoots>>,
    headless: bool,
    flag: bool,
    switch: bool,
    same_folders: bool,
) -> Result<McpPlan, &'static str> {
    let both = roots.clone().filter(|r| r.read_root().is_some() && r.write_root().is_some());
    if headless {
        return both.map(McpPlan::Headless).ok_or(MCP_NEEDS_ROOTS);
    }
    if !flag {
        let both = both.ok_or(MCP_NEEDS_ROOTS_OR_CONSENT)?;
        return Ok(if switch && same_folders { McpPlan::Live(Some(both)) } else { McpPlan::Headless(both) });
    }
    if switch || both.is_some() {
        return Ok(McpPlan::Live(roots));
    }
    Err(MCP_NEEDS_ROOTS_OR_AGENTS)
}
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

/// Whether the output at `path` is written as a copy (`file.save`'s `copy`): one that can't carry
/// the document's password stays plain, as the usage text says, where a save is refused (#7593).
fn plain_copy(path: &str) -> bool {
    !wordcraft_engine::io::can_encrypt(path)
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
    let lower_output = o.to_ascii_lowercase();
    let to_png = lower_output.ends_with(".png");
    let to_pdf = lower_output.ends_with(".pdf");
    if strict && !to_png && !to_pdf {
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
        if to_pdf {
            params["metricFontNotices"] = json!(true);
        }
        // `convert` writes a separate file and never re-saves the input, so an output that can't
        // carry the password (pdf, html, txt) is a copy and stays plain, as the help says; one
        // that can is still written with it.
        if s.password.is_some() && !wordcraft_engine::io::can_encrypt(&o) {
            params["copy"] = json!(true);
        }
        s.run("file.save", &params)
    };
    let saved = r.map_err(|e| if strict { refusal(&mut s, e, markup, to_png.then_some(1)) } else { engine_error(e) })?;
    report_findings(&saved);
    if to_png {
        for (word, used) in wordcraft_engine::cmd::font::first_page_metric_font_notices(&s, markup) {
            report_missing_metric_font(word, &used);
        }
    } else if to_pdf {
        report_pdf_metric_font_notices(&saved);
    }
    // The confirmation is a result, so it goes to stdout with the others (#7070).
    write_stdout(|w| writeln!(w, "wrote {}", escape_output_path(&o)))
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

fn report_pdf_metric_font_notices(saved: &Value) {
    for pair in saved["metricFontNotices"].as_array().into_iter().flatten() {
        if let (Some(word), Some(used)) = (pair[0].as_str(), pair[1].as_str()) {
            report_missing_metric_font(word, used);
        }
    }
}

fn report_missing_metric_font(word: &str, used: &str) {
    let used = escape_peer(used);
    use std::io::Write as _;
    let _ = writeln!(
        std::io::stderr().lock(),
        "note: {word} is drawn in {used}, which measures differently, so lines and pages may not match Word's; uncovered characters may use glyph fallback"
    );
}

/// Show a successful command's result, or its warning when results aren't printed.
fn report_run_result(id: &str, result: &Value, print: bool) -> Result<(), Failure> {
    if print {
        return write_stdout(|o| writeln!(o, "{id}: {result}"));
    }
    if let Some(warning) = result.get("warning").and_then(Value::as_str) {
        let _ = writeln!(std::io::stderr().lock(), "wordcraft-cli: warning: {}", escape_text(warning, false));
    }
    Ok(())
}

/// Run the subcommand named by `args` (the command line after the program name). Files named
/// there are opened by their real names, which may not be valid Unicode.
fn run<S: AsRef<OsStr>>(args: &[S]) -> Result<(), Failure> {
    let script_path = script_operand(args);
    let (args, file) = text_args(args)?;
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
        // With LawCraft on, the applied court profile's checks run on the export, as in the app.
        "convert" => run_convert(&rest, |path, password| open(path, password).map(with_law)),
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
            let mut s = with_law(open(&i, password.as_deref())?);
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
            report_findings(&r);
            write_stdout(|o| writeln!(o, "{r}"))
        }
        "run" => {
            for (i, arg) in rest.iter().enumerate() {
                if arg == "--cmd" && rest.get(i + 1).is_none_or(|value| value.starts_with("--")) {
                    return Err("--cmd needs a value".into());
                }
            }
            validate_options("run", &rest, RUN_OPTIONS)?;
            let mut cli_outputs = Vec::new();
            for (i, arg) in rest.iter().enumerate() {
                if arg == "--save" {
                    let path = rest.get(i + 1).filter(|value| !value.is_empty() && !value.starts_with("--")).ok_or("run: --save requires a path")?;
                    cli_outputs.push(path.clone());
                }
            }
            let page = parse_page_arg("run", &rest)?;
            let scale = parse_scale_arg("run", &rest)?;
            let password = password_from(&rest)?;
            let script = load_run_script(&rest, script_path.as_deref())?;
            let (from_file, from_template) = run_source_paths(&rest, script.as_ref());
            let mut s = match (from_file, from_template) {
                (Some(f), _) => with_law(open(&f, password.as_deref())?),
                // Both go through `file.new`, which puts a blank document on the region's paper (#3152).
                // `file.new` opens beside the session's first document, which is then closed: the
                // run starts with one open document.
                (None, t) => {
                    let mut s = with_law(session(wordcraft_doc::Document::new()));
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
                report_run_result(id, &r, print)?;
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
                    report_run_result(&id, &r, print)?;
                    i += 2;
                } else {
                    i += 1;
                }
            }
            let outputs: Vec<String> = script.iter().flat_map(|c| c.save.iter().cloned()).chain(cli_outputs).collect();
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
                    s.run("file.save", &json!({"path": out, "copy": plain_copy(&out)}))
                };
                // A court profile's findings, as `convert` and `render` print them: the file is written.
                report_findings(&r.map_err(engine_error)?);
                // A reader that hung up only loses the confirmation; the remaining saves still run.
                match write_stdout(|w| writeln!(w, "wrote {}", escape_output_path(&out))) {
                    Ok(()) | Err(Failure::StdoutClosed) => {}
                    Err(e) => return Err(e),
                }
            }
            Ok(())
        }
        "commands" => {
            validate_options("commands", &rest, COMMANDS_OPTIONS)?;
            let s = with_law(session(wordcraft_doc::Document::new()));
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
        "validate" => run_validate(file.as_deref(), &rest),
        "mcp" => run_mcp(&rest),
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
                s.run("file.save", &json!({"path": o, "copy": plain_copy(&o)})).map_err(engine_error)?;
                write_stdout(|w| writeln!(w, "wrote {}", escape_output_path(&o)))?;
            }
            Ok(())
        }
        "--version" | "-V" => write_stdout(|o| writeln!(o, "wordcraft-cli {}", env!("CARGO_PKG_VERSION"))),
        "" | "help" | "--help" | "-h" => write_stdout(|o| write!(o, "{USAGE}")),
        other => Err(format!("unknown command `{other}`\n\n{USAGE}").into()),
    }
}

/// `wordcraft-cli mcp`: serves MCP on stdin and stdout, headless or through the open window.
fn run_mcp(rest: &[String]) -> Result<(), Failure> {
    let (roots, mut rest) = automation_roots("mcp", rest)?;
    // Taken out before the option check, with or without a value, so it never reads as unknown.
    if take_connect(&mut rest) {
        eprintln!("{MCP_CONNECT_DEPRECATED}");
    }
    validate_options("mcp", &rest, MCP_OPTIONS)?;
    let when_closed = match (rest.iter().any(|a| a == "--when-closed"), arg_value(&rest, "--when-closed")) {
        (false, _) => None,
        (true, value) => {
            Some(value.as_deref().and_then(wordcraft_mcp::live::WhenAppClosed::parse).ok_or("mcp: --when-closed takes launch, headless or error")?)
        }
    };
    let author = mcp_author(&rest)?;
    let (flag, switch) = agents_state();
    let show = |root: Option<&std::path::Path>| root.map_or_else(|| "none".to_string(), |r| r.display().to_string());
    let headless = rest.iter().any(|a| a == "--headless");
    // Without the flag the window takes the calls only when the roots are its agent folders (RFC-0015 §6).
    let window_folders = (!flag && switch && !headless).then(window_agent_folders).flatten();
    let same_folders = window_folders
        .as_ref()
        .is_some_and(|f| roots.as_deref().is_some_and(|r| wordcraft_mcp::live::same_folders(f, r.read_root(), r.write_root())));
    if let Some(folders) = window_folders.as_ref().filter(|_| !same_folders && roots.is_some()) {
        eprintln!(
            "wordcraft-cli: the roots aren't WordCraft's agent folders (read {}, write {}), so tool calls go to a headless session in the roots; give those folders as the roots to work in the window",
            show(folders.read.as_deref()),
            show(folders.write.as_deref())
        );
    }
    let backend: Box<dyn wordcraft_mcp::Backend> = match mcp_plan(roots, headless, flag, switch, same_folders)? {
        McpPlan::Headless(roots) => {
            // Shared rule 18 (#7124): an agent entry point never runs unconfined. Every thread of this process,
            // not only the server's: nothing reaches past the roots.
            wordcraft_engine::file_access::confine_process(roots.clone());
            eprintln!("wordcraft-cli: files confined: read root {}, write root {}", show(roots.read_root()), show(roots.write_root()));
            Box::new(headless_mcp(roots, author.as_deref())?)
        }
        McpPlan::Live(roots) => {
            let mut config = wordcraft_mcp::LiveConfig::installed()
                .ok_or("mcp: can't find WordCraft's settings folder (no home folder; set WORDCRAFT_PROFILE_DIR)")?;
            if let Some(roots) = &roots {
                config.read_root = roots.read_root().map(std::path::Path::to_path_buf);
                config.write_root = roots.write_root().map(std::path::Path::to_path_buf);
                // Both roots given: every headless session works in them, so the whole process is confined to
                // them. Calls to the window run in the app, inside its agent folders.
                if config.read_root.is_some() && config.write_root.is_some() {
                    wordcraft_engine::file_access::confine_process(roots.clone());
                }
            }
            // Without the flag the window checks each call against the roots (RFC-0015 §6); with it the
            // roots are for headless work only and the window confines calls to its agent folders.
            config.bind_roots = !flag;
            config.when_closed = when_closed;
            config.author = author;
            config.system_region = Some(system_region());
            // A headless fallback offers what `mcp --headless` does: LawCraft, when it is on.
            config.prepare = Some(enable_law);
            config.launch = std::env::current_exe().ok().and_then(|exe| wordcraft_mcp::live::launcher(&exe));
            let while_on = if flag { "AI agents are on in ArtCraft Launcher" } else { "File › Options › Agents lets AI agents use it" };
            eprintln!(
                "wordcraft-cli: tool calls go to the open WordCraft window while {while_on}, otherwise to a headless session (read root {}, write root {}; none: WordCraft's agent folder)",
                show(config.read_root.as_deref()),
                show(config.write_root.as_deref())
            );
            Box::new(wordcraft_mcp::Live::new(config))
        }
    };
    let mut server = wordcraft_mcp::Server::new(backend);
    let stdin = std::io::stdin();
    // A client that closes our stdout has hung up: `serve` returns BrokenPipe and we end cleanly.
    Ok(server.serve(stdin.lock(), std::io::stdout())?)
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
/// separator, a bidi control, or one that shows nothing (soft hyphen, Mongolian vowel separator,
/// zero-width characters, word joiners, the byte order mark, tag characters), which can hide or
/// reorder what a line says.
fn is_unsafe_char(c: char) -> bool {
    c.is_control() || is_invisible_format(c) || matches!(c, '\u{e0000}'..='\u{e007f}')
}

/// Escape an output path for a `wrote <path>` confirmation line: backslashes are escaped on
/// non-Windows platforms (where `\` is a filename character and could otherwise collide with
/// `\n`, `\r`, `\t`, or `\u{...}`), while Windows preserves `\` as the path separator.
fn escape_output_path(path: &str) -> String {
    escape_text(path, !cfg!(windows))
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

/// `validate`: exactly one positional path (batch mode does not exist yet, so a surplus operand is
/// a usage error rather than a silently ignored second file). `file` is the preserved operand, so a
/// file name that is not valid Unicode still reaches the validator.
fn run_validate(file: Option<&Path>, rest: &[String]) -> Result<(), Failure> {
    if let Err(e) = validate_options("validate", rest, VALIDATE_OPTIONS) {
        eprintln!("wordcraft-cli: {e}");
        return Err(Failure::Status(3));
    }
    let paths = positionals(rest, VALIDATE_OPTIONS);
    if paths.len() != 1 {
        eprintln!("wordcraft-cli: validate takes exactly one file\n\n{USAGE}");
        return Err(Failure::Status(3));
    }
    let path = file.unwrap_or_else(|| Path::new(paths[0]));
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
    wordcraft_engine::malloc_tuning::apply();
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    if launcher_profile_flag(&args) {
        eprintln!("wordcraft-cli: --launch-profile and --profile-root are the desktop app's Nightly bootstrap, not a CLI option");
        return ExitCode::from(2);
    }
    // The engine logs this, but the command line installs no logger, and it is where a
    // reproducible build runs.
    if let Some(problem) = wordcraft_engine::cmd::source_date_epoch_problem() {
        eprintln!("wordcraft-cli: warning: {problem}");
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
mod law_setting_tests {
    /// The switch the app saves in its settings store turns LawCraft on for headless runs, as the
    /// old `ui.json` did before the app moved it.
    #[test]
    fn the_law_switch_is_read_from_the_settings_store() {
        let dir = std::env::temp_dir().join(format!("wordcraft-cli-law-setting-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        assert!(!super::law_setting_in(&dir), "off with nothing saved");
        std::fs::write(dir.join("ui.json"), r#"{"editing": {"modules": {"law": true}}}"#).unwrap();
        assert!(super::law_setting_in(&dir), "the old file, before the move");
        std::fs::write(dir.join("config.toml"), "[editing.modules]\nlaw = true\n").unwrap();
        assert!(super::law_setting_in(&dir));
        std::fs::write(dir.join("config.toml"), "[editing.modules]\nlaw = false\n").unwrap();
        assert!(!super::law_setting_in(&dir), "the settings store wins over the old file");
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Turned on or off with `file.options` in a headless run, LawCraft's commands come and go
    /// before the next command, as the setting says.
    #[test]
    fn file_options_turns_lawcraft_on_and_off_in_a_headless_run() {
        let mut s = super::with_law(super::session(wordcraft_doc::Document::new()));
        s.run("file.options", &serde_json::json!({"modules": {"law": true}})).unwrap();
        assert!(s.run("law.profiles.list", &serde_json::json!({})).is_ok(), "on: the next command finds it");
        s.run("file.options", &serde_json::json!({"modules": {"law": false}})).unwrap();
        assert!(s.run("law.profiles.list", &serde_json::json!({})).is_err(), "off: it is gone");
    }
}

#[cfg(test)]
mod tests;
