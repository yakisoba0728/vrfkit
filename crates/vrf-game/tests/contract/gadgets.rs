#![forbid(unsafe_code)]

use super::support::*;
use std::io::Cursor;
use vrf_engine::{ReplayEvent, ReplayReader, ReplayRecords};
use vrf_game::{
    classes::{CLASSES, Category},
    gadgets::{
        Builder, Error, GadgetEventKind as Event, GadgetKind as Kind, GadgetTermination as End,
        read_gadgets, read_gadgets_reader,
    },
};
use vrf_records::{ActorRecord, FieldRecord, Registry};
use vrf_testkit::{
    Build, Replay,
    actor::{Actor, Spawn, SpawnVector},
    event::EventKind,
    frame::Frame,
    replication::{guid, layout},
    schema::{Group, Guid, Snapshot},
};

const TURRET: &str =
    "/Game/Characters/Killjoy/S0/Ability_E/Pawn_Killjoy_E_Turret.Pawn_Killjoy_E_Turret_C";
const DRONE: &str =
    "/Game/Characters/Hunter/S0/Ability_E/Drone/Pawn_Hunter_E_Drone.Pawn_Hunter_E_Drone_C";
const CAMERA: &str = "/Game/Characters/Gumshoe/S0/Ability_E/Pawn_Gumshoe_E_PossessableCamera.Pawn_Gumshoe_E_PossessableCamera_C";
const CONTROL: &str =
    "/Game/Characters/Gumshoe/S0/Ability_E/Ability_Gumshoe_E_Camera.Ability_Gumshoe_E_Camera_C";
const SENSOR: &str = "/Game/Characters/Cable/S0/Ability_Q/GameObject_StealthingTrap_SoundSensor.GameObject_StealthingTrap_SoundSensor_C";

fn archetype(id: u32, path: &str) -> [Guid; 2] {
    let (package, name) = path.rsplit_once('.').unwrap();
    [
        Guid::new(id, 0, package),
        Guid::new(id + 2, id, format!("Default__{name}")),
    ]
}

fn spawn(id: u32) -> Option<Spawn> {
    Some(Spawn {
        archetype: id,
        location: Some(SpawnVector::Tenths([250, -105, 8])),
        ..Default::default()
    })
}

#[test]
fn exact_catalog_and_exclusions() {
    use Category::*;
    for c in CLASSES {
        let kind = Kind::from_class_path(c.path);
        match c.category {
            Deployable | ControlledPawn | Trap | Summon | TeleportAnchor => {
                assert!(kind.is_some(), "{}", c.path)
            }
            Ability | AbilityWeapon | Objective | Smoke | Proxy | Manager => {
                assert_eq!(kind, None, "{}", c.path)
            }
            _ => {}
        }
    }
    assert_eq!(Kind::from_class_path(TURRET), Some(Kind::Turret));
    assert_eq!(
        Kind::from_class_path(&TURRET.replace("/Game/", "/Other/")),
        None
    );
    assert_eq!(
        Kind::from_class_path(&format!("{CAMERA}_ClassNetCache")),
        None
    );
    assert_eq!(Kind::from_class_path(CONTROL), None);
    assert_eq!(
        Kind::from_class_path(&CAMERA.replace("_E", "_Q")),
        Some(Kind::Camera)
    );
    assert_eq!(Kind::from_class_path(SENSOR), Some(Kind::Sensor));
    assert_eq!(
        Kind::from_class_path(
            "/Game/Characters/Grenadier/S0/Ability_E/Gameobject_Grenadier_E_SuppressionPulse.Gameobject_Grenadier_E_SuppressionPulse_C"
        ),
        Some(Kind::Other)
    );
    assert_eq!(
        Kind::from_class_path(
            "/Game/Characters/Grenadier/S0/Ability_E/Projectile_Grenadier_E_SuppressionBlade.Projectile_Grenadier_E_SuppressionBlade_C"
        ),
        None
    );
}

