//! An archive that panicked upstream yields a `ReadError::Replay` in memory,
//! from a path (prefetch thread), through a bounded reader, inside a
//! checkpoint, and through the CLI subcommands.
//!
//! Only the error variant is asserted, not the `decoder panicked: ` wording:
//! a codec release that returns `Err` for the same stream must still pass. The
//! panic boundary itself is pinned in vrf-container against a closure that is
//! known to panic.

#![forbid(unsafe_code)]

mod common;

use std::convert::Infallible;
use std::panic::{AssertUnwindSafe, catch_unwind};

use common::*;
use vrf_container::ContainerError;
use vrfkit::{CheckpointReader, ReadError, ReadOptions, ReplayError, ReplayReader};

/// The `Display` prefix of `ContainerError::OodleDecompression`, whichever way
/// the codec refused the stream.
const DECOMPRESSION_ERROR: &str = "Oodle decompression error: ";

fn preamble() -> Vec<u8> {
    let mut data = replay_info(&Info {
        compressed: true,
        ..Info::default()
    });
    data.extend(chunk(0, &header_payload()));
    data
}

/// The main stream's one ReplayData chunk is the truncated Mermaid archive.
fn corrupt_main_stream() -> Vec<u8> {
    let mut data = preamble();
    data.extend(chunk(1, &replay_data(&archive_that_panics_the_codec(), 64)));
    data
}

/// A clean compressed main stream, then a checkpoint with a bad archive.
fn corrupt_checkpoint() -> Vec<u8> {
    let frames = frame(1.0, &[], 0, &[]);
    let mut data = preamble();
    data.extend(chunk(
        1,
        &replay_data(&archive_with_unread_input(&frames, 0), frames.len()),
    ));
    data.extend(chunk(
        2,
        &checkpoint(0, &archive_that_panics_the_codec(), 0),
    ));
    data
}

/// Every read entry point, each behind `catch_unwind` so a panic fails the
/// test with the entry point's name instead of aborting the harness.
fn every_entry_point(
    data: &[u8],
    options: ReadOptions,
    name: &str,
) -> Vec<(String, ReadError<Infallible>)> {
    let dir = scratch("corrupt-archive", name);
    let path = dir.join("input.vrf");
    std::fs::write(&path, data).unwrap();
    let ok = |_: vrfkit::ReplayEvent<'_>| Ok::<(), Infallible>(());
    let runs: Vec<(&str, Entry<'_>)> = vec![
        (
            "read_with_options",
            Box::new(|| ReplayReader.read_with_options(data, options, ok).map(drop)),
        ),
        (
            "read_path_with_options",
            Box::new(|| {
                ReplayReader
                    .read_path_with_options(&path, options, ok)
                    .map(drop)
            }),
        ),
        (
            "read_bounded",
            Box::new(|| {
                let mut source = data;
                ReplayReader
                    .read_bounded(&mut source, usize::MAX, options, ok)
                    .map(drop)
            }),
        ),
    ];
    runs.into_iter()
        .map(|(entry, run)| {
            let result = catch_unwind(AssertUnwindSafe(run))
                .unwrap_or_else(|_| panic!("{entry} panicked on a corrupt archive"));
            (entry.to_owned(), result.expect_err(entry))
        })
        .collect()
}

type Entry<'a> = Box<dyn Fn() -> Result<(), ReadError<Infallible>> + 'a>;

fn caught(error: &ReplayError) -> bool {
    matches!(
        error,
        ReplayError::Container(ContainerError::OodleDecompression(_))
    )
}

#[test]
fn a_bad_archive_in_the_main_stream_is_a_replay_error() {
    let data = corrupt_main_stream();
    for checkpoints in [false, true] {
        let options = ReadOptions::default().with_checkpoints(checkpoints);
        for (entry, error) in every_entry_point(&data, options, &format!("main-{checkpoints}")) {
            let ReadError::Replay(replay) = &error else {
                panic!("{entry}: {error:?}");
            };
            assert!(caught(replay), "{entry}: {error:?}");
        }
    }
}

#[test]
fn a_bad_archive_in_a_checkpoint_carries_the_checkpoint() {
    let data = corrupt_checkpoint();
    let options = ReadOptions::default().with_checkpoints(true);
    for (entry, error) in every_entry_point(&data, options, "checkpoint") {
        let ReadError::Replay(ReplayError::Checkpoint {
            checkpoint_index: 0,
            error: inner,
            ..
        }) = &error
        else {
            panic!("{entry}: {error:?}");
        };
        assert!(caught(inner), "{entry}: {error:?}");
    }
}

