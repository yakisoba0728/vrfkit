use super::*;
use crate::gameplay::{
    RecordProvenance,
    actors::Actors,
    tests::{batch, declaration, group},
};
use crate::groups::{BOMB_PLAYER_STATE, GRENADIER};
use crate::{ActorRecord, FieldRecord, FieldValue, PacketSchema, ReplayRecords};
use vrf_schema::NetGuidCache;

fn write(ms: u32, index: u64, value: i32) -> Write {
    Write {
        position: Position {
            field_row_ordinal: index,
            source: RecordProvenance {
                time_ms: ms,
                packet_id: ms,
                channel_index: 2,
                actor_net_guid: 2,
                object_net_guid: None,
            },
        },
        value,
    }
}

#[test]
fn both_one_sided_cases_survive_and_acquired_only_can_grant_and_remove() {
    let mut p = Player::default();
    p.record(write(1, 10, 4), true).unwrap();
    p.record(write(1, 11, 4), false).unwrap();
    p.record(write(3, 12, 12), false).unwrap();
    p.record(write(5, 13, 1), true).unwrap();
    p.finish(Origin::Zero);
    let [a, b, c] = p.steps() else { panic!() };
    assert_eq!(p.step_at(0), None);
    assert_eq!(p.step_at(2), Some(a));
    assert_eq!(p.step_at(3), Some(b));
    assert_eq!(p.step_at(u32::MAX), Some(c));
    assert_eq!(
        a.change,
        Some(Change {
            grant: 4,
            removed: 0
        })
    );
    assert_eq!(b.held, None);
    assert_eq!(b.balance.held, Some(4));
    assert_eq!(
        b.change,
        Some(Change {
            grant: 8,
            removed: 8
        })
    );
    assert_eq!(c.acquired, None);
    assert_eq!(c.balance.acquired, Some(12));
    assert_eq!(
        c.change,
        Some(Change {
            grant: 0,
            removed: 3
        })
    );
    assert!(p.steps().iter().all(Step::consistent));
    p.finish(Origin::FirstWrite);
    assert_eq!(p.steps()[0].change, None);
    assert_eq!(p.steps()[1].change.unwrap().removed, 8);
}

#[test]
fn absent_first_counter_is_unknown_and_invalid_values_stay_signed() {
    for origin in [Origin::FirstWrite, Origin::Zero] {
        let mut p = Player::default();
        p.record(write(1, 1, 4), true).unwrap();
        p.record(write(2, 2, 6), false).unwrap();
        p.record(write(3, 3, -1), true).unwrap();
        p.record(write(4, 4, 4), false).unwrap();
        p.record(write(5, 5, i32::MAX), true).unwrap();
        p.record(write(6, 6, i32::MIN), true).unwrap();
        p.finish(origin);
        let [a, b, c, d, e, f] = p.steps() else {
            panic!()
        };
        assert_eq!(a.balance.acquired, None);
        assert_eq!(a.change, None);
        assert_eq!(b.change, None);
        assert_eq!(c.balance.held, Some(-1));
        assert_eq!(d.change.unwrap().grant, -2);
        assert_eq!(f.change.unwrap().removed, i64::from(u32::MAX));
        assert!([c, d, e, f].into_iter().all(|s| !s.consistent()));
    }
}

#[test]
fn duplicate_regressing_reordered_or_split_pairs_are_refused() {
    for (first, second, ms, row) in [
        (true, true, 1, 2),
        (false, false, 1, 2),
        (false, true, 1, 2),
        (true, false, 1, 3),
        (true, false, 0, 2),
    ] {
        let mut p = Player::default();
        p.record(write(1, 1, 4), first).unwrap();
        assert_eq!(
            p.record(write(ms, row, 4), second),
            Err(Error::Order { row })
        );
    }
    let mut p = Player::default();
    p.record(write(1, 1, 4), true).unwrap();
    let mut w = write(1, 2, 4);
    w.position.source.packet_id = 2;
    assert_eq!(p.record(w, false), Err(Error::Order { row: 2 }));
}

