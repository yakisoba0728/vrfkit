#![forbid(unsafe_code)]

use super::{
    STATE,
    support::{PLAYER, field, int, open, reference, schema, summary},
};
use vrf_engine::{ReplayEvent, ReplayRecords, Routes};
use vrf_game::{
    classes::Agent,
    match_flow::{self, FlowKind, GameMode, Vote},
    mechanics::{self, Action, Posture},
};
use vrf_records::{FieldRecord, MovementRecord};
use vrf_testkit::{
    Build, Replay,
    schema::{Group, Guid, Snapshot},
};

const CACHE: &str = "/Game/GameModes/Bomb/BombGameState.BombGameState_C_ClassNetCache";
const ORB: &str = "/Game/GameObjects/CollectibleOrbs/UltPointOrb.UltPointOrb_C";
const GUN: &str = "/Game/Equippables/Guns/Rifles/AK/AssaultRifle_AK.AssaultRifle_AK_C";
const MACHINE: &str = "/Script/ShooterGame.EquippableStateMachineComponent";
const INVENTORY: &str = "/Script/ShooterGame.AresInventory";
const SURRENDER: &str = "/Game/Voting/Surrender/SurrenderVote.SurrenderVote_C";

fn code(mut f: FieldRecord, value: u8, width: u32) -> FieldRecord {
    f.bit_count = width;
    f.raw_bits = Some(vec![value].into());
    f
}

fn read(rows: ReplayRecords<'_>) -> (match_flow::History, mechanics::History) {
    let mut s = summary(Routes::NONE);
    s.actor_rows = rows.actors.len() as u64;
    s.field_rows = rows.fields.len() as u64;
    s.movement_rows = rows.movement_count;
    s.packets = 1;
    let mut flow = match_flow::Builder::default();
    let mut mech = mechanics::Builder::default();
    for event in [
        ReplayEvent::Metadata(&s.metadata),
        ReplayEvent::Records(rows),
    ] {
        flow.observe(&event).unwrap();
        mech.observe(&event).unwrap();
    }
    (flow.finish(&s).unwrap(), mech.finish(&s).unwrap())
}

#[test]
fn modes_require_specific_classes_and_empty_inputs_stay_empty() {
    for (class, mode) in [
        ("CompetitiveGameState_C", GameMode::Competitive),
        ("UnratedGameState_C", GameMode::Unrated),
        ("Comp_GameMode_Premier_C", GameMode::Premier),
        ("Swiftplay_EoRCredits_GameState_C", GameMode::Swiftplay),
        ("HURMGameState_C", GameMode::TeamDeathmatch),
        ("DeathmatchGameState_C", GameMode::Deathmatch),
        ("CustomGameMode_C", GameMode::Custom),
        (STATE, GameMode::Unknown),
        ("HURMWeapon_C", GameMode::Unknown),
    ] {
        assert_eq!(match_flow::classify_class(class), mode);
    }
    let bytes = Replay::new(Build::V1311).finish();
    assert_eq!(
        match_flow::read_match_flow(&bytes).unwrap().value,
        match_flow::History::default()
    );
    assert_eq!(
        mechanics::read_mechanics(&bytes).unwrap().value,
        mechanics::History::default()
    );
}

fn orb_schema() -> Snapshot {
    Snapshot {
        guids: vec![],
        groups: vec![
            Group::cache(1, STATE, 36).field(9, "OrbPickedUpRPC", 1_724_495_172),
            Group::new(2, "/Game/BaseGameState.BaseGameState_C:OrbPickedUpRPC", 3)
                .field(0, "Orb Gatherer", 2_930_585_102)
                .field(1, "Collectable Orb", 2_066_098_074),
            Group::new(3, Agent::Sarge.character_class(), 15).field(
                14,
                "PlayerState",
                3_964_024_390,
            ),
            Group::new(4, PLAYER, 22).field(21, "CompetitiveTier", 1_219_835_014),
        ],
    }
}

