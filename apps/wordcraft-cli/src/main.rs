//! The `wordcraft-cli` program: [`wordcraft_cli::run_program`] with the process's streams.

use std::process::ExitCode;

fn main() -> ExitCode {
    wordcraft_engine::malloc_tuning::apply();
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    // The engine logs this, but the command line installs no logger, and it is where a reproducible build runs.
    if let Some(problem) = wordcraft_engine::cmd::source_date_epoch_problem() {
        eprintln!("wordcraft-cli: warning: {problem}");
    }
    let code = wordcraft_cli::run_program(args, &mut std::io::stdout(), &mut std::io::stderr());
    ExitCode::from(u8::try_from(code).unwrap_or(1))
}
