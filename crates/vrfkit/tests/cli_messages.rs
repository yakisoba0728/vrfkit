//! What the binary says when asked for help or its version, when a path
//! cannot be used, and when a report section has nothing in it.

#![forbid(unsafe_code)]

mod common;

use std::fs;
#[cfg(feature = "export")]
use std::process::Command;

use common::*;

fn replay() -> Vec<u8> {
    let frames = frame(1.0, &[], 0, &[]);
    let mut data = replay_preamble();
    data.extend(chunk(1, &replay_data(&frames, frames.len())));
    data
}

fn subcommands() -> Vec<&'static str> {
    let mut all = vec!["inspect", "validate", "gameplay", "diag"];
    if cfg!(feature = "export") {
        all.extend(["export", "vrfview"]);
    }
    all
}

#[test]
fn help_and_version_exit_zero_on_stdout() {
    let mut asks: Vec<Vec<&str>> = vec![vec!["--help"], vec!["-h"]];
    for sub in subcommands() {
        asks.push(vec![sub, "--help"]);
        asks.push(vec![sub, "-h"]);
        asks.push(vec![sub, "missing.vrf", "--help"]);
    }
    for args in asks {
        let run = vrfkit(&args);
        assert_eq!(run.code, Some(0), "{args:?}: {}", run.stderr);
        assert!(run.stdout.contains("USAGE:"), "{args:?}: {}", run.stdout);
        for (command, detail) in [
            ("validate", "--diagnostics"),
            ("diag", "--include-payloads"),
        ] {
            assert!(run.stdout.lines().any(|line| {
                line.trim_start().starts_with(&format!("vrfkit {command} "))
                    && line.contains(&format!("[{detail} | {REDACT}]"))
            }));
        }
        for command in ["export", "vrfview"] {
            assert_eq!(
                run.stdout.contains(&format!("vrfkit {command} ")),
                cfg!(feature = "export")
            );
        }
        assert_eq!(run.stdout.contains("--gzip"), cfg!(feature = "export"));
        assert!(run.stderr.is_empty(), "{args:?}: {}", run.stderr);
    }
    let version = format!("vrfkit {}", env!("CARGO_PKG_VERSION"));
    let mut asks: Vec<Vec<&str>> = vec![vec!["--version"], vec!["-V"]];
    for sub in subcommands() {
        for flag in ["--version", "-V"] {
            asks.push(vec![sub, flag]);
            asks.push(vec![sub, "missing.vrf", flag]);
        }
    }
    for args in asks {
        let run = vrfkit(&args);
        assert_eq!(run.code, Some(0), "{args:?}: {}", run.stderr);
        assert_eq!(run.stdout.trim_end(), version, "{args:?}");
        assert!(run.stderr.is_empty(), "{args:?}: {}", run.stderr);
    }
}

/// A valued option's value is a value even when it reads `-h` or `-V`.
#[test]
fn a_valued_options_value_is_not_a_help_or_version_request() {
    for flag in ["-h", "--help", "-V", "--version"] {
        let run = vrfkit(&["diag", "missing.vrf", "--json", flag]);
        assert_eq!(run.code, Some(1), "{flag}: {}", run.stdout);
        assert!(run.stderr.contains("missing.vrf"), "{flag}: {}", run.stderr);
    }
}

#[test]
fn an_option_cannot_consume_another_option_or_the_end_marker_as_a_path() {
    let run = vrfkit(&["diag", "--json", "--", "-V"]);
    assert_eq!(run.code, Some(1), "{}", run.stdout);
    assert!(run.stderr.contains("--json requires a file path"));

    // An inline value is still a literal path, even when it spells the new flag.
    let dir = scratch("cli-messages", "literal-value");
    let missing = dir.join("missing");
    let run = vrfkit(&["diag", path_arg(&missing), "--json=--redact-identifiers"]).expect_code(1);
    assert!(run.stderr.contains(path_arg(&missing)));

    if cfg!(feature = "export") {
        let run = vrfkit(&["export", "missing.vrf", "--out", "--cancel-file=cancel"]);
        assert_eq!(run.code, Some(1));
        assert!(
            run.stderr.contains("--out requires a directory path"),
            "{}",
            run.stderr
        );
    }
}

