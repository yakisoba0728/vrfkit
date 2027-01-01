#![forbid(unsafe_code)]

use super::*;
use std::io::{self, Write};
use std::process::Command;

#[test]
fn program_name_is_required_and_information_requests_obey_option_boundaries() {
    const VERSION: &str = concat!("vrfkit ", env!("CARGO_PKG_VERSION"), "\n");
    let help = invoke(&["help"]);
    help.code(0);
    assert!(
        help.out
            .starts_with("vrfkit -- VALORANT replay (.vrf) toolkit\n\nUSAGE:\n")
    );
    assert!(help.out.ends_with("\n\n"));
    assert!(help.err.is_empty());
    assert_eq!(help.out.contains("--gzip"), cfg!(feature = "export"));
    for args in [Vec::new(), vec!["--version".into()]] {
        let error = cli::run(&args, &mut Vec::new(), &mut Vec::new()).unwrap_err();
        assert_eq!(error.to_string() + "\n", help.out);
    }
    for command in [
        "inspect", "validate", "diag", "gameplay", "timeline", "vrfview", "export",
    ] {
        if !cfg!(feature = "export") && matches!(command, "vrfview" | "export") {
            assert_eq!(
                invoke(&[command, "--help"]).error(),
                format!(
                    "{command} is not available: this binary was built without the `export` feature"
                )
            );
            continue;
        }
        let version = invoke(&[command, "missing", "-V", "-h"]);
        assert_eq!(version.code(0).out, VERSION);
        assert_eq!(
            invoke(&[command, "--help", "--version"]).code(0).out,
            help.out
        );
        assert!(
            invoke(&[command, "--", "-V", "--help"])
                .error()
                .contains("surplus")
        );
    }
    assert_eq!(invoke(&["inspect", "--json", "-h"]).out, help.out);
    assert_eq!(invoke(&["validate", "--json", "-h"]).out, help.out);
    assert_eq!(
        invoke(&["timeline", "--categories", "-V", "--help"]).out,
        help.out
    );
    for category in vrfkit::gameplay::timeline::Category::ALL {
        assert!(help.out.contains(category.as_str()));
    }
    assert_eq!(
        invoke(&["diag", "--json", "--", "-h"]).error(),
        "--json requires a file path"
    );
    assert!(
        invoke(&["diag", "absent", "--json", "-V"])
            .error()
            .contains("absent")
    );
    assert_eq!(invoke(&["diag", "--json", "-V", "--help"]).out, help.out);
    assert_eq!(invoke(&["diag", "--json=-h", "-V"]).out, VERSION);
}

#[test]
fn option_errors_are_deterministic_and_escaped() {
    for (args, message) in [
        (
            &["validate", "input", "other"][..],
            "unknown validate option or surplus argument: other",
        ),
        (
            &["inspect", "--", "-", "--hidden"],
            "unknown inspect option or surplus argument: --hidden",
        ),
        (
            &["inspect", "-bad"],
            "unknown inspect option or surplus argument: -bad (use -- before a path that starts with '-')",
        ),
        (&["diag", "input", "--json="], "--json requires a file path"),
        (&["inspect", "--json", "--json"], "duplicate option: --json"),
        (
            &["diag", "--json", "a", "--json=b"],
            "duplicate option: --json",
        ),
        (&["inspect", "--"], "inspect requires <file.vrf>"),
        (
            &["validate", "f", "--json", "--diagnostics"],
            "--json conflicts with --diagnostics",
        ),
        (
            &["validate", "--json", "f", "--json"],
            "duplicate option: --json",
        ),
        (
            &["timeline", "--categories", "all", "f"],
            "timeline requires --json",
        ),
        (
            &["timeline", "--json", "f"],
            "timeline requires --categories <csv>",
        ),
        (
            &["timeline", "--json", "f", "--categories", "--"],
            "--categories requires a comma-separated list",
        ),
        (
            &[
                "timeline",
                "--json",
                "f",
                "--categories",
                "all",
                "--categories=everything",
            ],
            "duplicate option: --categories",
        ),
        (
            &["validate", "f", HIDE, "--diagnostics"],
            "--redact-identifiers conflicts with --diagnostics",
        ),
        (
            &["diag", "--include-payloads", HIDE, "f"],
            "--redact-identifiers conflicts with --include-payloads",
        ),
        (
            &["gameplay", "a", "--json", "private"],
            "unknown gameplay option or surplus argument",
        ),
    ] {
        let run = invoke(args);
        assert_eq!(run.error(), message, "{args:?}");
        assert!(run.err.is_empty() && run.out.is_empty());
    }
    let bad = "bad\r\n\u{1b}\u{202e}Z";
    let message = invoke(&[bad]).error();
    assert!(message.starts_with(r"unknown subcommand: bad\r\n\u{1b}\u{202e}Z"));
    assert!(!message.contains(bad));
    assert!(invoke(&["inspect", "-"]).error().contains("I/O error: -:"));
}

