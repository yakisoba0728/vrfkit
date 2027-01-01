#![forbid(unsafe_code)]

use super::{CommandError, help::usage};
use crate::{command::safe, gameplay::timeline::EventMask};
use CommandError::Usage;

const REDACT: &str = "--redact-identifiers";
#[cfg(feature = "export")]
const RATE: &str = "--sample-hz requires an integer in 0..=1000";

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Mode {
    Normal,
    Detailed,
    Redacted,
}

impl Mode {
    fn for_report(hide: bool, detail: bool, flag: &str) -> Result<Self, CommandError> {
        match (hide, detail) {
            (true, true) => Err(Usage(format!("{REDACT} conflicts with {flag}"))),
            (true, false) => Ok(Self::Redacted),
            (false, true) => Ok(Self::Detailed),
            _ => Ok(Self::Normal),
        }
    }

    pub fn label(self, value: &str) -> &str {
        match self {
            Self::Redacted => "[redacted]",
            _ => value,
        }
    }
}

pub(super) enum Command<'a> {
    Help,
    Version,
    Scan {
        dir: Option<&'a str>,
        recursive: bool,
        json: bool,
        redact: bool,
    },
    Inspect {
        file: &'a str,
        redact: bool,
        json: bool,
    },
    Validate {
        file: &'a str,
        mode: Mode,
        json: bool,
    },
    Timeline {
        file: &'a str,
        mask: EventMask,
        partial: bool,
    },
    Diag {
        file: &'a str,
        mode: Mode,
        json: Option<&'a str>,
    },
    Gameplay {
        file: &'a str,
        json: bool,
    },
    #[cfg(feature = "export")]
    Export(crate::ExportRequest<'a>),
    #[cfg(feature = "export")]
    Viewer(Viewer<'a>),
}

#[cfg(feature = "export")]
pub(super) struct Viewer<'a> {
    pub file: &'a str,
    pub rate: crate::vrfview::SampleRate,
    pub gzip: bool,
    pub force: bool,
    pub out: Option<&'a str>,
}

impl<'a> Command<'a> {
    pub fn parse(argv: &'a [String]) -> Result<Self, CommandError> {
        let [_, command, tail @ ..] = argv else {
            return Err(Usage(usage()));
        };
        let name = command.as_str();
        match name {
            "help" | "-h" | "--help" => return Ok(Self::Help),
            "-V" | "--version" => return Ok(Self::Version),
            "scan" | "inspect" | "validate" | "diag" | "gameplay" | "timeline" => {}
            "export" | "vrfview" => {
                #[cfg(not(feature = "export"))]
                return Err(Usage(format!(
                    "{name} is not available: this binary was built without the `export` feature"
                )));
            }
            _ => {
                return Err(Usage(format!(
                    "unknown subcommand: {}\n{}",
                    safe(name),
                    usage()
                )));
            }
        }
        if let Some(request) = info(name, tail) {
            return Ok(request);
        }
        let args = Arguments { name, tail };
        let cmd = match name {
            "scan" => {
                let (dir, [recursive, json, redact], []) =
                    args.optional_input(["--recursive", "--json", "--redact"], [])?;
                Self::Scan {
                    dir,
                    recursive,
                    json,
                    redact,
                }
            }
            "inspect" => {
                let (file, [redact, json], []) = args.parse([REDACT, "--json"], [])?;
                Self::Inspect { file, redact, json }
            }
            "validate" => {
                let (file, [hide, detail, json], []) =
                    args.parse([REDACT, "--diagnostics", "--json"], [])?;
                let mode = Mode::for_report(hide, detail, "--diagnostics")?;
                if json && detail {
                    return Err(Usage("--json conflicts with --diagnostics".into()));
                }
                Self::Validate { file, mode, json }
            }
            "timeline" => {
                let (file, [json, partial], [selection]) = args.parse(
                    ["--json", "--partial"],
                    [(
                        "--categories",
                        "--categories requires a comma-separated list",
                    )],
                )?;
                if !json {
                    return Err(Usage("timeline requires --json".into()));
                }
                let mask = selection
                    .ok_or_else(|| Usage("timeline requires --categories <csv>".into()))?
                    .parse::<EventMask>()
                    .map_err(|e| Usage(format!("invalid --categories: {e}")))?;
                Self::Timeline {
                    file,
                    mask,
                    partial,
                }
            }
            "diag" => {
                let (file, [hide, detail], [json]) = args.parse(
                    [REDACT, "--include-payloads"],
                    [("--json", "--json requires a file path")],
                )?;
                let mode = Mode::for_report(hide, detail, "--include-payloads")?;
                Self::Diag { file, mode, json }
            }
            "gameplay" => {
                let (file, [json], []) = args.parse(["--json"], [])?;
                Self::Gameplay { file, json }
            }
            #[cfg(feature = "export")]
            "export" => {
                let (file, [checkpoints, serial, progress], [out, cancel]) = args.parse(
                    ["--checkpoints", "--low-resource", "--progress"],
                    [
                        ("--out", "--out requires a directory path"),
                        ("--cancel-file", "--cancel-file requires a path"),
                    ],
                )?;
                let dir = out.ok_or_else(|| Usage("export requires --out <dir>".into()))?;
                Self::Export(
                    crate::ExportRequest::new(file, dir)
                        .with_checkpoints(checkpoints)
                        .with_low_resource(serial)
                        .with_progress(progress)
                        .with_cancel_file(cancel.map(std::path::Path::new)),
                )
            }
            #[cfg(feature = "export")]
            "vrfview" => {
                let (file, [gzip, force], [rate, out]) = args.parse(
                    ["--gzip", "--force"],
                    [
                        ("--sample-hz", RATE),
                        ("--out", "--out requires a file path"),
                    ],
                )?;
                let rate = match rate {
                    None => crate::vrfview::SampleRate::default(),
                    Some(value) => value
                        .parse::<u16>()
                        .ok()
                        .and_then(|hz| crate::vrfview::SampleRate::try_from(hz).ok())
                        .ok_or_else(|| Usage(RATE.into()))?,
                };
                if force && out.is_none() {
                    return Err(Usage("--force requires --out <file>".into()));
                }
                Self::Viewer(Viewer {
                    file,
                    rate,
                    gzip,
                    force,
                    out,
                })
            }
            _ => unreachable!("command was checked before the information scan"),
        };
        Ok(cmd)
    }
}