#[test]
fn input_errors_name_the_path() {
    let dir = scratch("cli-messages", "input");
    let missing = dir.join("missing.vrf");
    let out = dir.join("out");
    for sub in subcommands().into_iter().filter(|&s| s != "vrfview") {
        let mut args = vec![sub, path_arg(&dir)];
        if sub == "export" {
            args.extend(["--out", path_arg(&out)]);
        }
        let run = vrfkit(&args);
        assert_eq!(run.code, Some(1), "{args:?}");
        let expected = format!("error: I/O error: {}: is a directory", dir.display());
        assert!(run.stderr.contains(&expected), "{args:?}: {}", run.stderr);

        args[1] = path_arg(&missing);
        let run = vrfkit(&args);
        assert_eq!(run.code, Some(1), "{args:?}");
        let expected = format!("error: I/O error: {}: ", missing.display());
        assert!(run.stderr.contains(&expected), "{args:?}: {}", run.stderr);
    }
}

#[test]
fn redacted_errors_never_echo_paths_arguments_or_replay_text() {
    let dir = scratch("cli-messages", "hidden-directory");
    let missing = dir.join("hidden-input.vrf");
    let bad = dir.join("hidden-branch.vrf");
    let mut data = replay_info(&Info::default());
    data.extend(chunk(
        0,
        &header_payload_for_branch("hidden-text", 2, &[0; 4]),
    ));
    data.push(0);
    fs::write(&bad, data).unwrap();
    for command in [
        &["inspect", "--redact-identifiers"][..],
        &["inspect", "--json", "--redact-identifiers"],
        &["validate", "--redact-identifiers"],
        &["diag", "--redact-identifiers"],
        &["gameplay", "--json"],
        &["vrfview"],
        &["vrfview", "--gzip"],
    ] {
        if command[0] == "vrfview" && !cfg!(feature = "export") {
            continue;
        }
        for (tail, category) in [
            (vec![path_arg(&dir)], "I/O error"),
            (vec![path_arg(&missing)], "I/O error"),
            (
                vec![path_arg(&bad)],
                if command[0] == "inspect" {
                    "invalid replay container"
                } else {
                    "unsupported replay build"
                },
            ),
            (vec![path_arg(&missing), "hidden-extra"], "surplus argument"),
            (vec!["--hidden-option"], "surplus argument"),
        ] {
            let run = vrfkit(&[command, &tail].concat());
            assert_eq!(run.code, Some(1));
            assert!(run.stdout.is_empty());
            assert!(run.stderr.contains(category), "{command:?} {}", run.stderr);
            for forbidden in [
                "hidden-",
                path_arg(&dir),
                path_arg(&missing),
                path_arg(&bad),
            ] {
                assert!(!run.stderr.contains(forbidden));
            }
        }
    }
}

#[cfg(unix)]
#[test]
fn invalid_utf8_diagnostic_omits_argument_bytes() {
    use std::{ffi::OsStr, os::unix::ffi::OsStrExt};
    let run = std::process::Command::new(env!("CARGO_BIN_EXE_vrfkit"))
        .arg("vrfview")
        .arg(OsStr::from_bytes(b"hidden-\xff"))
        .output()
        .unwrap();
    assert_eq!(run.status.code(), Some(2));
    assert!(run.stdout.is_empty());
    assert_eq!(
        String::from_utf8(run.stderr).unwrap().trim(),
        "error: argument is not valid UTF-8"
    );
}

