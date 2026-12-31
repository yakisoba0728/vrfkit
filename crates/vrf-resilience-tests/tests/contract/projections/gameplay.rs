#![forbid(unsafe_code)]

//! Match summaries retain separate native and replication histories. The
//! stream must interleave them in file order, even across clock regressions.

use std::{fs, path::Path};
use vrf_testkit::{
    BitBuf, Build, Replay, TestDir,
    actor::Actor,
    event::EventKind as Native,
    frame::Frame,
    replication::{layout, uint},
    schema::{Group, Guid, Snapshot},
};
use vrfkit::{
    Fault, ReadError,
    gameplay::{
        self, ActorReference, GameplayError, GameplayEvent, GameplayEventSink,
        GameplayKind as Kind, MatchError, RoundPhase as Phase,
    },
};

const STATE: &str = "/Game/GameModes/Bomb/BombGameState.BombGameState_C";
const ARGUMENTS: &str = "/Script/ShooterGame.ShooterGameState:MulticastSetPhase";
const CHECKSUM: u32 = 3_954_716_686;

fn phases(time: f32, initial: Option<u32>, values: &[(u8, BitBuf)]) -> Vec<u8> {
    let actor = Actor::new(Build::V1311, 2, 3);
    let mut frame = Frame::new(time);
    let mut calls = Vec::new();
    for (code, bits) in values {
        calls.push((25, layout(&[(0, bits.clone())])));
        // The batch builder also requires the corresponding named markers.
        let named = match code {
            2 => 13,
            3 => 1,
            4 => 0,
            6 => 2,
            _ => continue,
        };
        calls.push((named, Vec::new()));
    }
    let block = actor.calls(32, &calls);
    if let Some(checksum) = initial {
        frame
            .schema(&Snapshot {
                guids: vec![Guid::new(actor.guid, 0, STATE)],
                groups: vec![
                    Group::cache(1, STATE, 32)
                        .field(0, "ClientBuyPhaseEnd", 0)
                        .field(1, "ClientRoundStart", 0)
                        .field(2, "Multicast Side Switch Event", 0)
                        .field(13, "ClientResetRound", 0)
                        .field(25, "MulticastSetPhase", 1_520_891_497),
                    Group::new(2, ARGUMENTS, 1).field(0, "NewPhase", checksum),
                ],
            })
            .bunch(actor.open(None, &block));
    } else {
        frame.bunch(actor.update(block));
    }
    frame.encode()
}

fn code(value: u8) -> (u8, BitBuf) {
    (value, uint(value.into(), 8))
}

fn activity(defused: bool) -> Vec<u8> {
    let mut replay = Replay::stored(Build::V1311);
    let outcome = if defused {
        Native::SpikeDefused
    } else {
        Native::SpikeExploded
    };
    replay
        .event(&Native::RoundStarted(3).at(1125))
        .event(&Native::Bookmark.at(1500))
        .event(
            &Native::CharacterDeath {
                instigator: 0,
                victim: 42,
            }
            .at(2200),
        )
        .data(1000, 1000, &phases(1., Some(CHECKSUM), &[code(2)]))
        .data(
            1125,
            1125,
            &phases(1.125, None, &[code(3), code(3), code(247)]),
        )
        .checkpoint(0, 1125, &[0; 3])
        .data(1250, 1250, &phases(1.25, None, &[code(4)]))
        .event(&Native::CharacterUltimateUsed(46).at(1300))
        .event(&Native::SpikePlanted.at(1500))
        .event(&outcome.at(2375))
        .event(&Native::SwitchTeams(3).at(2500))
        .data(2375, 2375, &phases(2.375, None, &[code(5)]))
        .data(2500, 2500, &phases(2.5, None, &[code(6)]));
    replay.finish()
}

#[derive(Default)]
struct Sink {
    events: Vec<GameplayEvent>,
    stop: Option<u64>,
}

impl GameplayEventSink for Sink {
    type Error = (u64, Kind);
    fn on_event(&mut self, event: GameplayEvent) -> Result<(), Self::Error> {
        assert_eq!(event.ordinal, self.events.len() as u64);
        self.events.push(event);
        if self.stop == Some(event.ordinal) {
            return Err((event.ordinal, event.kind));
        }
        Ok(())
    }
}

