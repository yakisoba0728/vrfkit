#![forbid(unsafe_code)]

use super::support::*;
use vrf_decode::{
    Observation, Route, Routes, Value,
    wire::{self, ActiveBlinds, BlindWrite, EffectSource, InputCapture, InputEvent, MultiContents},
};
use vrf_engine::{ReplayEvent, ReplayRecords};
use vrf_game::{
    ActorReference, BodyClaim, IdentityError, IdentityResolution, IdentityUnresolved,
    InputAssociation, InputTimeline, InputTimelineError, MainIdentityTimeline, RosterBuilder,
    SlotContents, blinds, classes::Agent, firing, health, lives,
};
use vrf_records::{ActorRecord, FieldRecord, FieldValue};
use vrf_testkit::schema::{Group, Guid, Snapshot};

#[test]
fn packet_identity_and_roster_have_different_evidence_horizons() {
    let mut ids = MainIdentityTimeline::new();
    let mut roster = RosterBuilder::default();
    let opens = [
        open(2, PLAYER),
        open(4, Agent::Hunter.character_class()),
        open(6, PLAYER),
    ];
    let body = ActorReference { net_guid: 4 };
    let first = [spawned(2, 4)];
    ids.observe_packet(0, &opens, &first).unwrap();
    roster
        .observe(&ReplayEvent::Records(ReplayRecords {
            actors: &opens,
            fields: &first,
            ..Default::default()
        }))
        .unwrap();
    assert!(matches!(
        ids.resolve_before_packet(body, 0),
        IdentityResolution::Unresolved(IdentityUnresolved::NoReference)
    ));
    assert!(matches!(
        ids.resolve_before_packet(body, 1),
        IdentityResolution::Resolved(_)
    ));
    let sleep = ActorRecord {
        packet_id: 1,
        event: "dormant",
        ..opens[1].clone()
    };
    ids.observe_packet(1, &[sleep], &[]).unwrap();
    let wake = ActorRecord {
        packet_id: 2,
        channel_index: 44,
        ..opens[1].clone()
    };
    ids.observe_packet(2, &[wake], &[]).unwrap();
    let IdentityResolution::Resolved(resolved) = ids.resolve_before_packet(body, 3) else {
        panic!()
    };
    assert_eq!(resolved.character_open.channel_index, 4);
    let second = [FieldRecord {
        packet_id: 3,
        ..spawned(6, 4)
    }];
    ids.observe_packet(3, &[], &second).unwrap();
    roster
        .observe(&ReplayEvent::Records(ReplayRecords {
            fields: &second,
            ..Default::default()
        }))
        .unwrap();
    assert!(
        matches!(ids.resolve_before_packet(body,4),IdentityResolution::Ambiguous{declarations} if declarations.len()==2)
    );
    assert!(matches!(
        ids.resolve_before_packet(body, 2),
        IdentityResolution::Resolved(_)
    ));
    let roster = roster.finish().unwrap();
    assert!(matches!(roster.body(4), BodyClaim::Conflict));
    assert_eq!(roster.conflicts().collect::<Vec<_>>(), [4]);
    assert_eq!(roster.players().count(), 0);
    assert_eq!(
        ids.observe_packet(3, &[], &[]),
        Err(IdentityError::PacketOrder)
    );
    assert_eq!(
        ids.observe_packet(4, &[], &[]),
        Err(IdentityError::InvalidTimeline)
    );
    assert!(matches!(
        ids.resolve_before_packet(body, 1),
        IdentityResolution::Unresolved(IdentityUnresolved::InvalidTimeline)
    ));
}

fn player(id: u32, n: i32) -> FieldRecord {
    int(field(id, PLAYER, 14, "PlayerId", 2_396_673_102), n)
}

fn capture(fields: &mut Vec<FieldRecord>, obs: &mut Vec<Observation>) {
    let path = "/Game/Characters/_Core/BaseReplayController.BaseReplayController_C_ClassNetCache";
    let start = fields.len();
    fields.push(int(
        field(
            8,
            path,
            0,
            "ClientReplayReceiveInputEventProcessingCapture.PlayerID",
            2_396_673_102,
        ),
        7,
    ));
    fields.push(field(
        8,
        path,
        0,
        "ClientReplayReceiveInputEventProcessingCapture.InputEventData",
        2_690_731_358,
    ));
    obs.push(Observation {
        fields: start..start + 2,
        route: Route::InputCapture,
        value: Ok(Value::InputCapture(InputCapture {
            player_id: 7,
            event: InputEvent::SlotButton {
                slot: 0,
                item_index: 0,
                pressed: true,
            },
        })),
    });
}