/// An output under an existing file cannot be created; the message says where.
#[test]
fn output_errors_name_the_path() {
    let scratch = scratch("cli-messages", "output");
    // The diagnostic can name the resolved parent, including a Windows drive prefix.
    let dir = fs::canonicalize(&scratch).unwrap();
    let input = dir.join("replay.vrf");
    fs::write(&input, replay()).unwrap();
    let blocker = dir.join("not-a-directory");
    fs::write(&blocker, b"").unwrap();

    let json = blocker.join("report.json");
    let run = vrfkit(&["diag", path_arg(&input), "--json", path_arg(&json)]);
    assert_eq!(run.code, Some(1), "{}", run.stderr);
    let diag_error = run
        .stderr
        .lines()
        .find(|line| line.starts_with("error: I/O error: "))
        .unwrap_or_else(|| panic!("no I/O error line: {}", run.stderr));
    assert!(
        diag_error.contains(&blocker.display().to_string()),
        "{}",
        run.stderr
    );

    if cfg!(feature = "export") {
        let out = blocker.join("out");
        let run = vrfkit(&["export", path_arg(&input), "--out", path_arg(&out)]);
        assert_eq!(run.code, Some(1), "{}", run.stderr);
        // Which step fails differs by platform (listing the destination on
        // Linux, creating the staging directory on Windows), so the wording
        // before the path differs; the path under the blocker is in both.
        let error = run
            .stderr
            .lines()
            .find(|line| line.starts_with("error: I/O error: "))
            .unwrap_or_else(|| panic!("no I/O error line: {}", run.stderr));
        assert!(
            error.contains(&blocker.display().to_string()),
            "{}",
            run.stderr
        );
    }
}

/// `.` and `..` are refused with the rule, not as a "filesystem root".
#[cfg(feature = "export")]
#[test]
fn an_export_destination_without_a_name_states_the_rule() {
    let dir = scratch("cli-messages", "dot");
    let input = dir.join("replay.vrf");
    fs::write(&input, replay()).unwrap();
    let parent = dir.join("..");
    for (cwd, out) in [(&dir, "."), (&dir, path_arg(&parent))] {
        let output = Command::new(env!("CARGO_BIN_EXE_vrfkit"))
            .args(["export", path_arg(&input), "--out", out])
            .current_dir(cwd)
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(1), "{out}: {stderr}");
        assert!(
            stderr.contains("does not end in a directory name"),
            "{out}: {stderr}"
        );
        assert!(!stderr.contains("not a filesystem root"), "{out}: {stderr}");
    }
}

const REDACT: &str = "--redact-identifiers";

#[track_caller]
fn public_report(args: &[&str], code: i32) -> Run {
    let run = vrfkit(args).expect_code(code);
    for text in [&run.stdout, &run.stderr] {
        assert!(!text.contains("hidden-"));
        assert!(!text.contains("++Ares-Core"));
        assert!(!text.to_ascii_lowercase().contains("branch:"));
    }
    run
}

#[test]
fn redacted_validation_keeps_all_exit_codes_and_counts_without_event_text() {
    let dir = scratch("cli-messages", "hidden-directory");
    let input = dir.join("hidden-input");
    let path = path_arg(&input);
    let packet = unresolved_packet();
    let pass = actor_frame(1.0, &[], 3, "hidden-actor", &[&packet]);
    let mut fail = pass.clone();
    fail.extend(frame(2.0, &[], 0, &[&unfinished_partial_packet()]));
    for (code, data) in [
        (0, replay_frames(&pass)),
        (1, replay_frames(&fail)),
        (2, replay()),
    ] {
        fs::write(&input, data).unwrap();
        let raw = vrfkit(&["validate", path]).expect_code(code);
        assert!(raw.stderr.contains(path));
        assert!(raw.stderr.contains("branch:"));
        assert!(raw.stdout.contains("=== Stream failures"));
        let run = public_report(&["validate", path, REDACT], code);
        assert!(run.stderr.starts_with("reading [redacted]..."));
        assert!(run.stdout.contains("Skip breakdown:"));
        for detail in ["Stream failures", "Diagnostic Events", "--diagnostics"] {
            assert!(!run.stdout.contains(detail));
        }
        for label in ["VERDICT:", "Total content blocks:", "Unfinished partials:"] {
            assert_eq!(
                line_value(&run.stdout, label),
                line_value(&raw.stdout, label)
            );
        }
    }
}