#[test]
fn paired_and_sparse_orb_calls_keep_local_attribution() {
    let pawn = Agent::Sarge.character_class();
    let registry = schema(&orb_schema());
    let mut orb = open(8, ORB);
    orb.spawn_x = Some(4.);
    orb.spawn_y = Some(8.);
    orb.spawn_z = Some(12.);
    let actors = [open(2, STATE), open(4, PLAYER), open(6, pawn), orb];
    let collector = reference(
        field(2, CACHE, 9, "OrbPickedUpRPC.Orb Gatherer", 2_930_585_102),
        6,
    );
    let object = reference(
        field(2, CACHE, 9, "OrbPickedUpRPC.Collectable Orb", 2_066_098_074),
        8,
    );
    let fields = [
        int(field(4, PLAYER, 21, "CompetitiveTier", 1_219_835_014), 17),
        reference(field(6, pawn, 14, "PlayerState", 3_964_024_390), 4),
        collector.clone(),
        object.clone(),
        collector.clone(),
        object,
        collector,
    ];
    let (flow, _) = read(ReplayRecords {
        actors: &actors,
        fields: &fields,
        schema: registry.packet_schema(),
        ..Default::default()
    });
    assert_eq!(flow.mode, GameMode::Competitive);
    assert!(flow.mode_inferred);
    assert_eq!(flow.players[0].competitive_tier, Some(17));
    assert_eq!(flow.orbs.len(), 3);
    assert_eq!(flow.orbs[0].player_state_net_guid, Some(4));
    assert_eq!(flow.orbs[0].location, Some([4., 8., 12.]));
    assert_eq!(flow.orbs[2].orb_net_guid, None);
    assert_eq!(flow.orbs[2].round, None);
}

#[test]
fn each_pickup_uses_only_preceding_links_regardless_of_packet_boundaries() {
    use std::io::Cursor;
    use vrf_engine::ReplayReader;
    use vrf_game::timeline::{EventMask, Payload, read_timeline};
    use vrf_testkit::{
        actor::{Actor, Spawn},
        frame::Frame,
        packet::packet,
        replication::{guid, layout},
    };

    let mut declarations = orb_schema();
    for (id, class) in [
        (3, STATE),
        (7, PLAYER),
        (11, Agent::Sarge.character_class()),
    ] {
        let (package, leaf) = class.rsplit_once('.').unwrap();
        declarations.guids.push(Guid::new(id, 0, package));
        declarations
            .guids
            .push(Guid::new(id + 2, id, format!("Default__{leaf}")));
    }
    let actor = |id| Actor::new(Build::V1311, id, id);
    let state = actor(2);
    let pawn = actor(8);
    let spawn = |archetype| {
        Some(Spawn {
            archetype,
            ..Default::default()
        })
    };
    let opens = Frame::new(0.5)
        .schema(&declarations)
        .packet(packet(&[
            state.open(spawn(5), &[]),
            actor(4).open(spawn(9), &[]),
            actor(6).open(spawn(9), &[]),
            pawn.open(spawn(13), &[]),
        ]))
        .encode();
    let link = |id| pawn.update(pawn.properties(&[(14, guid(id))]));
    let pickup = || state.update(state.calls(36, &[(9, layout(&[(0, guid(pawn.guid))]))]));
    for (updates, expected) in [
        (vec![link(4), pickup()], vec![Some(4)]),
        (
            vec![link(4), pickup(), link(6), pickup()],
            vec![Some(4), Some(6)],
        ),
        (vec![pickup(), link(4)], vec![None]),
        (vec![link(4), pickup(), link(0)], vec![Some(4)]),
    ] {
        for packed in [false, true] {
            let mut frame = Frame::new(1.);
            if packed {
                frame.packet(packet(&updates));
            } else {
                for bunch in &updates {
                    frame.packet(bunch.packet());
                }
            }
            let mut replay = Replay::new(Build::V1311);
            replay.data(0, 500, &opens).data(501, 1000, &frame.encode());
            let bytes = replay.finish();
            let flow = match_flow::read(&bytes).unwrap().value;
            let owners: Vec<_> = flow.orbs.iter().map(|o| o.player_state_net_guid).collect();
            assert_eq!(owners, expected, "packed={packed}");
            let builder = match_flow::Builder::default();
            let seek = ReplayReader::new(builder.requirements())
                .project_seek(Cursor::new(&bytes), builder)
                .unwrap();
            assert_eq!(seek.value, flow);

            let timeline = read_timeline(&bytes, EventMask::MATCH_FLOW).unwrap();
            let merged = EventMask::MATCH_FLOW | EventMask::MECHANICS | EventMask::PINGS;
            assert_eq!(
                read_timeline(&bytes, merged).unwrap().events,
                timeline.events
            );
            let packets = updates
                .iter()
                .enumerate()
                .filter(|(_, bunch)| bunch.channel == state.channel)
                .map(|(i, _)| if packed { 1 } else { i as u32 + 1 });
            assert!(timeline.events.iter().map(|e| e.packet_id).eq(packets));
            let orbs: Vec<_> = timeline
                .events
                .iter()
                .map(|e| match e.payload {
                    Payload::Orb(orb) => orb,
                    _ => panic!("unexpected match flow event"),
                })
                .collect();
            assert_eq!(orbs, flow.orbs, "packed={packed}");
        }
    }
}

