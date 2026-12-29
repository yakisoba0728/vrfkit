//! Argument parsing -- hand-rolled, no external dependencies.

#[cfg(feature = "export")]
use std::io::IsTerminal;
use std::io::{self, Write};

use crate::error::CliError;
use crate::inspect;
use crate::oracle;
use crate::terminal::safe;

const USAGE: &[&str] = &[
    "vrfkit -- VALORANT replay (.vrf) toolkit

USAGE:
    vrfkit inspect  <file.vrf> [--redact-identifiers] [--json]
    vrfkit validate <file.vrf> [--diagnostics | --redact-identifiers]
    vrfkit gameplay <file.vrf> [--json]
    vrfkit diag     <file.vrf> [--json <path>] [--include-payloads | --redact-identifiers]
",
    #[cfg(feature = "export")]
    "    vrfkit vrfview  <file.vrf> [--sample-hz <rate>] [--gzip] [--out <file> [--force]]
    vrfkit export   <file.vrf> --out <dir> [--checkpoints] [--low-resource]
                    [--progress] [--cancel-file <path>]
",
    "    vrfkit --help | -h       Print this text (also `vrfkit <subcommand> --help`)
    vrfkit --version | -V    Print the vrfkit version (also after a subcommand)

SUBCOMMANDS:
    inspect   Print replay info, header, branch, and chunk summary
              --redact-identifiers  Hide friendly name, session GUID and timestamp
              --json  Print every header and info field as one JSON document
                      instead of the text summary
    validate  Run the RepLayout grammar oracle on every ReplayData content
              block. Exits 0 on a pass, 1 on any counted failure, and 2
              when the file carried no content blocks to check.
              --redact-identifiers  Hide paths, branch and detailed event text
              --diagnostics  Print full context for every malformed/skipped event
    gameplay  Summarize the roster, rounds, spike, deaths and reward updates
              --json  Print a main-stream report with replay-local references.
                      Account identifiers and player names are omitted.
    diag      Walk ReplayData and every Checkpoint chunk and aggregate every
              stream failure (kind, cause, group, function count, handle)
              into one bounded JSON document. Writes no table.
              --json  Write the aggregate to a file instead of stdout
              --redact-identifiers  Hide paths and branch and omit raw samples
              --include-payloads  Include bounded raw payload samples
",
    #[cfg(feature = "export")]
    "    vrfview   Write a redacted vrfview v1 JSON bundle to stdout
              --sample-hz  Integer 1 to 1000 for movement sampling (default 12)
                           or 0 for all distinct timestamps
              --gzip       Write reproducible gzip (terminal output is refused)
              --out        Stage and publish a new file instead of using stdout.
                           Only --gzip selects compression, regardless of suffix.
              --force      Replace an existing regular file with --out.
                           Replay files and symbolic links are refused.
    export    Write six Parquet tables (fields, movement, actors,
              net_guids, events, partials) + manifest.json into --out,
              which must be new, empty or hold only export output:
              anything else in it is refused, never deleted
              --low-resource  Decode and write serially on one thread
              --progress     Print file progress and export stages to stderr
              --cancel-file  Stop before publication if this path appears
              --checkpoints  Also parse Checkpoint chunks into
                             checkpoint_fields, checkpoint_actors,
                             checkpoint_net_guids, checkpoint_blocks,
                             checkpoint_guid_entries, checkpoint_export_groups and
                             checkpoint_export_fields
                             Parquet tables. Off by default: the
                             snapshots are ~10% of the file and a separate
                             read. fields, movement, actors, net_guids and
                             events are unaffected either way; checkpoint
                             partial rejections, if any, are added to
                             partials.
",
];

