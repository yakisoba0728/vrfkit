use super::*;
use crate::{
    ReplayReader,
    vrfview::model::{Change, Event, Loadout, Round},
};
use std::io::Cursor;
use vrf_testkit::{
    Info, chunk, header_payload,
    replay::{declare_export_group, frame_with_exports, replay_data},
    replay_info, replay_preamble,
};

fn only_failure(data: &[u8]) -> Failure {
    match read(&mut Cursor::new(data), |_, _, _| Ok(())) {
        Err(e) => e,
        Ok(_) => panic!("unexpected successful projection"),
    }
}

#[test]
fn input_size_and_progress_have_explicit_precedence() {
    assert_eq!(CONFIRM_BYTES, 50_331_648);
    assert_eq!(MAX_INPUT_BYTES, 67_108_864);
    let mut called = false;
    let data = vec![0; MAX_INPUT_BYTES as usize + 1];
    for size in [0, data.len()] {
        let r = read(&mut Cursor::new(&data[..size]), |_, _, _| {
            called = true;
            Ok(())
        });
        assert!(matches!(r, Err(Failure::InputSize)));
    }
    assert!(!called);
    for size in [1, CONFIRM_BYTES - 1, CONFIRM_BYTES, MAX_INPUT_BYTES] {
        let r = read(&mut Cursor::new(&data[..size as usize]), |p, d, n| {
            assert_eq!((p, d, n), (Phase::Evidence, 0, size));
            Err(Failure::Callback)
        });
        assert!(matches!(r, Err(Failure::Callback)));
    }
}

#[test]
fn invalid_inputs_produce_only_typed_failures() {
    let marker = "VRFKIT_PRIVATE_CANARY";
    assert_eq!(only_failure(marker.as_bytes()), Failure::Container);
    let info = Info {
        friendly_name: marker,
        encrypted: true,
        ..Info::default()
    };
    let mut encrypted = replay_info(&info);
    encrypted.extend(chunk(0, &header_payload()));
    assert_eq!(only_failure(&encrypted), Failure::Encrypted);
    let mut version = replay_preamble();
    version[4..8].copy_from_slice(&0_u32.to_le_bytes());
    assert_eq!(only_failure(&version), Failure::Version);
    assert_eq!(only_failure(&replay_preamble()), Failure::Roster);
    let mut schema = replay_preamble();
    // The format permits 65,536 slots per declaration. Four full groups
    // and one additional slot exceed the browser's aggregate limit.
    let groups: Vec<_> = (1..=5)
        .map(|i| declare_export_group(i, &format!("{marker}{i}"), if i < 5 { 65_536 } else { 1 }))
        .collect();
    let frames = frame_with_exports(1., &groups, &[], 0, &[]);
    schema.extend(chunk(1, &replay_data(&frames, frames.len())));
    assert_eq!(only_failure(&schema), Failure::Budget);
}

#[test]
fn totals_match_only_compatible_traversals() {
    let bytes = replay_preamble();
    let summary = || ReplayReader.read(&bytes, |_| Ok::<(), ()>(())).unwrap();
    let expected = Totals::from(summary());
    let mut other = summary();
    assert!(expected.matches(&other));
    other.event_trailing_bytes += 1;
    assert!(!expected.matches(&other));
    other = summary();
    other.metadata.info.length_in_ms += 1;
    assert!(!expected.matches(&other));
    other = summary();
    other.metadata.header.level_names_and_times.clear();
    other
        .metadata
        .header
        .level_names_and_times
        .push(("changed".into(), 0));
    assert!(!expected.matches(&other));
}

#[test]
fn final_projection_checks_inclusive_aggregate_caps() {
    let mut t = Timeline::default();
    t.rounds.resize_with(MAX_ROUNDS, Round::default);
    t.events.resize_with(MAX_EVENTS, Event::default);
    for i in 0..MAX_STATES {
        t.state(0, i as u64, 1, Change::Credits(0));
    }
    let loadout = || Loadout {
        p: 1,
        primary: None,
        sidearm: None,
        armor_type: None,
    };
    for r in &mut t.rounds {
        r.loadouts.resize_with(MAX_LOADOUTS / MAX_ROUNDS, loadout);
    }
    assert_eq!(projection_limits(&t), Ok(()));
    t.rounds[0].loadouts.push(loadout());
    assert_eq!(projection_limits(&t), Err(Failure::Budget));
    t.rounds[0].loadouts.pop();
    t.rounds.push(Round::default());
    assert_eq!(projection_limits(&t), Err(Failure::Budget));
    t.rounds.pop();
    t.events.push(Event::default());
    assert_eq!(projection_limits(&t), Err(Failure::Budget));
    t.events.pop();
    t.state(0, MAX_STATES as u64, 1, Change::Credits(1));
    assert_eq!(projection_limits(&t), Err(Failure::Budget));
}
