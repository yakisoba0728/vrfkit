#![forbid(unsafe_code)]

use super::*;
use serde_json::{Value, json};
use vrf_testkit::{Build, Header, Info};

fn json_out(run: &Run) -> Value {
    serde_json::from_str(&run.code(0).out).unwrap()
}

#[test]
fn inspect_limits_private_metadata_and_serializes_non_finite_rates_as_null() {
    let root = TestDir::temp();
    let path = root.join("private-input");
    let info = Info {
        friendly_name: "private-name\n\u{1b}\u{202e}",
        timestamp: 812341,
        encryption_key: b"key-bytes",
        ..Default::default()
    };
    let header = Header {
        rates: [f32::NAN, 30., f32::NEG_INFINITY, f32::INFINITY],
        game_data: vec!["sensitive", "roster"],
        extension: Some(b"18\0"),
        ..Default::default()
    };
    let mut input = Replay::from_parts(&info, &header);
    input
        .data(0, 5, &[])
        .checkpoint(0, 5, &[])
        .push_chunk(0, &[])
        .push_chunk(7, &[]);
    fs::write(&path, input.finish()).unwrap();
    let file = name(&path);
    let raw = invoke(&["inspect", file, "--json"]);
    let hidden = invoke(&["inspect", "--json", HIDE, file]);
    let mut expected = json_out(&raw);
    assert_eq!(expected["replay_info"]["friendly_name"], info.friendly_name);
    assert_eq!(expected["replay_info"]["timestamp_ticks"], info.timestamp);
    assert_eq!(expected["replay_info"]["encryption_key_bytes"], 9);
    assert_eq!(expected["header"]["guid"].as_array().unwrap().len(), 4);
    assert_eq!(
        expected["header"]["game_specific_data_lengths"],
        json!([9, 6])
    );
    assert_eq!(
        expected["header"]["valorant_header_extension_hex"],
        "313800"
    );
    assert_eq!(expected["header"]["max_record_hz"], 30.0);
    for key in [
        "min_record_hz",
        "frame_limit_in_ms",
        "checkpoint_limit_in_ms",
    ] {
        assert_eq!(expected["header"].get(key), Some(&Value::Null));
    }
    assert_eq!(
        expected["chunks"],
        json!({
            "replay_data":{"count":1, "bytes":16},
            "checkpoint":1, "event":0, "unknown":1, "header_extra":1
        })
    );
    for run in [&raw, &hidden] {
        assert!(run.err.is_empty() && run.out.is_ascii());
        for secret in ["key-bytes", "sensitive", "roster", "private-input"] {
            assert!(!run.out.contains(secret));
        }
    }
    for key in ["friendly_name", "timestamp_ticks"] {
        expected["replay_info"][key] = Value::Null;
    }
    expected["header"]["guid"] = Value::Null;
    assert_eq!(json_out(&hidden), expected);
    let text = invoke(&["inspect", file]);
    assert!(text.code(0).out.contains(r"private-name\n\u{1b}\u{202e}"));
    let redacted = invoke(&["inspect", HIDE, file]);
    assert!(
        redacted
            .code(0)
            .out
            .contains("Friendly name:    [redacted]")
    );
    assert!(!redacted.out.contains("private-"));
}

#[test]
fn late_truncation_never_emits_incomplete_json_or_a_redacted_prefix() {
    let root = TestDir::temp();
    let path = root.join("truncated");
    let mut bytes = stream();
    bytes.pop();
    fs::write(&path, bytes).unwrap();
    let file = name(&path);
    let raw = invoke(&["inspect", file]);
    assert!(raw.error().starts_with("container error: "));
    assert!(raw.out.ends_with("\n=== Chunks ===\n"));
    assert!(invoke(&["inspect", "--json", file]).out.is_empty());
    for args in [
        &["inspect", file, HIDE][..],
        &["inspect", file, HIDE, "--json"],
        &["validate", file, HIDE],
        &["diag", file, HIDE],
    ] {
        let run = invoke(args);
        assert_eq!(run.error(), "invalid replay container");
        assert!(run.out.is_empty() && !run.err.contains(file));
    }
}

