#![forbid(unsafe_code)]

use super::support::{count, field, open, schema, summary};
use std::io::Cursor;
use vrf_decode::{Observation, Route, Routes, Value};
use vrf_engine::{ReplayEvent, ReplayRecords};
use vrf_game::{
    ability_casts, pings,
    world::interactables::{self, Action, InteractableKind},
    zoom,
};
use vrf_testkit::{
    BitBuf, BitWrite, Build, Replay,
    doors::Site,
    replication::{dense, float, uint},
    schema::{Group, Guid, Snapshot},
};

#[test]
fn seek_readers_are_opt_in() {
    let bytes = Replay::new(Build::V1311).finish();
    assert!(
        pings::read_pings_reader(Cursor::new(&bytes))
            .unwrap()
            .value
            .events
            .is_empty()
    );
    assert!(
        zoom::read_zoom_reader(Cursor::new(&bytes))
            .unwrap()
            .value
            .events
            .is_empty()
    );
    assert!(
        ability_casts::read_ability_casts_reader(Cursor::new(&bytes))
            .unwrap()
            .value
            .events
            .is_empty()
    );
    assert!(
        interactables::read_interactables_reader(Cursor::new(&bytes))
            .unwrap()
            .value
            .events
            .is_empty()
    );
    assert_eq!(
        vrf_game::read(&bytes)
            .unwrap()
            .summary
            .wire_counts
            .unwrap()
            .routes,
        Routes::GAMEPLAY
    );
}

#[test]
fn direct_door_declarations_match_existing_history() {
    for site in [Site::Bind, Site::Breeze, Site::Fracture, Site::Ascent] {
        let bytes = site.replay();
        let events = interactables::read(&bytes).unwrap().value.events;
        let legacy = vrf_game::doors::read(&bytes).unwrap().value.events;
        assert_eq!(events.len(), legacy.len());
        for (event, old) in events.iter().zip(legacy) {
            assert_eq!(
                (event.actor_net_guid, event.time_ms, event.field_row_ordinal),
                (old.actor_net_guid, old.time_ms, old.field_row_ordinal)
            );
        }
        let actions: Vec<_> = events.iter().map(|e| e.action).collect();
        if site == Site::Ascent {
            assert_eq!(events[0].kind, InteractableKind::RespawningDestructible);
            assert_eq!(
                actions,
                [
                    Action::Hidden(false),
                    Action::Alive(true),
                    Action::RoundBegin,
                    Action::Died {
                        damage_causer: Some(54)
                    }
                ]
            );
        } else {
            assert_eq!(events[0].kind, InteractableKind::TimedDoorEvac);
            assert_eq!(
                actions,
                [
                    Action::DoorState(3),
                    Action::Transition(1),
                    Action::RoundBegin
                ]
            );
        }
    }
}

#[test]
fn ping_omission_is_not_zero_and_missing_route_is_sticky() {
    let routes = Routes::only(&[Route::HaloAction]);
    let mut replay = summary(routes);
    let mut builder = pings::Builder::default();
    builder
        .observe(&ReplayEvent::Metadata(&replay.metadata))
        .unwrap();
    let group = "/Game/Characters/Breach/Breach_PC.Breach_PC_C_ClassNetCache";
    let mut arg = field(4, group, 0, "UpdateHalosEvent.CommActionEnum", 2753932650);
    arg.bit_count = 7;
    arg.raw_bits = Some(vec![88].into());
    let mut marker = field(4, group, 0, "UpdateHalosEvent", 30883245);
    marker.compatible_checksum = None;
    marker.bit_count = 9;
    marker.raw_bits = Some(vec![0, 0].into());
    let fields = [marker, arg];
    let wire = [None, Some(88)]
        .into_iter()
        .enumerate()
        .map(|(i, v)| Observation {
            fields: i..i + 1,
            route: Route::HaloAction,
            value: Ok(Value::HaloAction(v)),
        })
        .collect::<Vec<_>>();
    count(&mut replay, &fields, &[], &wire);
    let rows = ReplayRecords {
        fields: &fields,
        wire_routes: routes,
        wire_values: Some(&wire),
        ..Default::default()
    };
    builder.observe(&ReplayEvent::Records(rows)).unwrap();
    let events = builder.finish(&replay).unwrap().events;
    assert_eq!(
        events.iter().map(|e| e.kind).collect::<Vec<_>>(),
        [None, Some(88)]
    );
    assert!(
        events
            .iter()
            .all(|e| e.round_number.is_none() && e.world_position.is_none())
    );
    let mut missing = pings::Builder::default();
    missing
        .observe(&ReplayEvent::Metadata(&replay.metadata))
        .unwrap();
    assert!(
        missing
            .observe(&ReplayEvent::Records(ReplayRecords::default()))
            .is_err()
    );
    assert!(missing.observe(&ReplayEvent::Records(rows)).is_err());
    assert!(missing.finish(&replay).is_err());
}