fn multi(fields: &mut Vec<FieldRecord>, obs: &mut Vec<Observation>, values: Vec<(u8, u32)>) {
    let start = fields.len();
    let mut f = field(
        4,
        "/Script/ShooterGame.MultiItemSlot",
        1,
        "MultiContents",
        3_216_223_256,
    );
    f.object_net_guid = Some(12);
    fields.push(f);
    obs.push(Observation {
        fields: start..start + 1,
        route: Route::MultiContents,
        value: Ok(Value::MultiContents(MultiContents {
            capacity: 2,
            writes: values,
        })),
    });
}

#[test]
fn input_bindings_precede_calls_and_sparse_writes_inherit_their_own_rows() {
    let mut input = InputTimeline::default();
    let routes = input.requirements().routes();
    let mut replay = summary(routes);
    input
        .observe(&ReplayEvent::Metadata(&replay.metadata))
        .unwrap();
    let (mut fields, mut obs) = (vec![], vec![]);
    capture(&mut fields, &mut obs);
    fields.push(player(2, 7));
    fields.push(spawned(2, 4));
    let mut slot = reference(
        field(
            4,
            "/Script/ShooterGame.AresInventory",
            2,
            "ItemSlots",
            3_092_365_079,
        ),
        12,
    );
    slot.object_net_guid = Some(10);
    fields.push(slot);
    multi(&mut fields, &mut obs, vec![(0, 14), (1, 16)]);
    capture(&mut fields, &mut obs);
    fields.push(player(6, 7));
    capture(&mut fields, &mut obs);
    fields.push(player(6, 8));
    multi(&mut fields, &mut obs, vec![(0, 18)]);
    capture(&mut fields, &mut obs);
    fields.push(spawned(2, 0));
    capture(&mut fields, &mut obs);
    let ev = ReplayEvent::Records(ReplayRecords {
        fields: &fields,
        wire_routes: routes,
        wire_values: Some(&obs),
        ..Default::default()
    });
    let out = input.observe(&ev).unwrap();
    assert_eq!(out.len(), 5);
    assert_eq!(out[0].association, InputAssociation::UnknownPlayerId);
    assert_eq!(
        out[1].slot.unwrap().contents,
        SlotContents::Item {
            contents_row_ordinal: 5,
            item_net_guid: 14
        }
    );
    assert_eq!(out[2].association, InputAssociation::AmbiguousPlayerId);
    assert_eq!(
        out[3].slot.unwrap().contents,
        SlotContents::Item {
            contents_row_ordinal: 12,
            item_net_guid: 18
        }
    );
    assert_eq!(out[4].association.character_net_guid(), None);
    count(&mut replay, &fields, &[], &obs);
    let result = input.finish(&replay).unwrap();
    assert_eq!(
        (result.calls, result.mapped, result.slot_lookups),
        (5, 2, 2)
    );
    assert_eq!(
        result.inventory.lookup(4, 0, 1).unwrap().contents,
        SlotContents::Item {
            contents_row_ordinal: 5,
            item_net_guid: 16
        }
    );
    assert_eq!(
        result.inventory.lookup(4, 0, 2).unwrap().contents,
        SlotContents::IndexUnavailable {
            contents_row_ordinal: 12
        }
    );
}

#[test]
fn missing_multi_base_poison_is_sticky() {
    let mut timeline = InputTimeline::default();
    let routes = timeline.requirements().routes();
    let replay = summary(routes);
    timeline
        .observe(&ReplayEvent::Metadata(&replay.metadata))
        .unwrap();
    let (mut fields, mut obs) = (vec![], vec![]);
    multi(&mut fields, &mut obs, vec![(1, 16)]);
    let packet = ReplayEvent::Records(ReplayRecords {
        fields: &fields,
        wire_routes: routes,
        wire_values: Some(&obs),
        ..Default::default()
    });
    assert_eq!(
        timeline.observe(&packet),
        Err(InputTimelineError::Inventory)
    );
    assert_eq!(timeline.inventory(), Err(InputTimelineError::Inventory));
    assert_eq!(timeline.finish(&replay), Err(InputTimelineError::Inventory));
}

