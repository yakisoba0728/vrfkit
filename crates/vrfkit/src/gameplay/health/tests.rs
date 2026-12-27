use super::*;
use crate::ReplayReader;
use crate::gameplay::tests::{batch, declaration, group};
use crate::groups::BOMB_PLAYER_STATE;
use crate::{ActorRecord, FieldRecord, FieldValue, NetGuidRecord, PacketSchema};
use std::convert::Infallible;
use vrf_schema::NetGuidCache;

const HERO: &str = "/Game/Characters/Vampire/Vampire_PC.Vampire_PC_C";
const ABILITY: &str =
    "/Game/Characters/Vampire/S0/Ability_Q/Ability_Vampire_Q_Heal.Ability_Vampire_Q_Heal_C";

fn section(id: u32, life: f32, delta: f32) -> Change {
    Change {
        component_net_guid: id,
        life_result: life,
        delta_life: delta,
        alive_after_change: true,
    }
}

fn heal(life: f32) -> Update {
    Update::Heal(health::Heal {
        heal_taken: 1.,
        change: section(10, life, 1.),
        event_instigator: Some(6),
        event_instigator_pawn: Some(2),
        heal_causer: Some(8),
        placed_actor: None,
    })
}

fn broadcast(index: i32, items: &[(u32, f32)]) -> Update {
    Update::SectionLifeChange(health::SectionLifeChange {
        character: 2,
        net_timestamp: index as f32,
        respawn_number: 3,
        life_change_event_index: index,
        alive_on_server: true,
        changes: items.iter().map(|&(id, v)| section(id, v, 0.5)).collect(),
    })
}

fn at(packet: u32) -> RecordProvenance {
    RecordProvenance {
        time_ms: packet * 100,
        packet_id: packet,
        channel_index: 2,
        actor_net_guid: 2,
        object_net_guid: Some(4),
    }
}

fn value(update: Update) -> health::Call {
    health::Call {
        rpc_bits: 41,
        parameter_bits: 16,
        parameter_count: 1,
        update,
    }
}

fn call(packet: u32, update: Update) -> Call {
    let start = u64::from(packet) * 10;
    Call {
        source: at(packet),
        fields: start..start + 2,
        route: route(&update),
        result: Ok(value(update)),
        amount_residual: None,
        balances: 0..0,
    }
}

fn history(calls: Vec<Call>) -> History {
    let mut h = History {
        calls,
        ..History::default()
    };
    h.compare(&[NetGuidRecord {
        net_guid: 10,
        path: "Section".into(),
        outer_net_guid: Some(2),
    }]);
    h
}

#[test]
fn compare_both_signs_and_keep_mismatches_without_accumulating_health() {
    let decay = Update::OverhealDecay(health::OverhealDecay {
        decay_applied: 0.25,
        change: section(10, 6.5, 0.5),
        event_instigator: 6,
        event_instigator_pawn: 2,
        decay_causer: 8,
    });
    let h = history(vec![call(1, heal(5.)), call(2, heal(7.)), call(3, decay)]);
    let [a, b, c] = h.balances() else { panic!() };
    assert_eq!(a.section_path.as_deref(), Some("Section"));
    assert_eq!((a.section_outer_net_guid, a.previous), (Some(2), None));
    assert_eq!((b.previous, b.residual), (Some(0), Some(-1.)));
    assert_eq!(b.section.life_result, 7.);
    assert_eq!(c.change_for_comparison, -0.5);
    assert_eq!(c.section.delta_life, 0.5);
    assert_eq!((c.residual, c.opposite_residual), (Some(0.), Some(1.)));
    assert_eq!(
        (c.prior_to_previous, c.prior_to_previous_residual),
        (Some(0), Some(-2.))
    );
    assert_eq!(h.calls()[2].amount_residual, Some(-0.25));
    assert_eq!(h.coverage.different_amounts, 1);
    assert_eq!((h.coverage.balanced, h.coverage.prior_sections), (1, 2));
}