#[test]
fn redacted_diag_masks_file_and_both_wire_groups_on_stdout_and_disk() {
    let dir = scratch("cli-messages", "hidden-directory");
    let input = dir.join("hidden-input");
    let output = dir.join("hidden-report");
    let packet = unresolved_packet();
    let frames = |name| actor_frame(1.0, &[], 3, name, &[&packet]);
    let mut data = replay_frames(&frames("hidden-main"));
    data.extend(chunk(
        2,
        &checkpoint(0, &checkpoint_tables(&frames("hidden-snapshot")), 0),
    ));
    fs::write(&input, data).unwrap();
    let path = path_arg(&input);
    let raw = vrfkit(&["diag", path, "--include-payloads"]).expect_code(0);
    for token in [
        "hidden-input",
        "hidden-main",
        "hidden-snapshot",
        "payload_hex",
    ] {
        assert!(raw.stdout.contains(token), "{token}");
    }
    assert!(raw.stderr.contains(path));
    let diag = public_report(&["diag", REDACT, path], 0);
    assert!(diag.stderr.starts_with("reading [redacted]..."));
    assert_eq!(json_u64(&diag.stdout, "schema_version"), 4);
    assert!(diag.stdout.contains("\"file\": \"[redacted]\""));
    assert!(diag.stdout.contains("\"branch\": \"[redacted]\""));
    assert!(diag.stdout.contains("\"include_payloads\": false"));
    assert!(!diag.stdout.contains("payload_hex"));
    let (main, snapshot) = diag.stdout.split_once("\"checkpoint\": ").unwrap();
    for stream in [main, snapshot] {
        assert_eq!(json_u64(stream, "total_failures"), 1);
        assert!(stream.contains("\"group_path\": \"[redacted]\""));
        assert!(stream.contains("\"payloads_included\": false"));
        assert!(stream.contains("\"samples\": []"));
    }
    let saved = public_report(&["diag", path, REDACT, "--json", path_arg(&output)], 0);
    assert!(saved.stdout.is_empty());
    assert_eq!(
        fs::read_to_string(&output).unwrap().trim(),
        diag.stdout.trim()
    );
}

#[test]
fn redacted_reports_reject_raw_options_and_hide_dispatch_errors() {
    let dir = scratch("cli-messages", "hidden-directory");
    let input = dir.join("hidden-input");
    fs::write(&input, replay()).unwrap();
    let path = path_arg(&input);
    let blocked = dir.join("hidden-missing-directory").join("hidden-output");
    for (args, expected) in [
        (
            vec!["diag", path, "--json", path_arg(&blocked), REDACT],
            "I/O error: replay or output unavailable",
        ),
        (
            vec!["diag", path, "--json", path, REDACT],
            "invalid command options",
        ),
        (
            vec!["diag", path, "--json", REDACT],
            "--json requires a file path",
        ),
        (
            vec!["diag", path, REDACT, REDACT],
            "duplicate option: --redact-identifiers",
        ),
    ] {
        let run = public_report(&args, 1);
        assert!(run.stdout.is_empty());
        assert_eq!(run.stderr, format!("error: {expected}\n"));
    }
    for (command, detail) in [
        ("validate", "--diagnostics"),
        ("diag", "--include-payloads"),
    ] {
        for args in [
            [command, path, detail, REDACT],
            [command, REDACT, detail, path],
        ] {
            let run = public_report(&args, 1);
            assert!(run.stdout.is_empty());
            assert_eq!(
                run.stderr,
                format!("error: {REDACT} conflicts with {detail}\n")
            );
        }
        public_report(&[command, "--hidden-option", path, REDACT], 1);
    }
    assert_eq!(fs::read(&input).unwrap(), replay());

    let output = dir.join("hidden-report");
    fs::write(&output, b"previous").unwrap();
    let mut truncated = Vec::new();
    add_fstring(&mut truncated, "hidden-checkpoint");
    for (body, id, category) in [
        (truncated, "hidden-checkpoint", "invalid replay checkpoint"),
        (
            checkpoint(7, &[3], 0),
            "checkpoint7",
            "invalid checkpoint schema",
        ),
    ] {
        let mut damaged = replay();
        damaged.extend(chunk(2, &body));
        fs::write(&input, damaged).unwrap();
        let raw = vrfkit(&["diag", path]).expect_code(1);
        assert!(raw.stderr.contains(id));
        let run = public_report(
            &["diag", REDACT, "--json", path_arg(&output), "--", path],
            1,
        );
        assert!(run.stdout.is_empty());
        assert!(!run.stderr.contains(id));
        assert!(run.stderr.ends_with(&format!("error: {category}\n")));
        assert_eq!(fs::read(&output).unwrap(), b"previous");
    }
}

