//! File-backed CLI passes must preserve rows, stream separation and publication.

#![forbid(unsafe_code)]

mod common;

use std::fs;
use std::io::{Seek, SeekFrom, Write};

use common::*;

#[cfg(feature = "export")]
fn parquet_tables(out: &std::path::Path) -> Vec<(std::ffi::OsString, Vec<u8>)> {
    let mut tables: Vec<_> = fs::read_dir(out)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|e| e == "parquet"))
        .map(|path| {
            (
                path.file_name().unwrap().to_owned(),
                fs::read(&path).unwrap(),
            )
        })
        .collect();
    tables.sort_unstable_by(|left, right| left.0.cmp(&right.0));
    tables
}

fn main_chunk() -> Vec<u8> {
    let frames = frame(1.0, &[], 0, &[]);
    chunk(1, &replay_data(&frames, frames.len()))
}

#[test]
fn validate_seeks_over_sparse_checkpoints_and_unknown_payloads() {
    let dir = scratch("cli-input", "validate-sparse");
    let path = dir.join("replay.vrf");
    let mut file = fs::File::create(&path).unwrap();
    file.write_all(&replay_preamble()).unwrap();
    file.write_all(&main_chunk()).unwrap();
    for kind in [2_u32, 99] {
        file.write_all(&kind.to_le_bytes()).unwrap();
        file.write_all(&(64_i32 * 1024 * 1024).to_le_bytes())
            .unwrap();
        file.seek(SeekFrom::Current(64 * 1024 * 1024)).unwrap();
    }
    file.write_all(&main_chunk()).unwrap();
    drop(file);

    let run = vrfkit(&["validate", path_arg(&path)]);
    assert_eq!(run.code, Some(2), "{}\n{}", run.stdout, run.stderr);
    assert_eq!(line_value(&run.stdout, "ReplayData frames:"), "2");
    assert_eq!(line_value(&run.stdout, "Unknown chunks:"), "1");
    assert!(run.stdout.contains("1 Checkpoint"), "{}", run.stdout);
}

#[test]
fn validate_rejects_a_late_invalid_skipped_payload() {
    let dir = scratch("cli-input", "validate-invalid");
    let path = dir.join("replay.vrf");
    for kind in [0, 2, 99] {
        for size in [-1, 64] {
            let mut data = replay_preamble();
            data.extend(main_chunk());
            add_u32(&mut data, kind);
            add_i32(&mut data, size);
            fs::write(&path, data).unwrap();
            let run = vrfkit(&["validate", path_arg(&path)]);
            assert_eq!(run.code, Some(1), "{}\n{}", run.stdout, run.stderr);
            assert!(!run.stdout.contains("=== Validation Oracle ==="));
            assert!(
                run.stderr.contains("chunk"),
                "expected container error: {}",
                run.stderr
            );
        }
    }
}

#[cfg(feature = "export")]
#[test]
fn sparse_unknown_chunks_do_not_change_main_or_checkpoint_tables() {
    let dir = scratch("cli-input", "export-sparse");
    let compact = dir.join("compact.vrf");
    let padded = dir.join("padded.vrf");
    let mut data = replay_preamble();
    let snapshot = checkpoint_tables(&frame(2.0, &[], 0, &[&unfinished_partial_packet()]));
    for index in 0..2 {
        data.extend(main_chunk());
        data.extend(chunk(2, &checkpoint(index, &snapshot, 0)));
    }
    fs::write(&compact, &data).unwrap();
    write_padded_replay(&padded, &data);

    let mut outputs = Vec::new();
    for (index, path) in [&compact, &padded].into_iter().enumerate() {
        let out = dir.join(format!("out{index}"));
        let run = vrfkit(&[
            "export",
            path_arg(path),
            "--out",
            path_arg(&out),
            "--checkpoints",
        ]);
        assert_eq!(run.code, Some(0), "{}\n{}", run.stdout, run.stderr);
        let manifest = fs::read_to_string(out.join("manifest.json")).unwrap();
        assert_eq!(
            json_u64(&manifest, "source_size_bytes"),
            fs::metadata(path).unwrap().len()
        );
        assert_eq!(json_u64(&manifest, "checkpoint_chunks"), 2);
        let tables = parquet_tables(&out);
        assert_eq!(tables.len(), 13);
        outputs.push(tables);
    }
    assert_eq!(
        outputs[0], outputs[1],
        "input padding cannot change any table"
    );
}

