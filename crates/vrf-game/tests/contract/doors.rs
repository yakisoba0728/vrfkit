#![forbid(unsafe_code)]

use vrf_game::world::doors::{self, DoorKind::*, Map};
use vrf_testkit::{
    Build, Header, Info, Replay,
    actor::Actor,
    doors::{Site, timed_fields, window_fields},
    frame::Frame,
    schema::{Guid, Snapshot},
};

#[test]
fn exact_classes_independent_functions_and_default_bytes() {
    let baseline = vrf_game::read(&Replay::new(Build::V1311).finish()).unwrap();
    let expected = baseline
        .value
        .to_json(&baseline.summary)
        .unwrap()
        .replace("no_content_blocks", "passed");
    for (site, map) in [
        (Site::Bind, Map::Bind),
        (Site::Breeze, Map::Breeze),
        (Site::Fracture, Map::Fracture),
        (Site::Ascent, Map::Ascent),
    ] {
        let bytes = site.replay();
        let output = doors::read(&bytes).unwrap();
        assert_eq!(output.value.map, Some(map));
        let events = output.value.events;
        let kinds: Vec<_> = events.iter().map(|e| e.kind).collect();
        if site == Site::Ascent {
            assert_eq!(
                kinds,
                [
                    Hidden(false),
                    Alive(true),
                    WindowRoundBegin,
                    OnDie { damage_causer: 54 }
                ]
            );
        } else {
            assert_eq!(kinds, [DoorState(3), Transition(1), TimedRoundBegin]);
        }
        for (i, event) in events.iter().enumerate() {
            assert_eq!(
                (
                    event.field_row_ordinal,
                    event.actor_net_guid,
                    event.time_ms,
                    event.map
                ),
                (i as u64, 3, 1000, map)
            );
        }
        let game = vrf_game::read(&bytes).unwrap();
        assert_eq!(game.value.to_json(&game.summary).unwrap(), expected);
        assert_eq!(
            vrf_game::stream(&bytes, &mut |_| Err(())).unwrap().emitted,
            0
        );
    }
}

#[test]
fn a_non_finite_clock_cannot_place_door_transitions_at_zero() {
    use vrf_engine::ReadError;
    use vrf_game::timeline::{self, EventMask};

    let actor = Actor::new(Build::V1311, 2, 3);
    let input = |clock| {
        let header = Header {
            levels: vec![("Duality", 0)],
            ..Header::for_build(actor.build)
        };
        let frame = Frame::new(clock)
            .schema(&Site::Bind.schema(1, actor.guid))
            .bunch(actor.open(None, &actor.properties(&timed_fields(1, 0))))
            .encode();
        let mut replay = Replay::from_parts(&Info::default(), &header);
        replay.data(0, 0, &frame);
        replay.finish()
    };
    let valid = doors::read(&input(0.)).unwrap().value;
    assert_eq!(valid.events.len(), 2);
    assert!(valid.events.iter().all(|event| event.time_ms == 0));
    for clock in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        let bytes = input(clock);
        assert!(matches!(
            doors::read(&bytes),
            Err(ReadError::Consumer(doors::Error::Clock))
        ));
        assert!(matches!(
            timeline::read_timeline_partial(&bytes, EventMask::DOORS),
            Err(ReadError::Consumer(timeline::Error::Clock))
        ));
        #[cfg(not(target_arch = "wasm32"))]
        {
            let dir = vrf_testkit::TestDir::temp();
            let path = dir.join("clock");
            std::fs::write(&path, &bytes).unwrap();
            assert!(matches!(
                doors::read_path(&path),
                Err(ReadError::Consumer(doors::Error::Clock))
            ));
        }
    }
}

