#![forbid(unsafe_code)]

use super::{Short, narrow, structure, wide, words};
use std::io::{self, Read};
use vrf_container::{
    ContainerError as Error, ContainerReadError, EventKind as Kind,
    EventObservationError as Observe, EventTimeline, EventValidation as Mode,
    EventValidationError as Invalid, KNOWN_EVENT_GROUPS, event_payload_seconds_matches_time,
    known_event_payload_name, known_event_payload_tag, known_event_word_count,
    measured_event_group, parse_checkpoint_chunk, parse_checkpoint_chunk_with_id,
    parse_event_chunk, parse_event_payload, parse_known_event_payload,
    read_checkpoint_header_with_id, validate_known_event,
};

const GLOBAL: &str = "++Ares-Core+release-13.11";
const CHINA: &str = "++Ares-Core+release-china-13.11";

fn envelope(id: &str, group: &str, metadata: &str, time: u32, body: &[u8]) -> Vec<u8> {
    let mut data = [
        wide(id),
        narrow(group),
        wide(metadata),
        words(&[time, time, body.len() as u32]),
    ]
    .concat();
    data.extend_from_slice(body);
    data
}

fn event(group: &str, metadata: &str, time: u32, tag: u32, values: &[u32], name: &str) -> Vec<u8> {
    let mut p = words(&[tag]);
    p.extend(words(values));
    p.extend(narrow(&format!("EReplayEventGroup::{name}")));
    p.extend((time as f32 / 1000.0).to_le_bytes());
    envelope("synthetic", group, metadata, time, &p)
}

#[test]
fn every_fixed_layout_and_observation_matches_public_tables() {
    let cases = [
        (
            "characterDeath",
            "",
            8,
            &[0, 12][..],
            "CharacterDeath",
            Kind::CharacterDeath {
                instigator: None,
                victim: 12,
            },
        ),
        (
            "characterUltimateUsed",
            "",
            11,
            &[12],
            "CharacterUltimateUsed",
            Kind::CharacterUltimateUsed { character: 12 },
        ),
        (
            "roundStarted",
            "1",
            2,
            &[1],
            "RoundStart",
            Kind::RoundStarted { round_index: 1 },
        ),
        (
            "switchTeams",
            "1",
            3,
            &[1],
            "SwitchTeams",
            Kind::SwitchTeams { round_index: 1 },
        ),
        (
            "spikePlanted",
            "",
            4,
            &[],
            "SpikePlanted",
            Kind::SpikePlanted,
        ),
        (
            "spikeDefused",
            "",
            5,
            &[],
            "SpikeDefused",
            Kind::SpikeDefused,
        ),
        (
            "spikeExploded",
            "",
            6,
            &[],
            "SpikeExploded",
            Kind::SpikeExploded,
        ),
    ];
    for ((group, metadata, tag, values, name, kind), layout) in
        cases.into_iter().zip(KNOWN_EVENT_GROUPS)
    {
        let raw = event(group, metadata, 1250, tag, values, name);
        let e = parse_event_chunk(&raw).unwrap();
        assert_eq!(layout.group, group);
        assert_eq!(known_event_payload_tag(group), Some(tag));
        assert_eq!(known_event_word_count(group), Some(values.len()));
        assert_eq!(
            known_event_payload_name(group).unwrap(),
            format!("EReplayEventGroup::{name}")
        );
        let p = parse_known_event_payload(group, e.payload).unwrap();
        assert_eq!(p.words, values);
        assert_eq!(p.tag, tag);
        assert_eq!(p.seconds, 1.25);
        assert_eq!(
            parse_event_payload(e.payload, values.len()),
            Some(p.clone())
        );
        assert_eq!(validate_known_event(&e, Mode::Layout), Ok(p.clone()));
        assert_eq!(validate_known_event(&e, Mode::Strict), Ok(p));
        let obs = e.observation(GLOBAL).unwrap();
        assert_eq!((obs.kind, obs.time_ms, obs.seconds), (kind, 1250, 1.25));
        assert_eq!(e.observation(CHINA), Ok(obs));
        for end in 0..e.payload.len() {
            assert_eq!(parse_event_payload(&e.payload[..end], values.len()), None);
        }
        assert_eq!(parse_event_payload(e.payload, usize::MAX), None);
        assert_eq!(parse_known_event_payload("unmeasured", e.payload), None);
    }
}