#[test]
fn repeated_or_null_references_never_seed_history() {
    let repeated = broadcast(4, &[(10, 1.), (10, 2.), (0, 3.)]);
    let h = history(vec![
        call(1, heal(4.)),
        call(2, repeated),
        call(3, heal(3.)),
    ]);
    assert!(h.balances().iter().all(|b| b.previous.is_none()));
    assert_eq!(h.calls()[1].balances, 1..4);
    assert!(h.balances()[1..3].iter().all(|b| b.repeated_reference));
    assert_eq!(h.balances()[3].section.component_net_guid, 0);
    assert!(h.balances()[3].section_path.is_none());
}

#[test]
fn discontinuities_stop_comparisons_and_a_refusal_clears_the_actor() {
    for mode in 0..7 {
        let mut a = call(1, heal(2.));
        let mut b = call(2, heal(3.));
        match mode {
            0 => a.source.actor_net_guid = 12,
            1 => a.source.channel_index = 12,
            2 => a.source.object_net_guid = Some(6),
            3 => a.source.packet_id = 4,
            4 => a.source.time_ms = 400,
            5 => a.fields = 13..24,
            _ => b.result = Err(wire::Error::Health),
        }
        let h = history(vec![a, b, call(3, heal(4.))]);
        assert_eq!(h.balances()[1].previous, None, "{mode}");
        assert_eq!(h.balances().last().unwrap().prior_to_previous, None);
    }
}

#[test]
fn sweeps_require_distinct_leaders_matching_sets_and_consecutive_indices() {
    let mut calls = vec![
        call(1, broadcast(10, &[(10, 9.), (12, 8.), (14, 7.)])),
        call(2, broadcast(11, &[(12, 8.), (10, 9.), (14, 7.)])),
        call(3, broadcast(12, &[(14, 6.), (12, 8.), (10, 8.)])),
        call(4, broadcast(i32::MAX, &[(12, 8.), (10, 9.), (14, 7.)])),
        call(5, broadcast(i32::MIN, &[(10, 9.), (12, 8.), (14, 7.)])),
    ];
    for c in &mut calls {
        c.source.time_ms = 100;
    }
    let h = history(calls.clone());
    let [s] = h.sweeps() else { panic!() };
    assert_eq!(s.calls, [0, 1, 2]);
    assert!(s.complete);
    assert_eq!(s.changed_sections, [10, 14]);
    assert_eq!(
        (h.coverage.complete_sweeps, h.coverage.changing_sweeps),
        (1, 1)
    );
    for variant in [
        broadcast(12, &[(10, 1.), (12, 2.), (14, 3.)]),
        broadcast(12, &[(14, 1.), (12, 2.), (16, 3.)]),
        broadcast(13, &[(14, 1.), (12, 2.), (10, 3.)]),
    ] {
        calls[2].result = Ok(value(variant));
        let h = history(calls.clone());
        let [s] = h.sweeps() else { panic!() };
        assert_eq!(s.calls, [0, 1]);
        assert!(!s.complete);
        assert!(s.changed_sections.is_empty());
    }
}

fn write(id: u32, row: u64, kind: EvidenceKind, guid: u32) -> Evidence {
    Evidence {
        row_ordinal: row,
        source: RecordProvenance {
            actor_net_guid: id,
            object_net_guid: None,
            ..at(0)
        },
        kind,
        value: Some(EvidenceValue::Reference(guid)),
    }
}

fn clock(packet: u32, row: u64, time: f32) -> Evidence {
    let mut e = write(2, row, EvidenceKind::TransformTime, 0);
    e.source.packet_id = packet;
    e.source.time_ms = 100;
    e.value = Some(EvidenceValue::TransformTime(time));
    e
}

