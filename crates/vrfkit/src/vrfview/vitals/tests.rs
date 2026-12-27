use super::*;
use crate::{
    ActorRecord, FieldValue,
    gameplay::tests::{batch, declaration, group},
    wire::{Observation, health},
};
use serde_json::{json, to_value};
use vrf_schema::{NetGuidCache, NetworkGuid};

fn project(v: Vitals) -> Timeline {
    let mut classes = Classes::default();
    for (id, path) in [
        (24, "/Game/Gear/HeavyArmorItem.HeavyArmorItem_C"),
        (26, "/Game/Gear/HeavyArmorItem.HeavyArmorItem_C"),
        (28, PLASMA),
    ] {
        classes.observe(&[ActorRecord {
            actor_net_guid: id,
            event: "open",
            class_path: Some(path.into()),
            ..Default::default()
        }]);
    }
    let players = Players {
        bodies: BTreeMap::from([(2, 1), (4, 2), (6, 1)]),
        ..Default::default()
    };
    let mut out = Timeline::default();
    v.finish(&players, &classes, &mut out);
    out
}

fn log(readings: &[(u32, u32, Reading)]) -> Vitals {
    let mut v = Vitals::default();
    for (i, &(t, item, reading)) in readings.iter().enumerate() {
        v.section(item, item + 40);
        v.writes.push(Write {
            t,
            ordinal: i as u64,
            packet: None,
            item,
            reading,
        });
    }
    v
}

fn life(body: Option<u32>, value: f64) -> Reading {
    Reading::Life {
        body,
        value: Some(value),
    }
}

fn slot(body: u32, item: u32) -> Reading {
    Reading::Slot {
        body,
        empty: item == 0,
    }
}

fn balances(out: &Timeline) -> Vec<(u32, u32, Option<f64>)> {
    out.states
        .iter()
        .filter_map(|s| match s.change {
            Change::Armor(v) => Some((s.t, s.p, v)),
            _ => None,
        })
        .collect()
}

#[test]
fn slot_precedes_owner_hints_and_neither_a_detached_nor_an_old_body_can_supply_life() {
    let out = project(log(&[
        (1, 24, Reading::Owner(Some(2))),
        (2, 24, life(None, 50.)),
        (3, 24, slot(2, 24)),
        (4, 24, Reading::Owner(None)),
        (4, 24, life(Some(2), 31.)),
        (5, 26, slot(2, 26)),
        (5, 24, Reading::Owner(Some(2))),
        (5, 24, life(Some(2), 11.)),
        (5, 26, life(Some(6), 12.)),
        (5, 26, life(Some(2), 13.)),
        (6, 26, slot(4, 26)),
        (7, 26, life(Some(2), 14.)),
        (7, 26, life(Some(4), 15.)),
    ]));
    assert_eq!(
        balances(&out),
        [
            (1, 1, None),
            (2, 1, Some(50.)),
            (4, 1, None),
            (5, 1, None),
            (5, 1, Some(13.)),
            (6, 1, None),
            (6, 2, None),
            (7, 2, Some(15.)),
        ]
    );
    assert_eq!(out.diagnostics["unplacedArmorLife"], 4);
}

#[test]
fn reset_requires_fresh_attachment_and_body_replacement_invalidates_the_slot() {
    for replaced in [true, false] {
        let mut v = log(&[
            (1, 24, slot(2, 24)),
            (2, 24, life(Some(2), 45.)),
            (4, 24, life(Some(2), 33.)),
            (5, 24, Reading::Owner(Some(2))),
            (6, 24, life(Some(2), 10.)),
        ]);
        v.forget(3, 0, 2, replaced);
        let mut expected = vec![(1, 1, None), (2, 1, Some(45.)), (3, 1, None)];
        if !replaced {
            expected.extend([(5, 1, None), (6, 1, Some(10.))]);
        }
        let out = project(v);
        assert_eq!(balances(&out), expected);
        assert_eq!(
            out.diagnostics["unplacedArmorLife"],
            if replaced { 2 } else { 1 }
        );
    }
}

#[test]
fn same_tick_balances_stop_at_the_earlier_of_clear_or_reset() {
    let omitted = Reading::Life {
        body: None,
        value: None,
    };
    for clear in [false, true] {
        let mut v = log(&[
            (1, 24, slot(2, 24)),
            (2, 24, life(Some(2), 35.)),
            (
                2,
                24,
                if clear {
                    Reading::Owner(None)
                } else {
                    life(Some(2), 0.)
                },
            ),
            (2, 24, if clear { life(Some(2), 0.) } else { omitted }),
            (2, 24, life(Some(2), 12.)),
        ]);
        v.writes.last_mut().unwrap().ordinal = 5;
        v.forget(2, 4, 2, false);
        let out = project(v);
        let mut expected = vec![(1, 1, None), (2, 1, Some(35.))];
        if !clear {
            expected.push((2, 1, Some(0.)));
        }
        expected.push((2, 1, None));
        assert_eq!(balances(&out), expected);
        assert_eq!(out.diagnostics["unplacedArmorLife"], 1 + u64::from(clear));
    }
}

