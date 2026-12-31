#![forbid(unsafe_code)]

#[path = "projections/gameplay.rs"]
mod gameplay_parity;
#[path = "projections/viewer.rs"]
mod viewer_parity;

use super::fixtures::{ShortWriter, bad_clock, check_gzip, replay, viewer};
use std::{
    cell::Cell,
    convert::Infallible,
    io::{self, Cursor, Read, Seek, SeekFrom},
};
use vrf_container::ChunkIter;
use vrf_testkit::{
    Build, Header, Info, Replay,
    actor::Actor,
    doors::Site,
    event::EventKind,
    frame::Frame,
    schema::{Group, Snapshot},
};
use vrfkit::{
    Fault, ReadError,
    gameplay::{self, GameplayError, GameplayEvent, GameplayKind, MatchError, doors},
    vrfview::{
        self, Options, ViewError,
        browser::{self, Failure, Phase},
    },
};

fn convert(input: &[u8]) -> Result<vrfview::Bundle, Failure> {
    browser::convert(&mut Cursor::new(input), |_, _, _| Ok(()))
}

#[test]
fn one_changed_subject_checksum_prevents_a_verified_roster() {
    let mut input = viewer();
    let expected = 739_601_100_u32.to_le_bytes();
    let offsets: Vec<_> = input
        .windows(4)
        .enumerate()
        .filter_map(|(i, bytes)| (bytes == expected).then_some(i))
        .collect();
    assert_eq!(offsets.len(), 1);
    input[offsets[0]] ^= 1;
    assert!(gameplay::read(&input).is_err_and(|error| matches!(
        error,
        ReadError::Consumer(MatchError::Roster(gameplay::RosterError::Subject))
    )));
    assert!(matches!(
        vrfview::read(&input, Options::default()),
        Err(ReadError::Consumer(ViewError::Match(MatchError::Roster(
            gameplay::RosterError::Subject
        ))))
    ));
    assert_eq!(convert(&input).unwrap_err(), Failure::Roster);
}

#[test]
fn sample_rate_endpoints_round_trip_and_invalid_values_are_refused() {
    let input = viewer();
    for hz in [0, 1, 1000] {
        let options = Options::default().with_sample_hz(hz).unwrap();
        assert_eq!(options.sample_hz(), hz);
        let document = serde_json::to_value(options.read(&input).unwrap().value).unwrap();
        assert_eq!(document["provenance"]["sampleHz"], hz);
        assert_eq!(document["tracks"][0]["samples"][0], 1250);
    }
    for hz in [1001, u16::MAX] {
        assert!(matches!(
            Options::default().with_sample_hz(hz),
            Err(ViewError::Rate)
        ));
    }
}

#[test]
fn incomplete_chunks_never_produce_a_completed_match_or_a_partial_view() {
    let bytes = viewer();
    let start = vrfkit::preamble(&bytes).unwrap().remaining_offset;
    let mut chunks = ChunkIter::new(&bytes, start);
    let mut ends = vec![start];
    while chunks.next_chunk().unwrap().is_some() {
        ends.push(chunks.position());
    }
    assert_eq!(ends.len(), 3);
    // Metadata and the first Event are independently valid. Both viewers
    // need the final ReplayData chunk, including the late roster declaration.
    for end in 0..=bytes.len() {
        let input = &bytes[..end];
        let mut seen = 0;
        let streaming = gameplay::stream(input, &mut |e: GameplayEvent| {
            assert_eq!(e.ordinal, 0);
            assert_eq!(e.kind, GameplayKind::RoundStarted { round_number: 0 });
            seen += 1;
            Ok::<_, Infallible>(())
        });
        assert_eq!(seen, usize::from(end >= ends[1]), "cut {end}");
        assert_eq!(streaming.is_ok(), ends.contains(&end), "cut {end}");
        assert_eq!(
            gameplay::read(input).is_ok(),
            ends.contains(&end),
            "cut {end}"
        );
        assert_eq!(
            vrfview::read(input, Options::default()).is_ok(),
            end == bytes.len(),
            "cut {end}"
        );
        let result = convert(input);
        if end == 0 {
            assert_eq!(result.unwrap_err(), Failure::InputSize);
        } else if end == bytes.len() {
            assert_eq!(result.unwrap().counts()["movement"], 1);
        } else if ends.contains(&end) {
            assert_eq!(result.unwrap_err(), Failure::Roster);
        } else {
            assert_eq!(result.unwrap_err(), Failure::Container, "cut {end}");
        }
    }
}

#[test]
fn corrupted_events_stop_after_the_valid_prefix_and_keep_consumer_errors_distinct() {
    let base = viewer();
    let mut damaged = vec![];
    for seconds in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, -1., 2.01] {
        damaged.push((
            bad_clock(seconds),
            GameplayError::PayloadTime,
            Failure::Timing,
        ));
    }
    let valid = EventKind::SpikePlanted.at(2000);
    for n in 0..valid.payload.len() {
        let mut event = valid.clone();
        event.payload.truncate(n);
        damaged.push((event, GameplayError::PayloadLayout, Failure::Container));
    }
    for (event, reason, code) in damaged {
        let mut input = base.clone();
        input.extend(event.chunk());
        input.extend(EventKind::SpikeDefused.at(3000).chunk());
        assert!(matches!(
            gameplay::read(&input),
            Err(ReadError::Consumer(MatchError::Event(e))) if e == reason
        ));
        let mut ordinals = vec![];
        let result = gameplay::stream(&input, &mut |e: GameplayEvent| {
            ordinals.push(e.ordinal);
            Ok::<_, Infallible>(())
        });
        assert!(matches!(
            result,
            Err(ReadError::Replay(Fault::Container(_)))
        ));
        assert_eq!(ordinals, [0]);
        let stopped = gameplay::stream(&input, &mut |e: GameplayEvent| Err(e.ordinal));
        assert_eq!(stopped, Err(ReadError::Consumer(0)));
        assert!(matches!(
            vrfview::read(&input, Options::default()),
            Err(ReadError::Consumer(ViewError::Match(MatchError::Event(e)))) if e == reason
        ));
        assert_eq!(convert(&input).unwrap_err(), code);
    }
}

