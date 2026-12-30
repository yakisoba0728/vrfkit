#![forbid(unsafe_code)]

#[path = "cli/export.rs"]
mod export;
#[path = "cli/projections.rs"]
mod projections;

use super::fixtures::{EVENT, NAME, populated, read, replay};
use serde_json::Value;
use std::{
    fs,
    io::{Seek, Write},
    path::Path,
    process::ExitCode,
};
use vrf_container::{ChunkIter, ChunkType, parse_event_chunk, preamble};
use vrf_engine::{ReadOptions, ReplayEvent, ReplayReader};
use vrf_testkit::{Header, Info, Replay, TestDir, chunk, frame::Frame, replay_info};
use vrfkit::{CommandError, cli};

const DIR: &str = "scratch-canary";
const FILE: &str = "input-canary";
const DEST: &str = "output-canary";
const BRANCH: &str = "branch-canary";
const REDACT: &str = "--redact-identifiers";

fn scratch() -> TestDir {
    TestDir::under(Path::new(env!("CARGO_TARGET_TMPDIR")), DIR)
}

struct Output {
    status: Result<ExitCode, CommandError>,
    stdout: String,
    stderr: String,
}

fn run(command: &str, path: &Path, flags: &[&str]) -> Output {
    let mut args = vec![String::from("vrfkit"), command.to_owned()];
    args.extend(flags.iter().map(|flag| (*flag).to_owned()));
    args.push("--".into());
    args.push(path.to_str().unwrap().to_owned());
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let status = cli::run(&args, &mut out, &mut err);
    Output {
        status,
        stdout: String::from_utf8(out).unwrap(),
        stderr: String::from_utf8(err).unwrap(),
    }
}

#[track_caller]
fn no_markers(text: &str) {
    assert!(
        !text.contains("-canary"),
        "private marker in command output"
    );
}

#[track_caller]
fn check_error(error: &CommandError) {
    no_markers(&error.to_string());
    no_markers(&format!("{error:?}"));
    no_markers(&error.terminal_message());
}

impl Output {
    #[track_caller]
    fn check_redaction(&self) {
        no_markers(&self.stdout);
        no_markers(&self.stderr);
        if let Err(error) = &self.status {
            check_error(error);
        }
    }

    #[track_caller]
    fn check_export_parse_error(&self, input: &Path) {
        let error = self
            .status
            .as_ref()
            .expect_err("malformed export succeeded");
        assert!(matches!(error, CommandError::Replay(_)));
        check_error(error);
        assert!(self.stdout.is_empty());
        // The private export status stream starts with the source path, even
        // without --progress. Allow only that exact line before diagnostics.
        let status = format!("reading {}...\n", input.display());
        no_markers(self.stderr.strip_prefix(&status).unwrap_or(&self.stderr));
    }
}

#[test]
fn report_commands_hide_paths_on_open_parse_and_late_failures() {
    let root = scratch();
    let path = root.join(FILE);
    let mut bad = Replay::from_parts(
        &Info {
            friendly_name: NAME,
            ..Info::default()
        },
        &Header {
            branch: BRANCH,
            ..Header::default()
        },
    )
    .finish();
    bad.push(1);
    let valid = populated(true);
    for marker in [DIR, FILE, DEST, NAME, EVENT, BRANCH] {
        assert!(marker.contains("-canary"));
    }
    for (command, flags) in [
        ("inspect", &[REDACT][..]),
        ("inspect", &[REDACT, "--json"]),
        ("validate", &[REDACT]),
        ("diag", &[REDACT]),
        ("gameplay", &["--json"]),
    ] {
        for input in [
            None,
            Some(&valid[..7]),
            Some(&bad),
            Some(&valid[..valid.len() - 1]),
        ] {
            if let Some(bytes) = input {
                fs::write(&path, bytes).unwrap();
            }
            let output = run(command, &path, flags);
            assert!(output.status.is_err(), "{command}");
            assert!(output.stdout.is_empty());
            output.check_redaction();
        }
        fs::write(&path, &valid).unwrap();
        let success = run(command, &path, flags);
        success.check_redaction();
        assert_eq!(success.status.unwrap(), ExitCode::SUCCESS);
        if command == "inspect" && flags.contains(&"--json") {
            let info: Value = serde_json::from_str(&success.stdout).unwrap();
            assert_eq!(info["replay_info"].get("friendly_name"), Some(&Value::Null));
            assert_eq!(
                info["replay_info"].get("timestamp_ticks"),
                Some(&Value::Null)
            );
            assert_eq!(info["header"].get("guid"), Some(&Value::Null));
        }
        if command == "diag" {
            let report: Value = serde_json::from_str(&success.stdout).unwrap();
            assert_eq!(report["file"], "[redacted]");
            assert_eq!(report["branch"], "[redacted]");
            assert_eq!(report["options"]["include_payloads"], false);
        }
        fs::remove_file(&path).unwrap();
    }
}

#[test]
fn export_parse_errors_hide_paths_on_short_inputs() {
    let root = scratch();
    let input = root.join(FILE);
    let destination = root.join(DEST);
    let args = ["--out", destination.to_str().unwrap(), "--low-resource"];
    let valid = populated(false);
    for bytes in [&[][..], &[0; 3], &valid[..32]] {
        fs::write(&input, bytes).unwrap();
        for flags in [&args[..2], &args[..]] {
            run("export", &input, flags).check_export_parse_error(&input);
            assert!(!destination.exists());
        }
    }
}