#[test]
fn latest_tier_observation_distinguishes_unranked_from_unobserved() {
    let registry = schema(&orb_schema());
    let tier = |id, value| {
        int(
            field(id, PLAYER, 21, "CompetitiveTier", 1_219_835_014),
            value,
        )
    };
    let mut actors = vec![open(2, STATE), open(4, PLAYER)];
    let mut lobby = Vec::new();
    for id in (6..=22).step_by(2) {
        actors.push(open(id, PLAYER));
        lobby.push(tier(id, 0));
    }
    let invalid = field(4, PLAYER, 21, "CompetitiveTier", 1_219_835_014);
    for (observations, expected, mode) in [
        (vec![tier(4, 17), tier(4, -1)], None, GameMode::Unrated),
        (
            vec![tier(4, 0), tier(4, 17)],
            Some(17),
            GameMode::Competitive,
        ),
        (vec![tier(4, -1), tier(4, 0)], Some(0), GameMode::Unrated),
        (vec![tier(4, 0), tier(4, -2)], None, GameMode::Unknown),
        (vec![tier(4, 17), invalid], None, GameMode::Unknown),
        (vec![], None, GameMode::Unknown),
    ] {
        let mut fields = lobby.clone();
        fields.extend(observations);
        let (flow, _) = read(ReplayRecords {
            actors: &actors,
            fields: &fields,
            schema: registry.packet_schema(),
            ..Default::default()
        });
        assert_eq!(flow.players[0].competitive_tier, expected);
        assert_eq!(flow.mode, mode);
        assert_eq!(flow.mode_inferred, mode != GameMode::Unknown);
    }
}

#[test]
fn timeout_ending_is_distinct_from_end_and_vote_actor_is_not_a_request() {
    let registry = schema(&Snapshot {
        guids: vec![],
        groups: vec![
            Group::new(1, STATE, 150)
                .field(74, "MatchTimeoutState", 1_899_373_293)
                .field(70, "bIsMatchTimerPaused", 3_295_680_208),
            Group::cache(2, STATE, 36).field(8, "MulticastTimeoutEnding", 943_640_310),
            Group::new(3, SURRENDER, 25)
                .field(15, "CurrentState", 299_573_704)
                .field(23, "Requester", 1_282_042_504),
        ],
    });
    let timeout = |n| {
        code(
            field(2, STATE, 74, "MatchTimeoutState", 1_899_373_293),
            n,
            3,
        )
    };
    let pause = |n| {
        code(
            field(2, STATE, 70, "bIsMatchTimerPaused", 3_295_680_208),
            n,
            1,
        )
    };
    let fields = [
        timeout(1),
        timeout(2),
        field(2, CACHE, 8, "MulticastTimeoutEnding", 943_640_310),
        timeout(0),
        pause(1),
        pause(0),
        reference(field(4, SURRENDER, 23, "Requester", 1_282_042_504), 6),
        code(field(4, SURRENDER, 15, "CurrentState", 299_573_704), 3, 3),
        code(field(4, SURRENDER, 15, "CurrentState", 299_573_704), 9, 3),
        code(field(4, SURRENDER, 15, "CurrentState", 123), 1, 3),
    ];
    let actors = [
        open(2, STATE),
        open(4, SURRENDER),
        open(6, PLAYER),
        open(8, SURRENDER),
    ];
    let (flow, _) = read(ReplayRecords {
        actors: &actors,
        fields: &fields,
        schema: registry.packet_schema(),
        ..Default::default()
    });
    assert_eq!(
        flow.events.iter().map(|e| e.kind).collect::<Vec<_>>(),
        [
            FlowKind::TimeoutPending,
            FlowKind::TimeoutStarted,
            FlowKind::TimeoutEnding,
            FlowKind::TimeoutEnded,
            FlowKind::Paused,
            FlowKind::Unpaused,
            FlowKind::VoteRequested {
                vote: Vote::Surrender,
                requester_net_guid: 6
            },
            FlowKind::VoteState {
                vote: Vote::Surrender,
                code: 3
            },
        ]
    );
}