const CAST_GROUP: &str =
    "/Game/Characters/_Core/Comp_AbilityStatisticsReplicator.Comp_AbilityStatisticsReplicator_C";
const ROOT: &str = "AbilityCastsThisRound";

fn cast_schema() -> vrf_records::Registry {
    schema(&Snapshot {
        guids: vec![Guid::new(6, 4, "Comp_AbilityStatisticsReplicator")],
        groups: vec![
            Group::new(1, CAST_GROUP, 25)
                .field(2, ROOT, 576266545)
                .field(4, "Slot_12_22D571914FAFD5F0EBD400B7E2F28B36", 4228208913)
                .field(5, "Round_22_905E6CC0448D2C6270A94C9690101E49", 2136933654)
                .field(
                    6,
                    "RoundPhase_25_84478C0047988409FEEC9E95C15DFB02",
                    2267879547,
                )
                .field(7, "CastTime_4_5AE288704801A9B74D6D159DFC2BD147", 3411988874)
                .field(
                    8,
                    "CastLocation_21_61F4B6BC47A10FE8CD34D29141FC9B88",
                    2086392256,
                ),
        ],
    })
}

fn cast_row(bits: BitBuf) -> vrf_records::FieldRecord {
    let mut row = field(4, CAST_GROUP, 2, ROOT, 576266545);
    row.object_net_guid = Some(6);
    let (bytes, len) = bits.finish();
    row.bit_count = len;
    row.raw_bits = Some(bytes.into());
    row
}

#[test]
fn casts_survive_sparse_edits_and_resets_in_write_order() {
    let registry = cast_schema();
    let mut replay = summary(Routes::NONE);
    let mut builder = ability_casts::Builder::default();
    builder
        .observe(&ReplayEvent::Metadata(&replay.metadata))
        .unwrap();
    let mut vector = BitBuf::new();
    vector.f64(15.).f64(-4.).f64(100.);
    let first = dense(&[vec![
        (4, uint(3, 8)),
        (5, uint(1, 32)),
        (6, uint(2, 8)),
        (7, float(0.25)),
        (8, vector),
    ]]);
    let actors = [open(4, "/Game/Example/Unit_PC.Unit_PC_C")];
    let fields = [
        cast_row(first.clone()),
        cast_row(dense(&[vec![(7, float(0.2501))]])),
        cast_row(dense(&[vec![(7, float(1.25))]])),
        cast_row(dense(&[])),
        cast_row(first),
    ];
    count(&mut replay, &fields, &actors, &[]);
    builder
        .observe(&ReplayEvent::Records(ReplayRecords {
            schema: registry.packet_schema(),
            actors: &actors,
            fields: &fields,
            ..Default::default()
        }))
        .unwrap();
    assert_eq!(builder.events().len(), 2);
    let report = builder.finish(&replay).unwrap();
    assert_eq!(report.updates, 5);
    assert_eq!(report.events[0].cast_time_ms, 250);
    assert_eq!(report.events[1].cast_time_ms, 1250);
    assert_eq!(report.events[1].field_row_ordinal, 2);
    assert_eq!(report.events[1].cast_location.to_array(), [15., -4., 100.]);
}

#[test]
fn cast_with_no_baseline_is_refused() {
    let registry = cast_schema();
    let replay = summary(Routes::NONE);
    let mut builder = ability_casts::Builder::default();
    builder
        .observe(&ReplayEvent::Metadata(&replay.metadata))
        .unwrap();
    let rows = [cast_row(dense(&[vec![(7, float(1.0))]]))];
    let actors = [open(4, "/Game/Example/Unit_PC.Unit_PC_C")];
    assert_eq!(
        builder.observe(&ReplayEvent::Records(ReplayRecords {
            schema: registry.packet_schema(),
            actors: &actors,
            fields: &rows,
            ..Default::default()
        })),
        Err(ability_casts::Error::Window)
    );
    assert!(builder.events().is_empty());
}