#[test]
fn native_spawns_across_builds_default_routes_unchanged() {
    for &build in Build::ALL {
        let actor = Actor::new(build, 2, 8);
        let schema = Snapshot {
            guids: archetype(3, TURRET).into(),
            groups: vec![],
        };
        let mut data = Frame::new(1.)
            .schema(&schema)
            .bunch(actor.open(spawn(5), &[]))
            .encode();
        data.extend(Frame::new(1.5).bunch(actor.destroy()).encode());
        let mut file = Replay::new(build);
        file.data(0, 1500, &data);
        let bytes = file.finish();
        let h = read_gadgets(&bytes).unwrap();
        assert_eq!(h, read_gadgets_reader(Cursor::new(&bytes)).unwrap());
        let [row] = h.gadgets.as_slice() else {
            panic!("missing turret on {build:?}")
        };
        assert_eq!(row.actor_net_guid, 8);
        assert_eq!(row.kind, Kind::Turret);
        assert_eq!(row.spawn_location, Some([25., -10.5, 0.8_f32.into()]));
        assert_eq!(row.spawn_location, row.last_location);
        assert_eq!(
            row.archetype_path.as_deref(),
            Some("Default__Pawn_Killjoy_E_Turret_C")
        );
        assert_eq!(row.termination, End::Unknown);
        assert_eq!(row.duration_ms, Some(500));
        assert_eq!(row.events.last().unwrap().kind, Event::Despawned);
        assert_eq!(h.by_kind[&Kind::Turret], 1);
        assert_eq!(h.by_termination[&End::Unknown], 1);
        let game = vrf_game::read(&bytes).unwrap();
        assert!(
            !game
                .value
                .to_json(&game.summary)
                .unwrap()
                .contains("gadgets")
        );
    }
}

#[test]
fn sensor_call_requires_the_measured_declaration() {
    let build = Build::V1311;
    let sensor = Actor::new(build, 2, 8);
    for (crc, expected) in [(3_247_878_922, End::Triggered), (1, End::Unknown)] {
        let schema = Snapshot {
            guids: archetype(3, SENSOR).into(),
            groups: vec![
                Group::cache(1, SENSOR, 3)
                    .field(0, "ReplDetectedValidTarget", crc)
                    .field(2, "MulticastDeployed", 694_379_094),
            ],
        };
        let mut data = Frame::new(1.)
            .schema(&schema)
            .bunch(sensor.open(spawn(5), &sensor.calls(3, &[(2, vec![])])))
            .encode();
        data.extend(
            Frame::new(2.)
                .bunch(sensor.update(sensor.calls(3, &[(0, vec![])])))
                .encode(),
        );
        let mut file = Replay::new(build);
        file.data(0, 2000, &data);
        let h = read_gadgets(&file.finish()).unwrap();
        let row = &h.gadgets[0];
        assert_eq!(row.events[1].kind, Event::Deployed);
        assert_eq!(row.termination, expected);
        assert_eq!(row.end_ms, (crc != 1).then_some(2000));
    }
}

#[test]
fn recovery_routes_only_to_the_named_camera() {
    const DART: &str = "/Game/Characters/Gumshoe/S0/Ability_E/GameObject_RemovableObject_GumshoeTrackingDart.GameObject_RemovableObject_GumshoeTrackingDart_C";
    let build = Build::V1311;
    let ability = Actor::new(build, 2, 8);
    let first = Actor::new(build, 3, 10);
    let second = Actor::new(build, 4, 12);
    let dart = Actor::new(build, 5, 14);
    let schema = Snapshot {
        guids: archetype(3, CONTROL)
            .into_iter()
            .chain(archetype(7, CAMERA))
            .chain(archetype(11, DART))
            .collect(),
        groups: vec![
            Group::cache(1, CONTROL, 8).field(3, "RecoverCamera", 1_292_975_659),
            Group::new(2, format!("{CONTROL}:RecoverCamera"), 3)
                .field(0, "Using shooter Characer", 3_596_137_539)
                .field(1, "InCamera", 278_736_271),
        ],
    };
    let mut data = Frame::new(1.)
        .schema(&schema)
        .bunch(ability.open(spawn(5), &[]))
        .bunch(first.open(spawn(9), &[]))
        .bunch(second.open(spawn(9), &[]))
        .bunch(dart.open(spawn(13), &[]))
        .encode();
    let wrong = layout(&[(0, guid(16)), (1, guid(14))]);
    let call = layout(&[(0, guid(16)), (1, guid(12))]);
    data.extend(
        Frame::new(2.)
            .bunch(ability.update(ability.calls(8, &[(3, wrong), (3, call)])))
            .encode(),
    );
    let mut file = Replay::new(build);
    file.data(0, 2000, &data);
    let h = read_gadgets(&file.finish()).unwrap();
    assert_eq!(h.gadgets.len(), 3);
    assert_eq!(h.gadgets[0].end_ms, None);
    assert_eq!(h.gadgets[1].termination, End::Recalled);
    assert_eq!(h.gadgets[1].duration_ms, Some(1000));
    assert_eq!(h.gadgets[2].kind, Kind::ReconDart);
    assert_eq!(h.gadgets[2].end_ms, None);
}