/// Dispatch one command line and return its exit code: 0, except that
/// `validate` is an oracle and returns its own, so `Ok` does not mean "clean".
/// See [`oracle::Verdict`].
pub fn run(args: &[String]) -> Result<u8, CliError> {
    if args.len() < 2 {
        return Err(CliError::Usage(USAGE.concat()));
    }

    let subcommand = args[1].as_str();
    if SUBCOMMANDS.contains(&subcommand) {
        match info_request(subcommand, &args[2..]) {
            Some(InfoRequest::Help) => {
                writeln!(io::stdout(), "{}", USAGE.concat())?;
                return Ok(0);
            }
            Some(InfoRequest::Version) => {
                print_version()?;
                return Ok(0);
            }
            None => {}
        }
    }

    match subcommand {
        "inspect" => {
            let (file, [redact_identifiers, json], []) =
                parse(args, ["--redact-identifiers", "--json"], [])?;
            let result = inspect::run(file, redact_identifiers, json);
            public_result(result, redact_identifiers)
        }
        "validate" => {
            let (file, [diagnostics, redact], []) =
                parse(args, ["--diagnostics", "--redact-identifiers"], [])?;
            let mode = ReportMode::new(redact, diagnostics, "--diagnostics")?;
            mode.finish(oracle::run(file, mode))
                .map(oracle::Verdict::exit_code)
        }
        "gameplay" => {
            let (file, [json], []) = parse(args, ["--json"], [])?;
            public_result(crate::gameplay_cli::run(file, json), json)
        }
        "diag" => {
            let (file, [include_payloads, redact], [json]) = parse(
                args,
                ["--include-payloads", "--redact-identifiers"],
                [("--json", "--json requires a file path")],
            )?;
            let mode = ReportMode::new(redact, include_payloads, "--include-payloads")?;
            mode.finish(crate::diagnose::run(file, json, mode))
                .map(|()| 0)
        }
        #[cfg(feature = "export")]
        "export" => export(args).map(|()| 0),
        #[cfg(feature = "export")]
        "vrfview" => vrfview(args, io::stdout().is_terminal()).map(|()| 0),
        #[cfg(not(feature = "export"))]
        "export" | "vrfview" => Err(CliError::Usage(format!(
            "{subcommand} is not available: this binary was built without the `export` feature"
        ))),
        "help" | "--help" | "-h" => {
            writeln!(io::stdout(), "{}", USAGE.concat())?;
            Ok(0)
        }
        "--version" | "-V" => {
            print_version()?;
            Ok(0)
        }
        other => Err(CliError::Usage(format!(
            "unknown subcommand: {}\n{}",
            safe(other),
            USAGE.concat()
        ))),
    }
}

/// Keep raw diagnostics and identifier redaction mutually exclusive, including
/// when choosing which samples to retain during the walk.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ReportMode {
    Standard,
    Detailed,
    Redacted,
}

impl ReportMode {
    fn new(redact: bool, detailed: bool, option: &str) -> Result<Self, CliError> {
        match (redact, detailed) {
            (true, true) => Err(CliError::Usage(format!(
                "--redact-identifiers conflicts with {option}"
            ))),
            (true, false) => Ok(Self::Redacted),
            (false, true) => Ok(Self::Detailed),
            (false, false) => Ok(Self::Standard),
        }
    }

    pub(crate) fn label(self, text: &str) -> &str {
        if self == Self::Redacted {
            "[redacted]"
        } else {
            text
        }
    }

    fn finish<T>(self, result: Result<T, CliError>) -> Result<T, CliError> {
        if self != Self::Redacted {
            return result;
        }
        result.map_err(|error| match error {
            CliError::Checkpoint { .. } => CliError::Redacted("invalid replay checkpoint"),
            CliError::CheckpointSchema { .. } => CliError::Redacted("invalid checkpoint schema"),
            CliError::Usage(_) => CliError::Redacted("invalid command options"),
            other => other.redacted(),
        })
    }
}

fn public_result(result: Result<(), CliError>, redact: bool) -> Result<u8, CliError> {
    result
        .map(|()| 0)
        .map_err(|e| if redact { e.redacted() } else { e })
}

const SUBCOMMANDS: &[&str] = &[
    "inspect",
    "validate",
    "gameplay",
    "diag",
    #[cfg(feature = "export")]
    "export",
    #[cfg(feature = "export")]
    "vrfview",
];

