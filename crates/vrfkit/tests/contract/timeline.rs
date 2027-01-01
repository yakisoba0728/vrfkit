#![forbid(unsafe_code)]

use super::*;
use serde_json::Value;
use vrf_testkit::Build;
use vrfkit::gameplay::timeline::{EventMask, read_timeline};

#[test]
fn timeline_writes_exact_facade_json_for_legacy_extended_and_high_bit_selections() {
    let dir = TestDir::temp();
    let path = replay(&dir);
    let bytes = stream();
    for (selection, mask, version) in [
        ("all", EventMask::ALL, 1),
        ("everything", EventMask::EVERYTHING, 2),
        (
            "gameplay,damage",
            EventMask::GAMEPLAY | EventMask::DAMAGE,
            1,
        ),
        (
            " RANDOM_STATE, gameplay ",
            EventMask::RANDOM_STATE | EventMask::GAMEPLAY,
            2,
        ),
    ] {
        let expected = read_timeline(&bytes, mask).unwrap();
        let run = invoke(&[
            "timeline",
            "--json",
            "--categories",
            selection,
            "--",
            name(&path),
        ]);
        assert_eq!(run.code(0).out, expected.to_json());
        assert!(run.err.is_empty());
        assert!(!run.out.contains("private-"));
        let doc: Value = serde_json::from_str(&run.out).unwrap();
        assert_eq!(doc["schema_version"], version);
        assert_eq!(doc["enabled_mask"], mask.bits());
        assert_eq!(
            doc["counts"].as_object().unwrap().len(),
            mask.bits().count_ones() as usize
        );
        assert!(!doc["events"].as_array().unwrap().is_empty());
        let partial = invoke(&[
            "timeline",
            name(&path),
            "--partial",
            "--json",
            &format!("--categories={selection}"),
        ]);
        assert_eq!(partial.code(0).out, run.out);
        assert!(partial.err.is_empty());
    }
}

#[test]
fn partial_reports_name_only_omitted_categories_on_stderr() {
    let dir = TestDir::temp();
    let path = dir.join("private-input");
    let mut replay = Replay::new(Build::V1311);
    replay
        .event(&EventKind::RoundStarted(0).at(10))
        .event(&EventKind::RoundStarted(1).at(10));
    let bytes = replay.finish();
    fs::write(&path, &bytes).unwrap();
    let args = [
        "timeline",
        "--json",
        "--categories",
        "gameplay,melee,regions",
        name(&path),
    ];
    let strict = invoke(&args);
    assert_eq!(
        strict.error(),
        "timeline category refused the replay (try --partial)"
    );
    assert!(strict.out.is_empty() && strict.err.is_empty());
    let partial = invoke(&[&args[..], &["--partial"]].concat());
    assert_eq!(
        partial.code(0).out,
        read_timeline(&bytes, EventMask::GAMEPLAY)
            .unwrap()
            .to_json()
    );
    assert_eq!(
        partial.err,
        concat!(
            "timeline omitted unavailable category regions\n",
            "timeline omitted unavailable category melee\n"
        )
    );
}

#[test]
fn invalid_categories_are_rejected_before_opening_the_file_without_echoing_values() {
    for value in [
        "private-value",
        "gameplay,",
        "gameplay,GAMEPLAY",
        "all,melee",
        "everything,all",
    ] {
        let run = invoke(&[
            "timeline",
            "--json",
            "--categories",
            value,
            "--",
            "private-input",
        ]);
        assert!(run.error().starts_with("invalid --categories:"));
        assert!(!run.error().contains("private-"));
        assert!(run.out.is_empty() && run.err.is_empty());
    }
}