#[test]
fn same_millisecond_calls_need_every_clock_to_alternate_in_both_orders() {
    for mode in 0..7 {
        let mut calls = vec![call(1, heal(1.)), call(3, heal(2.))];
        calls[1].source.time_ms = 100;
        let mut h = history(calls);
        h.evidence = vec![clock(2, 15, 2.), clock(4, 35, 2.5)];
        match mode {
            1 => h.evidence[0].source.packet_id = 3,
            2 => h.evidence[0].value = None,
            3 => h.evidence[1].row_ordinal = 31,
            4 => h.evidence[1].value = h.evidence[0].value,
            5 => h.evidence[1].source.channel_index += 1,
            6 => h.evidence[0].source.packet_id = 1,
            _ => (),
        }
        h.link(&Actors::default());
        h.compare_intervals();
        let [interval] = h.intervals() else { panic!() };
        assert_eq!(interval.per_replay_second(), None);
        assert_eq!(interval.per_net_second(), None);
        assert_eq!(interval.per_transform_second(), (mode == 0).then_some(2.));
        assert_eq!(h.coverage.alternating_clocks, if mode == 0 { 2 } else { 0 });
        assert_eq!(h.coverage.ambiguous_clocks, if mode == 0 { 0 } else { 2 });
        assert_eq!(
            h.links()[0].clock.rows,
            [15, if mode == 3 { 31 } else { 35 }]
        );
    }
}

#[test]
fn intervals_require_the_actual_previous_section_and_the_same_source() {
    let mut other = call(3, heal(3.));
    let Update::Heal(change) = &mut other.result.as_mut().unwrap().update else {
        panic!()
    };
    change.heal_causer = Some(100);
    let mut h = history(vec![
        call(1, heal(1.)),
        call(2, heal(2.)),
        other,
        call(4, broadcast(12, &[(12, 10.), (10, 1.)])),
        call(5, heal(4.)),
        call(6, broadcast(14, &[(10, 3.5), (12, 10.)])),
        call(7, broadcast(15, &[(10, 3.), (12, 10.)])),
    ]);
    h.link(&Actors::default());
    h.compare_intervals();
    let [a, b] = h.intervals() else {
        panic!("{:?}", h.intervals())
    };
    assert_eq!(
        (a.call, a.previous, a.per_replay_second()),
        (1, 0, Some(10.))
    );
    assert_eq!(
        (b.call, b.previous, b.net_seconds, b.per_net_second()),
        (6, 5, Some(1.), Some(-0.5))
    );
    assert_eq!(b.balance_difference, -0.5);
}

fn open(id: u32, class: &str) -> ActorRecord {
    ActorRecord {
        event: "open",
        actor_net_guid: id,
        channel_index: id,
        class_path: Some(class.into()),
        ..ActorRecord::default()
    }
}

#[test]
fn reciprocal_owners_must_name_a_separate_dynamic_controller() {
    use EvidenceKind::*;

    let mut actors = Actors::default();
    actors.observe(&open(2, HERO), |_| true);
    actors.observe(&open(12, BOMB_PLAYER_STATE), |_| true);
    for id in [0, 2, 3, 12, 6] {
        let mut update = heal(4.);
        let Update::Heal(h) = &mut update else {
            unreachable!()
        };
        h.event_instigator = Some(id);
        let mut history = history(vec![call(1, update)]);
        history.evidence = vec![
            write(2, 0, PlayerState, 12),
            write(12, 1, SpawnedCharacter, 2),
            write(2, 2, Owner, id),
            write(12, 3, Owner, id),
        ];
        history.link(&actors);
        let link = &history.links()[0];
        assert!(link.sender.is_some());
        assert_eq!(
            link.controller.map(|c| c.controller_net_guid),
            (id == 6).then_some(id)
        );
    }
}

#[test]
fn invalid_later_write_shadows_old_evidence_and_only_breaks_the_dependent_links() {
    use EvidenceKind::*;
    for invalid in 0..8 {
        let mut actors = Actors::default();
        for (id, path) in [
            (2, HERO),
            (8, ABILITY),
            (12, BOMB_PLAYER_STATE),
            (14, BOMB_PLAYER_STATE),
        ] {
            actors.observe(&open(id, path), |_| true);
        }
        let mut h = history(vec![call(1, heal(4.))]);
        h.evidence = vec![
            write(2, 0, PlayerState, 12),
            write(12, 1, SpawnedCharacter, 2),
            write(2, 2, Owner, 6),
            write(12, 3, Owner, 6),
            write(8, 4, Owner, 2),
            write(8, 5, Instigator, 2),
        ];
        match invalid {
            0..6 => {
                let mut bad = h.evidence[invalid];
                bad.row_ordinal = 6;
                bad.value = None;
                h.evidence.push(bad);
            }
            6 => h.evidence.push(write(14, 6, SpawnedCharacter, 2)),
            _ => (),
        }
        h.evidence.push(write(2, 11, PlayerState, 14));
        h.link(&actors);
        let [link] = h.links() else { panic!() };
        assert_eq!(link.recipient, link.sender);
        assert_eq!(link.sender.is_some(), !matches!(invalid, 0 | 1 | 6));
        assert_eq!(link.controller.is_some(), matches!(invalid, 4 | 5 | 7));
        assert_eq!(link.origin.is_some(), !matches!(invalid, 4 | 5));
        if let Some(origin) = &link.origin {
            assert_eq!(origin.ability_net_guid, 8);
            assert_eq!(origin.steps[0].opened_actor_ordinal, 1);
        }
    }
}

