#![forbid(unsafe_code)]

use super::*;
use serde_json::{Value, json};
use std::ffi::CString;
use std::fs;
use std::mem::{align_of, offset_of, size_of};
use vrf_testkit::{
    Build, Header, Info, Replay, TestDir,
    actor::Actor,
    effects,
    event::EventKind,
    frame::{Frame, frame},
    movement::viewer_replay,
    packet::{unfinished_partial_packet, unresolved_packet},
    replication::{float, layout, uint},
    schema::{Group, Guid, Snapshot},
};

fn document(result: Output) -> Value {
    let bytes = result.expect("expected a JSON report");
    assert!(!bytes.contains(&0));
    assert_eq!(bytes.last(), Some(&b'}'));
    serde_json::from_slice(&bytes).unwrap()
}

#[test]
fn native_layout_and_codes_match_abi_one() {
    assert_eq!(vrfkit_abi_version(), 1);
    assert_eq!(size_of::<VrfkitStatus>(), 4);
    assert_eq!(size_of::<VrfkitBuffer>(), 2 * size_of::<usize>());
    assert_eq!(align_of::<VrfkitBuffer>(), align_of::<usize>());
    assert_eq!(offset_of!(VrfkitBuffer, ptr), 0);
    assert_eq!(offset_of!(VrfkitBuffer, len), size_of::<*mut u8>());
    assert_eq!(
        [
            VRFKIT_STATUS_OK,
            VRFKIT_STATUS_NULL_POINTER,
            VRFKIT_STATUS_INVALID_UTF8,
            VRFKIT_STATUS_INVALID_RATE,
            VRFKIT_STATUS_IO,
            VRFKIT_STATUS_REPLAY,
            VRFKIT_STATUS_SERIALIZATION,
            VRFKIT_STATUS_INTERNAL_PANIC,
        ],
        [0, 1, 2, 3, 4, 5, 6, 7]
    );
}

#[test]
fn validation_rejects_bad_slots_and_clears_outputs_before_path_errors() {
    let dir = TestDir::temp();
    let file = dir.join("empty");
    fs::write(&file, []).unwrap();
    let directory = CString::new(file.parent().unwrap().to_str().unwrap()).unwrap();
    let empty = CString::new(file.to_str().unwrap()).unwrap();
    assert_eq!(validate_slot(c"\xff", None), VRFKIT_STATUS_NULL_POINTER);
    for (path, expected) in [
        (c"\xff", VRFKIT_STATUS_INVALID_UTF8),
        (directory.as_c_str(), VRFKIT_STATUS_IO),
        (empty.as_c_str(), VRFKIT_STATUS_REPLAY),
    ] {
        let mut out = VrfkitBuffer {
            ptr: ptr::dangling_mut(),
            len: 1,
        };
        assert_eq!(validate_slot(path, Some(&mut out)), expected);
        assert!(out.ptr.is_null());
        assert_eq!(out.len, 0);
    }
}

#[test]
fn inspection_exposes_only_the_requested_identifiers() {
    let dir = TestDir::temp();
    let path = dir.join("test-\u{ac00}");
    let info = Info {
        friendly_name: "synthetic \"text\"\nvalue",
        timestamp: i64::MAX,
        compressed: true,
        encrypted: true,
        encryption_key: b"unused",
        ..Info::default()
    };
    let header = Header::for_build(Build::V1311);
    let mut input = Replay::from_parts(&info, &header);
    input.checkpoint(0, 500, &[7]).checkpoint(1, 1000, &[9]);
    fs::write(&path, input.finish()).unwrap();
    let path = path.to_str().unwrap();
    let mut expected = json!({
        "schema_version": 1,
        "checkpoint_count": 2,
        "replay_info": {
            "length_in_ms": 60000, "compressed": true, "encrypted": true,
            "friendly_name": info.friendly_name, "timestamp_ticks": i64::MAX,
        },
        "header": {
            "network_version": 19,
            "replay_version": {
                "major": 13, "minor": 11, "patch": 0,
                "changelist": 123456, "branch": header.branch,
            }
        }
    });
    assert_eq!(
        document(replay::inspect(Source::Path(path), false)),
        expected
    );
    expected["replay_info"]["friendly_name"] = Value::Null;
    expected["replay_info"]["timestamp_ticks"] = Value::Null;
    expected["header"]["replay_version"]["branch"] = Value::Null;
    assert_eq!(
        document(replay::inspect(Source::Path(path), true)),
        expected
    );
}