#[test]
fn direct_reads_reject_an_unsupported_branch_before_a_bad_archive() {
    let dir = scratch("corrupt-archive", "branch");
    let path = dir.join("input.vrf");
    let mut data = replay_info(&Info {
        compressed: true,
        ..Info::default()
    });
    data.extend(chunk(0, &header_payload_for_branch("future", 0, &[0; 4])));
    data.extend(chunk(
        2,
        &checkpoint(7, &archive_that_panics_the_codec(), 0),
    ));
    std::fs::write(&path, &data).unwrap();
    let mut reader = CheckpointReader::open(&path).unwrap();
    assert_eq!(reader.metadata().header.replay_version.branch, "future");
    assert_eq!(reader.checkpoints().len(), 1);
    let options = ReadOptions::default().with_checkpoints(true);
    let sequential = ReplayReader.read_with_options::<Infallible>(&data, options, |_| panic!());
    assert!(matches!(
        sequential,
        Err(ReadError::Replay(ReplayError::UnsupportedBranch { branch, .. })) if branch == "future"
    ));
    assert!(matches!(
        reader.read::<Infallible>(1, options, |_| panic!()),
        Err(ReadError::Replay(ReplayError::CheckpointIndex { .. }))
    ));
    // The refusal even precedes a second seek when the body disappears.
    for _ in 0..2 {
        assert!(matches!(
            reader.read::<Infallible>(0, options, |_| panic!()),
            Err(ReadError::Replay(ReplayError::UnsupportedBranch { branch, .. })) if branch == "future"
        ));
        std::fs::write(&path, []).unwrap();
    }
}

#[test]
fn a_later_direct_read_recovers_after_a_bad_compressed_archive() {
    let dir = scratch("corrupt-archive", "direct");
    let path = dir.join("input.vrf");
    let mut data = corrupt_checkpoint();
    let plain = checkpoint_tables(&frame(2.0, &[], 0, &[]));
    data.extend(chunk(
        2,
        &checkpoint(2, &archive_with_unread_input(&plain, 0), 0),
    ));
    std::fs::write(&path, data).unwrap();
    let mut reader = CheckpointReader::open(path).unwrap();
    let options = ReadOptions::default();
    for _ in 0..2 {
        assert!(matches!(
            reader.read::<Infallible>(0, options, |_| panic!()),
            Err(ReadError::Replay(ReplayError::Checkpoint {
                checkpoint_index: 0, error, ..
            })) if caught(&error)
        ));
        let summary = reader
            .read(1, options, |_| Ok::<_, Infallible>(()))
            .unwrap();
        assert_eq!(summary.metadata.identity.checkpoint_index, 1);
        assert_eq!(summary.frames, 1);
    }
}

#[test]
fn the_cli_reports_a_corrupt_archive_as_an_error() {
    let dir = scratch("corrupt-archive", "cli");
    let main = dir.join("main.vrf");
    let snapshot = dir.join("checkpoint.vrf");
    std::fs::write(&main, corrupt_main_stream()).unwrap();
    std::fs::write(&snapshot, corrupt_checkpoint()).unwrap();
    let mut runs = vec![
        vec!["validate", path_arg(&main)],
        vec!["gameplay", path_arg(&main)],
        vec!["gameplay", path_arg(&main), "--json"],
        vec!["diag", path_arg(&main)],
        vec!["diag", path_arg(&snapshot)],
    ];
    let out = dir.join("out");
    if cfg!(feature = "export") {
        runs.push(vec!["export", path_arg(&main), "--out", path_arg(&out)]);
        runs.push(vec!["vrfview", path_arg(&main)]);
        runs.push(vec!["vrfview", path_arg(&main), "--gzip"]);
    }
    for args in runs {
        let run = vrfkit(&args);
        assert_eq!(run.code, Some(1), "{args:?}: {}", run.stderr);
        if matches!(args[0], "gameplay" | "vrfview") {
            assert!(run.stdout.is_empty(), "{args:?}: {}", run.stdout);
        }
        if args[0] == "vrfview" || args.contains(&"--json") {
            assert_eq!(
                run.stderr.trim_end(),
                "error: Oodle decompression error: invalid compressed replay data"
            );
        }
        assert!(
            run.stderr
                .lines()
                .any(|line| line.starts_with("error: ") && line.contains(DECOMPRESSION_ERROR)),
            "{args:?}: {}",
            run.stderr
        );
        assert!(
            !run.stderr.contains("panicked at"),
            "{args:?}: {}",
            run.stderr
        );
    }
}