#[test]
fn reload_exit_and_custody_are_distinct_from_initial_ownership() {
    let pawn = Agent::Sarge.character_class();
    let registry = schema(&Snapshot {
        guids: vec![
            Guid::new(11, 6, "EquippableStateMachine"),
            Guid::new(13, 6, "ReloadState"),
            Guid::new(15, 6, "IdleState"),
            Guid::new(17, 6, "InactiveState"),
            Guid::new(19, 4, "InventoryComponent"),
        ],
        groups: vec![
            Group::new(1, GUN, 14).field(11, "Owner", 1_022_089_157),
            Group::new(2, MACHINE, 3).field(2, "CurrentState", 4_056_670_932),
            Group::new(3, INVENTORY, 23).field(22, "NewCurrentEquippable", 3_387_035_138),
            Group::new(4, pawn, 15).field(14, "PlayerState", 3_964_024_390),
        ],
    });
    let actors = [
        open(2, PLAYER),
        open(4, pawn),
        open(6, GUN),
        open(
            8,
            "/Game/Weapons/WeaponPickups/EquippableGroundPickup.EquippableGroundPickup_C",
        ),
    ];
    let owner = |id| reference(field(6, GUN, 11, "Owner", 1_022_089_157), id);
    let state = |id| {
        let mut f = reference(field(6, MACHINE, 2, "CurrentState", 4_056_670_932), id);
        f.object_net_guid = Some(11);
        f
    };
    let equip = |id| {
        let mut f = reference(
            field(4, INVENTORY, 22, "NewCurrentEquippable", 3_387_035_138),
            id,
        );
        f.object_net_guid = Some(19);
        f
    };
    let fields = [
        reference(field(4, pawn, 14, "PlayerState", 3_964_024_390), 2),
        owner(4),
        equip(6),
        equip(6),
        state(13),
        state(13),
        state(15),
        state(13),
        state(17),
        equip(0),
        owner(8),
        owner(4),
    ];
    let (_, m) = read(ReplayRecords {
        actors: &actors,
        fields: &fields,
        schema: registry.packet_schema(),
        ..Default::default()
    });
    assert_eq!(
        m.weapons.iter().map(|e| e.action).collect::<Vec<_>>(),
        [
            Action::Equipped,
            Action::ReloadStarted,
            Action::ReloadCompleted,
            Action::ReloadStarted,
            Action::ReloadInterrupted,
            Action::Holstered,
            Action::Dropped,
            Action::PickedUp,
        ]
    );
    assert!(
        m.weapons
            .iter()
            .all(|e| e.player_state_net_guid == Some(2) && e.weapon_net_guid == Some(6))
    );
}

#[test]
fn posture_changes_use_the_link_at_each_field() {
    let pawn = Agent::Sarge.character_class();
    let registry = schema(&Snapshot {
        guids: vec![],
        groups: vec![
            Group::new(1, pawn, 62)
                .field(14, "PlayerState", 3_964_024_390)
                .field(34, "bCrouchHeld", 1_111_509_696),
        ],
    });
    let actors = [open(2, PLAYER), open(4, pawn), open(6, PLAYER)];
    let link = |id| reference(field(4, pawn, 14, "PlayerState", 3_964_024_390), id);
    let crouch = |n| code(field(4, pawn, 34, "bCrouchHeld", 1_111_509_696), n, 1);
    let fields = [
        crouch(0),
        crouch(1),
        link(2),
        crouch(0),
        link(6),
        crouch(1),
        link(0),
        crouch(0),
    ];
    let (_, mechanics) = read(ReplayRecords {
        actors: &actors,
        fields: &fields,
        schema: registry.packet_schema(),
        ..Default::default()
    });
    assert_eq!(
        mechanics
            .transitions
            .iter()
            .map(|t| t.player_state_net_guid)
            .collect::<Vec<_>>(),
        [None, Some(2), Some(6), None]
    );
}