#[test]
fn validation_returns_a_report_for_each_verdict() {
    let dir = TestDir::temp();
    let path = dir.join("synthetic.vrf");
    let path = path.to_str().unwrap();
    let good = unresolved_packet();
    let packets = [good.as_slice(), &[0]]; // Second packet lacks its terminator.
    let verdicts = ["no_content_blocks", "passed", "failed"];
    for (count, expected) in verdicts.into_iter().enumerate() {
        let mut input = Replay::default();
        input.data(0, 1000, &frame(1.0, &[], 0, &packets[..count]));
        fs::write(path, input.finish()).unwrap();
        let report = document(replay::validate(Source::Path(path)));
        assert_eq!(report["block_verdict"], expected);
        assert_eq!(report["packets"], count);
        assert_eq!(report["frames"], 1);
    }
}

#[test]
fn movement_and_roster_data_are_excluded_from_the_validation_projection() {
    let dir = TestDir::temp();
    let path = dir.join("synthetic.vrf");
    fs::write(&path, viewer_replay(Build::V1311)).unwrap();
    assert_eq!(
        document(replay::validate(Source::Path(path.to_str().unwrap()))),
        json!({
            "schema_version": 1, "block_verdict": "passed",
            "decode_errors": 0, "partial_rows": 0, "packets": 2, "frames": 2,
            "replay_data_chunks": 1, "skipped_checkpoints": 0,
            "unknown_chunks": 0, "event_chunks": 1,
        })
    );
}

#[test]
fn main_stream_counts_include_overlay_errors_and_final_partial_drain() {
    let dir = TestDir::temp();
    let path = dir.join("synthetic.vrf");
    let actor = Actor::new(Build::V1311, 3, 5);
    let class = "/Script/Test.Binding";
    let schema = Snapshot {
        guids: vec![Guid::new(actor.guid, 0, class)],
        groups: vec![
            Group::cache(1, class, 2).field(1, "Notify", 7),
            Group::new(2, format!("{class}:Notify"), 2).field(1, "FloatValues", 13),
        ],
    };
    let mut truncated = effects::array(&[effects::pair(1, 2, &float(1.5))]);
    truncated.pop();
    let call = actor.calls(2, &[(1, layout(&[(1, truncated)]))]);
    let bytes = Frame::new(1.0)
        .schema(&schema)
        .bunch(actor.open(None, &call))
        .packet(unfinished_partial_packet())
        .encode();
    let mut input = Replay::stored(actor.build);
    input
        .data(0, 1000, &bytes)
        .checkpoint(0, 1000, &[0])
        .push_chunk(400, &[7])
        .event(&EventKind::SpikePlanted.at(1001));
    fs::write(&path, input.finish()).unwrap();
    assert_eq!(
        document(replay::validate(Source::Path(path.to_str().unwrap()))),
        json!({
            "schema_version": 1, "block_verdict": "failed",
            "decode_errors": 1, "partial_rows": 1, "packets": 2, "frames": 1,
            "replay_data_chunks": 1, "skipped_checkpoints": 1,
            "unknown_chunks": 1, "event_chunks": 1,
        })
    );
}

#[test]
fn inspection_checks_checkpoint_headers_while_validation_skips_them() {
    let dir = TestDir::temp();
    let path = dir.join("synthetic.vrf");
    let path = path.to_str().unwrap();
    let mut input = Replay::default();
    input.push_chunk(2, &[1]);
    fs::write(path, input.finish()).unwrap();
    assert_eq!(
        replay::inspect(Source::Path(path), true),
        Err(VRFKIT_STATUS_REPLAY)
    );
    let report = document(replay::validate(Source::Path(path)));
    assert_eq!(report["skipped_checkpoints"], 1);
    assert_eq!(report["block_verdict"], "no_content_blocks");
}

