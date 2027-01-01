#![forbid(unsafe_code)]

use std::io::Cursor;
use vrf_game::agent_mechanics::{
    AgentMechanicKind::*, read_agent_mechanics, read_agent_mechanics_reader,
};
use vrf_testkit::{
    BitBuf, BitWrite, Build, Replay,
    actor::{Actor, Spawn, SpawnVector, Target},
    event::EventKind,
    frame::Frame,
    replication::{calls, dense, guid, layout},
    schema::{Group, Guid, Snapshot},
};

const STIM: &str = "/Game/Characters/Sarge/S0/Ability_SpeedStim/GameObject_Sarge_E_SpeedStim.GameObject_Sarge_E_SpeedStim_C";
const SMOKE: &str = "/Game/Characters/Sarge/S0/Ability_MapTargetSmoke/Ability_Sarge_4_MapTargetSmoke_Production.Ability_Sarge_4_MapTargetSmoke_Production_C";
const MAP: &str = "/Script/ShooterGame.MapTargetingStateComponent";
const MARKER: &str = "/Game/Characters/Cashew/S0/Ability_E/GameObject_Cashew_E_MapMissileMarker.GameObject_Cashew_E_MapMissileMarker_C";
const CAGE: &str = "/Game/Characters/Cable/S0/Ability_X/GameObject_FishingHook_CageSphere.GameObject_FishingHook_CageSphere_C";

fn actor() -> Actor {
    Actor::new(Build::V1311, 2, 8)
}

fn replay(class: &str, groups: Vec<Group>, block: BitBuf) -> Vec<u8> {
    let (package, leaf) = class.rsplit_once('.').unwrap();
    let schema = Snapshot {
        guids: vec![
            Guid::new(3, 0, package),
            Guid::new(5, 3, format!("Default__{leaf}")),
            Guid::new(7, 0, MAP),
        ],
        groups,
    };
    let spawn = Spawn {
        archetype: 5,
        location: Some(SpawnVector::Exact([3., 4., 5.])),
        ..Spawn::default()
    };
    let frames = Frame::new(1.25)
        .schema(&schema)
        .bunch(actor().open(Some(spawn), &block))
        .encode();
    let mut file = Replay::new(Build::V1311);
    file.data(1250, 1250, &frames)
        .event(&EventKind::RoundStarted(0).at(1000));
    file.finish()
}

fn point(x: f64) -> BitBuf {
    let mut bits = BitBuf::new();
    bits.f64(x).f64(-2.5).f64(42.);
    bits
}

#[test]
fn empty_and_invalid_inputs() {
    let bytes = Replay::new(Build::V1311).finish();
    let empty = read_agent_mechanics(&bytes).unwrap();
    assert_eq!(
        empty.to_json(),
        "{\"by_agent\":{},\"by_kind\":{},\"events\":[]}\n"
    );
    assert!(read_agent_mechanics(&[]).is_err());
    assert!(read_agent_mechanics_reader(Cursor::new(&bytes[..4])).is_err());
}

#[test]
fn standalone_and_timeline_readers_reject_non_finite_packetless_frames() {
    use vrf_engine::ReadError;
    use vrf_game::{
        agent_mechanics::Error,
        timeline::{self, EventMask},
    };

    let input = |clock| {
        let mut replay = Replay::stored(Build::V1311);
        replay.data(0, 0, &Frame::new(clock).encode());
        replay.finish()
    };
    assert!(read_agent_mechanics(&input(0.)).unwrap().events.is_empty());
    for clock in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        let bytes = input(clock);
        assert!(matches!(
            read_agent_mechanics(&bytes),
            Err(ReadError::Consumer(Error::Clock))
        ));
        assert!(matches!(
            read_agent_mechanics_reader(Cursor::new(&bytes)),
            Err(ReadError::Consumer(Error::Clock))
        ));
        assert!(matches!(
            timeline::read_timeline(&bytes, EventMask::AGENT_MECHANICS),
            Err(ReadError::Consumer(timeline::Error::Clock))
        ));
        #[cfg(not(target_arch = "wasm32"))]
        {
            let dir = vrf_testkit::TestDir::temp();
            let path = dir.join("clock");
            std::fs::write(&path, &bytes).unwrap();
            assert!(matches!(
                vrf_game::agent_mechanics::read_agent_mechanics_path(path),
                Err(ReadError::Consumer(Error::Clock))
            ));
        }
    }
}