/// Every option that takes the next argument as its value, whatever it looks
/// like. `--json` is one for `diag` (a path) and a flag for `inspect` and `gameplay`.
fn valued_options(subcommand: &str) -> &'static [&'static str] {
    if subcommand == "vrfview" {
        &["--sample-hz", "--out"]
    } else if matches!(subcommand, "inspect" | "gameplay") {
        &["--out", "--cancel-file"]
    } else {
        &["--json", "--out", "--cancel-file"]
    }
}

fn print_version() -> io::Result<()> {
    writeln!(io::stdout(), "vrfkit {}", env!("CARGO_PKG_VERSION"))
}

/// What a help or version flag after a subcommand asks for.
#[derive(Debug, PartialEq, Eq)]
enum InfoRequest {
    Help,
    Version,
}

/// The first `--help`/`-h` or `--version`/`-V` standing where the file or a
/// flag may stand. A valued option's value is skipped, so `--json -h` and
/// `--out -V` still name a path, and nothing after `--` counts; a replay
/// literally named `-h` or `-V` is reached as `./-h` or `./-V`, or after `--`.
fn info_request(subcommand: &str, rest: &[String]) -> Option<InfoRequest> {
    let valued_options = valued_options(subcommand);
    // A missing path must not hide the end marker from the information scan.
    let mut rest = rest.iter().take_while(|arg| arg.as_str() != "--");
    while let Some(arg) = rest.next() {
        match arg.as_str() {
            valued if valued_options.contains(&valued) => {
                rest.next();
            }
            "--help" | "-h" => return Some(InfoRequest::Help),
            "--version" | "-V" => return Some(InfoRequest::Version),
            _ => {}
        }
    }
    None
}

/// The input path, whether each flag was given, and each valued option's value.
type Parsed<'a, const F: usize, const V: usize> = (&'a str, [bool; F], [Option<&'a str>; V]);

/// Split `<subcommand> [options] <file.vrf> [options]`: the file and the
/// options may come in any order. Each of `flags` may appear once. Each of
/// `valued` may appear once, as `--option value` or `--option=value`; the
/// space form takes the next argument as its value unless it names another
/// option of this command or is `--`, and the pair's second element is the
/// message when there is none. `--` ends the options: the one argument after
/// it is the file, whatever it looks like. Anything else is refused.
fn parse<'a, const F: usize, const V: usize>(
    args: &'a [String],
    flags: [&str; F],
    valued: [(&str, &str); V],
) -> Result<Parsed<'a, F, V>, CliError> {
    let (mut set, mut values) = ([false; F], [None; V]);
    let mut file: Option<&'a str> = None;
    let mut options_ended = false;
    // Recognize both spellings when considering the next token as a path.
    let option = |arg: &'a str| {
        let (key, value) = arg
            .split_once('=')
            .map_or((arg, None), |(k, v)| (k, Some(v)));
        let index = valued.iter().position(|(name, _)| *name == key)?;
        Some((index, value))
    };
    let mut rest = args[2..].iter();
    while let Some(arg) = rest.next() {
        let surplus = |arg: &str, options_ended: bool| {
            let hint = if !options_ended && arg.starts_with('-') && arg != "-" {
                " (use -- before a path that starts with '-')"
            } else {
                ""
            };
            let sensitive = match args[1].as_str() {
                "vrfview" => true,
                "gameplay" => args[2..].iter().any(|v| v == "--json"),
                "inspect" | "validate" | "diag" => {
                    args[2..].iter().any(|v| v == "--redact-identifiers")
                }
                _ => false,
            };
            let detail = if sensitive {
                String::new()
            } else {
                format!(": {}", safe(arg))
            };
            CliError::Usage(format!(
                "unknown {} option or surplus argument{detail}{hint}",
                args[1]
            ))
        };
        let duplicate = |name: &str| CliError::Usage(format!("duplicate option: {name}"));
        if !options_ended && arg == "--" {
            options_ended = true;
        } else if options_ended || !arg.starts_with('-') || arg == "-" {
            if file.replace(arg.as_str()).is_some() {
                return Err(surplus(arg, options_ended));
            }
        } else if let Some(i) = flags.iter().position(|flag| arg == flag) {
            if set[i] {
                return Err(duplicate(arg));
            }
            set[i] = true;
        } else if let Some((i, inline)) = option(arg) {
            let (name, missing) = valued[i];
            if values[i].is_some() {
                return Err(duplicate(name));
            }
            let value = inline
                .or_else(|| {
                    rest.next()
                        .map(String::as_str)
                        .filter(|v| *v != "--" && !flags.contains(v) && option(v).is_none())
                })
                .filter(|v| !v.is_empty())
                .ok_or_else(|| CliError::Usage(missing.to_string()))?;
            values[i] = Some(value);
        } else {
            return Err(surplus(arg, options_ended));
        }
    }
    let file = file.ok_or_else(|| CliError::Usage(format!("{} requires <file.vrf>", args[1])))?;
    Ok((file, set, values))
}