#[test]
fn restoring_an_owner_requires_the_same_body_and_retained_slot() {
    let out = project(log(&[
        (1, 24, slot(2, 24)),
        (2, 24, Reading::Owner(None)),
        (3, 24, Reading::Owner(Some(6))),
        (3, 24, life(Some(6), 30.)),
        (4, 24, Reading::Owner(Some(2))),
        (4, 24, life(Some(2), 40.)),
        (5, 0, slot(2, 0)),
        (6, 24, Reading::Owner(Some(2))),
        (6, 24, life(Some(2), 50.)),
    ]));
    assert_eq!(
        balances(&out),
        [
            (1, 1, None),
            (2, 1, None),
            (4, 1, None),
            (4, 1, Some(40.)),
            (5, 1, Some(0.))
        ]
    );
    assert_eq!(out.diagnostics["unplacedArmorLife"], 2);
}

#[test]
fn purchase_can_take_only_same_tick_item_life_and_depletion_outlives_an_omitted_value() {
    let omitted = Reading::Life {
        body: None,
        value: None,
    };
    let mut v = log(&[
        (1, 24, life(None, 44.)),
        (2, 24, slot(2, 24)),
        (3, 26, life(None, 45.)),
        (3, 26, slot(2, 26)),
        (3, 26, life(Some(2), 0.)),
        (3, 26, omitted),
        (4, 26, omitted),
        (5, 0, slot(2, 0)),
        (6, 26, life(Some(2), 12.)),
    ]);
    v.writes.reverse();
    let out = project(v);
    assert_eq!(
        balances(&out),
        [
            (2, 1, None),
            (3, 1, Some(45.)),
            (3, 1, Some(0.)),
            (4, 1, None),
            (5, 1, Some(0.))
        ]
    );
    assert_eq!(out.diagnostics["unplacedArmorLife"], 3);
}

#[test]
fn a_plasma_pool_requires_an_exact_actor_double_and_one_section() {
    let mut cache = NetGuidCache::new();
    let crc = 2_095_197_785;
    group(
        &mut cache,
        1,
        PLASMA,
        &[(14, "CurrentRegenPool", crc), (15, "CurrentRegenPool", crc)],
    );
    for case in 0..=7 {
        let mut v = log(&[(2, 28, slot(2, 28))]);
        for (ordinal, (ms, handle, value)) in
            [(1, 14, 12.25_f64), (3, 15, 0.)].into_iter().enumerate()
        {
            let mut r = FieldRecord {
                time_ms: ms,
                handle,
                group_path: PLASMA.into(),
                field_name: Some("CurrentRegenPool".into()),
                compatible_checksum: Some(crc),
                raw_bits: Some(value.to_le_bytes().to_vec().into()),
                bit_count: 64,
                value: FieldValue::F64(value),
                ..declaration(1, 28, 0)
            };
            match case {
                1 => r.compatible_checksum = Some(crc + 1),
                2 => r.bit_count = 63,
                3 => r.value = FieldValue::F64(1.),
                4 => r.object_net_guid = Some(4),
                5 => r.group_path = "PlasmaArmorItem".into(),
                6 => v.section(28, 72),
                7 => r.handle = 16,
                _ => (),
            }
            v.pool(PacketSchema(&cache), &r, ordinal as u64);
        }
        let out = project(v);
        let pools: Vec<_> = out
            .states
            .iter()
            .filter_map(|s| match s.change {
                Change::RegenPool(v) => Some((s.t, s.p, v)),
                _ => None,
            })
            .collect();
        if case == 0 {
            assert_eq!(pools, [(2, 1, 12.25), (3, 1, 0.)]);
        } else {
            assert!(pools.is_empty());
        }
    }
}

#[test]
fn observed_body_sections_must_have_the_right_outer_and_category() {
    let mut cache = NetGuidCache::new();
    let mut changes = Vec::new();
    for (section, name, owner) in [
        (10, "HealthDamageSection", 2),
        (12, "OverhealDamageSection", 2),
        (14, "DamageSection_Vampire_Q_BloodArmor", 2),
        (16, "OverhealDamageSection", 4),
        (18, "ShieldDamageSection", 2),
        (20, "AttachedDamageSection", 24),
    ] {
        cache
            .set_net_guid_path(section, name, Some(NetworkGuid(owner)))
            .unwrap();
        changes.push(health::Change {
            component_net_guid: section,
            life_result: section as f32,
            delta_life: 1.,
            alive_after_change: true,
        });
    }
    let call = health::Call {
        rpc_bits: 0,
        parameter_bits: 0,
        parameter_count: 1,
        update: health::Update::SectionLifeChange(health::SectionLifeChange {
            character: 2,
            alive_on_server: true,
            net_timestamp: 0.,
            respawn_number: 0,
            life_change_event_index: 0,
            changes,
        }),
    };
    let obs = Observation {
        fields: 0..1,
        route: Route::SectionLifeChange,
        value: Ok(Value::Health(call)),
    };
    let mut v = Vitals::default();
    v.slot(998, 1, 2, Some(24));
    v.observe(
        ReplayRecords {
            schema: PacketSchema(&cache),
            fields: &[declaration(1, 2, 0)],
            wire_values: Some(&[obs]),
            ..batch(&[], &[])
        },
        8,
    );
    let out = project(v);
    assert_eq!(
        to_value(&out.states[2..]).unwrap(),
        json!([
            {"t":999,"p":1,"hp":10.},{"t":999,"p":1,"overheal":12.},
            {"t":999,"p":1,"overheal":14.},{"t":999,"p":1,"armor":20.}
        ])
    );
}