#[test]
fn repeated_calls_round_and_readers() {
    let groups = vec![Group::cache(1, STIM, 1).field(0, "OnActivateDropPod", 1_483_478_136)];
    let bytes = replay(STIM, groups, actor().calls(1, &[(0, vec![]), (0, vec![])]));
    let report = read_agent_mechanics(&bytes).unwrap();
    assert_eq!(
        report,
        read_agent_mechanics_reader(Cursor::new(&bytes)).unwrap()
    );
    assert_eq!(report.events.len(), 2);
    assert_eq!(report.by_agent["Sarge"], 2);
    assert_eq!(report.by_kind[&StimDropPod], 2);
    for event in &report.events {
        assert_eq!(event.round_number, Some(0));
        assert_eq!(event.time_ms, 1250);
        assert_eq!(event.actor_net_guid, 8);
        assert_eq!(event.source_class, STIM);
        assert_eq!(event.detail_label, "OnActivateDropPod");
        assert_eq!(
            (event.owner_player, event.target_player, event.location),
            (None, None, None)
        );
    }
    assert!(report.to_json().contains("\"kind\":\"StimDropPod\""));
}

#[test]
fn rejects_unmeasured_calls_and_lookalikes() {
    for (class, checksum, body) in [
        (STIM, 1, vec![]),
        (STIM, 1_483_478_136, vec![true]),
        (
            "/Game/Characters/Sarge/Other.Other_C",
            1_483_478_136,
            vec![],
        ),
    ] {
        let groups = vec![Group::cache(1, class, 1).field(0, "OnActivateDropPod", checksum)];
        let bytes = replay(class, groups, actor().calls(1, &[(0, body)]));
        assert!(read_agent_mechanics(&bytes).unwrap().events.is_empty());
    }
}

#[test]
fn tablet_retains_every_point_and_requires_a_tablet_actor() {
    let single = "MulticastRespondToValidSingleMapClick";
    let multi = "MulticastRespondToValidMapClick";
    let groups = vec![
        Group::cache(1, MAP, 12)
            .field(3, multi, 963_423_239)
            .field(4, single, 3_690_958_569),
        Group::new(2, format!("{MAP}:{single}"), 2).field(0, "ClickedLocation", 975_869_058),
        Group::new(3, format!("{MAP}:{multi}"), 4)
            .field(0, "WorldLocation", 2_052_180_909)
            .field(1, "WorldLocation", 3_965_480_401),
    ];
    let points = dense(&[vec![(1, point(2.))], vec![(1, point(3.))]]);
    let commands = calls(
        12,
        &[(4, layout(&[(0, point(1.))])), (3, layout(&[(0, points)]))],
    );
    let block = actor().block(
        Target::Subobject {
            id: 12,
            class: 7,
            outer: None,
        },
        false,
        &commands,
    );
    let other = replay(STIM, groups.clone(), block.clone());
    assert!(read_agent_mechanics(&other).unwrap().events.is_empty());
    let report = read_agent_mechanics(&replay(SMOKE, groups, block)).unwrap();
    assert_eq!(report.events.len(), 3);
    for (index, event) in report.events.iter().enumerate() {
        assert_eq!(event.kind, MapTargeting);
        assert_eq!(event.location, Some([(index + 1) as f64, -2.5, 42.]));
        assert_eq!(event.detail_label, if index == 0 { single } else { multi });
    }
}

#[test]
fn marker_opening_and_warning_are_distinct() {
    let name = "Trigger Zone Warning";
    let groups = vec![
        Group::cache(1, MARKER, 1).field(0, name, 873_394_645),
        Group::new(2, format!("{MARKER}:{name}"), 2).field(0, "DistanceRemaining", 2_765_052_769),
    ];
    let mut distance = BitBuf::new();
    distance.f64(12.);
    let bytes = replay(
        MARKER,
        groups,
        actor().calls(1, &[(0, layout(&[(0, distance)]))]),
    );
    let report = read_agent_mechanics(&bytes).unwrap();
    assert_eq!(report.by_agent["Cashew"], 2);
    assert_eq!(report.events[0].kind, ZoneWarning);
    assert_eq!(report.events[0].location, None);
    assert_eq!(report.events[1].kind, MapTargeting);
    assert_eq!(report.events[1].location, Some([3., 4., 5.]));
}