#[cfg(feature = "export")]
fn export(args: &[String]) -> Result<(), CliError> {
    let (file, [checkpoints, serial, progress], [out_dir, cancel]) = parse(
        args,
        ["--checkpoints", "--low-resource", "--progress"],
        [
            ("--out", "--out requires a directory path"),
            ("--cancel-file", "--cancel-file requires a path"),
        ],
    )?;
    let out_dir =
        out_dir.ok_or_else(|| CliError::Usage("export requires --out <dir>".to_string()))?;
    crate::driver::run(
        file,
        out_dir,
        crate::driver::Options {
            checkpoints,
            serial,
            progress,
            cancel: cancel.map(std::path::Path::new),
        },
    )
}

#[cfg(feature = "export")]
fn vrfview(args: &[String], terminal: bool) -> Result<(), CliError> {
    const RATE: &str = "--sample-hz requires an integer in 0..=1000";
    let (file, [gzip, force], [rate, path]) = parse(
        args,
        ["--gzip", "--force"],
        [
            ("--sample-hz", RATE),
            ("--out", "--out requires a file path"),
        ],
    )?;
    let mut options = crate::vrfview::Options::default();
    if let Some(rate) = rate {
        options = rate
            .parse()
            .ok()
            .and_then(|hz| options.with_sample_hz(hz).ok())
            .ok_or_else(|| CliError::Usage(RATE.to_owned()))?;
    }
    if force && path.is_none() {
        return Err(CliError::Usage("--force requires --out <file>".into()));
    }
    if gzip && terminal && path.is_none() {
        return Err(CliError::Usage(
            "refusing --gzip output to a terminal, redirect stdout to a file or pipe".into(),
        ));
    }
    let destination = path
        .map(|path| viewer_output::Destination::new(file, path, force))
        .transpose()?;
    let (bundle, _) = options
        .read_path(file)
        .map_err(|e| CliError::from_read(e).redacted())?;
    let write = |sink: &mut dyn Write| -> io::Result<()> {
        let mut out = io::BufWriter::new(sink);
        if gzip {
            bundle.write_gzip(out)
        } else {
            bundle.write_json(&mut out)?;
            writeln!(out)?;
            out.flush()
        }
    };
    match destination {
        Some(destination) => destination.publish(write),
        None => Ok(write(&mut io::stdout().lock())?),
    }
}

#[cfg(feature = "export")]
mod viewer_output {
    use super::{CliError, Write, io};
    use crate::diagnose::usable_parent;
    use std::ffi::OsStr;
    use std::fs::{self, File, OpenOptions};
    use std::io::{ErrorKind, Read};
    use std::path::{Path, PathBuf};

    const UNAVAILABLE: CliError = CliError::Redacted("cannot access --out destination");
    const EXISTS: CliError =
        CliError::Redacted("--out already exists, use --force to replace a regular file");
    const INVALID: CliError =
        CliError::Redacted("--out must name a regular file, symbolic links are refused");
    const REPLAY: CliError = CliError::Redacted("--out must not overwrite a replay");