#[test]
fn redaction_includes_failed_parsing_and_the_underlying_error() {
    let dir = TestDir::temp();
    let absent = dir.join("private-path");
    let mut commands = vec![
        vec!["inspect", HIDE],
        vec!["inspect", "--json", HIDE],
        vec!["diag", HIDE],
        vec!["validate", HIDE],
        vec!["validate", "--json"],
        vec!["timeline", "--json", "--categories", "all"],
        vec!["gameplay", "--json"],
    ];
    if cfg!(feature = "export") {
        commands.push(vec!["vrfview"]);
    }
    for args in commands {
        for path in [name(&dir), name(&absent)] {
            let run = invoke(&[&args[..], &[path]].concat());
            assert_eq!(run.error(), "I/O error: replay or output unavailable");
            assert!(run.out.is_empty());
            assert!(!run.err.contains(path));
            assert!(!format!("{:?}", run.status).contains(path));
        }
        for extra in ["--private-option", "private-name"] {
            let mut invalid = args.clone();
            invalid.splice(1..1, ["first", extra]);
            let run = invoke(&invalid);
            assert!(!run.error().contains("private"));
            assert!(run.error().contains("surplus"));
        }
    }
    let raw = invoke(&["validate", name(&dir)]);
    assert_eq!(
        raw.error(),
        format!(
            "I/O error: {}: is a directory, not a replay file",
            dir.display()
        )
    );
}

#[cfg(feature = "export")]
#[test]
fn export_and_viewer_preflight_flags_match_the_featured_binary() {
    for (args, expected) in [
        (&["export", "file"][..], "export requires --out <dir>"),
        (
            &["export", "file", "--out", "--cancel-file=x"],
            "--out requires a directory path",
        ),
        (
            &["export", "--out=x", "--cancel-file", "--progress"],
            "--cancel-file requires a path",
        ),
        (
            &["export", "--low-resource", "file", "--low-resource"],
            "duplicate option: --low-resource",
        ),
        (
            &["vrfview", "file", "--force"],
            "--force requires --out <file>",
        ),
        (
            &["vrfview", "file", "--sample-hz=1001"],
            "--sample-hz requires an integer in 0..=1000",
        ),
        (
            &["vrfview", "file", "--sample-hz", "-1"],
            "--sample-hz requires an integer in 0..=1000",
        ),
    ] {
        assert_eq!(invoke(args).error(), expected);
    }
    assert!(
        invoke(&["export", "--out=-path", "--", "-missing"])
            .error()
            .contains("-missing")
    );
}

struct Closed;

impl Write for Closed {
    fn write(&mut self, _: &[u8]) -> io::Result<usize> {
        Err(io::Error::other("private-io-message"))
    }
    fn flush(&mut self) -> io::Result<()> {
        Err(io::ErrorKind::BrokenPipe.into())
    }
}