fn replay() -> ReplaySummary {
    let mut summary = ReplayReader
        .read_with_options(
            &vrf_testkit::replay_preamble(),
            ReadOptions::default().with_wire_routes(Builder::WIRE_ROUTES),
            |_| Ok::<(), Infallible>(()),
        )
        .unwrap();
    summary.metadata.header.replay_version.branch = "++Ares-Core+release-13.11".into();
    summary
}

fn start(summary: &ReplaySummary) -> Builder {
    let mut builder = Builder::default();
    builder
        .observe(&ReplayEvent::Metadata(&summary.metadata))
        .unwrap();
    builder
}

fn evidence_row(actor: u32, class: &str, name: &str, h: u32, crc: u32, value: u32) -> FieldRecord {
    FieldRecord {
        group_path: class.into(),
        field_name: Some(name.into()),
        handle: h,
        compatible_checksum: Some(crc),
        ..declaration(0, actor, value)
    }
}

#[test]
fn a_callback_carries_real_physical_ordinals_and_raw_evidence_must_match() {
    let mut cache = NetGuidCache::new();
    let time = "ReplayLastTransformUpdateTimeStamp";
    group(
        &mut cache,
        1,
        HERO,
        &[(14, "PlayerState", 3964024390), (26, time, 1381193882)],
    );
    group(
        &mut cache,
        2,
        BOMB_PLAYER_STATE,
        &[(198, "SpawnedCharacter", 1413303948)],
    );
    let actors = [open(2, HERO), open(12, BOMB_PLAYER_STATE)];
    for case in 0..5 {
        let mut fields = [
            evidence_row(2, HERO, "PlayerState", 14, 3964024390, 12),
            evidence_row(
                12,
                BOMB_PLAYER_STATE,
                "SpawnedCharacter",
                198,
                1413303948,
                2,
            ),
            evidence_row(
                2,
                "Damage",
                "MulticastNotifyHeal.HealTaken",
                6,
                1894010429,
                0,
            ),
            FieldRecord {
                value: FieldValue::F64(0.25),
                raw_bits: Some(0.25_f32.to_le_bytes().as_slice().into()),
                bit_count: 32,
                ..evidence_row(2, HERO, time, 26, 1381193882, 0)
            },
        ];
        fields[2].object_net_guid = Some(4);
        match case {
            1 => fields[0].value = FieldValue::I64(13),
            2 => fields[1].handle = 195,
            3 => fields[3].value = FieldValue::F64(-0.25),
            4 => fields[3].object_net_guid = Some(16),
            _ => (),
        }
        let obs = wire::Observation {
            fields: 2..3,
            route: Route::Heal,
            value: Ok(Value::Health(value(heal(7.)))),
        };
        let records = ReplayRecords {
            schema: PacketSchema(&cache),
            fields: &fields,
            actors: &actors,
            wire_routes: Routes::ALL,
            wire_values: Some(std::slice::from_ref(&obs)),
            ..batch(&[], &[])
        };
        let mut summary = replay();
        let mut builder = start(&summary);
        builder.observe(&ReplayEvent::Records(records)).unwrap();
        summary.field_rows = 4;
        summary.actor_rows = 2;
        summary.packets = 1;
        summary
            .wire_counts
            .as_mut()
            .unwrap()
            .get_mut(Route::Heal)
            .observe(&fields[2..3], &obs.value);
        let history = builder.finish(&summary).unwrap();
        let link = &history.links()[0];
        assert_eq!(history.calls()[0].fields, 2..3);
        assert_eq!(history.coverage.rejected_writes, u64::from(case != 0));
        assert_eq!(
            link.recipient.map(|b| b.spawned_row_ordinal),
            (!matches!(case, 1 | 2)).then_some(1)
        );
        assert_eq!(
            link.clock.reading.map(|r| r.row_ordinal),
            (case < 3).then_some(3)
        );
        assert_eq!(history.coverage.missing_clocks, u64::from(case >= 3));
    }
}

