#![cfg(feature = "event")]

use vrf_container::{
    EventKind, EventObservationError as Error, EventTimeline, EventValidationError,
    KNOWN_EVENT_GROUPS, known_event_payload_name, known_event_payload_tag, measured_event_group,
    parse_event_chunk,
};
use vrf_testkit::{add_f32, add_fstring, add_i32, add_u32};

const GLOBAL: &str = "++Ares-Core+release-13.11";
const CHINA: &str = "++Ares-Core+release-china-13.11";

fn chunk(group: &str, metadata: &str, time: u32, words: &[u32]) -> Vec<u8> {
    let mut raw = Vec::new();
    for s in ["test", group, metadata] {
        add_fstring(&mut raw, s);
    }
    add_u32(&mut raw, time);
    add_u32(&mut raw, time);
    let mut body = Vec::new();
    if group == "bookmark" {
        add_u32(&mut body, 12);
        add_i32(&mut body, 37);
        let mut opaque = [b'F'; 37];
        for i in [8, 13, 18, 23] {
            opaque[i] = b'-';
        }
        opaque[36] = 0;
        body.extend_from_slice(&opaque);
        add_fstring(&mut body, "EReplayEventGroup::Bookmark");
    } else {
        add_u32(&mut body, known_event_payload_tag(group).unwrap());
        for word in words {
            add_u32(&mut body, *word);
        }
        add_fstring(&mut body, known_event_payload_name(group).unwrap());
    }
    add_f32(&mut body, time as f32 / 1000.);
    add_i32(&mut raw, body.len() as i32);
    raw.extend_from_slice(&body);
    raw
}

#[test]
fn all_measured_groups_retain_numeric_words_and_timestamps() {
    for (group, meta, words, kind) in [
        (
            "roundStarted",
            "0",
            &[0][..],
            EventKind::RoundStarted { round_index: 0 },
        ),
        (
            "switchTeams",
            "9",
            &[9],
            EventKind::SwitchTeams { round_index: 9 },
        ),
        ("spikePlanted", "", &[], EventKind::SpikePlanted),
        ("spikeDefused", "", &[], EventKind::SpikeDefused),
        ("spikeExploded", "", &[], EventKind::SpikeExploded),
        (
            "characterDeath",
            "",
            &[0, 4],
            EventKind::CharacterDeath {
                instigator: None,
                victim: 4,
            },
        ),
        (
            "characterDeath",
            "",
            &[6, 6],
            EventKind::CharacterDeath {
                instigator: Some(6),
                victim: 6,
            },
        ),
        (
            "characterUltimateUsed",
            "",
            &[6],
            EventKind::CharacterUltimateUsed { character: 6 },
        ),
        ("bookmark", "", &[], EventKind::Bookmark),
    ] {
        let raw = chunk(group, meta, 1250, words);
        let event = parse_event_chunk(&raw).unwrap();
        let item = event.observation(GLOBAL).unwrap();
        assert_eq!((item.time_ms, item.seconds, item.kind), (1250, 1.25, kind));
        if group == "bookmark" {
            assert_eq!(event.observation(CHINA), Err(Error::Scope));
        } else {
            assert_eq!(event.observation(CHINA), Ok(item));
        }
    }
}

#[test]
fn branch_and_group_scope_rejects_unmeasured_pairs() {
    for (version, n) in [
        ("11.06", 7),
        ("12.09", 7),
        ("12.10", 1),
        ("12.11", 1),
        ("13.00", 1),
        ("13.03", 0),
        ("13.08", 6),
        ("13.09", 5),
        ("13.11", 7),
        ("china-13.11", 7),
    ] {
        let branch = format!("++Ares-Core+release-{version}");
        assert_eq!(
            KNOWN_EVENT_GROUPS
                .iter()
                .filter(|g| measured_event_group(&branch, g.group))
                .count(),
            n
        );
    }
    assert!(!measured_event_group("13.11", "roundStarted"));
    assert!(!measured_event_group(GLOBAL, "RoundStarted"));
    assert!(EventTimeline::new("13.11").is_none());
}

#[test]
fn invalid_marker_or_reference_cannot_change_the_observed_timeline() {
    let mut timeline = EventTimeline::new(GLOBAL).unwrap();
    let start = |n: u32, time| chunk("roundStarted", &n.to_string(), time, &[n]);
    let switch = |n: u32, time| chunk("switchTeams", &n.to_string(), time, &[n]);
    let mut observe = |raw: &[u8]| timeline.observe(&parse_event_chunk(raw).unwrap());
    assert_eq!(observe(&switch(0, 1)), Err(Error::Round));
    assert_eq!(observe(&start(1, 2000)), Err(Error::Round));
    assert_eq!(
        observe(&start(0, 1000)).unwrap().kind.round_index(),
        Some(0)
    );
    assert_eq!(observe(&switch(1, 1000)), Err(Error::Round));
    assert!(observe(&switch(0, 1000)).is_ok());
    assert_eq!(observe(&start(1, 999)), Err(Error::Order));
    for words in [&[2, 0], &[2, 3], &[3, 4]] {
        assert_eq!(
            observe(&chunk("characterDeath", "", 3000, words)),
            Err(Error::Reference)
        );
    }
    assert_eq!(
        observe(&chunk("characterUltimateUsed", "", 3000, &[0])),
        Err(Error::Reference)
    );
    assert_eq!(
        observe(&chunk("roundStarted", "01", 3000, &[1])),
        Err(Error::Metadata)
    );
    assert!(observe(&start(1, 1001)).is_ok());
    assert_eq!(timeline.rounds_started(), 2);
}

#[test]
fn strict_time_spelling_and_extent_checks_are_independent_of_export_validation() {
    let raw = chunk("spikePlanted", "", 1250, &[]);
    let mut event = parse_event_chunk(&raw).unwrap();
    event.time2 += 1;
    assert_eq!(event.observation(GLOBAL), Err(Error::Clocks));
    event.time2 -= 1;
    event.trailing_bytes = 1;
    assert_eq!(
        event.observation(GLOBAL),
        Err(Error::Payload(EventValidationError::TrailingBytes))
    );
    event.trailing_bytes = 0;
    event.size_in_bytes -= 1;
    assert_eq!(
        event.observation(GLOBAL),
        Err(Error::Payload(EventValidationError::PayloadSize))
    );
    event.size_in_bytes += 1;
    event.metadata = "0".into();
    assert_eq!(event.observation(GLOBAL), Err(Error::Metadata));
    for group in ["bookmark", "spikePlanted"] {
        let mut raw = chunk(group, "", 1250, &[]);
        let end = raw.len();
        for i in [end - 5, end - 6, end - 1] {
            raw[i] ^= 0x40;
            assert!(
                parse_event_chunk(&raw)
                    .unwrap()
                    .observation(GLOBAL)
                    .is_err()
            );
            raw[i] ^= 0x40;
        }
    }
}