#[test]
fn invalid_rates_precede_open_and_well_formed_options_preserve_input_errors() {
    let dir = TestDir::temp();
    let path = dir.join("synthetic.vrf");
    let path = path.to_str().unwrap();
    for gzip in [false, true] {
        for hz in [1001, u16::MAX] {
            assert_eq!(
                replay::viewer(Source::Path(path), hz, gzip),
                Err(VRFKIT_STATUS_INVALID_RATE)
            );
        }
        for hz in [0, 1, 12, 1000] {
            assert_eq!(
                replay::viewer(Source::Path(path), hz, gzip),
                Err(VRFKIT_STATUS_IO)
            );
        }
    }
    assert_eq!(
        replay::inspect(Source::Path(path), false),
        Err(VRFKIT_STATUS_IO)
    );
    assert_eq!(replay::validate(Source::Path(path)), Err(VRFKIT_STATUS_IO));
    assert_eq!(replay::gameplay(Source::Path(path)), Err(VRFKIT_STATUS_IO));
    fs::write(path, [0; 8]).unwrap();
    assert_eq!(
        replay::gameplay(Source::Path(path)),
        Err(VRFKIT_STATUS_REPLAY)
    );
    assert_eq!(
        replay::viewer(Source::Path(path), 12, true),
        Err(VRFKIT_STATUS_REPLAY)
    );
    fs::write(path, Replay::default().finish()).unwrap();
    assert_eq!(
        replay::viewer(Source::Path(path), 12, false),
        Err(VRFKIT_STATUS_REPLAY)
    );
}

#[test]
fn compact_gameplay_keeps_only_abi_one_fields() {
    let dir = TestDir::temp();
    let path = dir.join("synthetic.vrf");
    fs::write(&path, viewer_replay(Build::V1311)).unwrap();
    assert_eq!(
        document(replay::gameplay(Source::Path(path.to_str().unwrap()))),
        json!({
            "schema_version": 1,
            "block_verdict": "passed",
            "awarded_rounds": 0,
            "unknown_events": 0,
            "players": [{"player_state": 12, "team": null}],
            "rounds": [],
            "deaths": [],
        })
    );
}

#[test]
fn compact_round_and_death_do_not_expose_raw_actor_references() {
    let dir = TestDir::temp();
    let path = dir.join("synthetic.vrf");
    let state = "/Game/GameModes/Bomb/BombGameState.BombGameState_C";
    let phase = "/Script/ShooterGame.ShooterGameState:MulticastSetPhase";
    let actor = Actor::new(Build::V1311, 2, 3);
    let schema = Snapshot {
        guids: vec![Guid::new(actor.guid, 0, state)],
        groups: vec![
            Group::cache(1, state, 32)
                .field(1, "ClientRoundStart", 2)
                .field(25, "MulticastSetPhase", 1_520_891_497),
            Group::new(2, phase, 1).field(0, "NewPhase", 3_954_716_686),
        ],
    };
    let calls = actor.calls(32, &[(25, layout(&[(0, uint(3, 8))])), (1, vec![])]);
    let frame = Frame::new(1.)
        .schema(&schema)
        .bunch(actor.open(None, &calls))
        .encode();
    let death = EventKind::CharacterDeath {
        instigator: 0,
        victim: 54,
    };
    let mut replay = Replay::new(actor.build);
    replay
        .data(1000, 1000, &frame)
        .event(&EventKind::RoundStarted(0).at(1000))
        .event(&EventKind::SpikePlanted.at(1100))
        .event(&death.at(1200))
        .event(&EventKind::Bookmark.at(1300));
    fs::write(&path, replay.finish()).unwrap();
    let expected = json!({
        "schema_version": 1,
        "block_verdict": "passed",
        "players": [],
        "rounds": [{
            "round_number": 0, "open_ms": 1000, "winning_team": null,
            "result": null, "plant_ms": 1100, "defuse_ms": null, "explode_ms": null,
        }],
        "deaths": [{"time_ms": 1200, "killer": null, "victim": null}],
        "awarded_rounds": 0,
        "unknown_events": 1,
    });
    let actual = replay::gameplay(Source::Path(path.to_str().unwrap())).unwrap();
    assert_eq!(std::str::from_utf8(&actual).unwrap(), expected.to_string());
}