#[test]
fn unbound_caged_character_is_not_a_player_state() {
    let groups = vec![
        Group::cache(1, CAGE, 3).field(2, "StartRescueMission", 938_229_146),
        Group::new(2, format!("{CAGE}:StartRescueMission"), 2).field(
            0,
            "CagedPlayer",
            1_129_879_613,
        ),
    ];
    let bytes = replay(
        CAGE,
        groups,
        actor().calls(3, &[(2, layout(&[(0, guid(18))]))]),
    );
    let report = read_agent_mechanics(&bytes).unwrap();
    assert_eq!(report.events.len(), 1);
    assert_eq!(report.events[0].kind, CocoonRescue);
    assert_eq!(report.events[0].target_player, None);
}

#[test]
fn exact_state_siblings_only() {
    let escape =
        "/Game/Characters/Vampire/S0/Ability_E/Ability_Vampire_E_Escape.Ability_Vampire_E_Escape_C";
    let machine = "/Script/ShooterGame.EquippableStateMachineComponent";
    let (package, leaf) = escape.rsplit_once('.').unwrap();
    for (parent, name, expected) in [
        (8, "InvulnOnlyBuff", 1),
        (10, "InvulnOnlyBuff", 0),
        (8, "UnknownState", 0),
    ] {
        let schema = Snapshot {
            guids: vec![
                Guid::new(3, 0, package),
                Guid::new(5, 3, format!("Default__{leaf}")),
                Guid::new(7, 0, machine),
                Guid::new(12, 8, "EquippableStateMachine"),
                Guid::new(14, parent, name),
            ],
            groups: vec![Group::new(1, machine, 5).field(2, "CurrentState", 4_056_670_932)],
        };
        let block = actor().block(
            Target::Subobject {
                id: 12,
                class: 7,
                outer: None,
            },
            true,
            &layout(&[(2, guid(14))]),
        );
        let spawn = Spawn {
            archetype: 5,
            ..Spawn::default()
        };
        let frame = Frame::new(1.)
            .schema(&schema)
            .bunch(actor().open(Some(spawn), &block))
            .encode();
        let mut file = Replay::new(Build::V1311);
        file.data(1000, 1000, &frame);
        let report = read_agent_mechanics(&file.finish()).unwrap();
        assert_eq!(report.events.len(), expected);
        if expected == 1 {
            assert_eq!(report.events[0].kind, DismissOrDevour);
            assert_eq!(report.events[0].round_number, None);
        }
        assert!(!report.to_json().contains("UnknownState"));
    }
}

#[test]
fn rescue_requires_reciprocal_target_at_the_call() {
    let player = "/Game/GameModes/Bomb/BombPlayerState.BombPlayerState_C";
    let pawn = "/Game/Characters/Wushu/Wushu_PC.Wushu_PC_C";
    let mut schema = Snapshot {
        guids: Vec::new(),
        groups: vec![
            Group::new(1, player, 200).field(198, "SpawnedCharacter", 1_413_303_948),
            Group::new(2, pawn, 61).field(14, "PlayerState", 3_964_024_390),
            Group::cache(3, CAGE, 3).field(2, "StartRescueMission", 938_229_146),
            Group::new(4, format!("{CAGE}:StartRescueMission"), 2).field(
                0,
                "CagedPlayer",
                1_129_879_613,
            ),
        ],
    };
    for (id, path) in [(3, player), (7, pawn), (11, CAGE)] {
        let (package, leaf) = path.rsplit_once('.').unwrap();
        schema.guids.extend([
            Guid::new(id, 0, package),
            Guid::new(id + 2, id, format!("Default__{leaf}")),
        ]);
    }
    let spawn = |archetype| {
        Some(Spawn {
            archetype,
            ..Spawn::default()
        })
    };
    let state = Actor::new(Build::V1311, 3, 16);
    let character = Actor::new(Build::V1311, 4, 18);
    let mission = actor().calls(3, &[(2, layout(&[(0, guid(18))]))]);
    let frames = Frame::new(1.)
        .schema(&schema)
        .bunch(state.open(spawn(5), &state.properties(&[(198, guid(18))])))
        .bunch(actor().open(spawn(13), &mission))
        .bunch(character.open(spawn(9), &character.properties(&[(14, guid(16))])))
        .bunch(actor().update(mission.clone()))
        .bunch(state.update(state.properties(&[(198, guid(0))])))
        .bunch(actor().update(mission))
        .encode();
    let mut file = Replay::new(Build::V1311);
    file.data(1000, 1000, &frames);
    let report = read_agent_mechanics(&file.finish()).unwrap();
    let targets: Vec<_> = report
        .events
        .iter()
        .map(|event| event.target_player)
        .collect();
    assert_eq!(targets, [None, Some(16), None]);
}