#[test]
fn event_scope_requires_exact_branch_and_label() {
    for (build, count) in [
        ("11.06", 7),
        ("11.11", 7),
        ("12.05", 7),
        ("12.06", 7),
        ("12.09", 7),
        ("12.10", 1),
        ("12.11", 1),
        ("13.00", 1),
        ("13.03", 0),
        ("13.07", 0),
        ("13.08", 6),
        ("13.09", 5),
        ("13.11", 7),
        ("china-13.11", 7),
        ("13.12", 0),
    ] {
        let b = format!("++Ares-Core+release-{build}");
        assert_eq!(
            KNOWN_EVENT_GROUPS
                .iter()
                .filter(|g| measured_event_group(&b, g.group))
                .count(),
            count
        );
        assert_eq!(measured_event_group(&b, "bookmark"), build == "13.11");
        assert!(!measured_event_group(&b, "RoundStarted"));
        assert_eq!(EventTimeline::new(&b).is_some(), count > 0);
    }
    assert!(!measured_event_group("13.11", "roundStarted"));
    assert_eq!(known_event_payload_tag("bookmark"), None);
}

#[test]
fn strict_framing_precedes_unknown_group_and_layout_checks() {
    let mut raw = event("spikePlanted", "", 1250, 4, &[], "SpikePlanted");
    let mut e = parse_event_chunk(&raw).unwrap();
    e.time2 += 1;
    assert_eq!(e.observation(GLOBAL), Err(Observe::Clocks));
    assert!(validate_known_event(&e, Mode::Strict).is_ok());
    e.group = "unknown".into();
    e.trailing_bytes = 1;
    e.size_in_bytes -= 1;
    assert_eq!(
        validate_known_event(&e, Mode::Strict),
        Err(Invalid::PayloadSize)
    );
    e.size_in_bytes += 1;
    assert_eq!(
        validate_known_event(&e, Mode::Strict),
        Err(Invalid::TrailingBytes)
    );
    assert_eq!(
        validate_known_event(&e, Mode::Layout),
        Err(Invalid::UnknownGroup)
    );
    e.group = "spikePlanted".into();
    assert!(validate_known_event(&e, Mode::Layout).is_ok());
    let mut inner = e.payload.to_vec();
    let n = inner.len();
    inner.remove(n - 5);
    inner[4] -= 1;
    let outer = envelope("e", "spikePlanted", "", 1250, &inner);
    let altered = parse_event_chunk(&outer).unwrap();
    assert!(validate_known_event(&altered, Mode::Layout).is_ok());
    assert_eq!(
        validate_known_event(&altered, Mode::Strict),
        Err(Invalid::Layout)
    );
    assert_eq!(
        altered.observation(GLOBAL),
        Err(Observe::Payload(Invalid::Layout))
    );
    let inner = [
        words(&[4]),
        wide("EReplayEventGroup::SpikePlanted"),
        1.25f32.to_le_bytes().to_vec(),
    ]
    .concat();
    let outer = envelope("e", "spikePlanted", "", 1250, &inner);
    let wide_name = parse_event_chunk(&outer).unwrap();
    assert!(validate_known_event(&wide_name, Mode::Strict).is_ok());
    assert_eq!(
        wide_name.observation(GLOBAL),
        Err(Observe::Payload(Invalid::Layout))
    );
    let end = raw.len();
    raw[end - 4..].copy_from_slice(&f32::NAN.to_le_bytes());
    let bad_time = parse_event_chunk(&raw).unwrap();
    assert_eq!(
        validate_known_event(&bad_time, Mode::Layout),
        Err(Invalid::Time)
    );
    assert_eq!(
        bad_time.observation(GLOBAL),
        Err(Observe::Payload(Invalid::Time))
    );
    for seconds in [f32::INFINITY, f32::NEG_INFINITY, f32::NAN, 1.002] {
        assert!(!event_payload_seconds_matches_time(1000, seconds));
    }
    assert!(event_payload_seconds_matches_time(1000, 1.001));
}

