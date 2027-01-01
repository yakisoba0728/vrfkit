#![forbid(unsafe_code)]

use super::{PHASE, STATE, support::PLAYER};
use vrf_data::{BuildId, Catalog, Scope};
use vrf_game::spike_actions::{
    DefuseOutcome, PlantOutcome, SpikeActionKind as Kind, read_spike_actions,
    read_spike_actions_reader,
};
use vrf_testkit::{
    BitBuf, BitWrite, Build, Replay,
    actor::{Actor, Spawn, Target},
    event::EventKind,
    frame::Frame,
    replication::{Members, calls, guid, layout, uint},
    schema::{Group, Guid, Snapshot},
};

const PROXY: &str =
    "/Game/Characters/AggroBot/S0/Ability_Q/Pawn_Aggrobot_SeekerNade.Pawn_Aggrobot_SeekerNade_C";
const COMPONENT: &str = "/Game/GameModes/Components/Comp_BombEvents.Comp_BombEvents_C";

fn schema(owner: u32) -> Snapshot {
    let (package, class) = STATE.split_once('.').unwrap();
    let (proxy_package, proxy_class) = PROXY.split_once('.').unwrap();
    let mut snapshot = Snapshot {
        guids: vec![
            Guid::new(3, 0, package),
            Guid::new(5, 3, class),
            Guid::new(7, 0, COMPONENT),
            Guid::new(8, owner, "Comp_BombEvents"),
            Guid::new(9, 0, PLAYER),
            Guid::new(11, 0, proxy_package),
            Guid::new(13, 11, proxy_class),
        ],
        groups: vec![
            Group::cache(1, STATE, 32)
                .field(25, "MulticastSetPhase", 1520891497)
                .field(1, "ClientRoundStart", 2)
                .field(13, "ClientResetRound", 4),
            Group::new(21, PROXY, 14).field(13, "Instigator", 220456479),
            Group::new(20, PLAYER, 199).field(198, "SpawnedCharacter", 1413303948),
            Group::new(2, PHASE, 1).field(0, "NewPhase", 3954716686),
        ],
    };
    let catalog = Catalog::new(BuildId::for_version("13.11").unwrap(), Scope::Main);
    let mut cache = Group::cache(3, COMPONENT, 13);
    for handle in [1, 2, 3, 4, 5, 6, 7, 9, 10, 11, 12] {
        let method = catalog
            .methods(&cache.path, handle)
            .max_by_key(|m| m.transmitted)
            .unwrap();
        cache = cache.field(handle, method.name, method.compatible_checksum);
        if let Some(parameters) = method.parameters {
            let mut group = Group::new(handle + 4, parameters.path, parameters.slots);
            for i in method.handles() {
                let arg = catalog.parameter(method, i).unwrap();
                group = group.field(i, arg.name, arg.compatible_checksum);
            }
            snapshot.groups.push(group);
        }
    }
    snapshot.groups.push(cache);
    snapshot
}

fn phase(actor: Actor, code: u64) -> BitBuf {
    actor.calls(
        32,
        &[
            (25, layout(&[(0, uint(code, 8))])),
            (if code == 3 { 1 } else { 13 }, vec![]),
        ],
    )
}

fn replay(snapshot: Snapshot, actions: &[(f32, Members)]) -> Vec<u8> {
    let mut file = Replay::new(Build::V1311);
    let actor = Actor::new(Build::V1311, 2, 2);
    let state = Actor::new(Build::V1311, 10, 10);
    let proxy = Actor::new(Build::V1311, 12, 12);
    let mut frames = Frame::new(1.)
        .schema(&snapshot)
        .bunch(state.open(
            Some(Spawn {
                archetype: 9,
                ..Default::default()
            }),
            &state.properties(&[(198, guid(40))]),
        ))
        .bunch(proxy.open(
            Some(Spawn {
                archetype: 13,
                ..Default::default()
            }),
            &proxy.properties(&[(13, guid(40))]),
        ))
        .bunch(actor.open(
            Some(Spawn {
                archetype: 5,
                ..Default::default()
            }),
            &phase(actor, 3),
        ))
        .encode();
    file.event(&EventKind::RoundStarted(1).at(1000));
    for (time, entries) in actions {
        // An empty batch opens a new round.
        if entries.is_empty() {
            frames.extend(
                Frame::new(*time)
                    .bunch(proxy.update(proxy.properties(&[(13, guid(0))])))
                    .encode(),
            );
            frames.extend(
                Frame::new(*time)
                    .bunch(actor.update(phase(actor, 2)))
                    .encode(),
            );
            frames.extend(
                Frame::new(*time + 1.)
                    .bunch(actor.update(phase(actor, 3)))
                    .encode(),
            );
            file.event(&EventKind::RoundStarted(2).at((*time as u32 + 1) * 1000));
            continue;
        }
        let block = actor.block(
            Target::Subobject {
                id: 8,
                class: 7,
                outer: None,
            },
            false,
            &calls(13, entries),
        );
        frames.extend(Frame::new(*time).bunch(actor.update(block)).encode());
    }
    file.data(0, 60000, &frames);
    file.finish()
}