#[test]
fn missing_routes_dropped_batches_and_invalid_metadata_fail_closed() {
    let mut summary = replay();
    let mut builder = start(&summary);
    let empty = batch(&[], &[]);
    assert_eq!(
        builder.observe(&ReplayEvent::Records(empty)),
        Err(Error::MissingWire)
    );
    assert_eq!(
        builder.observe(&ReplayEvent::Metadata(&summary.metadata)),
        Err(Error::MissingWire)
    );
    assert_eq!(builder.finish(&summary), Err(Error::MissingWire));
    for field in 0..4 {
        let mut summary = replay();
        let builder = start(&summary);
        match field {
            0 => summary.field_rows += 1,
            1 => summary.actor_rows += 1,
            2 => {
                summary
                    .wire_counts
                    .as_mut()
                    .unwrap()
                    .get_mut(Route::DamagePoint)
                    .observed += 1
            }
            _ => summary.metadata.header.replay_version.branch.clear(),
        }
        assert_eq!(builder.finish(&summary), Err(Error::Incomplete));
    }
    summary.metadata.header.replay_version.branch = "++Ares-Core+release-13.12".into();
    assert_eq!(
        Builder::default().observe(&ReplayEvent::Metadata(&summary.metadata)),
        Err(Error::Unsupported)
    );
}

#[test]
fn a_refusal_stays_local_but_an_inconsistent_batch_poisons_observation() {
    for case in 0..5 {
        let mut summary = replay();
        let mut builder = start(&summary);
        let mut fields = [declaration(0, 2, 0), declaration(0, 2, 0)];
        let mut obs = wire::Observation {
            route: Route::Heal,
            fields: 0..1,
            value: Err(wire::Error::Health),
        };
        match case {
            1 => obs.fields = 0..0,
            2 => obs.fields = 0..3,
            3 => fields[1].packet_id = 3,
            4 => obs.value = Ok(Value::Health(value(heal(2.)))),
            _ => (),
        }
        let packet = ReplayRecords {
            fields: &fields,
            wire_routes: Routes::ALL,
            wire_values: Some(std::slice::from_ref(&obs)),
            ..batch(&[], &[])
        };
        let result = builder.observe(&ReplayEvent::Records(packet));
        if case != 0 {
            let expected = if case == 4 {
                Error::Actor
            } else {
                Error::Incomplete
            };
            assert_eq!(result, Err(expected));
            assert_eq!(builder.finish(&summary), Err(expected));
            continue;
        }
        result.unwrap();
        summary.packets = 1;
        summary.field_rows = 2;
        summary
            .wire_counts
            .as_mut()
            .unwrap()
            .get_mut(Route::Heal)
            .observe(&fields[..1], &obs.value);
        let h = builder.finish(&summary).unwrap();
        assert_eq!(h.coverage.rejected_calls, 1);
        assert!(h.links().is_empty() && h.balances().is_empty());
        assert_eq!(h.calls()[0].result, Err(wire::Error::Health));
    }
}

#[test]
fn a_lost_actor_member_name_invalidates_the_previous_link_at_that_slot() {
    let mut cache = NetGuidCache::new();
    group(&mut cache, 1, HERO, &[(14, "PlayerState", 3964024390)]);
    let actors = [open(2, HERO)];
    for name in [None, Some("Renamed"), Some("Owner")] {
        let mut fields = [
            evidence_row(2, HERO, "PlayerState", 14, 3964024390, 12),
            evidence_row(2, HERO, "PlayerState", 14, 3964024390, 14),
        ];
        fields[1].field_name = name.map(Into::into);
        let mut b = start(&replay());
        let packet = ReplayRecords {
            schema: PacketSchema(&cache),
            fields: &fields,
            actors: &actors,
            wire_values: Some(&[]),
            wire_routes: Routes::ALL,
            ..batch(&[], &[])
        };
        b.observe(&ReplayEvent::Records(packet)).unwrap();
        let [first, last] = b.history.evidence() else {
            panic!("missing invalidation")
        };
        assert_eq!(first.value, Some(EvidenceValue::Reference(12)));
        assert_eq!(last.kind, EvidenceKind::PlayerState);
        assert_eq!(last.value, None);
    }
}