#[test]
fn viewer_matches_the_native_writers_without_an_extra_terminator() {
    let dir = TestDir::temp();
    let path = dir.join("synthetic.vrf");
    let input = viewer_replay(Build::V1210);
    fs::write(&path, &input).unwrap();
    let path = path.to_str().unwrap();
    for hz in [0, 1, 12, 1000] {
        let native = vrfkit::vrfview::Options::default()
            .with_sample_hz(hz)
            .unwrap()
            .read(&input)
            .unwrap()
            .value;
        let mut expected = Vec::new();
        native.write_json(&mut expected).unwrap();
        let plain = replay::viewer(Source::Path(path), hz, false);
        assert_eq!(plain.as_ref().unwrap(), &expected);
        assert_eq!(document(plain)["provenance"]["sampleHz"], hz);
        expected.clear();
        native.write_gzip(&mut expected).unwrap();
        assert_eq!(
            replay::viewer(Source::Path(path), hz, true).unwrap(),
            expected
        );
    }
}

#[test]
fn synthetic_binding_input_matches_testkit_and_all_reports() {
    let data: Vec<u8> = include_str!("../tests/viewer.txt")
        .split_ascii_whitespace()
        .map(|word| u8::from_str_radix(word, 16).unwrap())
        .collect();
    assert_eq!(data, viewer_replay(Build::V1311));
    let dir = TestDir::temp();
    let path = dir.join("synthetic.vrf");
    fs::write(&path, &data).unwrap();
    let file = || Source::Path(path.to_str().unwrap());
    let memory = || Source::Bytes(&data);
    for redact in [false, true] {
        assert_eq!(
            replay::inspect(file(), redact).unwrap(),
            replay::inspect(memory(), redact).unwrap()
        );
    }
    assert_eq!(
        replay::validate(file()).unwrap(),
        replay::validate(memory()).unwrap()
    );
    assert_eq!(
        replay::gameplay(file()).unwrap(),
        replay::gameplay(memory()).unwrap()
    );
    for hz in [0, 1, 12, 1000] {
        for gzip in [false, true] {
            assert_eq!(
                replay::viewer(file(), hz, gzip).unwrap(),
                replay::viewer(memory(), hz, gzip).unwrap()
            );
        }
    }
}

#[test]
fn memory_inspection_checks_each_checkpoint_extent_and_encoding_like_the_file_index() {
    let dir = TestDir::temp();
    let file = dir.join("synthetic.vrf");
    let compare = |input: &[u8]| {
        fs::write(&file, input).unwrap();
        let expected = replay::inspect(Source::Path(file.to_str().unwrap()), true);
        let actual = replay::inspect(Source::Bytes(input), true);
        assert_eq!(actual, expected);
        actual
    };
    let mut replay = Replay::default();
    replay.checkpoint(0, 1, &[1, 2]).checkpoint(1, 2, &[]);
    let bytes = replay.finish();
    assert_eq!(document(compare(&bytes))["checkpoint_count"], 2);
    let start = vrfkit::preamble(&bytes).unwrap().remaining_offset;
    for end in start..bytes.len() {
        let _ = compare(&bytes[..end]);
    }
    // Keep the outer extent correct while varying the inner envelope.
    let envelope = |prefix: &[u8], archive_size: i32| {
        let mut body = prefix.to_vec();
        body.extend([0; 16]); // two empty strings and two timestamps
        body.extend(archive_size.to_le_bytes());
        body.extend([1, 2]);
        let mut replay = Replay::default();
        replay.push_chunk(2, &body);
        compare(&replay.finish())
    };
    let wide = [0xff, 0xff, 0xff, 0xff, b'a', 0];
    assert_eq!(document(envelope(&wide, 1))["checkpoint_count"], 1);
    for size in [-1, 3, i32::MAX] {
        assert_eq!(envelope(&wide, size), Err(VRFKIT_STATUS_REPLAY));
    }
    for prefix in [
        &[1, 0, 0, 0, 0xff][..],
        &[0xff, 0xff, 0xff, 0xff, 0, 0xd8],
        &i32::MIN.to_le_bytes(),
        &i32::MAX.to_le_bytes(),
    ] {
        assert_eq!(envelope(prefix, 0), Err(VRFKIT_STATUS_REPLAY));
    }
    let mut long = ((1_i32 << 20) + 1).to_le_bytes().to_vec();
    long.resize(4 + (1 << 20) + 1, b'a');
    assert_eq!(envelope(&long, 0), Err(VRFKIT_STATUS_REPLAY));
}