#[test]
fn known_level_conflicts_disable_even_direct_class_observations() {
    let site = Site::Bind;
    let actor = Actor::new(Build::V1311, 2, 3);
    let frame = Frame::new(1.)
        .schema(&site.schema(1, actor.guid))
        .bunch(actor.open(None, &actor.properties(&timed_fields(1, 0))))
        .encode();
    let bind = "/Game/Maps/Duality/Duality";
    let triad = "/Game/Maps/Triad/Triad";
    let mut default_report = None;
    for (a, b, expected) in [
        (triad, bind, None),
        (bind, triad, None),
        ("Duality", "Triad", None),
        ("Canyon", bind, None),
        (bind, "Duality", Some(Map::Bind)),
        ("Duality", "/Game/Other/Triad", Some(Map::Bind)),
        (bind, "/Game/Maps/Triad/Triad?extra", Some(Map::Bind)),
    ] {
        let header = Header {
            levels: vec![(a, 0), (b, 0)],
            ..Header::for_build(actor.build)
        };
        let mut input = Replay::from_parts(&Info::default(), &header);
        input.data(0, 1000, &frame);
        let bytes = input.finish();
        let observed = doors::read(&bytes).unwrap().value;
        assert_eq!(observed.map, expected);
        assert_eq!(
            observed.events.len(),
            if expected.is_some() { 2 } else { 0 }
        );
        let game = vrf_game::read(&bytes).unwrap();
        let report = game.value.to_json(&game.summary).unwrap();
        assert_eq!(
            &report,
            default_report.get_or_insert_with(|| report.clone())
        );
    }
}

#[test]
fn nonstatic_reopen_replaces_the_incoming_binding_before_fields() {
    use super::support::{count, summary};
    use vrf_engine::{ReplayEvent, ReplayRecords, Routes};
    use vrf_records::ActorRecord;

    let registry = schema(&Site::Bind.schema(1, 3));
    let key = wire::DOOR_STATE;
    let mut state = field(3, key.path, key.handle, key.name, key.checksum);
    state.bit_count = 3;
    state.raw_bits = Some(vec![2].into());
    for actor_count in [8, 9] {
        for dynamic in [true, false] {
            let mut report = summary(Routes::NONE);
            report.metadata.header.level_names_and_times = vec![("Duality".into(), 0)];
            let mut observer = doors::Builder::default();
            observer
                .observe(&ReplayEvent::Metadata(&report.metadata))
                .unwrap();
            let mut packet = |actors: &[ActorRecord], fields: &[FieldRecord]| {
                observer
                    .observe(&ReplayEvent::Records(ReplayRecords {
                        schema: registry.packet_schema(),
                        actors,
                        fields,
                        ..Default::default()
                    }))
                    .unwrap();
                count(&mut report, fields, actors, &[]);
            };
            let initial = ActorRecord {
                event: "open",
                // The static case must use the new open (and its index for
                // the larger packet), rather than an existing binding.
                actor_net_guid: if dynamic { 3 } else { 5 },
                channel_index: 3,
                ..Default::default()
            };
            packet(std::slice::from_ref(&initial), &[]);
            let mut actors = vec![
                ActorRecord {
                    event: "close",
                    packet_id: 1,
                    ..initial.clone()
                },
                ActorRecord {
                    packet_id: 1,
                    actor_net_guid: 3,
                    class_path: dynamic.then(|| "dynamic".into()),
                    ..initial
                },
            ];
            for i in 2..actor_count {
                actors.push(ActorRecord {
                    event: "open",
                    packet_id: 1,
                    channel_index: i + 10,
                    actor_net_guid: 11 + i * 2,
                    ..Default::default()
                });
            }
            state.packet_id = 1;
            packet(&actors, std::slice::from_ref(&state));
            state.packet_id = 2;
            packet(&[], std::slice::from_ref(&state));
            let history = observer.finish(&report).unwrap();
            assert_eq!(history.events.len(), if dynamic { 0 } else { 2 });
        }
    }
}