fn open(actor: u32, class: &str) -> ActorRecord {
    ActorRecord {
        packet_id: 1,
        actor_net_guid: actor,
        channel_index: actor,
        event: "open",
        class_path: Some(class.into()),
        ..Default::default()
    }
}

#[test]
fn native_clock_requires_a_live_pawn_and_stable_preceding_link() {
    let mut actors = Actors::default();
    for (actor, class) in [
        (2, GRENADIER),
        (4, BOMB_PLAYER_STATE),
        (6, BOMB_PLAYER_STATE),
    ] {
        actors.observe(&open(actor, class), |_| true);
    }
    let mut closed = open(4, BOMB_PLAYER_STATE);
    closed.event = "close";
    closed.time_ms = 40;
    closed.packet_id = 40;
    actors.observe(&closed, |_| true);
    let links = [(5, 4), (45, 6), (60, 0)].map(|(ms, player_state_net_guid)| Link {
        position: write(ms, ms.into(), 0).position,
        player_state_net_guid,
    });
    for (ms, expected) in [
        (4, None),
        (5, None),
        (6, Some(4)),
        (39, Some(4)),
        (40, None),
        (45, None),
        (46, Some(6)),
        (61, None),
    ] {
        assert_eq!(
            source::resolve(&actors, &links, ms).map(|l| l.player_state_net_guid),
            expected
        );
    }
    actors.observe(&open(2, GRENADIER), |_| true);
    assert!(source::resolve(&actors, &links, 12).is_none());
}

#[test]
fn three_declared_slot_bands_validate_actor_property_and_raw_value() {
    for (version, flag) in [("11.10", 212), ("12.05", 197), ("china-13.11", 200)] {
        for mutation in 0..=6 {
            let mut cache = NetGuidCache::new();
            let defs = [
                (flag, "bUltimateActive", 451_234_599),
                (flag + 1, "NumUltimatePoints", 3_828_482_062),
                (flag + 2, "TotalAcquiredUltimatePoints", 256_783_480),
            ];
            group(
                &mut cache,
                1,
                BOMB_PLAYER_STATE,
                &defs[..if mutation == 1 { 2 } else { 3 }],
            );
            let mut rows = defs.map(|(handle, n, crc)| {
                let active = handle == flag;
                let bytes = if active {
                    vec![1]
                } else {
                    5_i32.to_le_bytes().to_vec()
                };
                FieldRecord {
                    handle,
                    field_name: Some(n.into()),
                    compatible_checksum: Some(crc),
                    bit_count: if active { 1 } else { 32 },
                    value: FieldValue::None,
                    raw_bits: Some(bytes.into()),
                    ..declaration(1, 2, 0)
                }
            });
            match mutation {
                2 => rows[0].object_net_guid = Some(4),
                3 => rows[0].value = FieldValue::Bool(false),
                4 => rows[1].handle += 3,
                5 => rows[1].value = FieldValue::I64(7),
                6 => rows[1].channel_index += 1,
                _ => {}
            }
            let mut b = Builder {
                spawn: crate::gameplay::identity::spawn_slot(version),
                ..Default::default()
            };
            let result = b.records(ReplayRecords {
                fields: &rows,
                schema: PacketSchema(&cache),
                actors: &[open(2, BOMB_PLAYER_STATE)],
                ..batch(&[], &[])
            });
            assert_eq!(result.is_ok(), mutation == 0);
            if result.is_ok() {
                let p = &b.history.players[&2];
                assert_eq!(p.flag_at(998), None);
                assert!(p.flag_at(999).unwrap().active);
                assert_eq!(p.next_active(999), p.flag_at(999));
                assert_eq!(p.next_active(1000), None);
                assert_eq!(p.steps().len(), 1);
            }
        }
    }
}