fn packet(
    b: &mut Builder,
    s: &mut vrf_engine::ReplaySummary,
    registry: &Registry,
    a: &[ActorRecord],
    fields: &[FieldRecord],
) {
    b.observe(&ReplayEvent::Records(ReplayRecords {
        actors: a,
        fields,
        schema: registry.packet_schema(),
        wire_routes: b.requirements().routes(),
        wire_values: Some(&[]),
        ..Default::default()
    }))
    .unwrap();
    count(s, fields, a, &[]);
    if let Some(id) = a
        .first()
        .map(|v| v.packet_id)
        .or_else(|| fields.first().map(|v| v.packet_id))
    {
        s.packets = s.packets.max(id + 1);
    }
}

#[test]
fn reciprocal_player_evidence_and_post_round_end_are_redacted() {
    let body = "/Game/Characters/Hunter/Hunter_PC.Hunter_PC_C";
    let registry = schema(&Snapshot {
        guids: vec![],
        groups: vec![
            Group::new(1, body, 16).field(14, "PlayerState", 3_964_024_390),
            Group::new(2, DRONE, 16).field(13, "Instigator", 220_456_479),
            Group::new(3, PLAYER, 200).field(198, "SpawnedCharacter", 1_413_303_948),
        ],
    });
    let mut file = Replay::new(Build::V1311);
    file.event(&EventKind::RoundStarted(0).at(100));
    let mut b = Builder::default();
    let mut s = ReplayReader::new(b.requirements())
        .read(&file.finish(), &mut b)
        .unwrap();
    packet(&mut b, &mut s, &registry, &[], &phase(3, 100));
    let fields = [
        subject(12, 'b'),
        spawned(12, 4),
        reference(field(4, body, 14, "PlayerState", 3_964_024_390), 12),
        reference(field(8, DRONE, 13, "Instigator", 220_456_479), 4),
    ]
    .map(|v| at(v, 500));
    let mut a = [
        boundary(4, body, "open", 500),
        boundary(8, DRONE, "open", 500),
        boundary(12, PLAYER, "open", 500),
    ];
    a[1].archetype_path = Some("untrusted".into());
    packet(&mut b, &mut s, &registry, &a, &fields);
    packet(&mut b, &mut s, &registry, &[], &phase(5, 900));
    let report = b.finish(&s).unwrap();
    let row = &report.gadgets[0];
    assert_eq!(row.round_number, Some(0));
    assert_eq!(row.termination, End::RoundEnded);
    assert_eq!(row.owner_player.as_deref(), Some("12"));
    assert_eq!(row.duration_ms, Some(400));
    let json = report.to_json();
    assert!(json.is_ascii() && json.ends_with('\n'));
    assert!(!json.contains("untrusted") && !json.contains("bbbb"));
}

