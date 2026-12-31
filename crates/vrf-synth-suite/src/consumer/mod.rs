#![forbid(unsafe_code)]
//! Exercise only a caller-selected executable. Each invocation has its own
//! stdout, stderr and status. The temporary directory owns all replay data.
mod benchmark;
mod projections;
mod receipt;
mod tables;

pub use benchmark::{Bench, benchmark};
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};
use vrf_synth_suite::{
    MARKER,
    evidence::{Evidence, document},
    generate, inventory,
};
use vrf_testkit::TestDir;

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
pub fn ensure(ok: bool, reason: &'static str) -> Result<()> {
    if ok { Ok(()) } else { Err(reason.into()) }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Route {
    Inspect,
    Validate,
    Diag,
    Main,
    Saved,
    Serial,
    Gameplay,
    Raw,
    Sampled,
    Gzip,
}
impl Route {
    // The checkpoint and gzip comparisons consume outputs from earlier modes.
    const MODES: [Self; 10] = [
        Self::Inspect,
        Self::Validate,
        Self::Diag,
        Self::Main,
        Self::Saved,
        Self::Serial,
        Self::Gameplay,
        Self::Raw,
        Self::Sampled,
        Self::Gzip,
    ];
    fn dir(self) -> Option<&'static str> {
        match self {
            Self::Main => Some("main"),
            Self::Saved => Some("saved"),
            Self::Serial => Some("serial"),
            _ => None,
        }
    }
    fn args(self) -> Vec<&'static str> {
        let mut args = match self {
            Self::Inspect => vec!["inspect", "--json", "--redact-identifiers"],
            Self::Validate => vec!["validate", "--redact-identifiers"],
            Self::Diag => vec!["diag", "--redact-identifiers"],
            Self::Gameplay => vec!["gameplay", "--json"],
            Self::Raw => vec!["vrfview", "--sample-hz", "0"],
            Self::Sampled => vec!["vrfview", "--sample-hz", "12"],
            Self::Gzip => vec!["vrfview", "--sample-hz", "12", "--gzip"],
            _ => {
                let mut args = vec!["export", "--out", self.dir().unwrap()];
                if self != Self::Main {
                    args.push("--checkpoints");
                }
                if self == Self::Serial {
                    args.push("--low-resource");
                }
                args
            }
        };
        args.extend(["--", INPUT]);
        args
    }
}
const INPUT: &str = "synthetic-private-marker input.vrf";

struct Run<'a> {
    id: &'a str,
    path: &'a Path,
    input: &'a [u8],
    evidence: Option<&'a Evidence>,
}

fn redacted(bytes: &[u8], evidence: Option<&Evidence>) -> Result<()> {
    let text = std::str::from_utf8(bytes)?;
    ensure(!text.contains(MARKER), "redaction marker disclosed")?;
    if let Some(e) = evidence {
        for (_, player) in &e.summary.players {
            let token = player.subject.as_deref().ok_or("missing account marker")?;
            ensure(!text.contains(token), "account marker disclosed")?;
        }
    }
    Ok(())
}