#[test]
fn stderr_is_best_effort_but_stdout_failure_propagates_without_a_private_cause() {
    let root = TestDir::temp();
    let file = replay(&root);
    for command in [
        &["inspect", HIDE][..],
        &["validate", HIDE],
        &["diag", HIDE],
        &["validate", "--json"],
        &["timeline", "--json", "--categories", "all"],
    ] {
        let args = argv(&[command, &[name(&file)]].concat());
        let mut out = Vec::new();
        assert_eq!(
            cli::run(&args, &mut out, &mut Closed).unwrap(),
            ExitCode::SUCCESS
        );
        assert!(!out.is_empty());
        let error = cli::run(&args, &mut Closed, &mut Closed).unwrap_err();
        assert_eq!(error.to_string(), "I/O error: replay or output unavailable");
    }
}

#[test]
fn the_binary_adds_the_error_prefix_and_preserves_validation_status() {
    let root = TestDir::temp();
    let file = root.join("quiet");
    fs::write(&file, vrf_testkit::replay_preamble()).unwrap();
    let bin = env!("CARGO_BIN_EXE_vrfkit");
    let validation = Command::new(bin)
        .args(["validate", HIDE])
        .arg(&file)
        .output()
        .unwrap();
    assert_eq!(validation.status.code(), Some(2));
    assert!(validation.stderr.starts_with(b"reading [redacted]...\n"));
    let failure = Command::new(bin)
        .args(["diag", HIDE, "--private"])
        .output()
        .unwrap();
    assert_eq!(failure.status.code(), Some(1));
    assert!(failure.stdout.is_empty());
    assert_eq!(failure.stderr, b"error: unknown diag option or surplus argument (use -- before a path that starts with '-')\n");
}

#[cfg(unix)]
#[test]
fn invalid_utf8_exits_two_without_the_argument() {
    use std::os::unix::ffi::OsStrExt;
    // Validate the entire command before handling help, including the
    // last argument of an inline list and the first that needs a heap.
    for extra in [0, 5, 6, 64] {
        let output = Command::new(env!("CARGO_BIN_EXE_vrfkit"))
            .arg("inspect")
            .args(std::iter::repeat_n("--help", extra))
            .arg(std::ffi::OsStr::from_bytes(b"private\xff"))
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2));
        assert!(output.stdout.is_empty());
        assert_eq!(output.stderr, b"error: argument is not valid UTF-8\n");
    }
}

#[cfg(target_os = "linux")]
#[test]
fn process_stream_failures_obey_command_error_and_verdict_rules() {
    let root = TestDir::temp();
    let source = replay(&root);
    let bin = env!("CARGO_BIN_EXE_vrfkit");
    let full = || {
        fs::OpenOptions::new()
            .write(true)
            .open("/dev/full")
            .unwrap()
    };
    for cmd in ["inspect", "diag", "validate"] {
        let failed = Command::new(bin)
            .args([cmd, HIDE])
            .arg(&source)
            .stdout(full())
            .output()
            .unwrap();
        assert_eq!(failed.status.code(), Some(1));
        let err = String::from_utf8(failed.stderr).unwrap();
        assert!(err.ends_with("error: I/O error: replay or output unavailable\n"));
        assert!(!err.contains("private-"));
        let ok = Command::new(bin)
            .args([cmd, HIDE])
            .arg(&source)
            .stderr(full())
            .output()
            .unwrap();
        assert_eq!(ok.status.code(), Some(0));
        assert!(!ok.stdout.is_empty());
    }
    #[cfg(feature = "export")]
    {
        let dir = root.join("out");
        let result = Command::new(bin)
            .args(["export", "--progress", "--out"])
            .arg(&dir)
            .arg(&source)
            .stderr(full())
            .output()
            .unwrap();
        assert_eq!(result.status.code(), Some(0));
        assert!(dir.join("manifest.json").is_file());
    }
}
