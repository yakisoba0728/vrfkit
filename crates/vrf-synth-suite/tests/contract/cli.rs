#![forbid(unsafe_code)]
use std::{env, fs, path::Path, process::Command};
use vrf_synth_suite::{MARKER, evidence::document, generate, inventory};
use vrf_testkit::{
    Replay, TestDir, frame::actor_frame, packet::unresolved_packet, schema::checkpoint_tables,
};

fn driver() -> Command {
    Command::new(env!("CARGO_BIN_EXE_vrf-synth"))
}

#[test]
fn separate_processes_generate_exactly_the_inventory() {
    let dir = TestDir::temp();
    let identity = driver().arg("identity").output().unwrap();
    assert!(identity.status.success());
    let doc = document(&identity.stdout).unwrap();
    assert_eq!(doc["suite"], env!("CARGO_PKG_VERSION"));
    assert_eq!(doc["compiler"], env!("GENERATOR_COMPILER"));
    assert_eq!(doc["target"], env!("GENERATOR_TARGET"));
    assert_eq!(doc["profile"], env!("GENERATOR_PROFILE"));
    assert_eq!(doc["opt_level"], env!("GENERATOR_OPT_LEVEL"));
    for key in ["compiler", "target", "profile", "opt_level"] {
        let text = doc[key].as_str().unwrap();
        assert!(!text.is_empty() && !text.contains(['\n', '\r', '/', '\\']));
    }
    assert_eq!(
        doc["cases"],
        serde_json::json!(inventory().collect::<Vec<_>>())
    );
    for dest in ["first", "second path \u{d55c}"] {
        let path = dir.join(dest);
        assert!(
            driver()
                .args(["generate", "all"])
                .arg(&path)
                .status()
                .unwrap()
                .success()
        );
        assert_eq!(fs::read_dir(&path).unwrap().count(), 31);
        for id in inventory() {
            assert!(
                fs::read(path.join(format!("{id}.vrf"))).unwrap() == generate(id),
                "{id}"
            );
        }
        let prior = path.join(format!("{}.vrf", inventory().next().unwrap()));
        fs::write(&prior, b"keep").unwrap();
        let retry = driver()
            .args(["generate", "s1"])
            .arg(&path)
            .output()
            .unwrap();
        assert_eq!(retry.status.code(), Some(1));
        assert_eq!(fs::read(prior).unwrap(), b"keep");
    }
}

#[test]
fn invalid_requests_never_discover_a_consumer_or_publish_a_fixture() {
    let dir = TestDir::temp();
    for args in [
        &["check"][..],
        &["benchmark"],
        &["check", "--cli", "missing"],
        &["check", "--cli", "missing", "--cli", "other"],
        &["generate", "../x", "out"],
        &["generate", "all", "out", "extra"],
        &["scale", "0", "out"],
        &["scale", "21", "out"],
        &["scale", "-1", "out"],
        &[
            "benchmark",
            "--cli",
            "absent",
            "--repeats",
            "0",
            "--out",
            "out",
        ],
    ] {
        let result = driver()
            .current_dir(dir.path())
            .args(args)
            .output()
            .unwrap();
        assert_eq!(result.status.code(), Some(1));
        assert!(result.stdout.is_empty() && !result.stderr.is_empty());
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    }
}

fn probe_refusals_and_redaction(cli: &Path) {
    let dir = TestDir::temp();
    let path = dir.join(MARKER);
    let run = |args: &[&str]| {
        Command::new(cli)
            .args(args)
            .arg("--")
            .arg(&path)
            .output()
            .unwrap()
    };
    fs::write(&path, Replay::default().finish()).unwrap();
    let empty = run(&["validate", "--redact-identifiers"]);
    assert_eq!(empty.status.code(), Some(2));
    assert!(
        String::from_utf8(empty.stdout)
            .unwrap()
            .contains("CANNOT VALIDATE")
    );

    let frame = actor_frame(1., &[], 3, MARKER, &[&unresolved_packet()]);
    let mut input = Replay::default();
    input
        .data(0, 1000, &frame)
        .checkpoint(0, 1000, &checkpoint_tables(&frame));
    fs::write(&path, input.finish()).unwrap();
    let diagnostic = run(&["diag", "--redact-identifiers"]);
    assert!(diagnostic.status.success());
    let doc = document(&diagnostic.stdout).unwrap();
    assert!(!doc.to_string().contains(MARKER));
    assert!(
        !String::from_utf8(diagnostic.stderr)
            .unwrap()
            .contains(MARKER)
    );
    for stream in ["main", "checkpoint"] {
        let failures = &doc["failures"][stream];
        assert_eq!(failures["preserved_unresolved"], 1);
        assert_eq!(failures["real_loss"], 0);
        assert_eq!(failures["cells"][0]["group_path"], "[redacted]");
        assert_eq!(failures["cells"][0]["samples"], serde_json::json!([]));
    }

    // A broken checkpoint after valid main data must not publish partial output.
    let mut broken = Replay::default();
    broken.data(0, 1000, &frame).checkpoint(0, 1000, &[0]);
    fs::write(&path, broken.finish()).unwrap();
    let dest = dir.join("tables");
    let export = run(&["export", "--checkpoints", "--out", dest.to_str().unwrap()]);
    assert_eq!(export.status.code(), Some(1));
    assert!(!dest.exists());
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
}