#[cfg(target_os = "linux")]
#[test]
fn inspect_skips_sparse_unknown_extents_across_the_four_gib_boundary() {
    use std::io::{Seek, Write};
    let root = TestDir::temp();
    let path = root.join("sparse");
    let mut file = fs::File::create(&path).unwrap();
    file.write_all(&vrf_testkit::replay_preamble()).unwrap();
    for _ in 0..2 {
        file.write_all(&99_u32.to_le_bytes()).unwrap();
        file.write_all(&i32::MAX.to_le_bytes()).unwrap();
        file.seek_relative(i64::from(i32::MAX)).unwrap();
    }
    file.write_all(&[0; 8]).unwrap();
    let len = file.stream_position().unwrap();
    drop(file);
    assert!(len > u64::from(u32::MAX));
    let report = json_out(&invoke(&["inspect", "--json", HIDE, name(&path)]));
    assert_eq!(report["file_size_bytes"], len);
    assert_eq!(report["chunks"]["unknown"], 2);
    assert_eq!(report["chunks"]["header_extra"], 1);
}

fn failing_validation() -> Vec<u8> {
    let mut replay = Replay::default();
    let main = frame(
        f32::NAN,
        &[(9, 3)],
        4,
        &[&unresolved_packet(), &unfinished_partial_packet()],
    );
    replay.data(0, 1, &main).checkpoint(0, 5, b"bad");
    replay.finish()
}

#[test]
fn validation_scores_the_main_stream_and_redacts_the_diagnostic_detail() {
    let root = TestDir::temp();
    let path = replay(&root);
    let file = name(&path);
    let passed = invoke(&["validate", HIDE, file]);
    assert!(
        passed
            .code(0)
            .out
            .contains("100.000000% (1 / 1 blocks passed)")
    );
    assert!(passed.out.contains("1 Checkpoint chunk(s) were NOT walked"));
    assert!(passed.out.contains("Skip breakdown:"));
    for excluded in [
        "Branch:",
        "Stream failures",
        "Diagnostic Events",
        "private-",
    ] {
        assert!(!passed.out.contains(excluded));
        assert!(!passed.err.contains(excluded));
    }
    let detailed = invoke(&["validate", file, "--diagnostics"]);
    assert!(detailed.code(0).out.contains("=== Diagnostic Events ("));
    assert!(detailed.out.contains("Branch:"));
    assert!(detailed.err.contains(file));
    fs::write(&path, failing_validation()).unwrap();
    let failed = invoke(&["validate", HIDE, file]);
    assert!(
        failed
            .code(1)
            .out
            .contains("FAIL - ReplayData validation found loss (exit 1)")
    );
    assert!(failed.out.contains("1 non-finite"));
    assert!(failed.out.contains("Unfinished partials:  1"));
    fs::write(&path, Replay::default().finish()).unwrap();
    let empty = invoke(&["validate", HIDE, file]);
    assert!(
        empty
            .code(2)
            .out
            .contains("CANNOT VALIDATE - no content blocks found (exit 2)")
    );
}

#[test]
fn diagnostics_reconcile_both_streams_and_only_emit_payloads_by_request() {
    let root = TestDir::temp();
    let path = replay(&root);
    let file = name(&path);
    let plain = invoke(&["diag", file]);
    let detailed = invoke(&["diag", "--include-payloads", file]);
    let hidden = invoke(&["diag", HIDE, file]);
    for (run, redact, payload) in [
        (&plain, false, false),
        (&detailed, false, true),
        (&hidden, true, false),
    ] {
        let doc = json_out(run);
        assert_eq!(doc["schema_version"], 4);
        assert_eq!(doc["file"], if redact { "[redacted]" } else { file });
        assert_eq!(doc["options"]["include_payloads"], payload);
        assert_eq!(doc["chunks"]["event"], 2);
        assert_eq!(doc["chunks"]["unknown"], 1);
        assert_eq!(doc["checkpoint_meta"]["chunks"], 1);
        assert_eq!(run.out.contains("payload_hex"), payload);
        assert_eq!(run.err.contains("branch:"), !redact);
        assert_eq!(run.err.contains(file), !redact);
        for stream in ["main", "checkpoint"] {
            let failures = &doc["failures"][stream];
            assert_eq!(failures["total_failures"], 1);
            assert_eq!(failures["real_loss"], 0);
            assert_eq!(failures["preserved_unresolved"], 1);
            assert_eq!(failures["reconciled"], true);
            assert_eq!(failures["payloads_included"], payload);
            let cell = &failures["cells"][0];
            assert_eq!(
                cell["samples"].as_array().unwrap().len(),
                usize::from(payload)
            );
            assert_eq!(cell["group_path"] == "[redacted]", redact);
        }
        if redact {
            assert_eq!(doc["branch"], "[redacted]");
            assert!(!run.out.contains("private-") && !run.err.contains("private-"));
        }
    }
    let report = root.join("report");
    fs::write(&report, b"old").unwrap();
    let saved = invoke(&["diag", HIDE, file, "--json", name(&report)]);
    assert!(saved.code(0).out.is_empty());
    assert_eq!(saved.err, hidden.err);
    assert_eq!(fs::read_to_string(&report).unwrap() + "\n", hidden.out);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(&report).unwrap().permissions().mode() & 0o077,
            0
        );
    }
}