#[test]
fn dormant_wake_keeps_one_lifetime_and_conflicting_reuse_is_rejected() {
    let mut b = Builder::default();
    let mut s = summary(b.requirements().routes());
    b.observe(&ReplayEvent::Metadata(&s.metadata)).unwrap();
    let registry = Registry::new();
    packet(
        &mut b,
        &mut s,
        &registry,
        &[open(4, DRONE), open(6, CAMERA)],
        &[],
    );
    packet(
        &mut b,
        &mut s,
        &registry,
        &[
            boundary(4, DRONE, "dormant", 600),
            boundary(6, CAMERA, "close", 600),
        ],
        &[],
    );
    let mut wake = boundary(4, DRONE, "open", 700);
    wake.channel_index = 9;
    packet(
        &mut b,
        &mut s,
        &registry,
        &[wake, boundary(6, TURRET, "open", 700)],
        &[],
    );
    let h = b.finish(&s).unwrap();
    assert_eq!(h.gadgets.len(), 1);
    assert_eq!(h.gadgets[0].spawn_ms, 500);
    assert_eq!(h.gadgets[0].duration_ms, None);
}

#[test]
fn missing_routes_refuse_incomplete_histories() {
    let mut b = Builder::default();
    let s = summary(b.requirements().routes());
    b.observe(&ReplayEvent::Metadata(&s.metadata)).unwrap();
    assert_eq!(
        b.observe(&ReplayEvent::Records(ReplayRecords::default())),
        Err(Error::Incomplete)
    );
    assert_eq!(b.finish(&s), Err(Error::Incomplete));
    assert!(read_gadgets(&[]).is_err());
}

#[test]
fn cancelled_reclaim_does_not_recall_a_turret() {
    const MACHINE: &str = "/Script/ShooterGame.EquippableStateMachineComponent";
    const ABILITY: &str =
        "/Game/Characters/Killjoy/S0/Ability_E/Ability_Killjoy_E_Turret.Ability_Killjoy_E_Turret_C";
    for (machine, deployment, crc) in [
        ("ReclaimStateMachine", "Turret", 3_052_165_368),
        ("EquippableStateMachine", "DeployedActor", 2_740_089_937),
    ] {
        let registry = schema(&Snapshot {
            guids: vec![
                Guid::new(18, 12, machine),
                Guid::new(20, 12, "Reclaim_ChannelReclaimState"),
                Guid::new(22, 12, "Reclaim_WaitForReclaimStartState"),
                Guid::new(24, 12, "Reclaim_Equip"),
            ],
            groups: vec![
                Group::new(1, ABILITY, 64).field(60, deployment, crc),
                Group::new(2, MACHINE, 5).field(2, "CurrentState", 4_056_670_932),
            ],
        });
        for cancelled in [false, true] {
            let mut b = Builder::default();
            let mut s = summary(b.requirements().routes());
            b.observe(&ReplayEvent::Metadata(&s.metadata)).unwrap();
            let spawn = reference(field(12, ABILITY, 60, deployment, crc), 8);
            packet(
                &mut b,
                &mut s,
                &registry,
                &[open(12, ABILITY), open(8, TURRET)],
                &[spawn],
            );
            for (time, state) in [(600, 20), (650, 22), (700, 24)] {
                if state == 22 && !cancelled {
                    continue;
                }
                let mut row = field(12, MACHINE, 2, "CurrentState", 4_056_670_932);
                row.object_net_guid = Some(18);
                packet(
                    &mut b,
                    &mut s,
                    &registry,
                    &[],
                    &[at(reference(row, state), time)],
                );
            }
            let h = b.finish(&s).unwrap();
            let g = &h.gadgets[0];
            assert_eq!(g.events[1].kind, Event::Deployed);
            assert_eq!(
                g.termination,
                if cancelled {
                    End::Unknown
                } else {
                    End::Recalled
                }
            );
            assert_eq!(g.duration_ms, (!cancelled).then_some(200));
        }
    }
}