#[test]
fn zoom_keeps_signed_levels_and_does_not_borrow_other_components() {
    use super::support::int;
    const GROUP: &str = "/Script/ShooterGame.ZoomMultiplierComponent";
    let registry = schema(&Snapshot {
        guids: vec![
            Guid::new(6, 4, "ZoomMultiplier"),
            Guid::new(8, 4, "ZoomMultiplier"),
        ],
        groups: vec![
            Group::new(1, GROUP, 12)
                .field(4, "SourceZoomLevel", 2522443847)
                .field(5, "TargetFov", 1552272055)
                .field(7, "TargetZoomLevel", 1894259017)
                .field(8, "TotalTransitionTimeDuration", 4010079194)
                .field(10, "TransitionState", 3908566806),
        ],
    });
    let component = |h, name, crc| {
        let mut row = field(4, GROUP, h, name, crc);
        row.object_net_guid = Some(6);
        row
    };
    let float_field = |mut row: vrf_records::FieldRecord, v: f32| {
        row.bit_count = 32;
        row.raw_bits = Some(v.to_le_bytes().to_vec().into());
        row.value = vrf_records::FieldValue::F64(v.into());
        row
    };
    let mut state = component(10, "TransitionState", 3908566806);
    state.bit_count = 2;
    state.raw_bits = Some(vec![1].into());
    let mut other = state.clone();
    other.object_net_guid = Some(8);
    let mut bad = state.clone();
    bad.object_net_guid = Some(10);
    let fields = [
        int(component(4, "SourceZoomLevel", 2522443847), -1),
        float_field(component(5, "TargetFov", 1552272055), 51.5),
        int(component(7, "TargetZoomLevel", 1894259017), 0),
        float_field(
            component(8, "TotalTransitionTimeDuration", 4010079194),
            0.25,
        ),
        state.clone(),
        bad,
        other,
        state,
    ];
    let route = Route::ZoomTransition;
    let routes = Routes::only(&[route]);
    let mut replay = summary(routes);
    let wire = (4..8)
        .map(|i| Observation {
            fields: i..i + 1,
            route,
            value: if i == 5 {
                Err(vrf_decode::wire::Error::Declaration)
            } else {
                Ok(Value::ZoomCode(1))
            },
        })
        .collect::<Vec<_>>();
    let actors = [open(4, "/Game/Example/Equipment.Equipment_C")];
    count(&mut replay, &fields, &actors, &wire);
    let mut builder = zoom::Builder::default();
    builder
        .observe(&ReplayEvent::Metadata(&replay.metadata))
        .unwrap();
    builder
        .observe(&ReplayEvent::Records(ReplayRecords {
            schema: registry.packet_schema(),
            fields: &fields,
            actors: &actors,
            wire_routes: routes,
            wire_values: Some(&wire),
            ..Default::default()
        }))
        .unwrap();
    let report = builder.finish(&replay).unwrap();
    assert_eq!(report.coverage.decoded, 3);
    assert_eq!(report.coverage.declaration_refusals, 1);
    assert_eq!(report.events.len(), 3);
    let first = report.events[0];
    assert_eq!(first.source_zoom_level, Some(-1));
    assert_eq!(first.target_zoom_level, Some(0));
    assert_eq!(first.target_fov, Some(51.5));
    assert_eq!(first.total_transition_time_duration, Some(0.25));
    assert_eq!(report.events[1].source_zoom_level, None);
    assert_eq!(report.events[2].source_zoom_level, Some(-1));
}

