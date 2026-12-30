#![forbid(unsafe_code)]

use std::{convert::Infallible, fs, io::Cursor};
use vrf_synth_suite::{check_gzip, evidence::Facts, generate, inventory};
use vrf_testkit::{Build, Header, Info, Replay, TestDir, doors::Site, event::EventKind};
use vrfkit::{
    ReadError,
    gameplay::{self, GameplayEvent, GameplayEventSink, GameplayKind, RoundPhase, doors},
    vrfview::{self, Options, browser},
};

#[derive(Default)]
struct Log(Vec<GameplayEvent>);

impl GameplayEventSink for Log {
    type Error = Infallible;

    fn on_event(&mut self, event: GameplayEvent) -> Result<(), Self::Error> {
        assert_eq!(event.ordinal, self.0.len() as u64);
        self.0.push(event);
        Ok(())
    }
}

#[test]
fn stream_agrees_across_sources_and_counts_native_events_separately_from_phase_writes() {
    let root = TestDir::temp();
    let path = root.join("events");
    for case in inventory() {
        let bytes = generate(case);
        fs::write(&path, &bytes).unwrap();
        let mut memory = Log::default();
        let mut file = Log::default();
        let result = gameplay::stream(&bytes, &mut memory);
        let other = gameplay::stream_path(&path, &mut file);
        assert_eq!(memory.0, file.0, "{case}");
        if matches!(case, "bad-phase" | "future" | "truncated" | "bad-gzip") {
            assert!(matches!(result, Err(ReadError::Replay(_))), "{case}");
            assert!(matches!(other, Err(ReadError::Replay(_))), "{case}");
            continue;
        }
        let counts = result.unwrap();
        assert_eq!(counts, other.unwrap(), "{case}");
        assert_eq!(counts.emitted, memory.0.len() as u64);
        assert_eq!((counts.unknown_events, counts.unknown_phases), (0, 0));
        let native = Facts::expected(case).events;
        let phases = 4 * counts.round_started + counts.switch_teams + u64::from(case == "overtime");
        assert_eq!(counts.round_phase_observed, phases, "{case}");
        assert_eq!(counts.emitted, native + phases, "{case}");
        // Each small recipe writes sorted Event chunks before its frames.
        // The first reset therefore follows the last native event in file order.
        let (events, writes) = memory.0.split_at(native as usize);
        assert!(events.is_sorted_by_key(|e| e.time_ms));
        assert!(writes.is_sorted_by_key(|e| e.time_ms));
        assert!(
            writes
                .iter()
                .all(|e| matches!(e.kind, GameplayKind::RoundPhaseObserved(_)))
        );
        assert_eq!(writes[0].time_ms, 1000);
        assert_eq!(
            writes[0].kind,
            GameplayKind::RoundPhaseObserved(RoundPhase::Reset)
        );
        if case == "s3" {
            assert_eq!(events[1].kind, GameplayKind::SpikePlanted);
            assert_eq!(events[1].time_ms, 48000);
            assert_eq!(events[2].kind, GameplayKind::SpikeDefused);
            assert_eq!(events[2].time_ms, 57500);
        }
    }
}

#[test]
fn opt_in_door_histories_preserve_the_public_stream_on_all_four_maps() {
    use doors::{DoorKind::*, Map};
    let root = TestDir::temp();
    let path = root.join("world");
    for (site, map) in [
        (Site::Bind, Map::Bind),
        (Site::Breeze, Map::Breeze),
        (Site::Fracture, Map::Fracture),
        (Site::Ascent, Map::Ascent),
    ] {
        let mut bytes = site.replay();
        bytes.extend(EventKind::RoundStarted(0).at(1200).chunk());
        fs::write(&path, &bytes).unwrap();
        let history = doors::read(&bytes).unwrap().value;
        assert_eq!(history, doors::read_path(&path).unwrap().value);
        assert_eq!(history.map, Some(map));
        let expected: &[_] = if site == Site::Ascent {
            &[
                Hidden(false),
                Alive(true),
                WindowRoundBegin,
                OnDie { damage_causer: 54 },
            ]
        } else {
            &[DoorState(3), Transition(1), TimedRoundBegin]
        };
        assert_eq!(history.events.len(), expected.len());
        for (row, (event, &kind)) in history.events.iter().zip(expected).enumerate() {
            assert_eq!((event.map, event.kind), (map, kind));
            assert_eq!((event.field_row_ordinal, event.time_ms), (row as u64, 1000));
        }
        let mut log = Log::default();
        let counts = gameplay::stream(&bytes, &mut log).unwrap();
        assert_eq!(
            (counts.emitted, counts.round_started, counts.unknown_events),
            (1, 1, 0)
        );
        assert_eq!(log.0[0].time_ms, 1200);
        // Removing the level disables only the opt-in history. The ordinary
        // gameplay JSON must remain byte-identical for the same chunks.
        let header = Header {
            levels: vec![],
            ..Header::for_build(Build::V1311)
        };
        let mut unscoped = Replay::from_parts(&Info::default(), &header).finish();
        unscoped.extend_from_slice(&bytes[vrfkit::preamble(&bytes).unwrap().remaining_offset..]);
        let ignored = doors::read(&unscoped).unwrap().value;
        assert!(ignored.map.is_none() && ignored.events.is_empty());
        let report = |input: &[u8]| {
            let game = gameplay::read(input).unwrap();
            game.value.to_json(&game.summary).unwrap()
        };
        assert!(report(&bytes) == report(&unscoped));
    }
}

#[test]
fn browser_size_and_native_gzip_match_the_same_sampled_document() {
    for case in inventory() {
        let bytes = generate(case);
        let native = vrfview::read(&bytes, Options::default());
        let mut phases = Vec::new();
        let result = browser::convert_counted(&mut Cursor::new(&bytes), |phase, done, total| {
            assert!(done <= total);
            if phases.last() != Some(&phase) {
                phases.push(phase);
            }
            Ok(())
        });
        if matches!(
            case,
            "future"
                | "truncated"
                | "bad-gzip"
                | "clip"
                | "bad-phase"
                | "conflict"
                | "reopen"
                | "section-invalid"
        ) {
            assert!(native.is_err(), "{case}");
            assert!(result.is_err(), "{case}");
            continue;
        }
        let bundle = native.unwrap().value;
        let (worker, size) = result.unwrap();
        use browser::Phase::*;
        assert_eq!(phases, [Evidence, Motion, Build]);
        let mut plain = Vec::new();
        bundle.write_json(&mut plain).unwrap();
        assert_eq!(size as usize, plain.len());
        assert!(!plain.ends_with(b"\n"));
        let mut projected = Vec::new();
        worker.write_json(&mut projected).unwrap();
        assert!(plain == projected, "{case}");
        let mut compressed = Vec::new();
        bundle.write_gzip(&mut compressed).unwrap();
        plain.push(b'\n');
        check_gzip(&compressed, &plain).unwrap();
    }
}
