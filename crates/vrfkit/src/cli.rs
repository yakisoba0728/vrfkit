#![forbid(unsafe_code)]

//! Native commands with injectable output. Stderr is best-effort. Failure
//! to write a command's result to stdout is a command error.

mod args;
mod diag;
mod files;
mod help;
mod hooks;
mod inspect;
mod json;
mod validate;

use std::io::{self, Write};
use std::path::Path;
use std::process::ExitCode;

pub use crate::CommandError;
use crate::ReplayFile;
use crate::command::{open, safe};
use args::{Command, Mode};

/// Run one command including the executable name at `args[0]`. The caller
/// prints [CommandError::terminal_message] on error. A successful dispatch
/// of `validate` may return exit status 1 or 2 for the replay verdict.
pub fn run(
    args: &[String],
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> Result<ExitCode, CommandError> {
    dispatch(args, stdout, stderr).map(ExitCode::from)
}

/// Run with the process streams, returning the numeric exit status.
pub fn run_cli(args: &[String]) -> Result<u8, CommandError> {
    dispatch(args, &mut io::stdout().lock(), &mut io::stderr().lock())
}

fn dispatch(args: &[String], out: &mut dyn Write, err: &mut dyn Write) -> Result<u8, CommandError> {
    match Command::parse(args)? {
        Command::Help => writeln!(out, "{}", help::usage())?,
        Command::Version => writeln!(out, "vrfkit {}", env!("CARGO_PKG_VERSION"))?,
        Command::Inspect { file, redact, json } => {
            protect(redact, inspect::run(Path::new(file), redact, json, out))?;
        }
        Command::Validate { file, mode } => {
            return protect(mode == Mode::Redacted, validate::run(file, mode, out, err));
        }
        Command::Diag { file, mode, json } => {
            protect(
                mode == Mode::Redacted,
                diag::run(file, mode, json, out, err),
            )?;
        }
        Command::Gameplay { file, json } => {
            protect(json, hooks::gameplay(file, json, out))?;
        }
        #[cfg(feature = "export")]
        Command::Viewer(options) => {
            use std::io::IsTerminal;
            hooks::viewer(options, out, io::stdout().is_terminal())?;
        }
        #[cfg(feature = "export")]
        Command::Export(request) => {
            crate::native::publish_to(request, err)?;
        }
    }
    Ok(0)
}

fn protect<T>(redact: bool, result: Result<T, CommandError>) -> Result<T, CommandError> {
    if redact {
        result.map_err(CommandError::redacted)
    } else {
        result
    }
}

fn open_report(file: &str, mode: Mode, err: &mut dyn Write) -> Result<ReplayFile, CommandError> {
    let _ = writeln!(err, "reading {}...", safe(mode.label(file)));
    let input = open(Path::new(file))?;
    if mode != Mode::Redacted {
        let _ = writeln!(
            err,
            "branch: {}",
            safe(&input.metadata().header.replay_version.branch)
        );
    }
    Ok(input)
}