#[test]
fn teleporter_roles_require_a_measured_level_and_build() {
    use vrf_testkit::{Header, Info, actor::Actor, frame::Frame};
    const CLASS: &str = "/Game/GameModes/Bomb/BombOffMapTeleporter.BombOffMapTeleporter_C";
    for (build, world, expected) in [
        (Build::V1205, "Canyon_Gameplay", true),
        (Build::V1205, "Other_Gameplay", false),
        (Build::V1106, "Canyon_Gameplay", false),
    ] {
        let actor = Actor::new(build, 2, 9);
        let declarations = Snapshot {
            guids: vec![
                Guid::new(3, 0, "/Game/Maps/Canyon/Canyon_Gameplay"),
                Guid::new(5, 3, world),
                Guid::new(7, 5, "PersistentLevel"),
                Guid::new(9, 7, "BombOffMapTeleporter2"),
            ],
            groups: vec![
                Group::new(1, CLASS, 16)
                    .field(3, "216", 4109980037)
                    .field(12, "215", 1710918439),
            ],
        };
        let blocks = actor.properties(&[(3, uint(1, 3)), (12, uint(3, 3))]);
        let frame = Frame::new(1.)
            .schema(&declarations)
            .bunch(actor.open(None, &blocks))
            .encode();
        let mut replay = Replay::from_parts(
            &Info::default(),
            &Header {
                levels: vec![("Canyon", 0)],
                ..Header::for_build(build)
            },
        );
        replay.data(0, 1000, &frame);
        let events = interactables::read(&replay.finish()).unwrap().value.events;
        if expected {
            assert_eq!(events.len(), 2);
            assert!(
                events
                    .iter()
                    .all(|e| e.kind == InteractableKind::BombOffMapTeleporter)
            );
            assert_eq!(events[0].action, Action::RemoteRole(1));
            assert_eq!(events[1].action, Action::Role(3));
        } else {
            assert!(events.is_empty());
        }
    }
}

#[test]
fn halo_rpc_is_timed_against_native_round_starts() {
    use vrf_testkit::{
        actor::{Actor, Spawn},
        event::EventKind,
        frame::Frame,
        replication::layout,
    };
    let class = vrf_game::classes::Agent::Breach.character_class();
    let (package, leaf) = class.rsplit_once('.').unwrap();
    let params =
        "/Game/Characters/_Core/BasePlayerCharacter.BasePlayerCharacter_C:UpdateHalosEvent";
    let snapshot = Snapshot {
        guids: vec![
            Guid::new(3, 0, package),
            Guid::new(5, 3, format!("Default__{leaf}")),
        ],
        groups: vec![
            Group::cache(1, class, 17).field(0, "UpdateHalosEvent", 30883245),
            Group::new(2, params, 2).field(0, "CommActionEnum", 2753932650),
        ],
    };
    let actor = Actor::new(Build::V1311, 2, 8);
    let block = actor.calls(17, &[(0, layout(&[(0, uint(88, 7))])), (0, layout(&[]))]);
    let spawn = Spawn {
        archetype: 5,
        ..Default::default()
    };
    let frame = Frame::new(2.)
        .schema(&snapshot)
        .bunch(actor.open(Some(spawn), &block))
        .encode();
    let mut replay = Replay::new(Build::V1311);
    replay
        .data(1000, 2000, &frame)
        .event(&EventKind::RoundStarted(0).at(1100));
    let report = pings::read(&replay.finish()).unwrap().value;
    assert_eq!(report.coverage.decoded, 2);
    assert_eq!(report.events[0].kind, Some(88));
    assert_eq!(report.events[1].kind, None);
    assert!(
        report
            .events
            .iter()
            .all(|e| e.agent == Some(vrf_game::classes::Agent::Breach)
                && e.time_ms == 2000
                && e.round_number == Some(0))
    );
}

#[test]
fn a_reused_channel_cannot_keep_a_static_actor_live() {
    let registry = schema(&Site::Bind.schema(1, 3));
    let routes = Routes::grouped_rpcs();
    let mut replay = summary(routes);
    let mut builder = interactables::Builder::default();
    builder
        .observe(&ReplayEvent::Metadata(&replay.metadata))
        .unwrap();
    let mut state = field(3, Site::Bind.class(), 17, "DoorState", 1168757683);
    state.bit_count = 3;
    state.raw_bits = Some(vec![1].into());
    let mut placed = open(3, Site::Bind.class());
    placed.class_path = None;
    let mut replacement = open(4, "/Game/Example/Unit_PC.Unit_PC_C");
    replacement.channel_index = 3;
    replacement.packet_id = 1;
    let mut send = |actors: &[vrf_records::ActorRecord], fields: &[vrf_records::FieldRecord]| {
        count(&mut replay, fields, actors, &[]);
        builder
            .observe(&ReplayEvent::Records(ReplayRecords {
                schema: registry.packet_schema(),
                fields,
                actors,
                wire_routes: routes,
                wire_values: Some(&[]),
                ..Default::default()
            }))
            .unwrap();
    };
    send(&[placed], &[state.clone()]);
    send(&[replacement], &[]);
    state.packet_id = 2;
    send(&[], &[state]);
    let events = builder.finish(&replay).unwrap().events;
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].packet_id, 0);
}