#[test]
fn shared_wall_method_is_disambiguated_by_the_actor_and_layout() {
    let harbor = "/Game/Characters/Mage/S0/Ability_Q/GameObject_Mage_Q_WallManager.GameObject_Mage_Q_WallManager_C";
    let viper = "/Game/Characters/Pandemic/S0/Ability_E/GameObject_Pandemic_E_SmokeScreenManager.GameObject_Pandemic_E_SmokeScreenManager_C";
    for (class, slots, code) in [(harbor, 2, "Mage"), (viper, 3, "Pandemic")] {
        let groups =
            vec![Group::cache(1, class, slots).field(0, "BeginBuildingWall", 3_345_657_838)];
        let bytes = replay(class, groups, actor().calls(slots, &[(0, vec![])]));
        let report = read_agent_mechanics(&bytes).unwrap();
        assert_eq!(report.events.len(), 1);
        assert_eq!(report.events[0].agent_code, code);
        assert_eq!(report.events[0].kind, OtherSignature);
    }
}

#[test]
fn orbital_height_does_not_create_a_world_position() {
    let orbital = "/Game/Characters/Sarge/S0/Ability_OrbitalStrike/GameObject_Sarge_X_OrbitalStrike_Production.GameObject_Sarge_X_OrbitalStrike_Production_C";
    let groups = vec![
        Group::cache(1, orbital, 4).field(3, "UpdatePosition", 3_326_032_723),
        Group::new(2, format!("{orbital}:UpdatePosition"), 2).field(0, "NewZLocation", 723_755_191),
    ];
    let mut z = BitBuf::new();
    z.f64(42.);
    let bytes = replay(orbital, groups, actor().calls(4, &[(3, layout(&[(0, z)]))]));
    let report = read_agent_mechanics(&bytes).unwrap();
    assert_eq!(report.events.len(), 1);
    assert_eq!(report.events[0].kind, OrbitalStrikeUpdate);
    assert_eq!(report.events[0].location, None);
}

#[test]
fn ordinary_playspace_entries_are_not_duels() {
    let arena = "/Game/Characters/Sequoia/S0/Ability_X/Actor_Sequoia_X_StandardArena.Actor_Sequoia_X_StandardArena_C";
    let state = "/Game/GameModes/Bomb/BombGameState.BombGameState_C";
    let parameter = "/Script/ShooterGame.ShooterGameState:MulticastEnterPlayspace";
    let mut schema = Snapshot {
        guids: Vec::new(),
        groups: vec![
            Group::new(1, arena, 16).field(14, "AssignedPlayspace", 2_379_229_353),
            Group::cache(2, state, 36).field(15, "MulticastEnterPlayspace", 1_512_221_111),
            Group::new(3, parameter, 5)
                .field(0, "PlayspaceComponent", 1_862_267_368)
                .field(1, "NewPlayspace", 2_470_654_279)
                .field(2, "bLeaveCurrentPlayspaces", 732_368_061)
                .field(3, "bExecuteOnOwner", 2_697_859_425),
        ],
    };
    for (id, path) in [(3, arena), (7, state)] {
        let (package, leaf) = path.rsplit_once('.').unwrap();
        schema.guids.extend([
            Guid::new(id, 0, package),
            Guid::new(id + 2, id, format!("Default__{leaf}")),
        ]);
    }
    let spawn = |archetype| {
        Some(Spawn {
            archetype,
            ..Spawn::default()
        })
    };
    let game = Actor::new(Build::V1311, 3, 16);
    let enter = |space| {
        game.calls(
            36,
            &[(
                15,
                layout(&[
                    (0, guid(22)),
                    (1, guid(space)),
                    (2, vec![true]),
                    (3, vec![true]),
                ]),
            )],
        )
    };
    let frames = Frame::new(1.)
        .schema(&schema)
        .bunch(game.open(spawn(9), &enter(20)))
        .bunch(actor().open(spawn(5), &actor().properties(&[(14, guid(20))])))
        .bunch(game.update(enter(30)))
        .bunch(game.update(enter(20)))
        .bunch(actor().update(actor().properties(&[(14, guid(0))])))
        .bunch(game.update(enter(20)))
        .encode();
    let mut file = Replay::new(Build::V1311);
    file.data(1000, 1000, &frames);
    let report = read_agent_mechanics(&file.finish()).unwrap();
    let entries: Vec<_> = report
        .events
        .iter()
        .filter(|e| e.detail_label == "MulticastEnterPlayspace")
        .collect();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].kind, DuelArena);
    assert_eq!(entries[0].agent_code, "Sequoia");
}