#[test]
fn failed_exports_keep_the_last_complete_publication() {
    let root = scratch();
    let input = root.join(FILE);
    let destination = root.join(DEST);
    let args = [
        "--out",
        destination.to_str().unwrap(),
        "--low-resource",
        "--checkpoints",
    ];
    let valid = populated(true);
    fs::write(&input, &valid).unwrap();
    let success = run("export", &input, &args);
    assert_eq!(success.status.unwrap(), ExitCode::SUCCESS);
    assert!(success.stdout.is_empty());
    let snapshot = || {
        vrf_export::output_names(true)
            .map(|name| fs::read(destination.join(name)).unwrap())
            .collect::<Vec<_>>()
    };
    let before = snapshot();
    assert_eq!(before.len(), 14);

    let mut short = valid.clone();
    short.pop();
    let mut bad_frame = valid.clone();
    bad_frame.extend(chunk(1, &[0; 3]));
    let mut bad_checkpoint = valid;
    bad_checkpoint.extend(chunk(2, &[0; 3]));
    for bytes in [short, bad_frame, bad_checkpoint] {
        fs::write(&input, bytes).unwrap();
        run("export", &input, &args).check_export_parse_error(&input);
        assert!(snapshot() == before);
        assert_eq!(fs::read_dir(&root).unwrap().count(), 2);
    }
}

/// Select 32 consecutive header bytes and a separate 32 positions spread
/// over the remaining file. Exercise each bit as well as a rotated three-bit
/// mask. No PRNG or collision rejection is needed to reproduce an edit.
fn sweep(base_mask: u8) {
    let root = scratch();
    let path = root.join(FILE);
    let info_size = replay_info(&Info {
        friendly_name: NAME,
        ..Info::default()
    })
    .len();
    let bases = [
        (replay(&Frame::new(1.).encode()), 0),
        (populated(false), info_size - 12),
    ];
    // Compare the serial slice reader with the CLI's native file prefetch.
    let reader = ReplayReader::new(ReadOptions::default().with_serial(true));
    let mut accepted = [0; 4];
    let mut total = 0;
    for (fixture, (mut data, start)) in bases.into_iter().enumerate() {
        assert!(read(&data).is_ok());
        // All edits preserve the size. Keep this writer open and let each
        // command independently open the complete file for its own read.
        let mut file = fs::File::create(&path).unwrap();
        let mut offsets = Vec::from_iter(start..start + 32);
        for i in 0..32 {
            let index = (data.len() - 32) * i / 32;
            offsets.push(if index < start { index } else { index + 32 });
        }
        offsets.sort_unstable();
        offsets.dedup();
        assert_eq!(offsets.len(), 64);
        for offset in offsets {
            for bit in 0..8 {
                let mask = base_mask.rotate_left(bit);
                data[offset] ^= mask;
                file.rewind().unwrap();
                file.write_all(&data).unwrap();
                let summary = reader.read(&data, &mut |_: ReplayEvent<'_>| Ok::<_, ()>(()));
                let result = reader.validate(&data);
                let inspected = preamble(&data).is_ok_and(|pre| {
                    ChunkIter::new(&data, pre.remaining_offset).all(|chunk| chunk.is_ok())
                });
                let inspect = run("inspect", &path, &[REDACT, "--json"]);
                let validate = run("validate", &path, &[REDACT]);
                let diag = run("diag", &path, &[REDACT]);
                for command in [&inspect, &validate, &diag] {
                    command.check_redaction();
                }
                assert_eq!(
                    inspect.status.as_ref().ok().copied(),
                    inspected.then_some(ExitCode::SUCCESS),
                    "inspect fixture={fixture} offset={offset} mask={mask:#x}"
                );
                assert_eq!(
                    diag.status.as_ref().ok().copied(),
                    reader
                        .diagnose(&data, false)
                        .ok()
                        .map(|_| ExitCode::SUCCESS),
                    "diag fixture={fixture} offset={offset} mask={mask:#x}"
                );
                let verdict = result
                    .as_ref()
                    .ok()
                    .map(|s| ExitCode::from(s.block_verdict().exit_code()));
                assert_eq!(
                    verdict,
                    validate.status.ok(),
                    "fixture={fixture} offset={offset} mask={mask:#x}"
                );
                if let Ok(full) = &summary {
                    assert_eq!(
                        Some(ExitCode::from(full.block_verdict().exit_code())),
                        verdict,
                        "fixture={fixture} offset={offset} mask={mask:#x}"
                    );
                } else if verdict.is_some() {
                    // Validation deliberately skips event bodies. Require
                    // positive evidence for this difference in acceptance.
                    let start = preamble(&data).unwrap().remaining_offset;
                    assert!(
                        ChunkIter::new(&data, start).any(|chunk| {
                            let chunk = chunk.unwrap();
                            chunk.chunk_type == ChunkType::Event
                                && parse_event_chunk(chunk.payload(&data).unwrap()).is_err()
                        }),
                        "fixture={fixture} offset={offset} mask={mask:#x}"
                    );
                }
                for (count, ok) in accepted.iter_mut().zip([
                    summary.is_ok(),
                    inspect.status.is_ok(),
                    result.is_ok(),
                    diag.status.is_ok(),
                ]) {
                    *count += usize::from(ok);
                }
                total += 1;
                data[offset] ^= mask;
            }
        }
    }
    assert_eq!(total, 1024);
    assert!(accepted.iter().all(|&n| n > 0 && n < total), "{accepted:?}");
}

#[test]
fn single_bit_edits() {
    sweep(1);
}

#[test]
fn single_byte_edits() {
    sweep(0b1011);
}
