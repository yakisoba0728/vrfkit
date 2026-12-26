//! `vrfkit inspect --json`: every header and info field, the 12.06+ header
//! extension in both forms, and a default text output that is not the JSON.

#![forbid(unsafe_code)]

mod common;

use std::fs;

use common::*;

const BRANCH: &str = "++Ares-Core+release-12.10";

fn replay(branch: &str, extension: &[u8], info: &Info) -> Vec<u8> {
    let frames = frame(1.0, &[], 0, &[]);
    let mut data = replay_info(info);
    data.extend(chunk(0, &header_payload_for_branch(branch, 2, extension)));
    data.extend(chunk(1, &replay_data(&frames, frames.len())));
    data
}

fn inspect_json(name: &str, bytes: &[u8], extra: &[&str]) -> String {
    let dir = scratch("inspect-json", name);
    let path = dir.join("replay.vrf");
    fs::write(&path, bytes).unwrap();
    let mut args = vec!["inspect", path_arg(&path), "--json"];
    args.extend(extra);
    let run = vrfkit(&args);
    assert_eq!(run.code, Some(0), "{}", run.stderr);
    assert!(run.stderr.is_empty(), "{}", run.stderr);
    run.stdout
}

#[test]
fn the_json_carries_every_header_and_info_field() {
    let info = Info {
        network_version: 7,
        timestamp: 0x0123_4567_89AB_CDEF,
        custom_versions: vec![(LOCAL_REPLAY, 7), ([1, 2, 3, 4], 9)],
        ..Info::default()
    };
    let json = inspect_json(
        "fields",
        &replay(BRANCH, &[3, 0, 0, 0, b'1', b'9', 0], &info),
        &[],
    );
    assert!(json.is_ascii());
    let [a, b, c, d] = LOCAL_REPLAY;
    let local_replay = format!("{{ \"guid\": [{a}, {b}, {c}, {d}], \"version\": 7 }}");
    for expected in [
        "\"network_version\": 7",
        "\"network_version\": 19",
        "\"timestamp_ticks\": 81985529216486895",
        "\"network_checksum\": 287454020",
        "\"engine_network_protocol_version\": 32",
        "\"game_network_protocol_version\": 1432778632",
        "\"guid\": [1122867, 1146447479, 2291772091, 3437096703]",
        "\"branch\": \"++Ares-Core+release-12.10\"",
        "\"friendly_name\": \"Match\"",
        "\"platform\": \"Windows\"",
        "{ \"name\": \"Ascent\", \"time_ms\": 42 }",
        // The header's two (zeroed) entries, and the info table's two, each
        // with its GUID words and version.
        "{ \"guid\": [0, 0, 0, 0], \"version\": 0 }",
        local_replay.as_str(),
        "{ \"guid\": [1, 2, 3, 4], \"version\": 9 }",
        "\"valorant_header_extension\": \"19\"",
        "\"valorant_header_extension_hex\": \"313900\"",
    ] {
        assert!(
            json.contains(expected),
            "{expected:?} missing from:\n{json}"
        );
    }
    assert_eq!(json.matches("\"version\": 0 }").count(), 2, "{json}");
    // The two game-specific strings' lengths ("valorant", "competitive"),
    // not their contents.
    let compact: String = json.split_whitespace().collect();
    assert!(
        compact.contains("\"game_specific_data_lengths\":[8,11]"),
        "{json}"
    );
}

#[test]
fn the_extension_is_text_only_when_it_is_exactly_one_string() {
    let info = Info::default();
    // Not a string: bytes stay, text is null.
    let json = inspect_json(
        "not-a-string",
        &replay(BRANCH, &[2, 0, 0, 0, 1, 2], &info),
        &[],
    );
    assert!(
        json.contains("\"valorant_header_extension\": null"),
        "{json}"
    );
    assert!(
        json.contains("\"valorant_header_extension_hex\": \"0102\""),
        "{json}"
    );
    // The legacy layout has no extension: both null, not an empty string.
    let json = inspect_json(
        "legacy",
        &replay("++Ares-Core+release-12.05", &[], &info),
        &[],
    );
    assert!(
        json.contains("\"valorant_header_extension\": null"),
        "{json}"
    );
    assert!(
        json.contains("\"valorant_header_extension_hex\": null"),
        "{json}"
    );
}