#[test]
fn diagnostic_output_never_overwrites_a_replay_or_a_directory() {
    let root = TestDir::temp();
    let source = replay(&root);
    let file = name(&source);
    let alias = root.join("alias");
    let other = root.join("other");
    let directory = root.join("directory");
    fs::hard_link(&source, &alias).unwrap();
    fs::write(&other, vrf_testkit::replay_preamble()).unwrap();
    fs::create_dir(&directory).unwrap();
    for path in [&source, &alias, &other, &directory] {
        let run = invoke(&["diag", file, "--json", name(path)]);
        assert!(run.error().contains("--json"));
        assert!(run.err.is_empty() && run.out.is_empty());
        let hidden = invoke(&["diag", file, "--json", name(path), HIDE]);
        assert_eq!(
            hidden.error(),
            if path == &source {
                "invalid command options"
            } else {
                "I/O error: replay or output unavailable"
            }
        );
    }
    for bad in ["target.vRf", "report.RePlay", "target.vrf. "] {
        let path = root.join(bad);
        let run = invoke(&["diag", file, "--json", name(&path)]);
        assert!(run.error().contains("must not be a replay path"));
        assert!(!path.exists());
    }
    assert_eq!(fs::read(alias).unwrap(), stream());
    assert_eq!(fs::read(source).unwrap(), stream());
    assert_eq!(fs::read(other).unwrap(), vrf_testkit::replay_preamble());
    assert!(directory.is_dir());
}

#[cfg(unix)]
#[test]
fn diagnostic_symlinks_follow_only_existing_non_replay_targets() {
    use std::os::unix::fs::symlink;
    let root = TestDir::temp();
    let file = replay(&root);
    let report = root.join("result");
    let link = root.join("link");
    symlink(&report, &link).unwrap();
    let args = ["diag", name(&file), "--json", name(&link)];
    assert_eq!(
        invoke(&args).error(),
        "--json points to a symbolic link to nothing"
    );
    assert!(!report.exists());
    fs::write(&report, b"previous").unwrap();
    invoke(&args).code(0);
    assert!(link.is_symlink());
    let doc: Value = serde_json::from_slice(&fs::read(&report).unwrap()).unwrap();
    assert_eq!(doc["schema_version"], 4);
    fs::remove_file(&link).unwrap();
    symlink(&file, &link).unwrap();
    assert_eq!(
        invoke(&args).error(),
        "--json output must differ from the input replay"
    );
    assert_eq!(fs::read(&file).unwrap(), stream());
}

#[test]
fn occupied_temporary_names_or_bad_checkpoints_leave_existing_reports_intact() {
    let root = TestDir::temp();
    let file = replay(&root);
    let report = root.join("report");
    fs::write(&report, b"previous").unwrap();
    let pid = std::process::id();
    for i in 0..64 {
        fs::write(root.join(format!(".vrfkit-diag-{pid}-{i}.tmp")), b"keep").unwrap();
    }
    let args = ["diag", name(&file), "--json", name(&report), HIDE];
    let run = invoke(&args);
    assert_eq!(run.error(), "I/O error: replay or output unavailable");
    assert_eq!(fs::read_dir(&root).unwrap().count(), 66);
    assert_eq!(fs::read(&report).unwrap(), b"previous");
    let mut bad = Vec::new();
    vrf_testkit::add_fstring(&mut bad, "private-snapshot");
    for (payload, message) in [
        (bad, "invalid replay checkpoint"),
        (checkpoint(7, &[3], 0), "invalid checkpoint schema"),
    ] {
        let mut input = Replay::default();
        input.push_chunk(2, &payload);
        fs::write(&file, input.finish()).unwrap();
        let run = invoke(&args);
        assert_eq!(run.error(), message);
        assert!(!run.err.contains("private-"));
        assert!(!format!("{:?}", run.status).contains("private-"));
        assert_eq!(fs::read(&report).unwrap(), b"previous");
    }
}