#[test]
fn posture_is_per_body_and_velocity_free_samples_do_not_stop_a_run() {
    let pawn = Agent::Sarge.character_class();
    let registry = schema(&Snapshot {
        guids: vec![],
        groups: vec![
            Group::new(1, pawn, 62)
                .field(14, "PlayerState", 3_964_024_390)
                .field(30, "ReplicatedMovementMode", 2_666_583_754)
                .field(34, "bCrouchHeld", 1_111_509_696),
        ],
    });
    let actors = [open(2, PLAYER), open(4, pawn), open(6, ORB)];
    let mode = |n| {
        code(
            field(4, pawn, 30, "ReplicatedMovementMode", 2_666_583_754),
            n,
            8,
        )
    };
    let crouch = |n| code(field(4, pawn, 34, "bCrouchHeld", 1_111_509_696), n, 1);
    let fields = [
        reference(field(4, pawn, 14, "PlayerState", 3_964_024_390), 2),
        mode(1),
        crouch(1),
        crouch(1),
        mode(3),
        mode(1),
        crouch(0),
    ];
    let sample = |id, speed, kind| MovementRecord {
        character_net_guid: id,
        vel_x: speed,
        vel_y: 0.,
        vel_z: 0.,
        time_ms: 500,
        packet_id: 0,
        timestamp: 0,
        move_type: kind,
        movement_state: 0,
        pos_x: 0.,
        pos_y: 0.,
        pos_z: 0.,
        pitch: 0.,
        yaw: 0.,
    };
    let movement = [
        sample(4, 230., 1),
        sample(4, 540., 1),
        sample(4, 0., 0),
        sample(6, 220., 1),
        sample(6, 0., 1),
    ];
    let (_, m) = read(ReplayRecords {
        actors: &actors,
        fields: &fields,
        schema: registry.packet_schema(),
        movement: &movement,
        movement_count: movement.len() as u64,
        ..Default::default()
    });
    assert_eq!(
        m.transitions.iter().map(|e| e.to_state).collect::<Vec<_>>(),
        [
            Posture::Crouching,
            Posture::Airborne,
            Posture::Crouching,
            Posture::Standing,
            Posture::Walking,
            Posture::Running,
        ]
    );
    assert!(
        m.transitions
            .iter()
            .all(|t| t.character_net_guid == 4 && t.player_state_net_guid == Some(2))
    );
}

#[test]
fn movement_omission_fails_even_when_the_consumer_continues() {
    let mut builder = mechanics::Builder::default();
    let s = summary(Routes::NONE);
    builder
        .observe(&ReplayEvent::Metadata(&s.metadata))
        .unwrap();
    let batch = ReplayRecords {
        movement_count: 1,
        ..Default::default()
    };
    assert_eq!(
        builder.observe(&ReplayEvent::Records(batch)),
        Err(mechanics::Error::Movement)
    );
    assert_eq!(builder.finish(&s), Err(mechanics::Error::Movement));
}

#[test]
fn native_round_join_uses_time_even_when_events_follow_packets() {
    use vrf_testkit::{
        actor::{Actor, Spawn},
        event::EventKind,
        frame::Frame,
        replication::{guid, layout},
    };
    let (package, leaf) = STATE.rsplit_once('.').unwrap();
    let snapshot = Snapshot {
        guids: vec![
            Guid::new(3, 0, package),
            Guid::new(5, 3, format!("Default__{leaf}")),
        ],
        groups: vec![
            Group::cache(1, STATE, 36).field(9, "OrbPickedUpRPC", 1_724_495_172),
            Group::new(2, "/Game/BaseGameState.BaseGameState_C:OrbPickedUpRPC", 3)
                .field(0, "Orb Gatherer", 2_930_585_102)
                .field(1, "Collectable Orb", 2_066_098_074),
        ],
    };
    let actor = Actor::new(Build::V1311, 2, 8);
    let calls = actor.calls(36, &[(9, layout(&[(0, guid(4)), (1, guid(6))]))]);
    let frame = Frame::new(1.0)
        .schema(&snapshot)
        .bunch(actor.open(
            Some(Spawn {
                archetype: 5,
                ..Default::default()
            }),
            &calls,
        ))
        .encode();
    let mut replay = Replay::new(Build::V1311);
    replay
        .data(0, 1000, &frame)
        .event(&EventKind::RoundStarted(0).at(500))
        .event(&EventKind::RoundStarted(1).at(1200));
    let history = match_flow::read(&replay.finish()).unwrap().value;
    assert_eq!(history.orbs.len(), 1);
    let orb = history.orbs[0];
    assert_eq!((orb.round, orb.time_ms), (Some(0), 1000));
    assert_eq!(orb.collector_net_guid, Some(4));
    assert_eq!(orb.player_state_net_guid, None);
    assert_eq!(orb.orb_net_guid, Some(6));
}