#[test]
fn bookmark_checks_the_whole_opaque_marker_without_projecting_it() {
    let mut marker = [b'F'; 37];
    for i in [8, 13, 18, 23] {
        marker[i] = b'-';
    }
    marker[36] = 0;
    let mut data = words(&[12, 37]);
    data.extend(marker);
    data.extend(narrow("EReplayEventGroup::Bookmark"));
    data.extend(1.0f32.to_le_bytes());
    let raw = envelope("e", "bookmark", "", 1000, &data);
    let parsed = parse_event_chunk(&raw).unwrap();
    assert_eq!(parsed.bookmark_seconds(GLOBAL), Some(1.0));
    assert_eq!(parsed.observation(GLOBAL).unwrap().kind, Kind::Bookmark);
    assert_eq!(parsed.observation(CHINA), Err(Observe::Scope));
    assert_eq!(parsed.bookmark_seconds(CHINA), None);
    assert_eq!(
        validate_known_event(&parsed, Mode::Strict),
        Err(Invalid::UnknownGroup)
    );
    for at in 0..data.len() - 4 {
        let mut broken = data.clone();
        broken[at] = b'!';
        let outer = envelope("e", "bookmark", "", 1000, &broken);
        assert_eq!(
            parse_event_chunk(&outer).unwrap().bookmark_seconds(GLOBAL),
            None
        );
    }
    data.push(0);
    let raw = envelope("e", "bookmark", "", 1000, &data);
    assert_eq!(
        parse_event_chunk(&raw).unwrap().bookmark_seconds(GLOBAL),
        None
    );
}

#[test]
fn timeline_commits_round_and_clock_only_after_all_checks() {
    let mut timeline = EventTimeline::new(GLOBAL).unwrap();
    let mut accept = |data: &[u8]| {
        timeline
            .observe(&parse_event_chunk(data).unwrap())
            .map(|o| o.kind)
    };
    let start = |n: u32, t| event("roundStarted", &n.to_string(), t, 2, &[n], "RoundStart");
    let side = |n: u32, t| event("switchTeams", &n.to_string(), t, 3, &[n], "SwitchTeams");
    assert_eq!(accept(&side(0, 1)), Err(Observe::Round));
    assert_eq!(accept(&start(1, 2000)), Err(Observe::Round));
    assert_eq!(accept(&start(0, 1000)).unwrap().round_index(), Some(0));
    assert_eq!(accept(&side(1, 1000)), Err(Observe::Round));
    assert!(accept(&side(0, 1000)).is_ok());
    assert_eq!(accept(&start(1, 999)), Err(Observe::Order));
    for (group, tag, words, name) in [
        ("characterDeath", 8, &[2, 0][..], "CharacterDeath"),
        ("characterDeath", 8, &[3, 4], "CharacterDeath"),
        ("characterDeath", 8, &[2, 5], "CharacterDeath"),
        ("characterUltimateUsed", 11, &[0], "CharacterUltimateUsed"),
        ("characterUltimateUsed", 11, &[1], "CharacterUltimateUsed"),
    ] {
        assert_eq!(
            accept(&event(group, "", 3000, tag, words, name)),
            Err(Observe::Reference)
        );
    }
    for meta in ["01", "+1", "1 ", "", "-1", "4294967296"] {
        assert_eq!(
            accept(&event("roundStarted", meta, 3000, 2, &[1], "RoundStart")),
            Err(Observe::Metadata)
        );
    }
    assert_eq!(
        accept(&event(
            "characterDeath",
            "",
            1000,
            8,
            &[6, 6],
            "CharacterDeath"
        )),
        Ok(Kind::CharacterDeath {
            instigator: Some(6),
            victim: 6
        })
    );
    assert!(accept(&start(1, 1001)).is_ok());
    assert_eq!(timeline.rounds_started(), 2);
}

#[test]
fn checkpoint_prefix_retains_id_and_never_fetches_the_archive() {
    let mut raw = envelope("checkpoint15", "checkpoint", "16", 15, b"archive");
    let body = raw.len() - 7;
    raw.extend([81, 82]);
    for end in 0..=raw.len() {
        let mut reader = Short(&raw, 2);
        let streamed = read_checkpoint_header_with_id(&mut reader, end);
        match parse_checkpoint_chunk_with_id(&raw[..end]) {
            Ok(chunk) => {
                let h = streamed.unwrap();
                assert_eq!(&raw[h.archive.clone()], chunk.archive);
                assert_eq!(reader.0, &raw[body..]);
                assert_eq!(h.trailing_bytes, chunk.trailing_bytes);
                assert_eq!(h.position(GLOBAL), chunk.position(GLOBAL));
                assert_eq!(h.position(GLOBAL).is_some(), end == body + 7);
            }
            Err((id, err)) => {
                let (stream_id, other) = streamed.unwrap_err();
                assert_eq!(id.is_some(), end >= wide("checkpoint15").len());
                assert_eq!(stream_id, id);
                assert_eq!(structure(other), err);
                assert_eq!(parse_checkpoint_chunk(&raw[..end]).unwrap_err(), err);
            }
        }
    }
}