#[test]
fn releasing_camera_control_is_not_destruction() {
    use vrf_records::FieldValue;
    let registry = schema(&Snapshot {
        guids: vec![
            Guid::new(18, 8, "HealthDamageSection"),
            Guid::new(20, 8, "ShieldDamageSection"),
        ],
        groups: vec![
            Group::new(1, CAMERA, 65).field(61, "Possessed", 2_181_339_745),
            Group::new(2, "/Script/ShooterGame.ChildDamageSectionComponent", 4).field(
                2,
                "bAlive",
                622_178_691,
            ),
        ],
    });
    let mut b = Builder::default();
    let mut s = summary(b.requirements().routes());
    b.observe(&ReplayEvent::Metadata(&s.metadata)).unwrap();
    packet(&mut b, &mut s, &registry, &[open(8, CAMERA)], &[]);
    for (t, object, value) in [
        (600, None, true),
        (700, None, false),
        (800, Some(20), false),
        (900, Some(18), false),
    ] {
        let mut row = if object.is_some() {
            field(
                8,
                "/Script/ShooterGame.ChildDamageSectionComponent",
                2,
                "bAlive",
                622_178_691,
            )
        } else {
            field(8, CAMERA, 61, "Possessed", 2_181_339_745)
        };
        row.object_net_guid = object;
        row.bit_count = 1;
        row.raw_bits = Some(vec![u8::from(value)].into());
        row.value = FieldValue::Bool(value);
        packet(&mut b, &mut s, &registry, &[], &[at(row, t)]);
    }
    let report = b.finish(&s).unwrap();
    let row = &report.gadgets[0];
    assert_eq!(row.termination, End::Destroyed);
    assert_eq!(row.end_ms, Some(900));
    assert_eq!(
        row.events.iter().map(|e| e.kind).collect::<Vec<_>>(),
        [Event::Spawned, Event::Unpossessed, Event::Destroyed]
    );
    assert_eq!(row.destroyed_by_player, None);
}

#[test]
fn movement_requires_live_actors_finite_coordinates_and_complete_rows() {
    use vrf_records::MovementRecord;
    let mut b = Builder::default();
    let mut s = summary(b.requirements().routes());
    b.observe(&ReplayEvent::Metadata(&s.metadata)).unwrap();
    let registry = Registry::new();
    packet(&mut b, &mut s, &registry, &[open(8, DRONE)], &[]);
    for (time_ms, x) in [(510, 10.), (520, f32::NAN), (600, 20.), (700, 30.)] {
        if time_ms == 600 {
            packet(
                &mut b,
                &mut s,
                &registry,
                &[boundary(8, DRONE, "close", 550)],
                &[],
            );
        }
        let movement = MovementRecord {
            time_ms,
            packet_id: time_ms,
            character_net_guid: 8,
            pos_x: x,
            pos_y: 2.,
            pos_z: 3.,
            yaw: 0.,
            pitch: 0.,
            vel_x: 0.,
            vel_y: 0.,
            vel_z: 0.,
            timestamp: 0,
            movement_state: 0,
            move_type: 0,
        };
        b.observe(&ReplayEvent::Records(ReplayRecords {
            movement: &[movement],
            movement_count: 1,
            wire_routes: b.requirements().routes(),
            wire_values: Some(&[]),
            ..Default::default()
        }))
        .unwrap();
        s.packets = time_ms + 1;
        s.movement_rows += 1;
    }
    let report = b.finish(&s).unwrap();
    let g = &report.gadgets[0];
    assert_eq!(g.spawn_location, None);
    assert_eq!(g.last_location, Some([10., 2., 3.]));
    assert_eq!(g.end_ms, Some(550));

    let mut b = Builder::default();
    b.observe(&ReplayEvent::Metadata(&s.metadata)).unwrap();
    let dropped = ReplayRecords {
        movement_count: 1,
        wire_routes: b.requirements().routes(),
        wire_values: Some(&[]),
        ..Default::default()
    };
    assert_eq!(
        b.observe(&ReplayEvent::Records(dropped)),
        Err(Error::Incomplete)
    );
}