#[test]
fn packet_reuse_preserves_both_static_actors_and_the_last_open() {
    use vrf_testkit::packet::{Bunch, packet};

    let site = Site::Bind;
    let a = Actor::new(Build::V1311, 2, 3);
    let b = Actor::new(Build::V1311, 2, 5);
    let mut declarations = site.schema(1, a.guid);
    declarations.guids.push(Guid::new(b.guid, 0, site.class()));
    let frame = Frame::new(1.0)
        .schema(&declarations)
        .bunch(a.open(None, &[]))
        .packet(packet(&[
            a.update(a.properties(&timed_fields(1, 0))),
            a.destroy(),
            b.open(None, &b.properties(&timed_fields(2, 1))),
        ]))
        .packet(packet(&[
            Bunch::close(b.channel, 1),
            b.open(None, &b.properties(&timed_fields(3, 2))),
        ]))
        .bunch(b.update(b.properties(&timed_fields(4, 3))))
        .encode();
    let mut replay = Replay::from_parts(
        &Info::default(),
        &Header {
            levels: vec![("Duality", 0)],
            ..Header::for_build(a.build)
        },
    );
    replay.data(1000, 1000, &frame);
    let data = replay.finish();
    let output = doors::read(&data).unwrap();
    assert_eq!(output.summary.field_rows, 8);
    let observed: Vec<_> = output
        .value
        .events
        .iter()
        .map(|e| (e.field_row_ordinal, e.actor_net_guid, e.kind))
        .collect();
    assert_eq!(
        observed,
        [
            (0, 3, DoorState(1)),
            (1, 3, Transition(0)),
            (2, 5, DoorState(2)),
            (3, 5, Transition(1)),
            (4, 5, DoorState(3)),
            (5, 5, Transition(2)),
            (6, 5, DoorState(4)),
            (7, 5, Transition(3)),
        ]
    );
    assert_eq!(
        vrf_game::stream(&data, &mut |_| Err(())).unwrap().emitted,
        0
    );
}

fn placed(site: Site, level: &str, build: Build, change: impl FnOnce(&mut Snapshot)) -> Vec<u8> {
    let mut schema = site.placed_schema(1, 3);
    change(&mut schema);
    let actor = Actor::new(build, 2, 9);
    let fields = if site == Site::Ascent {
        window_fields(false, false)
    } else {
        timed_fields(7, 3)
    };
    let body = Frame::new(1.0)
        .schema(&schema)
        .bunch(actor.open(None, &actor.properties(&fields)))
        .encode();
    let header = Header {
        levels: vec![(level, 0)],
        ..Header::for_build(build)
    };
    let mut replay = Replay::from_parts(&Info::default(), &header);
    replay.data(0, 1000, &body);
    replay.finish()
}

#[test]
fn package_and_world_must_both_match() {
    for (site, level) in [
        (Site::Bind, "Duality"),
        (Site::Fracture, "Canyon"),
        (Site::Breeze, "Foxtrot"),
        (Site::Ascent, "Ascent"),
    ] {
        let history = doors::read(&placed(site, level, Build::V1311, |_| {}))
            .unwrap()
            .value;
        let kinds = history.events.iter().map(|e| e.kind).collect::<Vec<_>>();
        if site == Site::Ascent {
            assert_eq!(kinds, [Hidden(false), Alive(false)]);
        } else {
            assert_eq!(kinds, [DoorState(7), Transition(3)]);
        }
    }
    for bytes in [
        placed(Site::Bind, "Duality", Build::V1310, |_| {}),
        placed(Site::Breeze, "Canyon", Build::V1311, |_| {}),
        placed(Site::Bind, "Duality", Build::V1311, |s| {
            s.guids[0] = Guid::new(3, 0, "/Game/Other/Duality_Gameplay")
        }),
        placed(Site::Ascent, "Ascent", Build::V1311, |s| {
            s.guids[3] = Guid::new(9, 7, "RespawningWallPlate_2")
        }),
        placed(Site::Ascent, "Ascent", Build::V1311, |s| {
            s.groups[0].path =
                "/Game/Interactable/WallPlates/RespawningWallPlate.RespawningWallPlate_C".into()
        }),
        placed(Site::Fracture, "Canyon", Build::V1311, |s| s.groups.clear()),
    ] {
        assert!(doors::read(&bytes).unwrap().value.events.is_empty());
    }
}

use super::support::{field, reference, schema};
use vrf_data::BuildId;
use vrf_decode::doors as wire;
use vrf_records::{FieldRecord, FieldValue};

fn direct(
    site: Site,
    map: Map,
    row: &FieldRecord,
    edit: impl FnOnce(&mut Snapshot),
) -> Option<doors::DoorKind> {
    let mut snapshot = site.schema(1, 3);
    edit(&mut snapshot);
    let registry = schema(&snapshot);
    doors::decode(
        BuildId::for_version("13.11").unwrap(),
        map,
        registry.packet_schema(),
        row,
    )
}