#[test]
fn redaction_removes_the_friendly_name_from_the_json() {
    let json = inspect_json(
        "redacted",
        &replay(BRANCH, &[0, 0, 0, 0], &Info::default()),
        &["--redact-identifiers"],
    );
    assert!(json.contains("\"friendly_name\": null"), "{json}");
    assert!(!json.contains("Match"), "{json}");
}

#[test]
fn the_default_output_is_still_the_text_report() {
    let dir = scratch("inspect-json", "text");
    let path = dir.join("replay.vrf");
    fs::write(&path, replay(BRANCH, &[0, 0, 0, 0], &Info::default())).unwrap();
    let text = vrfkit(&["inspect", path_arg(&path)]);
    assert_eq!(text.code, Some(0), "{}", text.stderr);
    assert!(text.stdout.contains("=== Chunks ==="), "{}", text.stdout);
    assert!(
        !text.stdout.trim_start().starts_with('{'),
        "{}",
        text.stdout
    );
    assert!(!text.stdout.contains("valorant_header_extension"));
}

/// `--json` is a flag of `inspect`, so a help or version request after it is
/// still one; `diag` keeps `--json` as a valued option (see cli_messages.rs).
#[test]
fn help_and_version_still_win_after_the_json_flag() {
    let run = vrfkit(&["inspect", "missing.vrf", "--json", "-V"]);
    assert_eq!(run.code, Some(0), "{}", run.stderr);
    assert_eq!(
        run.stdout.trim_end(),
        format!("vrfkit {}", env!("CARGO_PKG_VERSION"))
    );
    let run = vrfkit(&["inspect", "--json", "--help"]);
    assert_eq!(run.code, Some(0), "{}", run.stderr);
    assert!(run.stdout.contains("--json"), "{}", run.stdout);
}

/// The manifest carries the header's own validated versions, both
/// custom-version table sizes and the extension text, each from its own source.
#[cfg(feature = "export")]
#[test]
fn the_manifest_carries_the_header_versions_and_extension_text() {
    let manifest = |name: &str, bytes: &[u8]| {
        let dir = scratch("inspect-json", name);
        let path = dir.join("replay.vrf");
        fs::write(&path, bytes).unwrap();
        let out = dir.join("out");
        let run = vrfkit(&["export", path_arg(&path), "--out", path_arg(&out)]);
        assert_eq!(run.code, Some(0), "{}\n{}", run.stdout, run.stderr);
        fs::read_to_string(out.join("manifest.json")).expect("a manifest")
    };
    // Three info entries against the header's two, so a swapped source shows.
    let info = Info {
        network_version: 7,
        timestamp: 0x0123_4567_89AB_CDEF,
        custom_versions: vec![(LOCAL_REPLAY, 7), ([1, 2, 3, 4], 9), ([5, 6, 7, 8], 1)],
        ..Info::default()
    };
    let text = manifest(
        "manifest-text",
        &replay(BRANCH, &[3, 0, 0, 0, b'1', b'9', 0], &info),
    );
    for expected in [
        "\"info_network_version\": 7",
        "\"header_network_version\": 19",
        "\"timestamp_ticks\": 81985529216486895",
        "\"engine_network_protocol_version\": 32",
        "\"custom_version_count\": 2",
        "\"info_custom_version_count\": 3",
        "\"valorant_header_extension\": \"19\"",
    ] {
        assert!(
            text.contains(expected),
            "{expected:?} missing from:\n{text}"
        );
    }
    // Not one string, and the legacy layout: null, never an empty string.
    for (name, bytes) in [
        ("manifest-bytes", replay(BRANCH, &[2, 0, 0, 0, 1, 2], &info)),
        (
            "manifest-legacy",
            replay("++Ares-Core+release-12.05", &[], &info),
        ),
    ] {
        let text = manifest(name, &bytes);
        assert!(
            text.contains("\"valorant_header_extension\": null"),
            "{name}: {text}"
        );
    }
}