#[test]
fn trap_transition_checks_the_component_and_keeps_interrupted_activation() {
    use vrf_records::UNRESOLVED_CLASS_NET_CACHE_PAYLOAD_FIELD_NAME as RAW;
    use vrf_testkit::{
        BitWrite,
        replication::{calls, uint},
    };

    const COMPONENT: &str = "/Script/ShooterGame.TrapComponent";
    const ROSE: &str = "/Game/Characters/Nox/S0/Ability_E/GameObject_Nox_StealthingTrap_Flash_2.GameObject_Nox_StealthingTrap_Flash_2_C";
    for (outer, expected) in [(8, End::Destroyed), (10, End::Unknown)] {
        let registry = schema(&Snapshot {
            guids: vec![Guid::new(16, outer, "Trap Component")],
            groups: vec![
                Group::cache(1, COMPONENT, 1).field(0, "MulticastTransitionToState", 1_108_685_700),
                Group::new(2, format!("{COMPONENT}:MulticastTransitionToState"), 2).field(
                    0,
                    "NewState",
                    1_194_457_553,
                ),
                Group::new(3, COMPONENT, 4).field(2, "AuthCurrentState", 419_838_340),
            ],
        });
        let mut b = Builder::default();
        let mut s = summary(b.requirements().routes());
        b.observe(&ReplayEvent::Metadata(&s.metadata)).unwrap();
        packet(&mut b, &mut s, &registry, &[open(8, ROSE)], &[]);
        for (time, state) in [(600, 5), (800, 6)] {
            let mut f = at(field(8, "Trap Component", u32::MAX, RAW, 0), time);
            let (raw, bits) = calls(1, &[(0, layout(&[(0, uint(state, 3))]))]).finish();
            f.object_net_guid = Some(16);
            f.compatible_checksum = None;
            f.raw_bits = Some(raw.into());
            f.bit_count = bits;
            packet(&mut b, &mut s, &registry, &[], &[f]);
        }
        let h = b.finish(&s).unwrap();
        let g = &h.gadgets[0];
        assert_eq!(g.termination, expected);
        if outer == 8 {
            assert_eq!(g.end_ms, Some(800));
            assert_eq!(g.events[1].kind, Event::Triggered);
            assert_eq!(g.events[2].kind, Event::Destroyed);
        } else {
            assert_eq!(g.events.len(), 1);
        }
    }
}

#[test]
fn fired_dart_only_triggers_its_live_parent_trap() {
    const TRAP: &str = "/Game/Characters/Deadeye/S0/Ability_4/GameObject_Deadeye_E_Trap.GameObject_Deadeye_E_Trap_C";
    const DART: &str = "/Game/Characters/Deadeye/S0/Ability_4/Projectile_Deadeye_4_Trap_Dart.Projectile_Deadeye_4_Trap_Dart_C";
    let registry = schema(&Snapshot {
        guids: vec![],
        groups: vec![Group::new(1, DART, 16).field(11, "Owner", 1_022_089_157)],
    });
    let mut b = Builder::default();
    let mut s = summary(b.requirements().routes());
    b.observe(&ReplayEvent::Metadata(&s.metadata)).unwrap();
    packet(
        &mut b,
        &mut s,
        &registry,
        &[open(8, TRAP), open(10, TRAP)],
        &[],
    );
    let owner = |id, target, time| {
        at(
            reference(field(id, DART, 11, "Owner", 1_022_089_157), target),
            time,
        )
    };
    packet(
        &mut b,
        &mut s,
        &registry,
        &[boundary(12, DART, "open", 600)],
        &[owner(12, 10, 600)],
    );
    packet(
        &mut b,
        &mut s,
        &registry,
        &[
            boundary(8, TRAP, "close", 700),
            boundary(10, TRAP, "close", 700),
        ],
        &[],
    );
    packet(
        &mut b,
        &mut s,
        &registry,
        &[boundary(14, DART, "open", 800)],
        &[owner(14, 8, 800)],
    );
    let h = b.finish(&s).unwrap();
    assert_eq!(h.gadgets.len(), 2);
    assert_eq!(h.gadgets[0].termination, End::Unknown);
    assert_eq!(h.gadgets[1].termination, End::Triggered);
    assert_eq!(h.gadgets[1].end_ms, Some(600));
    assert_eq!(h.gadgets[1].events.last().unwrap().time_ms, 700);
}