/// The input can be larger than a process address space. Linux supports
/// sparse files here, so the two holes consume only a few metadata blocks.
#[cfg(all(feature = "export", target_os = "linux"))]
#[test]
fn export_keeps_a_64_bit_source_length_even_on_32_bit_hosts() {
    let dir = scratch("cli-input", "export-u64");
    let path = dir.join("replay.vrf");
    let out = dir.join("out");
    let mut file = fs::File::create(&path).unwrap();
    file.write_all(&replay_preamble()).unwrap();
    for _ in 0..2 {
        file.write_all(&99u32.to_le_bytes()).unwrap();
        file.write_all(&i32::MAX.to_le_bytes()).unwrap();
        file.seek(SeekFrom::Current(i64::from(i32::MAX))).unwrap();
    }
    file.write_all(&main_chunk()).unwrap();
    let len = file.stream_position().unwrap();
    drop(file);
    assert!(len > u64::from(u32::MAX));
    let run = vrfkit(&[
        "export",
        path_arg(&path),
        "--out",
        path_arg(&out),
        "--checkpoints",
    ]);
    assert_eq!(run.code, Some(0), "{}", run.stderr);
    let manifest = fs::read_to_string(out.join("manifest.json")).unwrap();
    assert_eq!(json_u64(&manifest, "source_size_bytes"), len);
    assert_eq!(json_u64(&manifest, "unknown_chunks"), 2);
    assert_eq!(json_u64(&manifest, "chunks_processed"), 1);
}

/// Force pthread_create to fail in the child without changing this test
/// process's limits. The requested stack exceeds Linux user address space.
#[cfg(all(feature = "export", target_os = "linux", target_pointer_width = "64"))]
#[test]
fn export_reports_thread_start_failure_and_removes_staging() {
    let dir = scratch("cli-input", "worker-launch");
    let path = dir.join("replay.vrf");
    let out = dir.join("out");
    fs::write(&path, compact_replay()).unwrap();
    let trial = |options: &[&str]| {
        std::process::Command::new(env!("CARGO_BIN_EXE_vrfkit"))
            .env("RUST_MIN_STACK", (1u64 << 62).to_string())
            .args([
                "export",
                path_arg(&path),
                "--out",
                path_arg(&out),
                "--checkpoints",
            ])
            .args(options)
            .output()
            .unwrap()
    };
    let failed = trial(&[]);
    let message = String::from_utf8_lossy(&failed.stderr);
    assert_eq!(failed.status.code(), Some(1), "{message}");
    assert!(message.contains("fields.parquet"), "{message}");
    assert!(!message.contains("panicked"), "{message}");
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
    assert!(trial(&["--low-resource"]).status.success());
}

#[cfg(feature = "export")]
#[test]
fn late_input_and_checkpoint_errors_leave_prior_export_unchanged() {
    let dir = scratch("cli-input", "export-rollback");
    let path = dir.join("replay.vrf");
    let out = dir.join("out");
    fs::write(&path, replay_preamble()).unwrap();
    let first = vrfkit(&["export", path_arg(&path), "--out", path_arg(&out)]);
    assert_eq!(first.code, Some(0), "{}", first.stderr);
    let before: Vec<_> = fs::read_dir(&out)
        .unwrap()
        .map(|entry| {
            let path = entry.unwrap().path();
            (path.clone(), fs::read(path).unwrap())
        })
        .collect();

    let snapshot = checkpoint_tables(&frame(2.0, &[], 0, &[]));
    let mut prefix = replay_preamble();
    prefix.extend(main_chunk());
    prefix.extend(chunk(2, &checkpoint(0, &snapshot, 0)));
    let mut bad_header = Vec::new();
    add_u32(&mut bad_header, 99);
    add_i32(&mut bad_header, 1024);
    for suffix in [bad_header, chunk(2, &[0xde, 0xad])] {
        let mut data = prefix.clone();
        data.extend(suffix);
        fs::write(&path, &data).unwrap();
        let run = vrfkit(&[
            "export",
            path_arg(&path),
            "--out",
            path_arg(&out),
            "--checkpoints",
        ]);
        assert_eq!(run.code, Some(1), "{}\n{}", run.stdout, run.stderr);
        for (path, bytes) in &before {
            assert_eq!(&fs::read(path).unwrap(), bytes);
        }
        assert_eq!(fs::read_dir(&out).unwrap().count(), before.len());
        assert_eq!(
            fs::read_dir(&dir).unwrap().count(),
            2,
            "no abandoned staging"
        );
        assert_eq!(fs::read(&path).unwrap(), data);
    }
}