impl<'a> Run<'a> {
    fn stage(
        id: &'a str,
        path: &'a Path,
        input: &'a [u8],
        evidence: Option<&'a Evidence>,
    ) -> Result<Self> {
        fs::write(path.join(INPUT), input)?;
        Ok(Self {
            id,
            path,
            input,
            evidence,
        })
    }
    fn verify(&self, route: Route, output: &Output) -> Result<()> {
        let code = output.status.code().ok_or("CLI terminated by signal")?;
        ensure(
            fs::read(self.path.join(INPUT))? == self.input,
            "CLI modified input",
        )?;
        if route.dir().is_some() {
            ensure(
                output.stdout.is_empty() && !output.stderr.is_empty(),
                "invalid export output channels",
            )?;
        } else {
            // The compressed payload is compared with the checked plain JSON.
            if route != Route::Gzip {
                redacted(&output.stdout, self.evidence)?;
            }
            redacted(&output.stderr, self.evidence)?;
        }
        let refused = match self.id {
            "bad-gzip" | "truncated" => true,
            "future" => route != Route::Inspect,
            "packet-cut" => route == Route::Validate,
            "clip" => matches!(route, Route::Raw | Route::Sampled | Route::Gzip),
            "conflict" | "reopen" | "section-invalid" | "bad-phase" => matches!(
                route,
                Route::Gameplay | Route::Raw | Route::Sampled | Route::Gzip
            ),
            _ => false,
        };
        ensure(code == i32::from(refused), "unexpected CLI exit code")?;
        if refused {
            if let Some(dir) = route.dir() {
                ensure(
                    !self.path.join(dir).exists(),
                    "failed export published tables",
                )?;
            }
            if self.id != "packet-cut" {
                ensure(
                    output.stdout.is_empty() && !output.stderr.is_empty(),
                    "refusal must have only an error",
                )?;
                if route.dir().is_none() {
                    let reason = match self.id {
                        "future" => "unsupported replay build",
                        "bad-gzip" | "truncated" => "invalid replay container",
                        _ if route == Route::Gameplay => "gameplay evidence error",
                        _ => "viewer evidence error",
                    };
                    ensure(
                        std::str::from_utf8(&output.stderr)?.contains(reason),
                        "wrong refusal category",
                    )?;
                }
                return Ok(());
            }
        }
        if matches!(
            route,
            Route::Gameplay | Route::Raw | Route::Sampled | Route::Gzip
        ) {
            ensure(output.stderr.is_empty(), "unexpected projection diagnostic")?;
        }
        let bytes = &output.stdout;
        if route == Route::Inspect {
            let d = document(bytes)?;
            redacted(&serde_json::to_vec(&d)?, self.evidence)?;
            ensure(
                d["file_size_bytes"] == self.input.len()
                    && d["replay_info"].get("friendly_name") == Some(&Value::Null)
                    && d["replay_info"].get("timestamp_ticks") == Some(&Value::Null)
                    && d["header"].get("guid") == Some(&Value::Null),
                "inspection metadata mismatch",
            )?;
            let chunks = &d["chunks"];
            let (data, events, saved) = self.evidence.map_or((1, 1, 0), |e| {
                (
                    e.summary.replay_data_chunks,
                    e.summary.event_chunks,
                    e.summary.checkpoints.chunks,
                )
            });
            return ensure(
                chunks["replay_data"]["count"] == data
                    && chunks["event"] == events
                    && chunks["checkpoint"] == saved,
                "inspection chunk mismatch",
            );
        }
        let e = self.evidence.ok_or("missing decoded evidence")?;
        let s = &e.summary;
        match route {
            Route::Validate => {
                let text = std::str::from_utf8(bytes)?;
                let has_line = |expected: &str| text.lines().any(|line| line.trim() == expected);
                let verdict = if refused {
                    "FAIL - ReplayData validation found loss (exit 1)"
                } else {
                    "PASS - ReplayData block validation passed (exit 0)"
                };
                ensure(
                    has_line(&format!("VERDICT: {verdict}"))
                        && has_line(&format!(
                            "Total content blocks: {}",
                            s.network.content_blocks
                        ))
                        && has_line(&format!("RPCs emitted:         {}", s.network.rpcs)),
                    "validation counts or verdict mismatch",
                )
            }
            Route::Diag => {
                let d = document(bytes)?;
                redacted(&serde_json::to_vec(&d)?, Some(e))?;
                receipt::diagnostic(
                    &d["net_main"],
                    &d["sink_main"],
                    &s.network,
                    &e.diagnostic_decode,
                )?;
                receipt::diagnostic(
                    &d["net_checkpoint"],
                    &d["sink_checkpoint"],
                    &e.saved_network,
                    &e.saved_decode,
                )?;
                ensure(
                    d["schema_version"] == 4
                        && d["file"] == "[redacted]"
                        && d["branch"] == "[redacted]"
                        && d["file_size"] == self.input.len()
                        && d["chunks"]["event"] == s.event_chunks
                        && d["chunks"]["replay_data"] == s.replay_data_chunks
                        && d["chunks"]["replay_data_frames"] == s.frames
                        && d["chunks"]["unknown"] == s.unknown_chunks
                        && d["chunks"]["replay_data_trailing_bytes"]
                            == s.replay_data_trailing_bytes
                        && d["chunks"]["replay_data_non_finite_frame_times"]
                            == s.non_finite_frame_times
                        && d["failures"]["main"]["preserved_unresolved"]
                            == s.network.unresolved_rpc_payloads_preserved
                        && d["failures"]["main"]["real_loss"] == 0
                        && d["sink_main"]["movement_component_complete"] == s.movement_rows
                        && d["checkpoint_meta"]["chunks"] == s.checkpoints.chunks
                        && d["checkpoint_meta"]["frames"] == s.checkpoints.frames
                        && d["checkpoint_meta"]["packets"] == s.checkpoints.packets
                        && d["checkpoint_meta"]["trailing_bytes"] == s.checkpoints.trailing_bytes
                        && d["checkpoint_meta"]["field_rows_dropped"] == s.checkpoints.field_rows
                        && d["checkpoint_meta"]["actor_rows_dropped"] == s.checkpoints.actor_rows
                        && d["checkpoint_meta"]["guid_entries"] == e.declarations[0]
                        && d["checkpoint_meta"]["group_records"] == e.declarations[1]
                        && d["checkpoint_meta"]["exported_fields"] == e.declarations[2]
                        && d["net_checkpoint"]["unfinished_partials"] == s.checkpoints.partial_rows
                        && d["net_main"]["unfinished_partials"] == s.partial_rows
                        && d["checkpoint_meta"]["movement_rows_dropped"]
                            == s.checkpoints.movement_rows,
                    "diagnostic census mismatch",
                )?;
                for stream in ["main", "checkpoint"] {
                    let f = &d["failures"][stream];
                    ensure(
                        f["reconciled"] == true
                            && f["payloads_included"] == false
                            && f["cells"].as_array().is_some_and(|cells| {
                                cells.iter().all(|c| c["group_path"] == "[redacted]")
                            }),
                        "diagnostic redaction or accounting mismatch",
                    )?;
                }
                Ok(())
            }
            Route::Main | Route::Saved | Route::Serial => {
                let dir = self.path.join(route.dir().unwrap());
                tables::verify(&dir, e, self.input.len() as u64, route != Route::Main)?;
                if route == Route::Saved {
                    tables::main_preserved(
                        &self.path.join("main"),
                        &dir,
                        s.checkpoints.partial_rows != 0,
                    )?;
                }
                if route == Route::Serial {
                    tables::same_export(&self.path.join("saved"), &dir, true)?;
                }
                Ok(())
            }
            Route::Gameplay => projections::gameplay(bytes, e, self.id),
            Route::Raw => projections::viewer(bytes, 0, e, self.id),
            Route::Sampled => {
                projections::viewer(bytes, 12, e, self.id)?;
                fs::write(self.path.join("plain"), bytes)?;
                Ok(())
            }
            Route::Gzip => {
                vrf_synth_suite::check_gzip(bytes, &fs::read(self.path.join("plain"))?)?;
                Ok(())
            }
            Route::Inspect => unreachable!(),
        }
    }
}