#[test]
fn viewer_records_refusals_and_strict_firing_stops() {
    let routes = Routes::VIEW;
    let mut replay = summary(routes);
    let mut strict = firing::Builder::default();
    let mut viewer = firing::Builder::recording_refusals();
    let mut health = health::Builder::default();
    let mut lives = lives::Builder::default();
    let fields = [
        field(2, PLAYER, 1, "Unresolved", 1),
        field(4, PLAYER, 2, "Other", 2),
        field(6, PLAYER, 3, "Source", 3),
    ];
    let obs = [Route::LocationPlay, Route::Heal, Route::Resurrect]
        .into_iter()
        .enumerate()
        .map(|(i, route)| Observation {
            fields: i..i + 1,
            route,
            value: Err(wire::Error::Declaration),
        })
        .collect::<Vec<_>>();
    let meta = ReplayEvent::Metadata(&replay.metadata);
    strict.observe(&meta).unwrap();
    viewer.observe(&meta).unwrap();
    health.observe(&meta).unwrap();
    lives.observe(&meta).unwrap();
    let packet = ReplayEvent::Records(ReplayRecords {
        fields: &fields,
        wire_routes: routes,
        wire_values: Some(&obs),
        ..Default::default()
    });
    assert_eq!(strict.observe(&packet), Err(firing::Error::Play));
    viewer.observe(&packet).unwrap();
    health.observe(&packet).unwrap();
    lives.observe(&packet).unwrap();
    count(&mut replay, &fields, &[], &obs);
    assert_eq!(strict.finish(&replay), Err(firing::Error::Play));
    let shots = viewer.finish(&replay).unwrap();
    assert_eq!(shots.refusals()[0].fields, 0..1);
    assert_eq!(shots.projectiles(), 0);
    let healing = health.finish(&replay).unwrap();
    assert_eq!(
        (
            healing.coverage.rejected_calls,
            healing.calls()[0].fields.clone()
        ),
        (1, 1..2)
    );
    assert!(healing.links().is_empty());
    let history = lives.finish(&replay).unwrap();
    assert!(history.calls().is_empty());
    assert_eq!(history.wire.get(Route::Resurrect).declaration_refusals, 1);
}

fn blind_write() -> BlindWrite {
    let mut write = BlindWrite::default();
    write.blind_id = Some(7);
    write.source_id = Some(EffectSource::IndexedZero);
    write.effect_id = Some(1);
    write.local = Some(false);
    write.transient = Some(false);
    write.initial_duration = Some(2.5);
    write.start_net_movement_time = Some(1.0);
    write.blind_config_net_guid = Some(13);
    write.causing_actor_net_guid = Some(8);
    write
}

const BLIND_PATH: &str = "/Script/ShooterGame.BlindManagerComponent";

fn blind_registry() -> vrf_records::Registry {
    schema(&Snapshot {
        guids: vec![Guid::new(6, 4, "BlindManagerComponent")],
        groups: vec![
            Group::new(1, BLIND_PATH, 14)
                .field(2, "ActiveBlinds", 3_853_965_310)
                .field(13, "LongestActiveBlindDuration", 3_668_710_569),
        ],
    })
}

fn blind_changes(writes: Vec<BlindWrite>) -> Observation {
    Observation {
        fields: 0..1,
        route: Route::ActiveBlinds,
        value: Ok(Value::ActiveBlinds(ActiveBlinds {
            capacity: u8::from(!writes.is_empty()),
            writes,
            trailing_zero: false,
        })),
    }
}