#[test]
fn assist_identities_require_active_player_state_and_instance_roles() {
    let mut actors = Actors::default();
    let item = open(4, "/Game/Test/Equipment.Equipment_C");
    for row in [open(8, HERO), open(2, BOMB_PLAYER_STATE), item.clone()] {
        actors.observe(&row, |_| true);
    }
    let mut a = health::Assist {
        values: health::AssistValues {
            assist_type: 1,
            player_state_net_guid: 2,
            equippable: Some(health::Equippable::Instance(4)),
            tag_index: None,
        },
        equippable_class: None,
        equippable_package: None,
        tag_name: None,
    };
    let before = AssistSource::resolve(&actors, at(1), 3, 0, &a);
    assert_eq!(before.player_state_open_ordinal, Some(1));
    assert_eq!(before.equippable_open_ordinal, Some(2));
    assert_eq!(before.equippable_path, item.class_path);
    actors.observe(
        &ActorRecord {
            event: "close",
            packet_id: 2,
            time_ms: 200,
            ..item
        },
        |_| true,
    );
    a.values.player_state_net_guid = 8;
    let after = AssistSource::resolve(&actors, at(3), 3, 0, &a);
    assert_eq!(
        (
            after.player_state_open_ordinal,
            after.equippable_open_ordinal
        ),
        (None, None)
    );
    a.values.equippable = Some(health::Equippable::Class(31));
    a.equippable_class = Some("Equipment_C".into());
    let class = AssistSource::resolve(&actors, at(3), 3, 0, &a);
    assert_eq!(class.equippable_open_ordinal, None);
    assert_eq!(class.equippable_path, a.equippable_class);
}

#[test]
fn an_intermediate_projectile_can_have_closed_but_the_ability_must_still_be_live() {
    use EvidenceKind::{Instigator, Owner};
    let paths = [
        "/Game/Characters/Phoenix/Phoenix_PC.Phoenix_PC_C",
        "/Game/Characters/Phoenix/S0/Ability_Q/Production/GameObject_Phoenix_Q_FlameWallManager_Production.GameObject_Phoenix_Q_FlameWallManager_Production_C",
        "/Game/Characters/Phoenix/S0/Ability_Q/Production/Projectile_Phoenix_Q_FlameWall_ThroughWall.Projectile_Phoenix_Q_FlameWall_ThroughWall_C",
        "/Game/Characters/Phoenix/S0/Ability_Q/Production/Ability_Phoenix_Q_FireballWall_Production.Ability_Phoenix_Q_FireballWall_Production_C",
    ];
    for (closed, valid) in [(10, true), (12, false), (8, false)] {
        let mut actors = Actors::default();
        for (id, path) in [2, 8, 10, 12].into_iter().zip(paths) {
            actors.observe(&open(id, path), |_| true);
        }
        actors.observe(
            &ActorRecord {
                event: "close",
                time_ms: 100,
                packet_id: 1,
                class_path: None,
                ..open(closed, "")
            },
            |_| true,
        );
        let mut h = history(vec![call(2, heal(5.))]);
        for (id, owner) in [(8, 10), (10, 12), (12, 2)] {
            let ordinal = h.evidence.len() as u64;
            h.evidence.push(write(id, ordinal, Owner, owner));
            h.evidence.push(write(id, ordinal + 1, Instigator, 2));
        }
        h.link(&actors);
        let origin = &h.links()[0].origin;
        assert_eq!(origin.is_some(), valid);
        if let Some(o) = origin {
            assert_eq!(o.ability_net_guid, 12);
            assert_eq!(o.steps[1].prior_close_actor_ordinal, Some(4));
        }
    }
}