#[test]
fn exact_handles_bit_windows_and_false_are_preserved() {
    for (map, site, key, bits) in [
        (Map::Bind, Site::Bind, wire::DOOR_STATE, 3),
        (Map::Breeze, Site::Breeze, wire::TRANSITION, 2),
        (Map::Ascent, Site::Ascent, wire::HIDDEN, 1),
        (Map::Ascent, Site::Ascent, wire::ALIVE, 1),
    ] {
        let mut row = field(3, key.path, key.handle, key.name, key.checksum);
        row.bit_count = bits;
        let read = |field: &FieldRecord| direct(site, map, field, |_| {});
        for n in 0..=1u8 << bits {
            row.raw_bits = Some(vec![n].into());
            let result = if n == 1 << bits {
                None
            } else {
                Some(match key {
                    wire::DOOR_STATE => DoorState(n),
                    wire::TRANSITION => Transition(n),
                    wire::ALIVE => Alive(n != 0),
                    _ => Hidden(n != 0),
                })
            };
            assert_eq!(read(&row), result);
        }
        row.raw_bits = Some(vec![0].into());
        for wrong in [
            FieldRecord {
                bit_count: bits + 1,
                ..row.clone()
            },
            FieldRecord {
                handle: 16,
                ..row.clone()
            },
            FieldRecord {
                field_name: None,
                ..row.clone()
            },
            FieldRecord {
                group_path: key.name.into(),
                ..row.clone()
            },
            FieldRecord {
                compatible_checksum: None,
                ..row.clone()
            },
            FieldRecord {
                object_net_guid: Some(0),
                ..row.clone()
            },
            FieldRecord {
                value: FieldValue::I64(1),
                ..row.clone()
            },
        ] {
            assert_eq!(read(&wrong), None);
        }
        assert_eq!(direct(site, map, &row, |s| s.guids.clear()), None);
        assert_eq!(direct(site, map, &row, |s| s.groups[0].slots += 1), None);
        assert_eq!(
            direct(site, map, &row, |s| s.groups[0]
                .fields
                .get_mut(&key.handle)
                .unwrap()
                .checksum ^= 1),
            None
        );
    }
}

#[test]
fn empty_calls_and_inherited_on_die_use_their_own_declarations() {
    for (map, site, key, kind) in [
        (
            Map::Fracture,
            Site::Fracture,
            wire::TIMED_BEGIN,
            TimedRoundBegin,
        ),
        (
            Map::Ascent,
            Site::Ascent,
            wire::WINDOW_BEGIN,
            WindowRoundBegin,
        ),
    ] {
        let mut call = field(3, key.path, key.handle, key.name, key.checksum);
        call.compatible_checksum = None;
        assert_eq!(direct(site, map, &call, |_| {}), Some(kind));
        assert_eq!(direct(site, map, &call, |s| s.groups.truncate(1)), None);
        assert_eq!(
            direct(site, map, &call, |s| s.groups[1]
                .fields
                .get_mut(&key.handle)
                .unwrap()
                .checksum ^= 1),
            None
        );
        let read = |field: &FieldRecord| direct(site, map, field, |_| {});
        for wrong in [
            FieldRecord {
                handle: 1 - key.handle,
                ..call.clone()
            },
            FieldRecord {
                group_path: site.class().into(),
                ..call.clone()
            },
            FieldRecord {
                field_name: Some("MulticastWallPlatePhase".into()),
                ..call.clone()
            },
            FieldRecord {
                bit_count: 1,
                raw_bits: Some(vec![0].into()),
                ..call.clone()
            },
            FieldRecord {
                value: FieldValue::Bool(false),
                ..call.clone()
            },
        ] {
            assert_eq!(read(&wrong), None);
        }
    }
    let mut die = reference(
        field(
            3,
            wire::WINDOW_FUNCTIONS,
            0,
            "OnDie.DamageCauser",
            wire::CAUSER.checksum,
        ),
        54,
    );
    let read = |field: &FieldRecord| direct(Site::Ascent, Map::Ascent, field, |_| {});
    assert_eq!(read(&die), Some(OnDie { damage_causer: 54 }));
    assert_eq!(
        direct(Site::Ascent, Map::Ascent, &die, |s| s.groups.truncate(2)),
        None
    );
    assert_eq!(
        direct(Site::Ascent, Map::Ascent, &die, |s| s.groups[2]
            .fields
            .get_mut(&0)
            .unwrap()
            .checksum ^= 1),
        None
    );
    die.value = FieldValue::I64(99);
    assert_eq!(read(&die), None);
    die.value = FieldValue::None;
    die.bit_count -= 1;
    assert_eq!(read(&die), None);
}