/// Both report sections print their header at zero, with and without the flag.
#[test]
fn validate_prints_empty_sections_with_a_zero_count() {
    let dir = scratch("cli-messages", "zero");
    let input = dir.join("replay.vrf");
    fs::write(&input, replay()).unwrap();
    for extra in [None, Some("--diagnostics")] {
        let mut args = vec!["validate", path_arg(&input)];
        args.extend(extra);
        let run = vrfkit(&args);
        assert_eq!(run.code, Some(2), "{args:?}: {}", run.stderr);
        for header in [
            "=== Stream failures (0 shown) ===",
            "=== Diagnostic Events (0 total) ===",
        ] {
            assert!(run.stdout.contains(header), "{args:?}: {}", run.stdout);
        }
        assert!(!run.stdout.contains("use --diagnostics"), "{}", run.stdout);
    }
}

#[cfg(target_os = "linux")]
fn full_device() -> fs::File {
    fs::File::options().write(true).open("/dev/full").unwrap()
}

/// A stdout that cannot take the text is an ordinary I/O failure, not a panic.
/// `/dev/full` refuses every write with ENOSPC.
#[cfg(target_os = "linux")]
#[test]
fn a_full_stdout_is_an_error_not_a_panic() {
    let dir = scratch("cli_messages", "full_stdout");
    let replay = dir.join("match.vrf");
    std::fs::write(&replay, replay_preamble()).unwrap();
    let replay = path_arg(&replay);
    for args in [
        &["--help"][..],
        &["help"],
        &["inspect", "-h"],
        &["--version"],
        &["validate", "--version"],
        &["inspect", replay],
        &["inspect", replay, "--json"],
        &["gameplay", replay],
        &["gameplay", replay, "--json"],
        &["validate", replay],
        &["diag", replay],
    ] {
        let output = std::process::Command::new(env!("CARGO_BIN_EXE_vrfkit"))
            .args(args)
            .stdout(full_device())
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(1), "{args:?}: {stderr}");
        assert!(
            stderr
                .lines()
                .any(|line| line.starts_with("error: I/O error:")),
            "{args:?}: {stderr}"
        );
    }
}

#[cfg(target_os = "linux")]
#[test]
fn a_full_stderr_preserves_command_verdicts_and_usage_errors() {
    let dir = scratch("cli_messages", "full_error");
    let path = dir.join("match.vrf");
    fs::write(&path, replay()).unwrap();
    for (command, expected) in [("validate", 2), ("diag", 0), ("unknown", 1)] {
        let output = std::process::Command::new(env!("CARGO_BIN_EXE_vrfkit"))
            .args([command, path_arg(&path)])
            .stderr(full_device())
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(expected), "{command}");
    }
}

