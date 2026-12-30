#![forbid(unsafe_code)]

use super::phase_packet;
use vrf_engine::{CheckpointMode, MovementMode, ReadError, Routes};
use vrf_game::{
    ActorReference, GameplayEvent, GameplayEventSink, GameplayKind as Kind, RoundPhase,
};
use vrf_testkit::{Build, Replay, event::EventKind as Native};

fn replay() -> Vec<u8> {
    let mut replay = Replay::new(Build::V1311);
    replay
        .event(&Native::RoundStarted(12).at(1200))
        .event(&Native::Bookmark.at(1500))
        .data(0, 1000, &phase_packet(&[3, 3, 247], false))
        .checkpoint(0, 500, &[0; 5])
        .event(
            &Native::CharacterDeath {
                instigator: 0,
                victim: 42,
            }
            .at(2000),
        )
        .event(&Native::CharacterUltimateUsed(46).at(1700))
        .event(&Native::SwitchTeams(3).at(2700))
        .event(&Native::SpikePlanted.at(2000))
        .event(&Native::SpikeDefused.at(3000))
        .event(&Native::SpikeExploded.at(3000));
    replay.finish()
}

#[test]
fn exact_physical_order_unresolved_refs_and_repeated_writes() {
    let mut events = vec![];
    let counts = vrf_game::stream(&replay(), &mut |ev: GameplayEvent| {
        assert_eq!(ev.ordinal, events.len() as u64);
        events.push((ev.time_ms, ev.kind));
        Ok::<_, ()>(())
    })
    .unwrap();
    assert_eq!(
        events,
        [
            (1200, Kind::RoundStarted { round_number: 12 }),
            (1000, Kind::RoundPhaseObserved(RoundPhase::RoundStart)),
            (1000, Kind::RoundPhaseObserved(RoundPhase::RoundStart)),
            (1000, Kind::RoundPhaseObserved(RoundPhase::Unknown(247))),
            (
                2000,
                Kind::CharacterDeath {
                    killer: ActorReference { net_guid: 0 },
                    victim: ActorReference { net_guid: 42 }
                }
            ),
            (
                1700,
                Kind::CharacterUltimateUsed {
                    character: ActorReference { net_guid: 46 }
                }
            ),
            (2700, Kind::SwitchTeams { completed_round: 3 }),
            (2000, Kind::SpikePlanted),
            (3000, Kind::SpikeDefused),
            (3000, Kind::SpikeExploded),
        ]
    );
    assert_eq!(
        (
            counts.emitted,
            counts.unknown_events,
            counts.unknown_phases,
            counts.round_phase_observed
        ),
        (10, 1, 1, 3)
    );
    assert_eq!(events[0].1.as_str(), "round_started");
    assert_eq!(events[1].1.as_str(), "round_phase_observed");
}

#[test]
fn early_callback_error_survives_malformed_suffix() {
    struct Stop(u32);
    impl GameplayEventSink for Stop {
        type Error = &'static str;
        fn on_event(&mut self, _: GameplayEvent) -> Result<(), Self::Error> {
            self.0 += 1;
            Err("cancel")
        }
    }
    let mut bytes = replay();
    bytes.extend_from_slice(&[9, 8, 7]);
    let mut sink = Stop(0);
    assert_eq!(
        vrf_game::stream(&bytes, &mut sink),
        Err(ReadError::Consumer("cancel"))
    );
    assert_eq!(sink.0, 1);
    assert!(matches!(
        vrf_game::stream(&bytes, &mut |_| Ok::<_, ()>(())),
        Err(ReadError::Replay(_))
    ));
}

#[test]
fn invalid_activity_is_a_stream_fault_and_only_a_clock_for_v1() {
    for mut event in [
        Native::CharacterUltimateUsed(3).at(2000),
        Native::SwitchTeams(5).at(2000),
    ] {
        event.metadata = "05".into();
        let mut input = Replay::new(Build::V1311);
        input.event(&event);
        let input = input.finish();
        assert!(matches!(
            vrf_game::stream(&input, &mut |_| Err("unexpected")),
            Err(ReadError::Replay(_))
        ));
        assert_eq!(vrf_game::read(&input).unwrap().value.unknown_events, 0);
    }
}

#[test]
fn builder_policy_and_coverage_are_explicit() {
    let options = vrf_game::MatchBuilder::new(vrf_game::Options::default()).requirements();
    assert_eq!(options.routes(), Routes::GAMEPLAY);
    assert_eq!(options.movement(), MovementMode::Counts);
    assert_eq!(options.checkpoints(), CheckpointMode::Skip);
    let mut data = Replay::new(Build::V1311);
    data.event(&Native::RoundStarted(0).at(999)).data(
        0,
        1000,
        &phase_packet(&[3, 3, 4, 5, 244], true),
    );
    let result = vrf_game::read(&data.finish()).unwrap();
    let table = &result.value.rounds;
    assert_eq!(table.played.len(), 1);
    assert_eq!(table.played[0].round_number(), Some(0));
    assert_eq!(table.transitions.len(), 5);
    assert_eq!(
        (
            table.counts.unknown_phases,
            table.counts.repeated_phases,
            table.counts.repeated_named_rpcs
        ),
        (1, 1, 1)
    );
    let json = result.value.to_json(&result.summary).unwrap();
    assert!(json.starts_with("{\n  \"schema_version\": 1,\n"));
    assert!(json.ends_with("\n}\n"));
    assert!(!json.contains("test-roundStarted"));
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn native_file_and_slice_visits_agree() {
    let dir = vrf_testkit::TestDir::temp();
    let path = dir.join("synthetic");
    let bytes = replay();
    std::fs::write(&path, &bytes).unwrap();
    let mut a = vec![];
    let mut b = vec![];
    let ca = vrf_game::stream(&bytes, &mut |e| {
        a.push(e);
        Ok::<_, ()>(())
    })
    .unwrap();
    let cb = vrf_game::stream_path(&path, &mut |e| {
        b.push(e);
        Ok::<_, ()>(())
    })
    .unwrap();
    assert_eq!(ca, cb);
    assert_eq!(a, b);
    let bytes = Native::RoundStarted(1).at(100);
    let mut input = Replay::new(Build::V1311);
    input.event(&bytes);
    let bytes = input.finish();
    std::fs::write(&path, &bytes).unwrap();
    let file = vrf_game::read_path(&path).unwrap();
    assert_eq!(file.value, vrf_game::read(&bytes).unwrap().value);
}
