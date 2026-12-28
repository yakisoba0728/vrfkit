//! One purpose per invocation. The CLI accepts no source file.
#![forbid(unsafe_code)]
use std::{env, fs, path::Path, process::ExitCode};
use vrf_synth_suite::{CASES, CONTROLS, generate, scale};
fn run() -> Result<(), &'static str> {
    let args: Vec<_> = env::args().skip(1).collect();
    if args == ["identity"] {
        let build = serde_json::json!({
            "compiler":env!("SYNTH_COMPILER"),
            "target":env!("SYNTH_TARGET"),
            "profile":env!("SYNTH_PROFILE"),
            "opt_level":env!("SYNTH_OPT_LEVEL"),
            "suite":env!("CARGO_PKG_VERSION")
        });
        println!("{build}");
        return Ok(());
    }
    let [command, id, target] = args.as_slice() else {
        return Err("usage: vrf-synth identity | generate CASE|all NEW_DIR | scale BLOCKS NEW_DIR");
    };
    let dir = Path::new(target);
    let create = || fs::create_dir(dir).map_err(|_| "a new destination is required");
    match command.as_str() {
        "generate" => {
            if id != "all" && !CASES.contains(&id.as_str()) && !CONTROLS.contains(&id.as_str()) {
                return Err("unknown case");
            }
            create()?;
            for &case in CASES.iter().chain(CONTROLS) {
                if id == "all" || id == case {
                    fs::write(dir.join(format!("{case}.vrf")), generate(case))
                        .map_err(|_| "fixture write failed")?;
                }
            }
        }
        "scale" => {
            let n = id
                .parse::<u32>()
                .ok()
                .filter(|v| (1..=20).contains(v))
                .ok_or("expected 1 to 20 blocks")?;
            create()?;
            let bytes = scale::generate(n);
            let counts = scale::witness(&bytes, n);
            fs::write(dir.join("scale.vrf"), bytes).map_err(|_| "workload write failed")?;
            println!("{counts}");
        }
        _ => return Err("unknown command"),
    }
    Ok(())
}
fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}