#[cfg(feature = "export")]
#[test]
fn export_refuses_to_replace_a_directory_containing_its_input() {
    let dir = scratch("cli-input", "source-in-output");
    // Replay content, not the extension, determines what the CLI can read.
    // These names would otherwise pass the destination's owned-file check.
    for name in [
        "fields.parquet",
        "manifest.json",
        "checkpoint_fields.parquet",
    ] {
        let out = dir.join(name.replace('.', "-"));
        fs::create_dir(&out).unwrap();
        let source = out.join(name);
        let data = replay_preamble();
        fs::write(&source, &data).unwrap();
        let run = vrfkit(&["export", path_arg(&source), "--out", path_arg(&out)]);
        assert_eq!(run.code, Some(1), "{}\n{}", run.stdout, run.stderr);
        assert!(run.stderr.contains("input replay"), "{}", run.stderr);
        assert_eq!(fs::read(&source).unwrap(), data);
        assert_eq!(fs::read_dir(&out).unwrap().count(), 1);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        let out = dir.join("fields-parquet");
        let source = out.join("fields.parquet");
        let input_alias = dir.join("input-alias.vrf");
        let output_alias = dir.join("output-alias");
        symlink(&source, &input_alias).unwrap();
        symlink(&out, &output_alias).unwrap();
        for (input, destination) in [(&input_alias, &out), (&source, &output_alias)] {
            let run = vrfkit(&["export", path_arg(input), "--out", path_arg(destination)]);
            assert_eq!(run.code, Some(1), "{}\n{}", run.stdout, run.stderr);
            assert!(run.stderr.contains("input replay"), "{}", run.stderr);
            assert_eq!(fs::read(&source).unwrap(), replay_preamble());
            assert_eq!(fs::read_dir(&out).unwrap().count(), 1);
        }
        fs::remove_file(input_alias).unwrap();
        fs::remove_file(output_alias).unwrap();
    }
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 3);
}

#[cfg(feature = "export")]
#[test]
fn export_can_replace_an_output_hardlink_to_an_external_input() {
    let dir = scratch("cli-input", "external-source");
    let out = dir.join("out");
    let source_dir = dir.join("out-source");
    fs::create_dir(&out).unwrap();
    fs::create_dir(&source_dir).unwrap();
    let source = source_dir.join("fields.parquet");
    let data = replay_preamble();
    fs::write(&source, &data).unwrap();
    // Start with an actual export. A lone table no longer establishes ownership.
    let initial = vrfkit(&["export", path_arg(&source), "--out", path_arg(&out)]);
    assert_eq!(initial.code, Some(0), "{}", initial.stderr);
    fs::remove_file(out.join("fields.parquet")).unwrap();
    fs::hard_link(&source, out.join("fields.parquet")).unwrap();
    let run = vrfkit(&["export", path_arg(&source), "--out", path_arg(&out)]);
    assert_eq!(run.code, Some(0), "{}\n{}", run.stdout, run.stderr);
    assert_eq!(fs::read(&source).unwrap(), data);
    assert!(
        fs::read(out.join("fields.parquet"))
            .unwrap()
            .starts_with(b"PAR1")
    );
    assert_eq!(fs::read_dir(&out).unwrap().count(), 7);
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 2);
}