pub fn check(cli: &Path, python: Option<PathBuf>) -> Result<Value> {
    let cli = cli.canonicalize()?;
    let root = TestDir::temp();
    let mut count = 0;
    let mut exports = Vec::new();
    for id in inventory() {
        let dir = root.join(id);
        fs::create_dir(&dir)?;
        let bytes = generate(id);
        let evidence = if matches!(id, "truncated" | "bad-gzip" | "future") {
            None
        } else {
            let e = Evidence::collect(&bytes).map_err(|err| format!("{id}: {err}"))?;
            e.check(id).map_err(|err| format!("{id}: {err}"))?;
            exports.push(id);
            Some(e)
        };
        let run = Run::stage(id, &dir, &bytes, evidence.as_ref())?;
        for route in Route::MODES {
            let output = Command::new(&cli)
                .current_dir(&dir)
                .args(route.args())
                .output()?;
            run.verify(route, &output)
                .map_err(|e| format!("{id} {route:?}: {e}"))?;
            count += 1;
        }
    }
    if let Some(program) = python {
        let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/interop.py");
        let output = Command::new(program)
            .args(["-B", "-W", "error"])
            .arg(script)
            .arg(root.path())
            .output()?;
        if !output.status.success() {
            return Err(format!(
                "Python interoperability failed: {}",
                String::from_utf8_lossy(&output.stderr)
            )
            .into());
        }
        exports.sort_unstable();
        let verified: Vec<String> = serde_json::from_slice(&output.stdout)
            .map_err(|_| "missing Python interoperability receipt")?;
        ensure(verified == exports, "Python export inventory mismatch")?;
    }
    Ok(
        json!({"cases":inventory().count(),"invocations":count,"gameplay":true,"vrfview":true,"verdict":"passed"}),
    )
}
