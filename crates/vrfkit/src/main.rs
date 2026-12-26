//! vrfkit -- CLI for VALORANT replay (.vrf) inspection, validation, and export.
//! The subcommands are listed once, in `cli.rs`'s `USAGE`.
//!
//! `export` is the only optional feature (on by default). Without it the
//! binary still inspects, validates and runs diag -- the last two drive the
//! whole decode pipeline -- and nothing links arrow, parquet or zstd.

#![forbid(unsafe_code)]

mod terminal;

use std::ffi::OsString;
use std::process::ExitCode;

/// Exit status for a command line the CLI cannot read (not UTF-8).
const EXIT_BAD_ARGS: u8 = 2;

fn main() -> ExitCode {
    quiet_caught_codec_panics();
    // `std::env::args()` panics on a non-UTF-8 argument; refuse it instead.
    let args = match utf8_args(std::env::args_os()) {
        Ok(args) => args,
        Err(bad) => {
            eprintln!("error: argument is not valid UTF-8: {bad:?}");
            return ExitCode::from(EXIT_BAD_ARGS);
        }
    };
    match vrfkit::run_cli(&args) {
        // Not always SUCCESS: `validate` returns its own code (`oracle::Verdict`).
        Ok(code) => ExitCode::from(code),
        // Usage can contain the trusted, multi-line help text. Its dynamic
        // arguments are escaped where that text is assembled.
        Err(vrfkit::ReplayError::Usage(message)) => {
            eprintln!("error: {message}");
            ExitCode::FAILURE
        }
        Err(e) => {
            eprintln!("error: {}", terminal::safe(&e.to_string()));
            ExitCode::FAILURE
        }
    }
}

/// Every argument as UTF-8, or the first one that is not.
fn utf8_args(args: impl Iterator<Item = OsString>) -> Result<Vec<String>, OsString> {
    args.map(OsString::into_string).collect()
}

/// vrf-container turns a panic inside the Oodle codec into an error that
/// carries the panic message, but the default hook would first print a
/// `panicked at` report that reads like a crash. The library leaves the
/// process-global hook alone; this binary owns it, so it drops the report for
/// panics located in `oozextract` and defers every other panic to the default.
fn quiet_caught_codec_panics() {
    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let in_codec = info
            .location()
            .is_some_and(|at| at.file().contains("oozextract"));
        if !in_codec {
            default(info);
        }
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utf8_arguments_pass_through() {
        let args = ["vrfkit", "inspect", "a b.vrf"].map(OsString::from);
        assert_eq!(
            utf8_args(args.into_iter()),
            Ok(vec!["vrfkit".into(), "inspect".into(), "a b.vrf".into()])
        );
    }

    #[cfg(unix)]
    fn invalid_utf8() -> OsString {
        use std::os::unix::ffi::OsStringExt;
        OsString::from_vec(vec![b'x', 0xFF, 0xFE])
    }

    #[cfg(windows)]
    fn invalid_utf8() -> OsString {
        use std::os::windows::ffi::OsStringExt;
        // A lone surrogate is not representable in UTF-8.
        OsString::from_wide(&[u16::from(b'x'), 0xD800])
    }

    #[test]
    fn a_non_utf8_argument_is_returned_not_a_panic() {
        let bad = invalid_utf8();
        let args = vec![OsString::from("vrfkit"), bad.clone()];
        assert_eq!(utf8_args(args.into_iter()), Err(bad));
    }
}