#[test]
fn closing_a_proxy_earlier_in_the_same_frame_preserves_the_pickup() {
    let pawn = Agent::Sarge.character_class();
    let registry = schema(&Snapshot {
        guids: vec![],
        groups: vec![
            Group::new(1, GUN, 14).field(11, "Owner", 1_022_089_157),
            Group::new(2, pawn, 15).field(14, "PlayerState", 3_964_024_390),
        ],
    });
    let mut s = summary(Routes::NONE);
    let mut b = mechanics::Builder::default();
    b.observe(&ReplayEvent::Metadata(&s.metadata)).unwrap();
    let actors = [
        open(2, PLAYER),
        open(4, pawn),
        open(6, GUN),
        open(
            8,
            "/Game/Weapons/WeaponPickups/EquippableGroundPickup.EquippableGroundPickup_C",
        ),
    ];
    let fields = [
        reference(field(4, pawn, 14, "PlayerState", 3_964_024_390), 2),
        reference(field(6, GUN, 11, "Owner", 1_022_089_157), 8),
    ];
    let mut close = actors[3].clone();
    close.packet_id = 1;
    close.event = "close";
    let mut pickup = reference(field(6, GUN, 11, "Owner", 1_022_089_157), 4);
    pickup.packet_id = 2;
    for (actors, fields) in [
        (&actors[..], &fields[..]),
        (std::slice::from_ref(&close), &[]),
        (&[], std::slice::from_ref(&pickup)),
    ] {
        b.observe(&ReplayEvent::Records(ReplayRecords {
            actors,
            fields,
            schema: registry.packet_schema(),
            ..Default::default()
        }))
        .unwrap();
        s.actor_rows += actors.len() as u64;
        s.field_rows += fields.len() as u64;
        s.packets += 1;
    }
    let m = b.finish(&s).unwrap();
    assert_eq!(m.weapons.len(), 1);
    assert_eq!(m.weapons[0].action, Action::PickedUp);
    assert_eq!(m.weapons[0].player_state_net_guid, Some(2));
}

#[test]
fn downed_timer_resumes_without_fabricating_an_extra_transition() {
    const DOWNED: &str =
        "/Game/Characters/Components/Comp_PlayerState_DownedState.Comp_PlayerState_DownedState_C";
    let cache = format!("{DOWNED}_ClassNetCache");
    let pawn = Agent::Grenadier.character_class();
    let registry = schema(&Snapshot {
        guids: vec![Guid::new(7, 2, "Comp_PlayerState_DownedState")],
        groups: vec![
            Group::new(1, pawn, 62)
                .field(14, "PlayerState", 3_964_024_390)
                .field(30, "ReplicatedMovementMode", 2_666_583_754),
            Group::cache(2, DOWNED, 4)
                .field(3, "MulticastUnpauseDownedTimer", 2_757_841_889)
                .field(0, "MulticastEndDownedTimer", 3_522_842_909),
        ],
    });
    let actors = [open(2, PLAYER), open(4, pawn)];
    let timer = |h, name| {
        let mut row = field(2, &cache, h, name, 0);
        row.compatible_checksum = None;
        row.object_net_guid = Some(7);
        row
    };
    let fields = [
        reference(field(4, pawn, 14, "PlayerState", 3_964_024_390), 2),
        code(
            field(4, pawn, 30, "ReplicatedMovementMode", 2_666_583_754),
            1,
            8,
        ),
        timer(3, "MulticastUnpauseDownedTimer"),
        timer(3, "MulticastUnpauseDownedTimer"),
        timer(0, "MulticastEndDownedTimer"),
    ];
    let (_, m) = read(ReplayRecords {
        actors: &actors,
        fields: &fields,
        schema: registry.packet_schema(),
        ..Default::default()
    });
    assert_eq!(
        m.transitions.iter().map(|t| t.to_state).collect::<Vec<_>>(),
        [Posture::Downed, Posture::Standing]
    );
}