#[test]
fn malformed_door_widths_do_not_create_events_or_hide_valid_neighbors() {
    use doors::DoorKind::{Alive, Transition};
    use vrf_testkit::doors::{timed_fields, window_fields};
    let build = Build::V1311;
    for (site, level) in [
        (Site::Bind, "Duality"),
        (Site::Breeze, "Foxtrot"),
        (Site::Fracture, "Canyon"),
        (Site::Ascent, "Ascent"),
    ] {
        let header = Header {
            levels: vec![(level, 0)],
            ..Header::for_build(build)
        };
        let actor = Actor::new(build, 2, 3);
        let (mut fields, expected) = if site == Site::Ascent {
            (window_fields(true, false), Alive(false))
        } else {
            (timed_fields(2, 0), Transition(0))
        };
        fields[0].1.push(false);
        let frame = Frame::new(1.0)
            .schema(&site.schema(1, actor.guid))
            .bunch(actor.open(None, &actor.properties(&fields)))
            .encode();
        let mut file = Replay::from_parts(&Info::default(), &header);
        file.data(0, 1000, &frame);
        let mut input = file.finish();
        let history = doors::read(&input).unwrap().value;
        assert_eq!(history.events.len(), 1);
        assert_eq!(history.events[0].kind, expected);
        assert_eq!(history.events[0].field_row_ordinal, 1);
        input.pop();
        assert!(matches!(doors::read(&input), Err(ReadError::Replay(_))));
    }
}

#[test]
fn short_writes_trailer_and_flush_failures_are_reported_and_retryable() {
    let input = viewer();
    let game = gameplay::read(&input).unwrap();
    let view = vrfview::read(&input, Options::default()).unwrap().value;
    let mut plain = vec![];
    view.write_json(&mut plain).unwrap();
    assert!(plain.ends_with(b"}"));
    for remaining in [0, 1, plain.len() / 2, plain.len() - 1] {
        let err = view.write_json(&mut ShortWriter { remaining }).unwrap_err();
        assert!(err.is_io());
    }
    let length = game.value.to_json(&game.summary).unwrap().len();
    for remaining in [0, 1, length - 1] {
        assert!(
            game.value
                .write_json(&game.summary, &mut ShortWriter { remaining })
                .is_err()
        );
    }
    let mut encoded = Vec::new();
    view.write_gzip(&mut encoded).unwrap();
    for remaining in [
        0,
        1,
        10,
        encoded.len() / 2,
        encoded.len() - 8,
        encoded.len() - 1,
        encoded.len(),
    ] {
        let error = view.write_gzip(&mut ShortWriter { remaining }).unwrap_err();
        let expected = if remaining == encoded.len() {
            "flush failure"
        } else {
            "write limit"
        };
        assert!(error.to_string().contains(expected));
    }
    let mut retry = vec![];
    view.write_gzip(&mut retry).unwrap();
    assert!(encoded == retry);
    plain.push(b'\n');
    check_gzip(&retry, &plain);
}

struct Window<'a> {
    cursor: Cursor<&'a [u8]>,
    size: u64,
    fail: &'a Cell<bool>,
}

impl Read for Window<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        assert!(buf.len() <= browser::MAX_WINDOW_BYTES);
        if self.fail.get() {
            return Err(io::Error::other("read-canary"));
        }
        let len = buf.len().min(17);
        self.cursor.read(&mut buf[..len])
    }
}

impl Seek for Window<'_> {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        if pos == SeekFrom::End(0) {
            self.cursor.set_position(self.size);
            Ok(self.size)
        } else {
            self.cursor.seek(pos)
        }
    }
}

#[test]
fn browser_limits_and_motion_pass_failures_return_fixed_codes() {
    let input = viewer();
    let fail = Cell::new(false);
    let window = |size| Window {
        cursor: Cursor::new(input.as_slice()),
        size,
        fail: &fail,
    };
    for size in [u64::from(browser::MAX_INPUT_BYTES) + 1, u64::MAX] {
        let result = browser::convert(&mut window(size), |_, _, _| panic!("size check skipped"));
        assert_eq!(result.unwrap_err(), Failure::InputSize);
    }
    let mut source = window(input.len() as u64);
    let error = browser::convert(&mut source, |phase, _, _| {
        assert_ne!(phase, Phase::Build);
        fail.set(phase == Phase::Motion);
        Ok(())
    })
    .unwrap_err();
    assert!(fail.get());
    assert_eq!(error, Failure::Read);
    fail.set(false);
    let (bundle, size) = browser::convert_counted(&mut source, |_, _, _| Ok(())).unwrap();
    let mut compact = vec![];
    bundle.write_json(&mut compact).unwrap();
    assert_eq!(compact.len(), size as usize);
    let mut native = vec![];
    vrfview::read(&input, Options::default())
        .unwrap()
        .value
        .write_json(&mut native)
        .unwrap();
    assert!(native == compact);

    let schema = Snapshot {
        guids: vec![],
        groups: (1..=5)
            .map(|i| Group::new(i, format!("Group{i}"), 65_536))
            .collect(),
    };
    let over_budget = replay(&Frame::new(1.).schema(&schema).encode());
    assert_eq!(convert(&over_budget).unwrap_err(), Failure::Budget);
}