fn who(id: u32) -> BitBuf {
    layout(&[(0, guid(id))])
}

#[test]
fn full_calls_pair_once_and_preserve_checkpoint_time() {
    let mut location = BitBuf::new();
    location.f64(10.).f64(-2.).f64(30.);
    let site = || uint(1, 2);
    let bytes = replay(
        schema(2),
        &[
            (2., vec![(12, who(40))]),
            (2.5, vec![(9, layout(&[])), (6, who(40))]),
            (3., vec![(12, layout(&[(0, guid(42)), (1, site())]))]),
            (
                7.,
                vec![(10, layout(&[(0, location), (1, guid(42)), (2, site())]))],
            ),
            (8., vec![(4, who(44))]),
            (
                11.5,
                vec![(
                    1,
                    layout(&[
                        (0, guid(44)),
                        (1, uint(1, 32)),
                        (2, uint(0.5_f64.to_bits(), 64)),
                    ]),
                )],
            ),
            (12., vec![(5, vec![])]),
            (13., vec![(4, who(46))]),
            (16.5, vec![(2, who(46))]),
        ],
    );
    let result = read_spike_actions(&bytes).unwrap().value;
    assert_eq!(
        result,
        read_spike_actions_reader(std::io::Cursor::new(&bytes))
            .unwrap()
            .value
    );
    assert_eq!(result.events.len(), 10);
    assert!(result.events.iter().all(|e| e.round_number == Some(1)));
    assert_eq!(
        (
            result.fake_plants,
            result.fake_defuses,
            result.half_defuses,
            result.drops
        ),
        (1, 1, 1, 1)
    );
    assert_eq!(result.events[1].actor_net_guid, Some(40));
    assert_eq!(result.events[1].player_subject, Some(10));
    assert_eq!(result.plant_attempts[0].player_subject, Some(10));
    assert_eq!(result.events[1].site.as_deref(), Some("A"));
    assert_eq!(result.events[7].actor_net_guid, Some(44));
    assert_eq!(result.events[7].location, Some([10., -2., 30.]));
    let plants = &result.plant_attempts;
    assert_eq!(plants[0].outcome, PlantOutcome::CancelledFake);
    assert_eq!(plants[0].duration_ms, Some(500));
    assert_eq!(plants[1].outcome, PlantOutcome::Completed);
    assert_eq!(plants[1].site.as_deref(), Some("B"));
    assert_eq!(plants[1].duration_ms, Some(4000));
    let attempts = &result.defuse_attempts;
    assert_eq!(attempts[0].outcome, DefuseOutcome::StoppedFake);
    assert_eq!(attempts[0].half_defuse_ms, Some(11500));
    assert!(attempts[0].reached_half_defuse);
    assert_eq!(attempts[1].outcome, DefuseOutcome::Completed);
    assert_eq!(attempts[1].duration_ms, Some(3500));
    assert!(!attempts[1].reached_half_defuse);
    assert!(result.to_json().contains("\"half_defuse_ms\":11500"));
}

#[test]
fn wrong_component_owner_and_wrong_signature_are_not_actions() {
    let actions = [(2., vec![(6, who(40))])];
    let mut wrong_crc = schema(2);
    wrong_crc
        .groups
        .last_mut()
        .unwrap()
        .fields
        .get_mut(&6)
        .unwrap()
        .checksum += 1;
    for snapshot in [schema(4), wrong_crc] {
        assert!(
            read_spike_actions(&replay(snapshot, &actions))
                .unwrap()
                .value
                .events
                .is_empty()
        );
    }
}

