#![forbid(unsafe_code)]

//! Preserve OS paths while requiring Unicode for textual option values.

use crate::Result;
use std::collections::BTreeSet;
use std::ffi::OsString;
use std::path::PathBuf;

pub const USAGE: &str = concat!(
    "usage: extract-component-classes <PAKS_DIR> [--format tsv|json] ",
    "[--kind all|gen_variable|cdo_subobject] [--name NAME]... [--jobs N] [--out FILE]\n",
    "--out must be outside PAKS_DIR"
);

#[derive(Debug)]
pub struct Options {
    pub paks: PathBuf,
    pub out: Option<PathBuf>,
    pub kind: Option<String>,
    pub names: BTreeSet<String>,
    pub jobs: usize,
    pub json: bool,
}

fn text(arg: OsString) -> Result<String> {
    arg.into_string()
        .map_err(|bad| format!("argument is not valid UTF-8: {bad:?}"))
}

pub fn parse(mut args: impl Iterator<Item = OsString>) -> Result<Options> {
    let mut paks = None;
    let mut out = None;
    let mut kind = None;
    let mut names = BTreeSet::new();
    let mut jobs = std::thread::available_parallelism()
        .map_or(4, usize::from)
        .min(16);
    let mut json = false;
    while let Some(arg) = args.next() {
        let flag = arg.to_str().unwrap_or_default();
        let mut value = || args.next().ok_or_else(|| format!("{flag} needs a value"));
        match flag {
            "--format" => {
                json = match text(value()?)?.as_str() {
                    "tsv" => false,
                    "json" => true,
                    s => return Err(format!("unknown --format {s}")),
                }
            }
            "--kind" => {
                let k = text(value()?)?;
                kind = match k.as_str() {
                    "all" => None,
                    "gen_variable" | "cdo_subobject" => Some(k),
                    _ => return Err(format!("unknown --kind {k}")),
                };
            }
            "--jobs" => {
                jobs = text(value()?)?
                    .parse()
                    .ok()
                    .filter(|&j| j > 0)
                    .ok_or("--jobs needs a positive number")?;
            }
            "--name" => {
                names.insert(text(value()?)?);
            }
            "--out" => out = Some(PathBuf::from(value()?)),
            "--help" | "-h" => return Err(String::new()),
            _ if flag.starts_with("--") => return Err(format!("unknown option {flag}")),
            _ if paks.is_some() => return Err("more than one PAKS_DIR given".into()),
            _ => paks = Some(PathBuf::from(arg)),
        }
    }
    let paks = paks.ok_or("PAKS_DIR is required")?;
    Ok(Options {
        paks,
        out,
        kind,
        names,
        jobs,
        json,
    })
}