#[test]
fn checkpoint_position_requires_consistent_canonical_header_evidence() {
    let raw = envelope("checkpoint15", "checkpoint", "16", 85, b"1234");
    let mut c = parse_checkpoint_chunk(&raw).unwrap();
    let p = c.position(CHINA).unwrap();
    assert_eq!((p.time_ms, p.archive_size), (85, 4));
    assert!(p.matches_order(15, 16));
    assert!(!p.matches_order(14, 16));
    assert!(!p.matches_order(15, 17));
    assert_eq!(c.position("13.11"), None);
    c.size_in_bytes -= 1;
    assert_eq!(c.position(GLOBAL), None);
    c.size_in_bytes += 1;
    c.time2 += 1;
    assert_eq!(c.position(GLOBAL), None);
    c.time2 -= 1;
    c.group = "Checkpoint".into();
    assert_eq!(c.position(GLOBAL), None);
    for (suffix, meta) in [
        ("", "1"),
        ("00", "1"),
        ("0", "01"),
        ("0", "+1"),
        ("0", "0"),
        ("2", "1"),
        ("4294967295", "4294967296"),
    ] {
        let bytes = envelope(
            &format!("checkpoint{suffix}"),
            "checkpoint",
            meta,
            85,
            b"1234",
        );
        let chunk = parse_checkpoint_chunk(&bytes).unwrap();
        assert_eq!(chunk.position(GLOBAL), None);
        assert_eq!(
            read_checkpoint_header_with_id(bytes.as_slice(), bytes.len())
                .unwrap()
                .position(GLOBAL),
            None
        );
    }
}

#[test]
fn envelope_sizes_keep_event_and_checkpoint_diagnostics_separate() {
    let mut raw = envelope("id", "group", "", 0, &[]);
    let n = raw.len();
    raw[n - 4..].copy_from_slice(&(-1i32).to_le_bytes());
    assert_eq!(
        parse_event_chunk(&raw),
        Err(Error::InvalidEventPayloadSize { size: -1 })
    );
    assert_eq!(
        parse_checkpoint_chunk(&raw),
        Err(Error::InvalidCheckpointArchiveSize { size: -1 })
    );
    raw[n - 4..].copy_from_slice(&i32::MAX.to_le_bytes());
    let size = n + i32::MAX as usize;
    let h = read_checkpoint_header_with_id(raw.as_slice(), size).unwrap();
    assert_eq!(h.archive, n..size);
    assert_eq!(
        parse_event_chunk(&raw),
        Err(Error::Truncated {
            context: "event payload",
            needed: i32::MAX as usize,
            available: 0,
        })
    );
    let (id, err) = read_checkpoint_header_with_id(raw.as_slice(), size - 1).unwrap_err();
    assert_eq!(id.as_deref(), Some("id"));
    assert_eq!(
        structure(err),
        Error::Truncated {
            context: "checkpoint archive",
            needed: i32::MAX as usize,
            available: i32::MAX as usize - 1,
        }
    );
    for length in [i32::MIN, -524289, 1048577, i32::MAX] {
        let bytes = [length.to_le_bytes().as_slice(), b"unread"].concat();
        let mut src = bytes.as_slice();
        let (id, err) = read_checkpoint_header_with_id(&mut src, bytes.len()).unwrap_err();
        assert!(id.is_none());
        assert!(matches!(
            structure(err),
            Error::FString {
                context: "checkpoint id",
                ..
            }
        ));
        assert_eq!(src, b"unread");
    }
    struct Fail;
    impl Read for Fail {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            Err(io::ErrorKind::PermissionDenied.into())
        }
    }
    let (id, err) =
        read_checkpoint_header_with_id(wide("id").as_slice().chain(Fail), 80).unwrap_err();
    assert!(id.is_none());
    assert!(matches!(err, ContainerReadError::Io(_)));
}
