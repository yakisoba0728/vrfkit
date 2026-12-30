#![forbid(unsafe_code)]

use super::{BRANCH, DEST, FILE, Output, no_markers, run, scratch};
use crate::fixtures::{bad_clock, check_gzip, viewer};
use serde_json::Value;
use std::{fs, io::Cursor, path::Path, process::ExitCode};
use vrf_testkit::{Header, Info, Replay, chunk};
use vrfkit::{
    CommandError, ReadError, gameplay,
    vrfview::{self, Options, browser},
};

#[test]
fn redacted_projections_preserve_the_previous_gzip_member_on_every_failure() {
    let root = scratch();
    let path = root.join(FILE);
    let dest = root.join(DEST);
    let gzip = [
        "--sample-hz",
        "12",
        "--gzip",
        "--out",
        dest.to_str().unwrap(),
        "--force",
    ];
    let valid = viewer();
    fs::write(&path, &valid).unwrap();
    let plain = run("vrfview", &path, &["--sample-hz", "12"]);
    let saved = run("vrfview", &path, &gzip);
    for output in [&plain, &saved] {
        output.check_redaction();
        assert_eq!(output.status.as_ref().unwrap(), &ExitCode::SUCCESS);
    }
    assert!(saved.stdout.is_empty() && plain.stdout.ends_with("}\n"));
    let original = fs::read(&dest).unwrap();
    check_gzip(&original, plain.stdout.as_bytes());
    fs::remove_file(&path).unwrap();

    let mut event = valid.clone();
    event.extend(bad_clock(f32::NAN).chunk());
    let mut frame = valid.clone();
    frame.extend(chunk(1, &[0; 3]));
    let unknown = Replay::from_parts(
        &Info::default(),
        &Header {
            branch: BRANCH,
            ..Header::default()
        },
    )
    .finish();
    for input in [
        None,
        Some(&valid[..7]),
        Some(&unknown),
        Some(&valid[..valid.len() - 1]),
        Some(&event),
        Some(&frame),
    ] {
        if let Some(data) = input {
            fs::write(&path, data).unwrap();
        }
        for (command, flags) in [
            ("gameplay", &["--json"][..]),
            ("vrfview", &["--sample-hz", "0"]),
            ("vrfview", &["--sample-hz", "12"]),
            ("vrfview", &gzip),
        ] {
            let failed = run(command, &path, flags);
            failed.check_redaction();
            assert!(
                failed.status.is_err() && failed.stdout.is_empty(),
                "{command}"
            );
        }
        assert!(fs::read(&dest).unwrap() == original);
        assert_eq!(
            fs::read_dir(&root).unwrap().count(),
            1 + usize::from(input.is_some())
        );
    }
}

#[test]
fn invalid_rate_and_option_values_are_refused_before_opening_private_inputs() {
    let root = scratch();
    let missing = root.join(FILE);
    for bad in ["-1", "1001", "65536", "1.5", "NaN", FILE] {
        let output = run("vrfview", &missing, &["--sample-hz", bad]);
        output.check_redaction();
        assert!(output.stdout.is_empty());
        assert!(matches!(output.status, Err(CommandError::Usage(s)) if s.contains("0..=1000")));
    }
    for command in ["gameplay", "vrfview"] {
        let output = run(command, &missing, &["--bad-canary", "--json"]);
        output.check_redaction();
        assert!(output.status.is_err() && output.stdout.is_empty());
    }
    assert_eq!(fs::read_dir(&root).unwrap().count(), 0);
}

fn check_json(output: Output, expected: Option<&[u8]>) {
    output.check_redaction();
    assert!(output.stderr.is_empty());
    if let Some(bytes) = expected {
        assert_eq!(output.status.unwrap(), ExitCode::SUCCESS);
        let canonical = serde_json::from_str::<Value>(&output.stdout)
            .unwrap()
            .to_string();
        no_markers(&canonical);
        // The testkit subject ends in twelve identical characters.
        assert!(!canonical.contains(&"a".repeat(12)));
        assert!(output.stdout.as_bytes() == bytes);
    } else {
        assert!(output.status.is_err() && output.stdout.is_empty());
    }
}

fn check_match(path: &Path, input: &[u8]) -> bool {
    let mut memory = Vec::new();
    let mut file = Vec::new();
    let counts = gameplay::stream(input, &mut |event| {
        memory.push(event);
        Ok::<_, ()>(())
    });
    let other = gameplay::stream_path(path, &mut |event| {
        file.push(event);
        Ok::<_, ()>(())
    });
    assert_eq!(memory, file);
    match (counts, other) {
        (Ok(a), Ok(b)) => assert_eq!(a, b),
        (Err(ReadError::Replay(a)), Err(ReadError::Replay(b))) => {
            assert_eq!(std::mem::discriminant(&a), std::mem::discriminant(&b));
            assert_eq!(a.to_string(), b.to_string());
        }
        _ => panic!("gameplay stream results differ across sources"),
    }

    let json = gameplay::read(input)
        .ok()
        .map(|done| done.value.to_json(&done.summary).unwrap());
    check_json(
        run("gameplay", path, &["--json"]),
        json.as_deref().map(str::as_bytes),
    );
    json.is_some()
}

fn check_view(path: &Path, input: &[u8], hz: u16) -> bool {
    let opts = Options::default().with_sample_hz(hz).unwrap();
    let native = vrfview::read(input, opts);
    let json = native.as_ref().ok().map(|done| {
        let mut plain = vec![];
        done.value.write_json(&mut plain).unwrap();
        plain.push(b'\n');
        plain
    });
    let output = run("vrfview", path, &["--sample-hz", &hz.to_string()]);
    check_json(output, json.as_deref());
    if hz == 12 {
        let worker = browser::convert_counted(&mut Cursor::new(input), |_, _, _| Ok(()));
        assert_eq!(worker.is_ok(), native.is_ok());
        if let Some(plain) = &json {
            let (bundle, size) = worker.unwrap();
            let mut compact = vec![];
            bundle.write_json(&mut compact).unwrap();
            assert_eq!(size as usize, compact.len());
            assert!(compact == plain[..plain.len() - 1]);
            let mut encoded = vec![];
            native.unwrap().value.write_gzip(&mut encoded).unwrap();
            check_gzip(&encoded, plain);
        }
    }
    json.is_some()
}

#[test]
fn projected_byte_edits_compare_redacted_files_with_slice_and_browser_outputs() {
    let root = scratch();
    let path = root.join(FILE);
    let mut input = viewer();
    let mut successes = [0; 3];
    // Include the event body, movement declarations and late roster as well
    // as the header. Each edit starts from the same complete document.
    for index in 0..64 {
        let offset = index * input.len() / 64;
        for mask in [1, 0x80] {
            input[offset] ^= mask;
            fs::write(&path, &input).unwrap();
            successes[0] += usize::from(check_match(&path, &input));
            successes[1] += usize::from(check_view(&path, &input, 0));
            successes[2] += usize::from(check_view(&path, &input, 12));
            input[offset] ^= mask;
        }
    }
    assert!(successes.iter().all(|&n| n > 0 && n < 128));
}
