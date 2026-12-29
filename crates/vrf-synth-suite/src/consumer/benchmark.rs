#![forbid(unsafe_code)]
use super::{Extensions, Result, Route, Run, ensure, tables};
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    time::Instant,
};
use vrf_synth_suite::scale;
use vrf_testkit::TestDir;

pub struct Bench {
    pub blocks: u32,
    pub repeats: u32,
    pub warmups: u32,
    pub candidate: Option<PathBuf>,
    pub candidate_first: bool,
}
impl Default for Bench {
    fn default() -> Self {
        Self {
            blocks: 1,
            repeats: 1,
            warmups: 0,
            candidate: None,
            candidate_first: false,
        }
    }
}

fn measure(cli: &Path, run: &Run<'_>, route: Route) -> Result<Value> {
    // GNU time waits for this child only. On targets without it, retain the
    // elapsed duration and explicitly leave peak RSS unmeasured.
    let timer = Path::new("/usr/bin/time");
    let gnu = cfg!(target_os = "linux") && timer.is_file();
    let mut cmd = if gnu {
        let mut time = Command::new(timer);
        time.args(["-f", "%M", "-o", "rss", "--"]).arg(cli);
        time
    } else {
        Command::new(cli)
    };
    cmd.current_dir(run.path).args(route.args());
    let start = Instant::now();
    let output = cmd.output()?;
    let elapsed = start.elapsed().as_secs_f64();
    ensure(elapsed > 0., "timer failed")?;
    run.verify(route, output)
        .map_err(|e| format!("benchmark {route:?}: {e}"))?;
    let peak = if gnu {
        let kib = fs::read_to_string(run.path.join("rss"))?
            .trim()
            .parse::<u64>()?;
        ensure(kib > 0, "empty RSS measurement")?;
        Some(kib.checked_mul(1024).ok_or("RSS overflow")?)
    } else {
        None
    };
    let s = &run.evidence.as_ref().ok_or("absent workload")?.summary;
    Ok(
        json!({"mode":format!("{route:?}"),"wall_seconds":elapsed,"peak_rss_bytes":peak,
        "input_MB_s":run.size as f64/1e6/elapsed,
        "movement_rows_s":s.movement_rows as f64/elapsed,"rpc_invocations_s":s.network.rpcs as f64/elapsed}),
    )
}

pub fn benchmark(cli: &Path, extensions: Extensions, opts: Bench) -> Result<Value> {
    ensure(
        (1..=scale::MAX_BLOCKS).contains(&opts.blocks),
        "expected 1 to 20 blocks",
    )?;
    ensure(
        (1..=50).contains(&opts.repeats) && opts.warmups <= 10,
        "expected 1 to 50 repeats and 0 to 10 warmups",
    )?;
    let mut programs = vec![("baseline", cli.canonicalize()?)];
    if let Some(path) = opts.candidate {
        programs.push(("candidate", path.canonicalize()?));
    }
    ensure(
        !opts.candidate_first || programs.len() == 2,
        "--candidate-first requires --candidate",
    )?;
    let bytes = scale::generate(opts.blocks);
    ensure(
        bytes == scale::generate(opts.blocks),
        "non-deterministic workload",
    )?;
    let work = scale::witness(&bytes, opts.blocks)?;
    let mut samples = vec![];
    for trial in 0..opts.repeats + opts.warmups {
        let root = TestDir::temp();
        let mut runs = vec![];
        let dirs = [root.join("baseline"), root.join("candidate")];
        for dir in dirs.iter().take(programs.len()) {
            fs::create_dir(dir)?;
            runs.push(Run::stage("scale", dir, &bytes)?);
        }
        // Restart alternation at the first measured pair, regardless of warmups.
        let reverse = (trial.abs_diff(opts.warmups) % 2 == 1) ^ opts.candidate_first;
        for mode in Route::modes(extensions) {
            for index in 0..runs.len() {
                let i = if reverse {
                    runs.len() - 1 - index
                } else {
                    index
                };
                let (label, exe) = &programs[i];
                let mut sample = measure(exe, &runs[i], mode)?;
                if trial >= opts.warmups {
                    sample["program"] = json!(label);
                    sample["repeat"] = json!(trial - opts.warmups + 1);
                    sample["order"] = json!(index);
                    samples.push(sample);
                }
            }
            if runs.len() == 2 {
                if let Some(dir) = mode.dir() {
                    tables::equal(
                        &dirs[0].join(dir),
                        &dirs[1].join(dir),
                        mode != Route::Main,
                        false,
                    )?;
                }
            }
        }
    }
    Ok(
        json!({"schema_version":1,"verdict":"passed","input_bytes":bytes.len(),"work":work,
        "warmups":opts.warmups,"repeats":opts.repeats,"paired":programs.len()==2,"samples":samples}),
    )
}