/// A replay with one ReplayData chunk and one snapshot, and nothing a streaming
/// reader would skip.
fn compact_replay() -> Vec<u8> {
    let mut data = replay_preamble();
    data.extend(main_chunk());
    data.extend(chunk(
        2,
        &checkpoint(0, &checkpoint_tables(&frame(2.0, &[], 0, &[])), 0),
    ));
    data
}

/// The supplied replay, then an unknown chunk declaring 128 MiB that is never
/// written (a sparse hole), an empty unknown chunk, then a repeated Header.
/// Whole-file input would hold all of it in memory.
fn write_padded_replay(path: &std::path::Path, data: &[u8]) {
    let mut file = fs::File::create(path).unwrap();
    file.write_all(data).unwrap();
    file.write_all(&99_u32.to_le_bytes()).unwrap();
    file.write_all(&(128_i32 * 1024 * 1024).to_le_bytes())
        .unwrap();
    file.seek(SeekFrom::Current(128 * 1024 * 1024)).unwrap();
    file.write_all(&chunk(99, &[])).unwrap();
    file.write_all(&chunk(0, &header_payload())).unwrap();
}

/// `text` without the lines that start (after indent) with one of `labels`.
fn without_lines(text: &str, labels: &[&str]) -> String {
    text.lines()
        .filter(|line| {
            let line = line.trim_start();
            !labels.iter().any(|label| line.starts_with(label))
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Both commands skip sparse and empty unknown chunks. Only the counts
/// describing them and the reported file size change.
#[test]
fn inspect_and_diag_seek_over_sparse_unknown_payloads() {
    let dir = scratch("cli-input", "inspect-diag-sparse");
    let compact = dir.join("compact.vrf");
    let padded = dir.join("padded.vrf");
    let data = compact_replay();
    fs::write(&compact, &data).unwrap();
    write_padded_replay(&padded, &data);
    let compact_len = fs::metadata(&compact).unwrap().len();
    let padded_len = fs::metadata(&padded).unwrap().len();
    assert!(padded_len > 128 * 1024 * 1024);

    let (control, run) = (
        vrfkit(&["inspect", path_arg(&compact)]),
        vrfkit(&["inspect", path_arg(&padded)]),
    );
    for (run, len, unknown, header) in [
        (&control, compact_len, "0 chunks", "0 chunks"),
        (&run, padded_len, "2 chunks", "1 chunks"),
    ] {
        assert_eq!(run.code, Some(0), "{}\n{}", run.stdout, run.stderr);
        assert_eq!(
            line_value(&run.stdout, "File size:"),
            format!("{len} bytes")
        );
        assert_eq!(line_value(&run.stdout, "Unknown:"), unknown);
        assert_eq!(line_value(&run.stdout, "Header (extra):"), header);
        assert_eq!(line_value(&run.stdout, "Checkpoint:"), "1 chunks");
    }
    let skipped = ["File size:", "Unknown:", "Header (extra):"];
    assert_eq!(
        without_lines(&control.stdout, &skipped),
        without_lines(&run.stdout, &skipped),
        "padding changes only the counts that describe it"
    );

    let mut reports = Vec::new();
    for (path, len, unknown) in [(&compact, compact_len, 0), (&padded, padded_len, 2)] {
        let json_path = dir.join("diag.json");
        let run = vrfkit(&["diag", path_arg(path), "--json", path_arg(&json_path)]);
        assert_eq!(run.code, Some(0), "{}\n{}", run.stdout, run.stderr);
        let json = fs::read_to_string(&json_path).unwrap();
        assert_eq!(json_u64(&json, "file_size"), len);
        assert_eq!(json_u64(&json, "unknown"), unknown);
        assert_eq!(json_u64(&json, "replay_data"), 1);
        assert_eq!(json_u64(&json, "replay_data_frames"), 1);
        fs::remove_file(&json_path).unwrap();
        reports.push(json);
    }
    let described = ["\"file\"", "\"file_size\"", "\"unknown\""];
    assert_eq!(
        without_lines(&reports[0], &described),
        without_lines(&reports[1], &described),
        "padding changes only the fields that describe it"
    );
}

/// A malformed chunk header after the preamble ends `inspect` and `diag` with
/// the container error, as `validate` reports it. `inspect` has printed the
/// sections it read before the chunk walk, and `diag` has printed no report.
#[test]
fn inspect_and_diag_report_malformed_chunk_streams_as_container_errors() {
    let dir = scratch("cli-input", "inspect-diag-malformed");
    let path = dir.join("replay.vrf");
    let mut bad_size = Vec::new();
    add_u32(&mut bad_size, 99);
    add_i32(&mut bad_size, -1);
    let mut past_end = Vec::new();
    add_u32(&mut past_end, 99);
    add_i32(&mut past_end, 64);
    for (suffix, message) in [
        (
            vec![0xAB; 4],
            "container error: chunk header: needed 8 bytes, only 4 available",
        ),
        (bad_size, "container error: invalid chunk size: -1"),
        (
            past_end,
            "container error: chunk payload: needed 64 bytes, only 0 available",
        ),
    ] {
        let mut data = replay_preamble();
        data.extend(main_chunk());
        data.extend(suffix);
        fs::write(&path, &data).unwrap();
        for command in ["inspect", "diag", "validate"] {
            let run = vrfkit(&[command, path_arg(&path)]);
            assert_eq!(run.code, Some(1), "{command}: {}", run.stderr);
            assert!(
                run.stderr
                    .lines()
                    .any(|line| line == format!("error: {message}")),
                "{command}: {}",
                run.stderr
            );
        }
        let inspect = vrfkit(&["inspect", path_arg(&path)]);
        assert!(
            inspect.stdout.contains("=== Chunks ==="),
            "{}",
            inspect.stdout
        );
        assert!(
            !inspect.stdout.contains("ReplayData:"),
            "{}",
            inspect.stdout
        );
        assert!(vrfkit(&["diag", path_arg(&path)]).stdout.is_empty());
    }
}

/// A snapshot failure in `diag` carries the snapshot's zero-based position
/// (and its wire id once read), as `export --checkpoints` reports it. The bad
/// snapshot is the second, so the position is the number completed before it.
#[test]
fn diag_reports_snapshot_failures_with_their_checkpoint_identity() {
    let dir = scratch("cli-input", "diag-checkpoint-context");
    let path = dir.join("replay.vrf");
    let empty_frame = frame(2.0, &[], 0, &[]);
    let good = chunk(2, &checkpoint(0, &checkpoint_tables(&empty_frame), 0));

    let mut trailing_frame_byte = empty_frame.clone();
    trailing_frame_byte.push(0xff);
    let mut bad_tables = checkpoint_tables(&empty_frame);
    bad_tables[..4].copy_from_slice(&u32::MAX.to_le_bytes());

    let mut id_only = Vec::new();
    add_fstring(&mut id_only, "id-on-wire");
    let mut short_archive = checkpoint(1, &[1, 2, 3], 0);
    short_archive.pop();
    for (second, prefix) in [
        // The chunk ends before its own id was read: the position stands in.
        (chunk(2, &[1, 0]), "checkpoint #1: container error: "),
        // Once read, the id survives every later failure, even in the header.
        (
            chunk(2, &id_only),
            "checkpoint id-on-wire: container error: checkpoint group:",
        ),
        (
            chunk(2, &short_archive),
            "checkpoint checkpoint1: container error: checkpoint archive:",
        ),
        // A frame error inside the snapshot, not the main stream.
        (
            chunk(
                2,
                &checkpoint(1, &checkpoint_tables(&trailing_frame_byte), 0),
            ),
            "checkpoint checkpoint1: frame error: ",
        ),
        // A table error names the wire id.
        (
            chunk(2, &checkpoint(1, &bad_tables, 0)),
            "checkpoint checkpoint1: checkpoint tables ended at ",
        ),
    ] {
        let mut data = replay_preamble();
        data.extend(main_chunk());
        data.extend(&good);
        data.extend(second);
        fs::write(&path, &data).unwrap();

        let run = vrfkit(&["diag", path_arg(&path)]);
        assert_eq!(
            run.code,
            Some(1),
            "{prefix}: {}\n{}",
            run.stdout,
            run.stderr
        );
        let error = run
            .stderr
            .lines()
            .find(|line| line.starts_with("error: "))
            .unwrap_or_else(|| panic!("{prefix}: no error line in {}", run.stderr));
        assert!(
            error.starts_with(&format!("error: {prefix}")),
            "{prefix}: {error}"
        );
        assert!(run.stdout.is_empty(), "{prefix}: no report: {}", run.stdout);

        // The same snapshot fails the same way through the export adapter.
        #[cfg(feature = "export")]
        {
            let out = dir.join("out");
            let export = vrfkit(&[
                "export",
                path_arg(&path),
                "--out",
                path_arg(&out),
                "--checkpoints",
            ]);
            assert_eq!(export.code, Some(1), "{prefix}: {}", export.stderr);
            assert!(
                export.stderr.lines().any(|line| line == error),
                "{prefix}: diag said {error:?}, export said {}",
                export.stderr
            );
        }
    }
}

/// The same command line spelled with the file first, last, behind `--`, and
/// with `--out=<dir>` must produce the same tables, on the replay's own path
/// (a name starting with `-` is only reachable behind `--`).
#[cfg(feature = "export")]
#[test]
fn export_accepts_the_file_and_options_in_any_order() {
    let dir = scratch("cli-input", "export-arg-order");
    let path = dir.join("replay.vrf");
    fs::write(&path, compact_replay()).unwrap();
    let dashed = dir.join("-replay.vrf");
    fs::copy(&path, &dashed).unwrap();
    let file = path_arg(&path).to_owned();

    let reference = dir.join("reference");
    let run = vrfkit(&[
        "export",
        &file,
        "--out",
        path_arg(&reference),
        "--checkpoints",
    ]);
    assert_eq!(run.code, Some(0), "{}\n{}", run.stdout, run.stderr);
    let expected = parquet_tables(&reference);
    assert_eq!(expected.len(), 13);

    let spelled = |name: &str| dir.join(name);
    let out_a = spelled("a");
    let out_b = spelled("b");
    let out_c = spelled("c");
    let equals = format!("--out={}", path_arg(&spelled("d")));
    let runs: [(&std::path::Path, Vec<&str>); 4] = [
        (
            &out_a,
            vec!["export", "--checkpoints", "--out", path_arg(&out_a), &file],
        ),
        (
            &out_b,
            vec![
                "export",
                "--out",
                path_arg(&out_b),
                "--",
                &file,
                "--checkpoints",
            ],
        ),
        (
            &out_c,
            vec![
                "export",
                "--checkpoints",
                "--out",
                path_arg(&out_c),
                "--",
                &file,
            ],
        ),
        (
            &spelled("d"),
            vec!["export", &equals, &file, "--checkpoints"],
        ),
    ];
    for (out, args) in runs {
        let run = vrfkit(&args);
        if args.contains(&"--") && args.last() == Some(&"--checkpoints") {
            // `--checkpoints` after `--` is a second positional, not a flag.
            assert_eq!(
                run.code,
                Some(1),
                "{args:?}: {}\n{}",
                run.stdout,
                run.stderr
            );
            assert!(!out.exists(), "{args:?} wrote output");
            continue;
        }
        assert_eq!(
            run.code,
            Some(0),
            "{args:?}: {}\n{}",
            run.stdout,
            run.stderr
        );
        assert_eq!(parquet_tables(out), expected, "{args:?}");
    }

    // A name that starts with `-` is a file only behind `--`; before it, an
    // unknown option, refused before anything is decoded or written.
    let out_e = spelled("e");
    let dashed = path_arg(&dashed).to_owned();
    let run = vrfkit(&["export", "-replay.vrf", "--out", path_arg(&out_e)]);
    assert_eq!(run.code, Some(1), "{}\n{}", run.stdout, run.stderr);
    assert!(!out_e.exists());
    assert!(
        run.stderr.contains("unknown export option"),
        "{}",
        run.stderr
    );
    let run = vrfkit(&["export", "--out", path_arg(&out_e), "--", &dashed]);
    assert_eq!(run.code, Some(0), "{}\n{}", run.stdout, run.stderr);
}
