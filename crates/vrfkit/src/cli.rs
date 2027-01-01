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
mod scan;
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
/// The caller controls the supplied writer, including whether it accepts
/// binary output. Use [run_cli] for the process terminal check.
pub fn run(
    args: &[String],
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> Result<ExitCode, CommandError> {
    dispatch(args, stdout, stderr, false).map(ExitCode::from)
}

/// Run with the process streams, returning the numeric exit status.
pub fn run_cli(args: &[String]) -> Result<u8, CommandError> {
    // Worker panic hooks may write to either stream before a join returns.
    // Let the standard handles lock around individual writes.
    dispatch(args, &mut io::stdout(), &mut io::stderr(), true)
}

// Keep the large validation, projection and export stack frames in their
// command handlers. Release LTO otherwise probes them even for inspect.
fn dispatch(
    args: &[String],
    out: &mut dyn Write,
    err: &mut dyn Write,
    _process_streams: bool,
) -> Result<u8, CommandError> {
    match Command::parse(args)? {
        Command::Help => writeln!(out, "{}", help::usage())?,
        Command::Version => writeln!(out, "vrfkit {}", env!("CARGO_PKG_VERSION"))?,
        Command::Scan {
            dir,
            recursive,
            json,
            redact,
        } => {
            protect(redact, scan::run(dir, recursive, json, redact, out))?;
        }
        Command::Inspect { file, redact, json } => {
            protect(redact, inspect::run(Path::new(file), redact, json, out))?;
        }
        Command::Validate { file, mode, json } => {
            if json {
                return protect(true, validate::json(file, out));
            }
            return protect(mode == Mode::Redacted, validate::run(file, mode, out, err));
        }
        Command::Timeline {
            file,
            mask,
            partial,
        } => {
            protect(true, hooks::timeline(file, mask, partial, out, err))?;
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
            hooks::viewer(options, out, _process_streams && io::stdout().is_terminal())?;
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
