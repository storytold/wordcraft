//! Headless WordCraft (`wordcraft-cli`). [`run`] is the whole program, so it can be tested in-process as well as
//! through the binary; `wordcraft-cli --help` lists the subcommands. The conventions are RFC-0018's: exit 0, 1 (a
//! command failed) or 2 (a usage error), results on stdout, `error: <message>` on stderr.

mod args;
mod commands;
mod error;
mod script;

use std::ffi::OsString;
use std::io::Write;

use error::CliError;

pub use args::command;

/// Where a command writes: results to `out`, diagnostics and progress to `err`.
pub(crate) struct Io<'a> {
    pub(crate) out: &'a mut dyn Write,
    pub(crate) err: &'a mut dyn Write,
}

/// Writes a line of progress or a warning; a closed stderr is not worth an error.
macro_rules! errln {
    ($io:expr, $($arg:tt)*) => {
        drop(writeln!($io.err, $($arg)*))
    };
}

pub(crate) use errln;

/// The Launcher's Nightly bootstrap belongs to the desktop app: a CLI must not accept it, in the
/// separate-token or `=` form, so a mis-routed launch fails loudly instead of editing stable data.
fn launcher_profile_flag(args: &[OsString]) -> bool {
    // After `--` every argument is a file name or text, so `text -- --profile-root` is a file, not this flag.
    args.iter().take_while(|arg| arg.to_string_lossy() != "--").any(|arg| {
        let arg = arg.to_string_lossy();
        arg == "--launch-profile" || arg == "--profile-root" || arg.starts_with("--launch-profile=") || arg.starts_with("--profile-root=")
    })
}

/// Run the CLI on its arguments (without the program name), writing results to `out` and diagnostics to `err`.
/// Returns the process exit code: 0 on success, 1 when a command failed, 2 for a usage error. Help and the version go
/// to `out`, exit 0.
///
/// This is the entry point for a host that runs the CLI in its own process. It leaves the process's shared state to the
/// host: the language-pack store is not set up (see [`run_program`]), and `mcp` is refused, since an MCP server confines
/// the whole process to its roots for good. Run it as `wordcraft-cli mcp` in a process of its own.
pub fn run<I, T>(args: I, out: &mut dyn Write, err: &mut dyn Write) -> i32
where
    I: IntoIterator<Item = T>,
    T: Into<OsString>,
{
    execute(args, out, err, false)
}

/// The `wordcraft-cli` program, as [`run`] for the binary: this process is the CLI's own, so it sets up the CLI's
/// language-pack store and may serve `mcp`, which confines the whole process to its roots.
pub fn run_program<I, T>(args: I, out: &mut dyn Write, err: &mut dyn Write) -> i32
where
    I: IntoIterator<Item = T>,
    T: Into<OsString>,
{
    execute(args, out, err, true)
}

fn execute<I, T>(args: I, out: &mut dyn Write, err: &mut dyn Write, program: bool) -> i32
where
    I: IntoIterator<Item = T>,
    T: Into<OsString>,
{
    let args: Vec<OsString> = args.into_iter().map(Into::into).collect();
    if launcher_profile_flag(&args) {
        let _ = writeln!(err, "error: --launch-profile and --profile-root are the desktop app's Nightly bootstrap, not a CLI option");
        return 2;
    }
    // Help and the version (`help`, `-h`, `<subcommand> --help`, `-V`) come back as errors too.
    let cli = match args::parse(&args) {
        Ok(cli) => cli,
        Err(e) => {
            let to: &mut dyn Write = if e.use_stderr() { err } else { out };
            // Help and the version are the output itself: when they can't be written or flushed, that is a failure.
            // A usage error keeps its status 2 whatever happens to stderr.
            let written = write!(to, "{}", e.render()).and_then(|()| to.flush());
            if let Err(write_error) = written
                && e.exit_code() == 0
                && write_error.kind() != std::io::ErrorKind::BrokenPipe
            {
                return 1;
            }
            return e.exit_code();
        }
    };
    if !program && matches!(cli.command, args::Command::Mcp(_)) {
        let _ = writeln!(
            err,
            "error: mcp runs only as wordcraft-cli's own process (`wordcraft-cli mcp`): it confines the whole process to its roots, which a host's other work must not share"
        );
        return 2;
    }
    let mut io = Io { out, err };
    if program {
        // Like installed system fonts, profile fonts are startup inputs, never a writable
        // font store for CLI commands. An embedding host manages its own process-wide database.
        // `mcp` loads none: its roots confine the files an agent reaches, and the profile folder
        // (an unrelated place) would otherwise show its font names in `font.list` and embed its
        // faces in exports.
        if !matches!(cli.command, args::Command::Commands(_) | args::Command::Parity(_) | args::Command::Validate(_) | args::Command::Mcp(_))
            && std::env::var_os("WORDCRAFT_NO_PREFS").is_none()
            && let Some(dir) = wordcraft_control_key::settings_dir().map(|dir| dir.join("fonts"))
            && dir.is_dir()
        {
            let (_, skipped) = wordcraft_fonts::FontDb::global().load_session_fonts(&dir);
            if !skipped.is_empty() {
                errln!(io, "wordcraft-cli: warning: skipped {} added font file(s)", skipped.len());
            }
        }
        // Language packs installed in the suite's font store are used; `proof.installPack` installs
        // only while the person has turned downloading on in the app.
        wordcraft_engine::packs::use_font_store(false);
        if let Some(source) = wordcraft_engine::packs::index_override() {
            errln!(io, "Language packs come from a test source: {source}");
        }
    }
    match commands::dispatch(cli.command, &mut io) {
        Ok(code) => i32::from(code),
        // A reader that stopped early (a closed pipe) ends the program quietly, as ripgrep does.
        Err(CliError::StdoutClosed) => 0,
        Err(CliError::Usage(e)) => {
            errln!(io, "error: {e}");
            2
        }
        // The report's lines already start with `error:`.
        Err(CliError::Strict(report)) => {
            errln!(io, "{report}");
            1
        }
        Err(e) => {
            errln!(io, "error: {e}");
            1
        }
    }
}