/// The report is printed after the export is published, so a stderr that takes
/// nothing must not turn the finished export into a failed one.
#[cfg(all(target_os = "linux", feature = "export"))]
#[test]
fn a_full_stderr_does_not_fail_a_published_export() {
    let dir = scratch("cli_messages", "full_stderr");
    let replay = dir.join("match.vrf");
    std::fs::write(&replay, replay_preamble()).unwrap();
    let out = dir.join("out");
    let status = std::process::Command::new(env!("CARGO_BIN_EXE_vrfkit"))
        .args(["export", path_arg(&replay), "--out", path_arg(&out)])
        .args(["--checkpoints", "--progress"])
        .stderr(full_device())
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(0));
    assert!(out.join("manifest.json").is_file());
}

#[test]
fn viewer_errors_precede_json_and_keep_output_empty() {
    let dir = scratch("cli-messages", "viewer");
    let input = dir.join("input.vrf");
    fs::write(&input, replay()).unwrap();
    for rate in ["-1", "1001", "", "1.5", "--help", "65536", "0", "1000"] {
        let run = vrfkit(&["vrfview", path_arg(&input), "--sample-hz", rate]);
        assert_eq!(run.code, Some(1));
        assert!(run.stdout.is_empty());
        let expected = if !cfg!(feature = "export") {
            "without the `export` feature"
        } else if matches!(rate, "0" | "1000") {
            "no players"
        } else {
            "--sample-hz requires"
        };
        assert!(run.stderr.contains(expected), "{rate} {}", run.stderr);
    }
    let run = vrfkit(&[
        "vrfview",
        "missing.vrf",
        "--sample-hz=4",
        "--sample-hz",
        "4",
    ]);
    assert_eq!(run.code, Some(1));
    assert!(run.stdout.is_empty());
    if cfg!(feature = "export") {
        assert!(run.stderr.contains("duplicate option"));
    }
}

#[test]
fn gated_help_and_gzip_options_obey_compiled_availability() {
    for sub in ["vrfview", "export"] {
        let run = vrfkit(&[sub, "--help"]);
        assert_eq!(run.code, Some(if cfg!(feature = "export") { 0 } else { 1 }));
        if cfg!(feature = "export") {
            assert!(run.stderr.is_empty());
            let usage = run
                .stdout
                .lines()
                .map(str::trim)
                .find(|line| line.starts_with(&format!("vrfkit {sub} ")))
                .unwrap();
            assert!(usage.contains("<file.vrf>"));
            if sub == "vrfview" {
                assert!(usage.contains("--sample-hz <rate>") && usage.contains("--gzip"));
                assert!(usage.contains("[--out <file> [--force]]"));
            } else {
                assert!(usage.contains("--out <dir>"));
            }
        } else {
            assert!(run.stdout.is_empty());
            assert!(run.stderr.contains("without the `export` feature"));
        }
    }
    for (options, cause) in [
        (["--sample-hz", "--gzip"], "--sample-hz requires an integer"),
        (["--gzip", "--gzip"], "duplicate option: --gzip"),
        (
            ["--gzip", "--gzip=1"],
            "unknown vrfview option or surplus argument",
        ),
    ] {
        let run = vrfkit(&["vrfview", "missing.vrf", options[0], options[1]]);
        assert_eq!(run.code, Some(1));
        assert!(run.stdout.is_empty());
        assert!(!run.stderr.contains("missing.vrf"));
        assert!(!run.stderr.contains("--gzip=1"));
        let expected = if cfg!(feature = "export") {
            cause
        } else {
            "without the `export` feature"
        };
        assert!(run.stderr.contains(expected), "{}", run.stderr);
    }
}