fn blind_history() -> blinds::History {
    let mut builder = blinds::Builder::default();
    let routes = builder.requirements().routes();
    let mut replay = summary(routes);
    builder
        .observe(&ReplayEvent::Metadata(&replay.metadata))
        .unwrap();
    let registry = blind_registry();
    let actors = [open(4, Agent::Hunter.character_class())];
    let mut clear = BlindWrite::default();
    clear.causing_actor_net_guid = Some(0);
    for (i, writes) in [vec![blind_write()], vec![clear], vec![]]
        .into_iter()
        .enumerate()
    {
        let mut active = field(4, BLIND_PATH, 2, "ActiveBlinds", 3_853_965_310);
        active.packet_id = i as u32;
        active.object_net_guid = Some(6);
        active.time_ms += 100 * i as u32;
        let obs = [blind_changes(writes)];
        let mut fields = vec![active];
        if i == 0 {
            let mut duration = field(
                4,
                BLIND_PATH,
                13,
                "LongestActiveBlindDuration",
                3_668_710_569,
            );
            duration.object_net_guid = Some(6);
            duration.value = FieldValue::F64(2.5);
            duration.raw_bits = Some(2.5f32.to_le_bytes().to_vec().into());
            duration.bit_count = 32;
            fields.push(duration);
        }
        let opens = if i == 0 { &actors[..] } else { &[] };
        let packet = ReplayEvent::Records(ReplayRecords {
            schema: registry.packet_schema(),
            fields: &fields,
            actors: opens,
            wire_routes: routes,
            wire_values: Some(&obs),
            ..Default::default()
        });
        builder.observe(&packet).unwrap();
        count(&mut replay, &fields, opens, &obs);
    }
    builder.finish(&replay).unwrap()
}

#[test]
fn blind_lifetime_retains_source_until_cleared_then_ends_exclusively() {
    let history = blind_history();
    assert_eq!(history.lifetimes().len(), 1);
    assert_eq!(history.updates()[0].reported_longest, Some(2.5));
    let life = history.lifetimes()[0];
    assert_eq!(life.values_at(599).unwrap().causing_actor_net_guid, 8);
    assert_eq!(life.values_at_row(2).unwrap().causing_actor_net_guid, 0);
    assert_eq!(life.values_at(700), None);
    assert_eq!(history.departures().next().unwrap().1.field_row_ordinal, 3);
}

fn saved_blind(seconds: f32, write: BlindWrite) -> Result<blinds::Snapshot, blinds::Error> {
    let routes = Routes::only(blinds::Builder::WIRE_ROUTES);
    let (main, mut cp) = checkpoint_frame(routes, seconds);
    let branch = &main.metadata.header.replay_version.branch;
    let mut saved = blinds::SnapshotBuilder::new(branch, 0)?;
    let registry = blind_registry();
    let time = cp.frame_time_ms().unwrap();
    let mut active = field(4, BLIND_PATH, 2, "ActiveBlinds", 3_853_965_310);
    active.object_net_guid = Some(6);
    active.time_ms = time;
    let mut actor = open(4, Agent::Hunter.character_class());
    actor.time_ms = time;
    let changes = blind_changes(vec![write]);
    let fields = [active];
    cp.wire_counts
        .as_mut()
        .unwrap()
        .get_mut(Route::ActiveBlinds)
        .observe(&fields, &changes.value);
    saved.observe(
        &cp.metadata,
        ReplayRecords {
            schema: registry.packet_schema(),
            fields: &fields,
            actors: &[actor],
            wire_routes: routes,
            wire_values: Some(&[changes]),
            ..Default::default()
        },
    )?;
    cp.actor_rows = 1;
    cp.field_rows = 1;
    cp.packets = 1;
    saved.finish(&cp)
}

#[test]
fn a_saved_blind_must_have_its_own_base_even_when_the_main_timer_is_running() {
    let main = blind_history();
    let mut detached = blind_write();
    detached.causing_actor_net_guid = Some(0);
    let snapshot = saved_blind(0.625, detached).unwrap();
    assert_eq!(snapshot.entries().len(), 1);
    let comparison = main.compare(&snapshot, 0).unwrap();
    assert!(comparison.causer_cleared && comparison.current_agrees);
    assert_eq!(comparison.main.values.causing_actor_net_guid, 8);
    assert_eq!(snapshot.entries()[0].values.causing_actor_net_guid, 0);
    assert!(main.compare(&snapshot, 1).is_none());
    assert!(
        main.compare(&saved_blind(0.75, detached).unwrap(), 0)
            .is_none()
    );
    detached.initial_duration = None;
    assert_eq!(saved_blind(0.625, detached), Err(blinds::Error::Baseline));
}
