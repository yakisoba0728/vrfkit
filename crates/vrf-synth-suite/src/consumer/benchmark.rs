#![forbid(unsafe_code)]
use super::{Result, Route, Run, ensure, tables};
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    time::Instant,
};
use vrf_synth_suite::{evidence::Evidence, scale};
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

// Only the validation report embeds a process-local duration in stdout.
fn comparable(route: Route, mut bytes: Vec<u8>) -> Result<Vec<u8>> {
    if route == Route::Validate {
        let text = std::str::from_utf8(&bytes)?;
        let marker = "\n  Elapsed: ";
        let (before, rest) = text.split_once(marker).ok_or("missing elapsed time")?;
        let (elapsed, after) = rest.split_once('\n').ok_or("missing validation verdict")?;
        let number = ["ms", "\u{b5}s", "ns", "s"]
            .into_iter()
            .find_map(|unit| elapsed.strip_suffix(unit))
            .ok_or("invalid elapsed time unit")?;
        ensure(
            number
                .parse::<f64>()
                .is_ok_and(|n| n.is_finite() && n >= 0.)
                && after.starts_with("  VERDICT: ")
                && !after.contains(marker),
            "invalid validation timing",
        )?;
        let start = before.len() + marker.len();
        bytes.drain(start..start + elapsed.len());
    }
    Ok(bytes)
}

fn measure(cli: &Path, run: &Run<'_>, route: Route) -> Result<(Value, Vec<u8>)> {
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
    run.verify(route, &output)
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
    let s = &run.evidence.ok_or("absent workload")?.summary;
    Ok((
        json!({"mode":format!("{route:?}"),"wall_seconds":elapsed,"peak_rss_bytes":peak,
        "input_MB_s":run.input.len() as f64/1e6/elapsed,
        "movement_rows_s":s.movement_rows as f64/elapsed,"rpc_invocations_s":s.network.rpcs as f64/elapsed}),
        comparable(route, output.stdout)?,
    ))
}

pub fn benchmark(cli: &Path, opts: Bench) -> Result<Value> {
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
    let evidence = Evidence::collect(&bytes)?;
    // Keep the first baseline export and one comparable stdout per mode.
    // This also detects drift across unpaired repeats and warmups.
    let first = TestDir::temp();
    let mut outputs = vec![None; Route::MODES.len()];
    let mut samples = vec![];
    for trial in 0..opts.repeats + opts.warmups {
        let root = TestDir::temp();
        let mut runs = vec![];
        let baseline = if trial == 0 { &first } else { &root };
        let dirs = [baseline.join("baseline"), root.join("candidate")];
        for dir in dirs.iter().take(programs.len()) {
            fs::create_dir(dir)?;
            runs.push(Run::stage("scale", dir, &bytes, Some(&evidence))?);
        }
        // Restart alternation at the first measured pair, regardless of warmups.
        let reverse = (trial.abs_diff(opts.warmups) % 2 == 1) ^ opts.candidate_first;
        for (mode, reference) in Route::MODES.into_iter().zip(&mut outputs) {
            for index in 0..runs.len() {
                let i = if reverse {
                    runs.len() - 1 - index
                } else {
                    index
                };
                let (label, exe) = &programs[i];
                let (mut sample, stdout) = measure(exe, &runs[i], mode)?;
                if let Some(previous) = reference {
                    if *previous != stdout {
                        return Err(format!("benchmark {mode:?} output changed").into());
                    }
                } else {
                    *reference = Some(stdout);
                }
                if trial >= opts.warmups {
                    sample["program"] = json!(label);
                    sample["repeat"] = json!(trial - opts.warmups + 1);
                    sample["order"] = json!(index);
                    samples.push(sample);
                }
            }
            if let Some(dir) = mode.dir() {
                let original = first.join("baseline").join(dir);
                for current in runs.iter().skip(usize::from(trial == 0)) {
                    tables::same_export(&original, &current.path.join(dir), mode != Route::Main)?;
                }
            }
        }
    }
    Ok(
        json!({"schema_version":1,"verdict":"passed","input_bytes":bytes.len(),"work":work,
        "generator":crate::identity(),"candidate_first":opts.candidate_first,
        "warmups":opts.warmups,"repeats":opts.repeats,"paired":programs.len()==2,"samples":samples}),
    )
}
