use std::{
    collections::BTreeSet,
    convert::Infallible,
    env, fs,
    path::Path,
    process::{Command, Stdio},
};

use vrf_testkit::{Info, TestDir, chunk, header_payload_for_branch, replay::frame, replay_info};
use vrfkit::{ReplayError, ReplayReader, run_cli, vrfview::Options};

use super::{
    fixtures::{FRIENDLY, match_summary, replay, viewer_replay},
    viewer::assert_private,
};

// run_cli writes directly to stdout/stderr. Re-enter only this test once, so
// thousands of dispatches share one process and the parent can check output.
fn isolated(test: &str, stdout: Stdio, body: impl FnOnce(&str)) -> Option<String> {
    const CHILD: &str = "VRF_RESILIENCE_CHILD";
    if env::var(CHILD).as_deref() == Ok(test) {
        let dir = TestDir::under(Path::new(env!("CARGO_TARGET_TMPDIR")), "PrivateDir392");
        let file = dir.join("PrivateFile169.vrf");
        body(file.to_str().unwrap());
        eprintln!("completed {test}");
        return None;
    }
    let result = Command::new(env::current_exe().unwrap())
        .args(["--exact", test, "--nocapture"])
        .env(CHILD, test)
        .env("RUST_BACKTRACE", "1")
        .stdout(stdout)
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&result.stderr);
    // The default panic hook also reports a panic caught inside a decoder.
    // Keep the triggering case even when a long backtrace follows it.
    let end = stderr.find("panicked at").unwrap_or(stderr.len());
    let failed = &stderr[..end];
    let start = failed.rfind("seed=").unwrap_or(0);
    assert!(
        result.status.success()
            && end == stderr.len()
            && stderr.contains(&format!("completed {test}")),
        "{test} failed ({})\n{}",
        result.status,
        &stderr[start..]
    );
    Some(String::from_utf8(result.stdout).unwrap() + &stderr)
}

fn dispatch(path: &str, verb: &str, flags: &[&str]) -> Result<u8, ReplayError> {
    let mut args = vec!["vrfkit".into(), verb.into(), path.into()];
    args.extend(flags.iter().map(|s| s.to_string()));
    run_cli(&args)
}

#[test]
fn private_cli_output_and_errors() {
    let Some(output) = isolated(
        "cli::private_cli_output_and_errors",
        Stdio::piped(),
        |path| {
            let mut unsupported = replay_info(&Info {
                friendly_name: FRIENDLY,
                ..Info::default()
            });
            unsupported.extend(chunk(
                0,
                &header_payload_for_branch("PrivateBranch744", 0, &[0; 4]),
            ));
            unsupported.push(0); // inspect fails on the incomplete next header
            let good = viewer_replay();
            for (verb, flags) in [
                ("inspect", &["--redact-identifiers"][..]),
                ("inspect", &["--redact-identifiers", "--json"]),
                ("validate", &["--redact-identifiers"]),
                ("diag", &["--redact-identifiers"]),
                ("gameplay", &["--json"]),
                ("vrfview", &[]),
            ] {
                for bad in [None, Some(&unsupported[..]), Some(&good[..63])] {
                    if let Some(data) = bad {
                        fs::write(path, data).unwrap();
                    }
                    let error = dispatch(path, verb, flags).unwrap_err();
                    assert_private(&error.to_string());
                    assert_private(&format!("{error:?}"));
                }
                fs::write(path, &good).unwrap();
                assert_eq!(dispatch(path, verb, flags).unwrap(), 0);
                fs::remove_file(path).unwrap();
            }
        },
    ) else {
        return;
    };
    assert_private(&output);
    assert!(output.contains("[redacted]"));
    for field in ["friendly_name", "timestamp_ticks", "guid"] {
        assert!(output.contains(&format!("\"{field}\": null")));
    }
    assert!(output.contains("\"schema_version\": 1"));
    assert!(output.contains("Player 1"));
}

const CASES: usize = 1024;
const WINDOW: usize = 32;

// xorshift32, fixed-width arithmetic on all hosts.
fn next(state: &mut u32) -> u32 {
    *state ^= *state << 13;
    *state ^= *state >> 17;
    *state ^= *state << 5;
    *state
}

#[test]
fn seeded_single_bit_edits() {
    sweep("cli::seeded_single_bit_edits", 0x5265_7039, true);
}

#[test]
fn seeded_single_byte_edits() {
    sweep("cli::seeded_single_byte_edits", 0x5265_7040, false);
}

fn sweep(test: &str, seed: u32, single_bit: bool) {
    isolated(test, Stdio::null(), |path| {
        let bases = [replay(&frame(0.5, &[(9, 2)], 3, &[])), viewer_replay()];
        // Give each byte in two critical windows eight distinct edits. The
        // first covers file magic, version and the custom version table.
        // The second spans compression, encryption, key length and the
        // Header chunk prefix. Draw the other half across both whole replays.
        let info_len = replay_info(&Info {
            friendly_name: FRIENDLY,
            ..Info::default()
        })
        .len();
        let starts = [0, info_len - 12];
        for data in &bases {
            assert!(ReplayReader.read(data, |_| Ok::<_, Infallible>(())).is_ok());
            assert!(match_summary(data).is_ok());
        }
        let mut accepted = [0usize; 6];
        let mut seen = BTreeSet::new();
        let mut state = seed;
        for case in 0..CASES {
            let base = case % bases.len();
            let index = case / bases.len();
            let mut data = bases[base].clone();
            let (offset, mask) = (0..100)
                .find_map(|_| {
                    let in_window = index < WINDOW * 8;
                    let offset = if in_window {
                        starts[base] + index / 8
                    } else {
                        next(&mut state) as usize % data.len()
                    };
                    let mask = if single_bit && in_window {
                        1 << (index % 8)
                    } else if single_bit {
                        1 << (next(&mut state) % 8)
                    } else {
                        let mask = next(&mut state) as u8;
                        if mask.count_ones() < 2 {
                            return None;
                        }
                        mask
                    };
                    seen.insert((base, offset, mask)).then_some((offset, mask))
                })
                .expect("ran out of distinct edits");
            data[offset] ^= mask;
            eprintln!("seed={seed:#x} case={case} base={base} offset={offset} xor={mask:#x}");
            fs::write(path, &data).unwrap();
            let reader = ReplayReader.read(&data, |_| Ok::<_, Infallible>(()));
            let inspect = dispatch(path, "inspect", &["--redact-identifiers", "--json"]);
            let validate = dispatch(path, "validate", &[]);
            let gameplay = dispatch(path, "gameplay", &["--json"]);
            let game = match_summary(&data);
            let viewer = Options::default().read(&data);
            for error in [inspect.as_ref().err(), gameplay.as_ref().err()]
                .into_iter()
                .flatten()
            {
                assert_private(&error.to_string());
            }
            if let (Ok(summary), Ok(code)) = (&reader, &validate) {
                assert_eq!(summary.block_verdict().exit_code(), *code);
            }
            assert_eq!(game.is_ok(), gameplay.is_ok());
            for (n, ok) in accepted.iter_mut().zip([
                reader.is_ok(),
                inspect.is_ok(),
                validate.is_ok(),
                gameplay.is_ok(),
                game.is_ok(),
                viewer.is_ok(),
            ]) {
                *n += usize::from(ok);
            }
        }
        assert_eq!(seen.len(), CASES);
        assert!(accepted.iter().all(|&n| n > 0 && n < CASES), "{accepted:?}");
    });
}