    // A canonical Windows parent can add a verbatim prefix. Reject DOS devices,
    // streams and names which would change meaning without that prefix.
    #[cfg(windows)]
    fn reserved(name: &str) -> bool {
        let base = name
            .split('.')
            .next()
            .unwrap_or_default()
            .trim_end_matches(' ');
        let port = base
            .strip_prefix("com")
            .or_else(|| base.strip_prefix("lpt"));
        name.ends_with([' ', '.'])
            || name.chars().any(|c| c < ' ' || r#"<>:"|?*"#.contains(c))
            || matches!(base, "con" | "prn" | "aux" | "nul" | "conin$" | "conout$")
            || port.is_some_and(|s| {
                s.chars().count() == 1 && "123456789\u{b9}\u{b2}\u{b3}".contains(s)
            })
    }

    pub(super) struct Destination {
        path: PathBuf,
        force: bool,
    }

    struct Cleanup<'a>(Option<&'a Path>);

    impl Drop for Cleanup<'_> {
        fn drop(&mut self) {
            if let Some(path) = self.0 {
                let _ = fs::remove_file(path);
            }
        }
    }

    impl Destination {
        pub(super) fn new(input: &str, output: &str, force: bool) -> Result<Self, CliError> {
            let path = Path::new(output);
            let name = path.file_name().and_then(OsStr::to_str).ok_or(INVALID)?;
            // Path::file_name silently strips a final slash or "/.".
            if !output.ends_with(name) {
                return Err(INVALID);
            }
            let lower = name.to_ascii_lowercase();
            let trimmed = lower.trim_end_matches([' ', '.']);
            if trimmed.ends_with(".vrf") || trimmed.ends_with(".replay") {
                return Err(REPLAY);
            }
            #[cfg(windows)]
            if reserved(&lower) {
                return Err(INVALID);
            }
            let parent = fs::canonicalize(usable_parent(path)).map_err(|_| UNAVAILABLE)?;
            let path = parent.join(name);
            if fs::canonicalize(input).map_err(|e| CliError::Io(e).redacted())? == path {
                return Err(REPLAY);
            }
            let destination = Self { path, force };
            destination.check()?;
            Ok(destination)
        }

        // Check both before processing the replay and immediately before publication.
        fn check(&self) -> Result<(), CliError> {
            let metadata = match fs::symlink_metadata(&self.path) {
                Ok(metadata) => metadata,
                Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
                Err(_) => return Err(UNAVAILABLE),
            };
            if !metadata.is_file() {
                return Err(INVALID);
            }
            if !self.force {
                return Err(EXISTS);
            }
            // Also covers hard links or another replay with an unrelated name.
            if metadata.len() >= 4 {
                let mut prefix = [0; 4];
                File::open(&self.path)
                    .and_then(|mut file| file.read_exact(&mut prefix))
                    .map_err(|_| UNAVAILABLE)?;
                if u32::from_le_bytes(prefix) == vrf_container::FILE_MAGIC {
                    return Err(REPLAY);
                }
            }
            Ok(())
        }

        pub(super) fn publish(
            self,
            write: impl FnOnce(&mut dyn Write) -> io::Result<()>,
        ) -> Result<(), CliError> {
            let mut options = OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)]
            std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
            for attempt in 0..64 {
                let name = format!(".vrfkit-view-{}-{attempt}.tmp", std::process::id());
                if self
                    .path
                    .file_name()
                    .is_some_and(|n| n.eq_ignore_ascii_case(OsStr::new(&name)))
                {
                    continue;
                }
                let temp = self.path.with_file_name(name);
                // Declare cleanup first so an unwinding writer closes the file first on Windows.
                let mut cleanup = Cleanup(None);
                let mut file = match options.open(&temp) {
                    Ok(file) => file,
                    Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
                    Err(_) => return Err(UNAVAILABLE),
                };
                cleanup.0 = Some(&temp);
                let result = write(&mut file).and_then(|()| file.sync_all());
                drop(file); // Close before either publication or cleanup on Windows.
                result.map_err(|_| CliError::Redacted("cannot write --out file"))?;
                self.check()?;
                let failed = CliError::Redacted("cannot publish --out file");
                if self.force {
                    fs::rename(&temp, &self.path).map_err(|_| failed)?;
                    cleanup.0 = None;
                } else {
                    // Atomic create-if-absent even if a competing writer won after check().
                    fs::hard_link(&temp, &self.path).map_err(|e| match e.kind() {
                        ErrorKind::AlreadyExists => EXISTS,
                        _ => failed,
                    })?;
                }
                return Ok(());
            }
            Err(UNAVAILABLE)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Refusals are usage errors raised before the file is opened; an
    /// accepted command line gets as far as opening the missing file.
    #[test]
    fn unknown_surplus_and_duplicate_arguments_are_refused_before_the_file() {
        const REDACT: &str = "--redact-identifiers";
        const CP: &str = "--checkpoints";
        let mut cases: Vec<(&[&str], bool)> = vec![
            (&["inspect", "m.vrf", "extra"], true),
            (&["inspect", "m.vrf", REDACT], false),
            (&["inspect", "m.vrf", REDACT, REDACT], true),
            (&["gameplay", "m.vrf", "--json"], false),
            (&["gameplay", "--json", "m.vrf", "--json"], true),
            (&["gameplay", "--json=out", "m.vrf"], true),
            (&["validate", "m.vrf", "--unknown"], true),
            (&["validate", "m.vrf", "other.vrf"], true),
        ];
        if cfg!(feature = "export") {
            cases.push((&["export", "m.vrf", "--out", "a", "--out", "b"], true));
            cases.push((&["export", "m.vrf", "--out", "o", CP, CP], true));
            cases.push((&["export", "m.vrf", "--out", CP], true));
            cases.push((
                &[
                    "export",
                    "m.vrf",
                    "--out",
                    "o",
                    "--cancel-file",
                    "--progress",
                ],
                true,
            ));
        }
        for (args, refused) in cases {
            let argv: Vec<String> = ["vrfkit"]
                .iter()
                .chain(args)
                .map(|a| a.to_string())
                .collect();
            match run(&argv) {
                Err(CliError::Usage(_)) if refused => {}
                Err(CliError::Io(_)) if !refused => {}
                other => panic!("{args:?}: {other:?}"),
            }
        }
    }

    #[cfg(feature = "export")]
    #[test]
    fn compressed_terminal_output_is_refused_before_opening_the_replay() {
        let args = argv(&["vrfview", "missing.vrf", "--gzip"]);
        assert!(matches!(
            vrfview(&args, true),
            Err(CliError::Usage(s)) if s.contains("--gzip") && s.contains("redirect stdout to a file or pipe")
        ));
        assert!(matches!(vrfview(&args, false), Err(CliError::Io(_))));
        assert!(matches!(vrfview(&args[..3], true), Err(CliError::Io(_))));
        let file = argv(&["vrfview", "missing.vrf", "--gzip", "--out", "bundle"]);
        assert!(matches!(vrfview(&file, true), Err(CliError::Io(_))));
    }

    #[cfg(feature = "export")]
    #[test]
    fn viewer_staging_cleans_partial_writes_and_rechecks_the_destination() {
        use std::fs;
        let dir = vrf_testkit::TestDir::temp();
        let source = dir.join("source");
        let output = dir.join("bundle");
        let replay = vrf_testkit::replay_preamble();
        fs::write(&source, &replay).unwrap();
        let prepare = |force| {
            viewer_output::Destination::new(
                source.to_str().unwrap(),
                output.to_str().unwrap(),
                force,
            )
            .unwrap()
        };
        let destination = prepare(false);
        let error = destination
            .publish(|sink| {
                sink.write_all(b"staged")?;
                fs::write(&output, b"new owner")
            })
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            "--out already exists, use --force to replace a regular file"
        );
        assert_eq!(fs::read(&output).unwrap(), b"new owner");
        let error = prepare(true)
            .publish(|sink| {
                sink.write_all(b"partial")?;
                Err(io::Error::other("private-canary"))
            })
            .unwrap_err();
        assert_eq!(error.to_string(), "cannot write --out file");
        assert_eq!(fs::read(&output).unwrap(), b"new owner");
        let interrupted = prepare(true);
        let result = std::panic::catch_unwind(|| {
            interrupted.publish(|sink| {
                sink.write_all(b"partial")?;
                panic!("interrupted writer")
            })
        });
        assert!(result.is_err());
        assert_eq!(fs::read(&output).unwrap(), b"new owner");
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 2);
        let error = prepare(true)
            .publish(|sink| {
                sink.write_all(b"staged")?;
                fs::write(&output, &replay)
            })
            .unwrap_err();
        assert_eq!(error.to_string(), "--out must not overwrite a replay");
        assert_eq!(fs::read(&output).unwrap(), replay);
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 2);
    }

    #[cfg(feature = "export")]
    #[test]
    fn viewer_staging_leaves_preexisting_files_untouched() {
        use std::fs;
        let dir = vrf_testkit::TestDir::temp();
        let source = dir.join("input");
        let pid = std::process::id();
        let reserved = dir.join(format!(".vrfkit-view-{pid}-0.tmp"));
        let dest = dir.join(format!(".vrfkit-view-{pid}-1.tmp"));
        fs::write(&source, b"source").unwrap();
        fs::write(&reserved, b"keep").unwrap();
        let output = viewer_output::Destination::new(
            source.to_str().unwrap(),
            dest.to_str().unwrap(),
            false,
        )
        .unwrap();
        output
            .publish(|sink| {
                assert!(!dest.exists());
                sink.write_all(b"complete")
            })
            .unwrap();
        assert_eq!(fs::read(&reserved).unwrap(), b"keep");
        assert_eq!(fs::read(&dest).unwrap(), b"complete");
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 3);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(fs::metadata(dest).unwrap().permissions().mode() & 0o077, 0);
        }
    }

    #[cfg(all(windows, feature = "export"))]
    #[test]
    fn viewer_closes_staging_file_when_windows_denies_replacement() {
        use std::fs::{self, OpenOptions};
        use std::os::windows::fs::OpenOptionsExt;

        let dir = vrf_testkit::TestDir::temp();
        let source = dir.join("input");
        let dest = dir.join("private-canary");
        fs::write(&source, b"source").unwrap();
        fs::write(&dest, b"old").unwrap();
        let destination =
            viewer_output::Destination::new(source.to_str().unwrap(), dest.to_str().unwrap(), true)
                .unwrap();
        let locked = OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&dest)
            .unwrap();
        let err = destination
            .publish(|sink| sink.write_all(b"staged"))
            .unwrap_err();
        assert_eq!(err.to_string(), "cannot publish --out file");
        drop(locked);
        assert_eq!(fs::read(dest).unwrap(), b"old");
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 2);
    }

    fn argv(args: &[&str]) -> Vec<String> {
        ["vrfkit"]
            .iter()
            .chain(args)
            .map(|a| a.to_string())
            .collect()
    }

    /// The file and the options may come in any order, a valued option takes
    /// `--name value` or `--name=value`, and `--` makes the next argument the
    /// file whatever it looks like.
    #[test]
    fn the_file_and_options_parse_in_any_order() {
        const FLAGS: [&str; 1] = ["--checkpoints"];
        let valued = [("--out", "--out requires a directory path")];
        let cases: [(&[&str], &str, bool, Option<&str>); 8] = [
            (
                &["export", "m.vrf", "--out", "o"],
                "m.vrf",
                false,
                Some("o"),
            ),
            (
                &["export", "--out", "o", "m.vrf"],
                "m.vrf",
                false,
                Some("o"),
            ),
            (&["export", "--out=o", "m.vrf"], "m.vrf", false, Some("o")),
            (&["export", "m.vrf", "--out=o"], "m.vrf", false, Some("o")),
            (
                &["export", "--checkpoints", "m.vrf", "--out", "o"],
                "m.vrf",
                true,
                Some("o"),
            ),
            (&["export", "--", "-weird.vrf"], "-weird.vrf", false, None),
            (
                &["export", "--out", "o", "--", "--out"],
                "--out",
                false,
                Some("o"),
            ),
            (&["export", "--out=-x", "m.vrf"], "m.vrf", false, Some("-x")),
        ];
        for (args, file, checkpoints, out) in cases {
            let args = argv(args);
            let (got, [cp], [got_out]) = parse(&args, FLAGS, valued).unwrap_or_else(|error| {
                panic!("{args:?}: {error:?}");
            });
            assert_eq!((got, cp, got_out), (file, checkpoints, out), "{args:?}");
        }
    }

    fn usage_message(args: &[&str]) -> String {
        let args = argv(args);
        match parse(
            &args,
            ["--checkpoints"],
            [("--out", "--out requires a directory path")],
        ) {
            Err(CliError::Usage(message)) => message,
            Err(other) => panic!("{args:?}: {other:?}"),
            Ok(parsed) => panic!("{args:?} was accepted: {parsed:?}"),
        }
    }

    #[test]
    fn reordering_keeps_every_refusal() {
        assert_eq!(usage_message(&["export"]), "export requires <file.vrf>");
        assert_eq!(
            usage_message(&["export", "--checkpoints"]),
            "export requires <file.vrf>"
        );
        assert_eq!(
            usage_message(&["export", "--"]),
            "export requires <file.vrf>"
        );
        assert_eq!(
            usage_message(&["export", "a.vrf", "b.vrf"]),
            "unknown export option or surplus argument: b.vrf"
        );
        assert_eq!(
            usage_message(&["export", "a.vrf", "--", "b.vrf"]),
            "unknown export option or surplus argument: b.vrf"
        );
        assert_eq!(
            usage_message(&["export", "a.vrf", "--bogus"]),
            "unknown export option or surplus argument: --bogus (use -- before a path that starts with '-')"
        );
        assert_eq!(
            usage_message(&["export", "a.vrf", "--checkpoints=1"]),
            "unknown export option or surplus argument: --checkpoints=1 (use -- before a path that starts with '-')"
        );
        assert_eq!(
            usage_message(&["inspect", "-x.vrf"]),
            "unknown inspect option or surplus argument: -x.vrf (use -- before a path that starts with '-')"
        );
        assert_eq!(
            usage_message(&["export", "a.vrf", "--checkpoints", "--checkpoints"]),
            "duplicate option: --checkpoints"
        );
        assert_eq!(
            usage_message(&["export", "a.vrf", "--out", "a", "--out=b"]),
            "duplicate option: --out"
        );
        for missing in [
            &["export", "a.vrf", "--out"][..],
            &["export", "a.vrf", "--out", "--checkpoints"],
            &["export", "a.vrf", "--out", "--"],
            &["export", "a.vrf", "--out="],
            &["export", "a.vrf", "--out", ""],
            &["export", "a.vrf", "--out", "--out=elsewhere"],
        ] {
            assert_eq!(usage_message(missing), "--out requires a directory path");
        }
    }

    /// Nothing after `--` is an info request, and a value never is one.
    #[test]
    fn the_end_of_options_hides_info_flags() {
        let rest = |args: &[&str]| args.iter().map(|a| a.to_string()).collect::<Vec<_>>();
        assert_eq!(info_request("export", &rest(&["--", "-V"])), None);
        assert_eq!(info_request("export", &rest(&["--out", "--", "-h"])), None);
        assert_eq!(info_request("diag", &rest(&["--json", "--", "-V"])), None);
        assert_eq!(
            info_request("export", &rest(&["-V", "--"])),
            Some(InfoRequest::Version)
        );
        assert_eq!(info_request("export", &rest(&["--out=-V", "m.vrf"])), None);
    }

    /// Help and version flags are found wherever the file or a flag may
    /// stand, the first one wins, and a valued option's value never counts.
    #[test]
    fn info_flags_are_found_outside_valued_option_values() {
        use InfoRequest::{Help, Version};
        let cases: [(&[&str], Option<InfoRequest>); 10] = [
            (&["-V"], Some(Version)),
            (&["m.vrf", "--version"], Some(Version)),
            (&["m.vrf", "--checkpoints", "-V"], Some(Version)),
            (&["m.vrf", "-h", "-V"], Some(Help)),
            (&["m.vrf", "-V", "--help"], Some(Version)),
            (&["m.vrf", "--out", "-V"], None),
            (&["m.vrf", "--json", "--version"], None),
            (&["m.vrf", "--out", "-V", "-V"], Some(Version)),
            (&["./-V"], None),
            (&["m.vrf", "-v"], None),
        ];
        for (rest, expected) in cases {
            let rest: Vec<String> = rest.iter().map(|a| a.to_string()).collect();
            assert_eq!(info_request("diag", &rest), expected, "{rest:?}");
        }
    }
}