// Help/version take precedence over malformed options. Historically, this
// scan skips values of some options even on commands that cannot use them.
fn info(name: &str, tail: &[String]) -> Option<Command<'static>> {
    let mut skip = false;
    for token in tail.iter().map(String::as_str).take_while(|s| *s != "--") {
        if skip {
            skip = false;
            continue;
        }
        match token {
            "-V" | "--version" => return Some(Command::Version),
            "-h" | "--help" => return Some(Command::Help),
            "--out" => skip = true,
            "--cancel-file" => skip = name != "vrfview",
            "--json" => skip = matches!(name, "diag" | "export"),
            "--categories" => skip = name == "timeline",
            "--sample-hz" => skip = name == "vrfview",
            _ => {}
        }
    }
    None
}

struct Arguments<'a> {
    name: &'a str,
    tail: &'a [String],
}

type Tokens<'a, T, const F: usize, const V: usize> = (T, [bool; F], [Option<&'a str>; V]);

impl<'a> Arguments<'a> {
    fn parse<const F: usize, const V: usize>(
        &self,
        switches: [&str; F],
        options: [(&str, &str); V],
    ) -> Result<Tokens<'a, &'a str, F, V>, CommandError> {
        let (input, flags, values) = self.optional_input(switches, options)?;
        let file = input.ok_or_else(|| Usage(format!("{} requires <file.vrf>", self.name)))?;
        Ok((file, flags, values))
    }

    fn optional_input<const F: usize, const V: usize>(
        &self,
        switches: [&str; F],
        options: [(&str, &str); V],
    ) -> Result<Tokens<'a, Option<&'a str>, F, V>, CommandError> {
        let find = |key: &str| options.iter().position(|(name, _)| key == *name);
        let mut args = self.tail.iter().map(String::as_str);
        let mut literal = false;
        let mut input = None;
        let mut flags = [false; F];
        let mut values = [None; V];
        while let Some(arg) = args.next() {
            if literal || !arg.starts_with('-') || arg == "-" {
                if input.replace(arg).is_some() {
                    return Err(self.surplus(arg, false));
                }
                continue;
            }
            if arg == "--" {
                literal = true;
                continue;
            }
            if let Some(i) = switches.iter().position(|s| arg == *s) {
                if std::mem::replace(&mut flags[i], true) {
                    return Err(Usage(format!("duplicate option: {arg}")));
                }
                continue;
            }
            let (key, inline) = split(arg);
            let Some(i) = find(key) else {
                return Err(self.surplus(arg, true));
            };
            if values[i].is_some() {
                return Err(Usage(format!("duplicate option: {key}")));
            }
            let path = match inline {
                Some(v) => Some(v),
                None => args
                    .next()
                    .filter(|v| *v != "--" && !switches.contains(v) && find(split(v).0).is_none()),
            };
            let value = path
                .filter(|v| !v.is_empty())
                .ok_or_else(|| Usage(options[i].1.into()))?;
            values[i] = Some(value);
        }
        Ok((input, flags, values))
    }

    fn surplus(&self, token: &str, hint: bool) -> CommandError {
        // Scan the entire tail, including a redaction flag following a typo.
        let private = match self.name {
            "scan" => self.tail.iter().any(|arg| arg == "--redact"),
            "vrfview" | "timeline" => true,
            "gameplay" => self.tail.iter().any(|arg| arg == "--json"),
            "validate" => self.tail.iter().any(|arg| arg == REDACT || arg == "--json"),
            "inspect" | "diag" => self.tail.iter().any(|arg| arg == REDACT),
            _ => false,
        };
        let mut text = format!("unknown {} option or surplus argument", self.name);
        if !private {
            text.push_str(": ");
            text.push_str(&safe(token));
        }
        if hint {
            text.push_str(" (use -- before a path that starts with '-')");
        }
        Usage(text)
    }
}

fn split(token: &str) -> (&str, Option<&str>) {
    match token.split_once('=') {
        Some((key, value)) => (key, Some(value)),
        None => (token, None),
    }
}
