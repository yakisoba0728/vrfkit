#![forbid(unsafe_code)]
mod consumer;
use consumer::{Bench, Result, ensure};
use serde_json::json;
use std::{
    env,
    fs::{self, File},
    io::Write,
    path::{Path, PathBuf},
    process::ExitCode,
};
use vrf_synth_suite::{generate, inventory, scale};

const HELP: &str = "vrf-synth identity
vrf-synth generate CASE|all NEW_DIR
vrf-synth scale BLOCKS NEW_DIR
vrf-synth [check] --cli PATH [--python PATH]
vrf-synth benchmark --cli PATH [--blocks N] [--repeats N] [--warmups N]
    [--candidate PATH] [--candidate-first] [--out NEW_FILE]
Gameplay and vrfview always run. The old --gameplay and --vrfview flags are accepted.";

fn publish(dir: &Path, id: &str, bytes: &[u8]) -> Result<()> {
    File::create_new(dir.join(format!("{id}.vrf")))?.write_all(bytes)?;
    Ok(())
}

fn identity() -> serde_json::Value {
    json!({
        "suite": env!("CARGO_PKG_VERSION"),
        "compiler": env!("GENERATOR_COMPILER"),
        "target": env!("GENERATOR_TARGET"),
        "profile": env!("GENERATOR_PROFILE"),
        "opt_level": env!("GENERATOR_OPT_LEVEL"),
        "arch": env::consts::ARCH,
        "os": env::consts::OS,
        "debug_assertions": cfg!(debug_assertions),
        "cases": inventory().collect::<Vec<_>>(),
    })
}

fn run() -> Result<()> {
    let args: Vec<_> = env::args_os()
        .skip(1)
        .map(|v| v.into_string().map_err(|_| "expected UTF-8 arguments"))
        .collect::<std::result::Result<_, _>>()?;
    let mut args = args.iter().map(String::as_str);
    let command = if args.clone().next() == Some("--cli") {
        "check"
    } else {
        args.next().ok_or(HELP)?
    };
    match command {
        "--help" | "-h" if args.len() == 0 => println!("{HELP}"),
        "identity" if args.len() == 0 => println!("{}", identity()),
        "generate" | "scale" if args.len() == 2 => {
            let id = args.next().unwrap();
            let dir = Path::new(args.next().unwrap());
            if command == "scale" {
                let blocks = id.parse::<u32>()?;
                ensure(
                    (1..=scale::MAX_BLOCKS).contains(&blocks),
                    "expected 1 to 20 blocks",
                )?;
                ensure(!dir.try_exists()?, "destination must be new")?;
                let bytes = scale::generate(blocks);
                let work = scale::witness(&bytes, blocks)?;
                fs::create_dir(dir)?;
                publish(dir, "scale", &bytes)?;
                println!("{}", serde_json::to_string(&work)?);
            } else {
                ensure(
                    id == "all" || inventory().any(|name| name == id),
                    "unknown recipe",
                )?;
                fs::create_dir(dir)?;
                for name in inventory().filter(|name| id == "all" || *name == id) {
                    publish(dir, name, &generate(name))?;
                }
            }
        }
        "check" | "conformance" | "benchmark" => {
            let bench = command == "benchmark";
            let mut opts = Bench::default();
            let (mut cli, mut python, mut out) = (None, None, None);
            let mut seen = std::collections::HashSet::new();
            while let Some(flag) = args.next() {
                ensure(seen.insert(flag), "duplicate option")?;
                let mut value = || {
                    args.next()
                        .filter(|v| !v.starts_with("--") && !v.is_empty())
                        .ok_or("missing option value")
                };
                match flag {
                    "--cli" => cli = Some(Path::new(value()?)),
                    "--python" if !bench => python = Some(PathBuf::from(value()?)),
                    "--gameplay" | "--vrfview" => (),
                    "--blocks" if bench => opts.blocks = value()?.parse()?,
                    "--warmups" if bench => opts.warmups = value()?.parse()?,
                    "--repeats" if bench => opts.repeats = value()?.parse()?,
                    "--candidate" if bench => opts.candidate = Some(PathBuf::from(value()?)),
                    "--candidate-first" if bench => opts.candidate_first = true,
                    "--out" if bench => out = Some(Path::new(value()?)),
                    _ => return Err(HELP.into()),
                }
            }
            let exe = cli.ok_or("supply --cli PATH")?;
            if let Some(path) = out {
                ensure(!path.try_exists()?, "report must be new")?;
            }
            let report = if bench {
                consumer::benchmark(exe, opts)?
            } else {
                consumer::check(exe, python)?
            };
            if let Some(path) = out {
                writeln!(File::create_new(path)?, "{report}")?;
            } else {
                println!("{report}");
            }
        }
        _ => return Err(HELP.into()),
    }
    Ok(())
}
fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("vrf-synth: {err}");
            ExitCode::FAILURE
        }
    }
}