#[test]
fn unsupported_builds_are_inspectable_and_bad_compression_is_reported_once() {
    let root = TestDir::temp();
    let path = root.join("private-input");
    let header = Header {
        branch: "private-branch\nrelease-99.01",
        ..Default::default()
    };
    fs::write(
        &path,
        Replay::from_parts(&Info::default(), &header).finish(),
    )
    .unwrap();
    let file = name(&path);
    invoke(&["inspect", HIDE, file]).code(0);
    for command in ["validate", "diag"] {
        let run = invoke(&[command, HIDE, file]);
        assert_eq!(run.error(), "unsupported replay build");
        assert!(run.out.is_empty() && !run.err.contains("private-"));
        let raw = invoke(&[command, file]);
        assert!(raw.error().contains(r"private-branch\nrelease-99.01"));
        assert!(!raw.error().contains('\n'));
    }
    let mut input = Replay::stored(Build::V1210);
    input.push_chunk(
        1,
        &replay_data(&vrf_testkit::archive_that_panics_the_codec(), 64),
    );
    fs::write(&path, input.finish()).unwrap();
    for command in ["validate", "diag"] {
        let result = std::process::Command::new(env!("CARGO_BIN_EXE_vrfkit"))
            .args([command, HIDE, file])
            .env("RUST_BACKTRACE", "1")
            .output()
            .unwrap();
        assert_eq!(result.status.code(), Some(1));
        assert!(result.stdout.is_empty());
        let stderr = String::from_utf8(result.stderr).unwrap();
        assert!(
            stderr.ends_with("error: Oodle decompression error: invalid compressed replay data\n")
        );
        assert!(!stderr.contains("private-") && !stderr.contains("panicked"));
    }
}

#[test]
fn json_validation_matches_the_block_score_and_preserves_all_three_exit_codes() {
    let root = TestDir::temp();
    let path = root.join("private-input");
    for (bytes, code, verdict) in [
        (stream(), 0, "passed"),
        (failing_validation(), 1, "failed"),
        (Replay::default().finish(), 2, "no_content_blocks"),
    ] {
        fs::write(&path, &bytes).unwrap();
        let run = invoke(&["validate", "--json", "--", name(&path)]);
        run.code(code);
        assert!(run.err.is_empty());
        assert!(run.out.is_ascii() && run.out.ends_with('\n'));
        assert_eq!(run.out.lines().count(), 1);
        assert!(!run.out.contains("private-"));
        assert!(!run.out.contains("elapsed"));
        let report: Value = serde_json::from_str(&run.out).unwrap();
        assert_eq!(report["schema_version"], 1);
        assert_eq!(report["verdict"], verdict);
        assert_eq!(report["passed"], code == 0);
        assert_eq!(report["exit_code"], code);
        let summary = vrfkit::ReplayReader::default().validate(&bytes).unwrap();
        assert_eq!(summary.block_verdict().exit_code(), code);
        let total = summary.network.classified_content_blocks();
        let lost = summary.network.lost_content_blocks();
        assert_eq!(report["total_blocks"], total);
        assert_eq!(report["passed_blocks"], total.saturating_sub(lost));
        assert_eq!(report["lost_content_blocks"], lost);
        assert_eq!(
            report["skipped_checkpoints"],
            summary.skipped_checkpoint_chunks
        );
        assert_eq!(report["unfinished_partials"], u64::from(code == 1));
        let process = std::process::Command::new(env!("CARGO_BIN_EXE_vrfkit"))
            .args(["validate", HIDE, "--json"])
            .arg(&path)
            .output()
            .unwrap();
        assert_eq!(process.status.code(), Some(i32::from(code)));
        assert!(process.stderr.is_empty());
        assert_eq!(process.stdout, run.out.as_bytes());
    }
}

#[test]
fn validation_json_counts_a_lost_block_separately_from_a_preserved_block() {
    use vrf_testkit::{
        actor::{Actor, Target},
        frame::Frame,
    };

    let actor = Actor::new(Build::V1311, 2, 3);
    let mut blocks = actor.properties(&[(1, vec![true])]);
    // A second layout with no terminating handle loses just that block.
    blocks.extend(actor.block(Target::Actor, true, &[false]));
    let frame = Frame::new(1.0).bunch(actor.open(None, &blocks)).encode();
    let mut replay = Replay::new(Build::V1311);
    replay.data(0, 1_000, &frame);
    let dir = TestDir::temp();
    let path = dir.join("two-blocks");
    fs::write(&path, replay.finish()).unwrap();
    let report = invoke(&["validate", "--json", name(&path)]);
    let doc: Value = serde_json::from_str(&report.code(1).out).unwrap();
    assert_eq!(doc["total_blocks"], 2);
    assert_eq!(doc["lost_content_blocks"], 1);
    assert_eq!(doc["passed_blocks"], 1);
    let text = invoke(&["validate", HIDE, name(&path)]);
    assert!(
        text.code(1)
            .out
            .contains("50.000000% (1 / 2 blocks passed)")
    );
}