fn probe_viewer_rates(cli: &Path) {
    let dir = TestDir::temp();
    let path = dir.join(MARKER);
    fs::write(&path, generate("s1")).unwrap();
    let run = |args: &[&str]| {
        Command::new(cli)
            .arg("vrfview")
            .args(args)
            .arg("--")
            .arg(&path)
            .output()
            .unwrap()
    };
    let default = run(&[]);
    assert!(default.status.success() && default.stderr.is_empty());
    let mut raw = None;
    for hz in [0, 1, 12, 1000] {
        let output = run(&[&format!("--sample-hz={hz}")]);
        assert!(output.status.success() && output.stderr.is_empty());
        assert_eq!(output.stdout == default.stdout, hz == 12);
        let doc = document(&output.stdout).unwrap();
        assert_eq!(doc["provenance"]["sampleHz"], hz);
        let samples = doc["tracks"][0]["samples"].as_array().unwrap();
        let x = |time: u32| {
            samples
                .chunks_exact(6)
                .find(|row| row[0] == time)
                .map(|row| row[1].as_f64().unwrap())
        };
        // The last 6500 ms correction wins. Keep both sides of the jump,
        // but only unsampled or millisecond bins keep the interior pose.
        assert_eq!(x(6500), Some(60.));
        assert_eq!(x(6510), matches!(hz, 0 | 1000).then_some(61.));
        assert_eq!((x(6520), x(6530)), (Some(62.), Some(62.)));
        if hz == 0 {
            raw = Some(doc["tracks"].clone());
        } else if hz == 1000 {
            assert_eq!(raw.as_ref(), Some(&doc["tracks"]));
        }
    }
    for bad in ["-1", "1001", "65536", "1.2", "NaN"] {
        let output = run(&["--sample-hz", bad]);
        assert_eq!(output.status.code(), Some(1));
        assert!(output.stdout.is_empty());
        let message = String::from_utf8(output.stderr).unwrap();
        assert!(message.contains("0..=1000") && !message.contains(MARKER));
    }
}

#[test]
fn caller_supplied_cli_conformance_and_benchmark() {
    let Some(cli) = env::var_os("VRFKIT_EXE") else {
        // A library-only checkout has no authorized CLI. The hosted job must
        // always exercise the external consumer and Python interoperability.
        assert!(
            env::var_os("GITHUB_ACTIONS").is_none(),
            "CI requires VRFKIT_EXE"
        );
        eprintln!("library-only run: set VRFKIT_EXE to check a built CLI");
        return;
    };
    probe_refusals_and_redaction(Path::new(&cli));
    probe_viewer_rates(Path::new(&cli));
    let mut flags = vec![];
    for (key, flag) in [
        ("VRF_SYNTH_GAMEPLAY", "--gameplay"),
        ("VRF_SYNTH_VRFVIEW", "--vrfview"),
    ] {
        if let Some(value) = env::var_os(key) {
            assert_eq!(value, "1", "{key} should be unset or 1");
            flags.push(flag);
        }
    }
    let mut check = driver();
    check.arg("--cli").arg(&cli).args(&flags);
    if let Some(python) = env::var_os("PYTHON") {
        check.arg("--python").arg(python);
    } else {
        assert!(
            env::var_os("GITHUB_ACTIONS").is_none(),
            "CI requires PYTHON"
        );
    }
    let checked = check.output().unwrap();
    assert!(
        checked.status.success(),
        "{}",
        String::from_utf8_lossy(&checked.stderr)
    );
    let doc = document(&checked.stdout).unwrap();
    assert_eq!(doc["cases"], 31);
    assert_eq!(doc["invocations"], 310);
    assert_eq!(doc["gameplay"], true);
    assert_eq!(doc["vrfview"], true);
    assert_eq!(doc["verdict"], "passed");

    let dir = TestDir::temp();
    let report = dir.join("timing.json");
    let timed = driver()
        .args(["benchmark", "--cli"])
        .arg(&cli)
        .args(&flags)
        .args(["--blocks", "1", "--out"])
        .arg(&report)
        .output()
        .unwrap();
    assert!(
        timed.status.success(),
        "{}",
        String::from_utf8_lossy(&timed.stderr)
    );
    let result = document(&fs::read(report).unwrap()).unwrap();
    assert_eq!(
        result["generator"],
        document(&driver().arg("identity").output().unwrap().stdout).unwrap()
    );
    assert_eq!(result["candidate_first"], false);
    assert_eq!(result["work"]["motion"], 10000);
    let samples = result["samples"].as_array().unwrap();
    let modes = [
        "Inspect", "Validate", "Diag", "Main", "Saved", "Serial", "Gameplay", "Raw", "Sampled",
        "Gzip",
    ];
    assert!(
        samples
            .iter()
            .map(|s| s["mode"].as_str().unwrap())
            .eq(modes)
    );
    for sample in samples {
        let seconds = sample["wall_seconds"].as_f64().unwrap();
        assert!(seconds > 0.);
        for (rate, n) in [
            ("movement_rows_s", 10000.),
            ("rpc_invocations_s", 17500.),
            ("input_MB_s", result["input_bytes"].as_f64().unwrap() / 1e6),
        ] {
            assert!((sample[rate].as_f64().unwrap() * seconds - n).abs() < 1e-8);
        }
        if cfg!(target_os = "linux") && std::path::Path::new("/usr/bin/time").is_file() {
            assert!(sample["peak_rss_bytes"].as_u64().unwrap() > 0);
        }
    }
}