#[test]
fn effects_are_scoped_to_the_actor_and_the_live_asset() {
    const CLASS: &str = "/Script/ShooterGame.EffectManagerComponent";
    const PARAMS: &str = "/Script/ShooterGame.EffectManagerComponent:MulticastPlayContinuousEffect";
    const STATS: &str = "/Script/ShooterGame.PlayerMatchStatsComponent";
    let pawn = Agent::Sarge.character_class();
    let registry = schema(&Snapshot {
        guids: vec![
            Guid::new(7, 4, "EffectManager"),
            Guid::new(9, 0, "/Game/Equippables/FXC_AK_Inspect"),
            Guid::new(11, 9, "FXC_AK_Inspect_C"),
            Guid::new(13, 0, "/Game/Movement/FXC_Ascender_Attach"),
            Guid::new(15, 13, "FXC_Ascender_Attach_C"),
            Guid::new(17, 2, "PlayerMatchStatsComponent"),
        ],
        groups: vec![
            Group::new(1, pawn, 62)
                .field(14, "PlayerState", 3_964_024_390)
                .field(30, "ReplicatedMovementMode", 2_666_583_754),
            Group::cache(2, CLASS, 5).field(1, "MulticastPlayContinuousEffect", 2_600_637_629),
            Group::new(3, PARAMS, 33).field(0, "EffectContainer", 2_464_220_081),
        ],
    });
    let actors = [open(2, PLAYER), open(4, pawn), open(6, PLAYER)];
    let cue = |asset| {
        let mut row = reference(
            field(
                4,
                &format!("{CLASS}_ClassNetCache"),
                1,
                "MulticastPlayContinuousEffect.EffectContainer",
                2_464_220_081,
            ),
            asset,
        );
        row.object_net_guid = Some(7);
        row
    };
    let mut kill = field(2, STATS, 1, "KillData[0].bDidKillTriggerFinisher", 0);
    kill.compatible_checksum = None;
    kill.object_net_guid = Some(17);
    kill.value = vrf_records::FieldValue::Bool(true);
    let fields = [
        reference(field(4, pawn, 14, "PlayerState", 3_964_024_390), 2),
        code(
            field(4, pawn, 30, "ReplicatedMovementMode", 2_666_583_754),
            1,
            8,
        ),
        cue(11),
        reference(field(4, pawn, 14, "PlayerState", 3_964_024_390), 6),
        cue(11),
        cue(15),
        cue(99),
        reference(field(4, pawn, 14, "PlayerState", 3_964_024_390), 2),
        kill,
    ];
    let (_, m) = read(ReplayRecords {
        actors: &actors,
        fields: &fields,
        schema: registry.packet_schema(),
        ..Default::default()
    });
    assert_eq!(m.transitions.len(), 1);
    assert_eq!(m.transitions[0].to_state, Posture::RopeAscender);
    assert_eq!(m.transitions[0].player_state_net_guid, Some(6));
    assert_eq!(
        m.weapons
            .iter()
            .map(|e| (e.action, e.player_state_net_guid))
            .collect::<Vec<_>>(),
        [
            (Action::InspectStarted, Some(2)),
            (Action::InspectStarted, Some(6)),
            (Action::Finisher, Some(2)),
        ]
    );
}

#[test]
fn recorder_free_camera_does_not_imply_a_spectator() {
    let actors = [
        open(2, STATE),
        open(
            4,
            "/Game/Characters/_Core/BaseReplayController.BaseReplayController_C",
        ),
    ];
    let mut camera = field(4, "/Script/ShooterGame.FreeCamPlayspaceComponent", 0, "", 0);
    camera.object_net_guid = Some(7);
    let (flow, _) = read(ReplayRecords {
        actors: &actors,
        fields: &[camera],
        ..Default::default()
    });
    assert!(!flow.observer_present);
    assert_eq!(flow.mode, GameMode::Unknown);
    let observer = open(
        6,
        "/Game/GameModes/Common/BaseObserverPlayerState.BaseObserverPlayerState_C",
    );
    let (flow, _) = read(ReplayRecords {
        actors: &[actors[0].clone(), observer],
        ..Default::default()
    });
    assert!(flow.observer_present);
    assert_eq!(flow.mode, GameMode::Custom);
    assert!(flow.mode_inferred);
}