#[test]
fn native_and_phase_observations_join_the_batch_histories_without_reordering() {
    let dir = TestDir::under(Path::new(env!("CARGO_TARGET_TMPDIR")), "game");
    let path = dir.join("activity");
    for defused in [false, true] {
        let bytes = activity(defused);
        fs::write(&path, &bytes).unwrap();
        let batch = gameplay::read(&bytes).unwrap();
        assert_eq!(batch.value, gameplay::read_path(&path).unwrap().value);
        assert_eq!(batch.summary.skipped_checkpoint_chunks, 1);
        let mut memory = Sink::default();
        let mut file = Sink::default();
        let totals = gameplay::stream(&bytes, &mut memory).unwrap();
        assert_eq!(totals, gameplay::stream_path(&path, &mut file).unwrap());
        assert_eq!(memory.events, file.events);
        assert_eq!((totals.emitted, totals.round_phase_observed), (13, 7));
        assert_eq!(
            (
                totals.round_started,
                totals.character_death,
                totals.spike_planted
            ),
            (1, 1, 1)
        );
        assert_eq!(
            (totals.spike_defused, totals.spike_exploded),
            (defused.into(), (!defused).into())
        );
        assert_eq!((totals.unknown_events, totals.unknown_phases), (1, 1));
        assert_eq!(batch.value.unknown_events, totals.unknown_events);
        let rounds = &batch.value.rounds;
        assert_eq!(rounds.counts.unknown_phases, totals.unknown_phases);
        assert_eq!(rounds.counts.repeated_phases, 1);
        let [played] = rounds.played.as_slice() else {
            panic!("one played round")
        };
        assert_eq!(played.ultimates_used, Some(totals.character_ultimate_used));
        assert_eq!(
            (totals.character_ultimate_used, totals.switch_teams),
            (1, 1)
        );
        assert_eq!(played.switch_events, totals.switch_teams);
        let [start] = rounds.starts.as_slice() else {
            panic!("one native round")
        };
        let [death] = batch.value.ledger.deaths.as_slice() else {
            panic!("one native death")
        };
        assert_eq!((start.event_row_ordinal, death.event_row_ordinal), (0, 2));
        assert_eq!(
            (start.round_number, start.time_ms, death.time_ms),
            (3, 1125, 2200)
        );
        assert_eq!(
            (death.killer.pawn.net_guid, death.victim.pawn.net_guid),
            (0, 42)
        );
        let transitions = &rounds.transitions;
        assert_eq!(transitions.len(), 7);
        assert_eq!(
            transitions
                .iter()
                .map(|p| (p.time_ms, p.phase.wire_value()))
                .collect::<Vec<_>>(),
            [
                (1000, 2),
                (1125, 3),
                (1125, 3),
                (1125, 247),
                (1250, 4),
                (2375, 5),
                (2500, 6)
            ]
        );
        let phase = |i: usize| {
            (
                transitions[i].time_ms,
                Kind::RoundPhaseObserved(transitions[i].phase),
            )
        };
        let spike = &played.spike;
        let end = if defused {
            assert!(spike.explode_ms.is_none());
            (spike.defuse_ms.unwrap(), Kind::SpikeDefused)
        } else {
            assert!(spike.defuse_ms.is_none());
            (spike.explode_ms.unwrap(), Kind::SpikeExploded)
        };
        assert_eq!((spike.plant_ms, end.0), (Some(1500), 2375));
        // Activity-only native words are aggregated by the batch API. Pin
        // those two payloads and clocks independently from the authored input.
        let expected = [
            (
                start.time_ms,
                Kind::RoundStarted {
                    round_number: start.round_number,
                },
            ),
            (
                death.time_ms,
                Kind::CharacterDeath {
                    killer: death.killer.pawn,
                    victim: death.victim.pawn,
                },
            ),
            phase(0),
            phase(1),
            phase(2),
            phase(3),
            phase(4),
            (
                1300,
                Kind::CharacterUltimateUsed {
                    character: ActorReference { net_guid: 46 },
                },
            ),
            (spike.plant_ms.unwrap(), Kind::SpikePlanted),
            end,
            (2500, Kind::SwitchTeams { completed_round: 3 }),
            phase(5),
            phase(6),
        ];
        assert_eq!(
            memory
                .events
                .iter()
                .map(|e| (e.time_ms, e.kind))
                .collect::<Vec<_>>(),
            expected
        );
    }
}

#[test]
fn malformed_phase_is_rejected_before_subsequent_events() {
    for (crc, width, reason) in [
        (CHECKSUM ^ 1, 8, GameplayError::PhaseIdentity),
        (CHECKSUM, 7, GameplayError::PhaseRawValue),
        (CHECKSUM, 9, GameplayError::PhaseValue),
    ] {
        let mut replay = Replay::new(Build::V1311);
        replay
            .event(&Native::RoundStarted(0).at(1000))
            .data(1000, 1000, &phases(1., Some(crc), &[(3, uint(3, width))]))
            .event(&Native::SpikePlanted.at(1500));
        let input = replay.finish();
        assert_eq!(
            gameplay::read(&input).unwrap_err(),
            ReadError::Consumer(MatchError::Event(reason)),
            "width {width}"
        );
        let mut sink = Sink::default();
        let err = gameplay::stream(&input, &mut sink).unwrap_err();
        assert!(
            matches!(&err, ReadError::Replay(Fault::Schema(cause)) if cause.downcast_ref() == Some(&reason)),
            "{err:?}"
        );
        assert_eq!(sink.events.len(), 1);
        assert_eq!(sink.events[0].kind, Kind::RoundStarted { round_number: 0 });
    }
}

#[test]
fn a_rejecting_phase_callback_stops_even_inside_a_packet_with_a_bad_suffix() {
    let mut replay = Replay::new(Build::V1311);
    replay
        .data(
            500,
            500,
            &phases(0.5, Some(CHECKSUM), &[code(2), code(3), (4, uint(4, 7))]),
        )
        .event(&Native::SpikePlanted.at(1500));
    let mut bytes = replay.finish();
    bytes.push(1);
    let mut sink = Sink {
        stop: Some(1),
        ..Sink::default()
    };
    assert_eq!(
        gameplay::stream(&bytes, &mut sink),
        Err(ReadError::Consumer((
            1,
            Kind::RoundPhaseObserved(Phase::RoundStart)
        )))
    );
    assert_eq!(sink.events.len(), 2);
    assert_eq!(sink.events[0].kind, Kind::RoundPhaseObserved(Phase::Reset));
}