#[cfg(feature = "export")]
#[test]
fn viewer_file_arguments_have_exact_path_free_diagnostics() {
    let dir = scratch("cli-messages", "private-canary");
    let missing = dir.join("input-canary");
    let path = path_arg(&missing);
    let io = "I/O error: replay or output unavailable";
    let file = "--out requires a file path";
    let rate = "--sample-hz requires an integer in 0..=1000";
    for (args, expected) in [
        (vec![path, "--force"], "--force requires --out <file>"),
        (vec![path, "--out"], file),
        (vec![path, "--out="], file),
        (vec![path, "--out", "--force"], file),
        (vec![path, "--out", "--sample-hz=2"], file),
        (vec![path, "--out", "--gzip"], file),
        (vec![path, "--out", "--", "canary"], file),
        (vec![path, "--sample-hz", "--out", "canary"], rate),
        (vec![path, "--out", "canary", "--sample-hz=1001"], rate),
        (
            vec![path, "--out", "canary", "--out=canary"],
            "duplicate option: --out",
        ),
        (
            vec![path, "--force", "--force"],
            "duplicate option: --force",
        ),
        (
            vec![path, "--out=canary", "surplus-canary"],
            "unknown vrfview option or surplus argument",
        ),
        (vec![path, "--out", "-h"], io),
        (vec![path, "--out", "--version"], io),
        (vec!["--out=canary", "--gzip", "--", path], io),
    ] {
        let run = vrfkit(&[&["vrfview"][..], &args].concat());
        assert_eq!(run.code, Some(1), "{args:?}");
        assert!(run.stdout.is_empty());
        assert_eq!(run.stderr, format!("error: {expected}\n"), "{args:?}");
    }
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);
}

#[cfg(feature = "export")]
#[test]
fn viewer_refuses_unsafe_destinations_and_preserves_prior_bytes_on_decode_error() {
    let dir = scratch("cli-messages", "private-canary");
    let input = dir.join("source-canary");
    let bytes = replay();
    fs::write(&input, &bytes).unwrap();
    let out = dir.join("prior-canary.json");
    fs::write(&out, b"complete").unwrap();
    let second = dir.join("hidden-canary.json");
    fs::write(&second, &bytes).unwrap();
    let link = dir.join("hard-canary");
    fs::hard_link(&input, &link).unwrap();

    let refused = |dest: &std::path::Path, force, reason| {
        let mut args = vec![
            "vrfview",
            "--gzip",
            path_arg(&input),
            "--out",
            path_arg(dest),
        ];
        if force {
            args.push("--force");
        }
        let run = vrfkit(&args);
        assert_eq!(run.code, Some(1));
        assert!(run.stdout.is_empty());
        assert_eq!(run.stderr, format!("error: {reason}\n"));
    };
    let invalid = "--out must name a regular file, symbolic links are refused";
    refused(&dir, true, invalid);
    refused(
        &out,
        false,
        "--out already exists, use --force to replace a regular file",
    );
    refused(&out, true, "no players with verified roster identities");
    refused(
        &dir.join("missing-canary/target"),
        true,
        "cannot access --out destination",
    );
    for dest in [
        &input,
        &second,
        &link,
        &dir.join("NEW.VrF. "),
        &dir.join("new.Replay"),
    ] {
        refused(dest, true, "--out must not overwrite a replay");
    }
    #[cfg(windows)]
    for name in [
        "nul.json",
        "LPT1",
        "Com\u{b2}.gz",
        "aux",
        "private-canary:ads",
        "bad.",
        "bad?",
    ] {
        refused(&dir.join(name), true, invalid);
    }
    #[cfg(unix)]
    for target in [&out, &input, &dir.join("missing-canary")] {
        let symlink = dir.join("symbolic-canary");
        std::os::unix::fs::symlink(target, &symlink).unwrap();
        refused(&symlink, true, invalid);
        assert_eq!(fs::read_link(&symlink).unwrap(), *target);
        fs::remove_file(symlink).unwrap();
    }
    for path in [&input, &second, &link] {
        assert_eq!(fs::read(path).unwrap(), bytes);
    }
    assert_eq!(fs::read(&out).unwrap(), b"complete");
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 4);
}