#[test]
fn a_kill_takes_precedence_over_a_same_frame_release() {
    let bytes = replay(
        schema(2),
        &[
            (2., vec![(12, who(40))]),
            (3., vec![(9, layout(&[])), (11, who(40)), (6, who(40))]),
            (4., vec![(4, who(42))]),
            (5., vec![(3, who(42)), (5, vec![])]),
            (6., vec![(7, layout(&[]))]),
        ],
    );
    let r = read_spike_actions(&bytes).unwrap().value;
    assert_eq!(r.events.last().unwrap().kind, Kind::Exploded);
    assert_eq!((r.fake_plants, r.fake_defuses), (0, 0));
    assert_eq!((r.planter_kills, r.defuser_kills), (1, 1));
    assert_eq!(r.plant_attempts[0].outcome, PlantOutcome::PlanterKilled);
    assert!(r.plant_attempts[0].was_killed_mid_action);
    assert_eq!(r.defuse_attempts[0].outcome, DefuseOutcome::DefuserKilled);
    assert!(r.defuse_attempts[0].was_killed_mid_action);
}

#[test]
fn missing_or_conflicting_evidence_does_not_fabricate_durations() {
    let bytes = replay(
        schema(2),
        &[
            (2., vec![(9, layout(&[])), (5, vec![])]),
            (3., vec![(12, who(40))]),
            (4., vec![(11, who(42))]),
            (5., vec![(4, who(40)), (5, vec![])]),
            (6., vec![(4, who(42))]),
            (7., vec![(4, who(44))]),
            (8., vec![(2, who(42))]),
        ],
    );
    let r = read_spike_actions(&bytes).unwrap().value;
    assert_eq!((r.fake_plants, r.fake_defuses), (0, 1));
    assert_eq!(r.plant_attempts[0].outcome, PlantOutcome::Incomplete);
    assert_eq!(r.plant_attempts[0].end_ms, None);
    assert_eq!(r.defuse_attempts[0].duration_ms, Some(0));
    for attempt in &r.defuse_attempts[1..] {
        assert_eq!(attempt.outcome, DefuseOutcome::Incomplete);
        assert_eq!((attempt.duration_ms, attempt.end_ms), (None, None));
    }
    assert!(r.to_json().contains("\"duration_ms\":null"));
}

#[test]
fn no_calls_and_malformed_input_are_distinct() {
    let bytes = vrf_testkit::replay_preamble();
    let r = read_spike_actions(&bytes).unwrap().value;
    assert_eq!(r, Default::default());
    assert!(read_spike_actions(&[]).is_err());
    assert!(read_spike_actions_reader(std::io::Cursor::new(&bytes[..5])).is_err());
}

#[test]
fn never_pair_over_a_reset() {
    let bytes = replay(
        schema(2),
        &[
            (2., vec![(12, who(40)), (4, who(42))]),
            (3., vec![]),
            (5., vec![(9, layout(&[])), (5, vec![])]),
        ],
    );
    let r = read_spike_actions(&bytes).unwrap().value;
    assert_eq!(r.events[2].round_number, Some(2));
    assert_eq!(r.events[2].actor_net_guid, None);
    assert_eq!(r.plant_attempts[0].end_ms, None);
    assert_eq!(r.defuse_attempts[0].end_ms, None);
    assert_eq!((r.fake_plants, r.fake_defuses), (0, 0));
}

#[test]
fn forced_stops_are_attributed_without_counting_as_fakes() {
    let bytes = replay(
        schema(2),
        &[
            (2., vec![(4, who(40))]),
            (9., vec![(2, who(40)), (5, vec![])]),
            (10., vec![]),
            (12., vec![(4, who(42))]),
            (13., vec![(7, layout(&[])), (5, vec![])]),
        ],
    );
    let r = read_spike_actions(&bytes).unwrap().value;
    assert_eq!(r.fake_defuses, 0);
    assert_eq!(r.defuse_attempts[0].outcome, DefuseOutcome::Completed);
    assert_eq!(r.events[2].actor_net_guid, Some(40));
    assert_eq!(r.events[2].player_subject, Some(10));
    assert_eq!(r.defuse_attempts[1].outcome, DefuseOutcome::Incomplete);
    assert_eq!(r.defuse_attempts[1].duration_ms, Some(1000));
    assert_eq!(r.events[4].actor_net_guid, None);
    assert_eq!(r.events[5].actor_net_guid, Some(42));
}

#[test]
fn proxy_keeps_its_own_guid_and_only_the_prior_instigator() {
    let bytes = replay(
        schema(2),
        &[
            (2., vec![(12, who(12))]),
            (3., vec![(9, layout(&[]))]),
            (4., vec![]),
            (6., vec![(4, who(12))]),
        ],
    );
    let r = read_spike_actions(&bytes).unwrap().value;
    assert_eq!(r.plant_attempts[0].actor_net_guid, Some(12));
    assert_eq!(r.plant_attempts[0].player_subject, Some(10));
    assert_eq!(r.events[1].player_subject, Some(10));
    assert_eq!(r.defuse_attempts[0].player_subject, None);
}
