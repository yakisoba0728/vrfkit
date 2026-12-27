use super::*;
use crate::gameplay::{
    MatchBuilder, RosterBuilder,
    tests::{batch, declaration, packed, subject},
};
use crate::{FieldValue, ReplayEvent, ReplayReader, ReplayRecords};
use vrf_testkit::replay_preamble;

const ITEM: u32 = 8;
const BOT: u32 = 12;
const BODY: u32 = 22;
const OLD: u32 = 20;

fn actor(id: u32, class: &str, event: &'static str, t: u32) -> ActorRecord {
    ActorRecord {
        actor_net_guid: id,
        class_path: Some(class.into()),
        event,
        time_ms: t,
        packet_id: t,
        ..ActorRecord::default()
    }
}

fn row(name: &str, t: u32, value: u32) -> FieldRecord {
    let (group, guid, handle, checksum) = match name {
        "Owner" => (BOMB, ITEM, 11, 1_022_089_157),
        "Instigator" => (PROXY, BOT, 13, 220_456_479),
        "CurrentEquippable" => (ARES_INVENTORY, BODY, 28, 1_729_235_497),
        "NewCurrentEquippable" => (ARES_INVENTORY, BODY, 22, 3_387_035_138),
        _ => unreachable!(),
    };
    FieldRecord {
        time_ms: t,
        group_path: group.into(),
        handle,
        field_name: Some(name.into()),
        compatible_checksum: Some(checksum),
        object_net_guid: (group == ARES_INVENTORY).then_some(28),
        ..declaration(t, guid, value)
    }
}

fn roster() -> Roster {
    let mut b = RosterBuilder::default();
    b.observe(&ReplayEvent::Records(ReplayRecords {
        fields: &[
            subject(40, "a"),
            declaration(1, 40, OLD),
            declaration(2, 40, BODY),
            declaration(3, 40, 0),
            declaration(3, 42, 24), // missing subject
        ],
        ..batch(&[], &[])
    }))
    .unwrap();
    b.finish().unwrap()
}

fn builder() -> Builder {
    let mut b = Builder::default();
    b.actor(&actor(ITEM, BOMB, "open", 1), 0);
    b.actor(&actor(BOT, PROXY, "open", 2), 1);
    b
}

fn fields(b: &mut Builder, rows: &[FieldRecord]) {
    for (ordinal, row) in rows.iter().enumerate() {
        b.field(row, ordinal as u64).unwrap();
    }
}

#[test]
fn explicit_owner_writes_keep_order_ties_and_the_last_observed_body() {
    let mut b = builder();
    fields(
        &mut b,
        &[
            row("Owner", 40, BODY),
            row("Owner", 10, OLD),
            row("Owner", 20, BODY),
            row("Owner", 20, BODY),
        ],
    );
    let starts = [(20, 3), (20, 4)].map(|(time_ms, round_number)| RoundStart {
        event_row_ordinal: u64::from(round_number),
        time_ms,
        round_number,
    });
    let c = b.finish(&roster(), &starts).unwrap();
    assert_eq!(c.owner_writes, 4);
    assert_eq!(c.intervals.len(), 4);
    assert_eq!(c.intervals[0].owner_field_row, 1);
    assert_eq!(c.intervals[0].round_number, None);
    assert_eq!(c.intervals[1].round_number, Some(4));
    assert_eq!(c.intervals[1].to_ms, Some(20));
    assert_eq!(c.intervals[2].owner_field_row, 3);
    assert_eq!(c.intervals[3].to_ms, None);
    assert!(c.carrier_at(9).is_none());
    let old = c.carrier_at(10).unwrap().holder.carrier().unwrap();
    assert_eq!((old.earlier_body, old.player_state_net_guid), (true, 40));
    assert!(c.carrier_at(20).is_none()); // different pawns even for the same state
    assert!(
        !c.carrier_at(21)
            .unwrap()
            .holder
            .carrier()
            .unwrap()
            .earlier_body
    );
    assert_eq!(c.carrier_at(40), Some(&c.intervals[3]));
    assert_eq!(c.carrier_at(u32::MAX), Some(&c.intervals[3]));
}

#[test]
fn proxy_requires_an_earlier_write_and_splits_only_when_the_carrier_changes() {
    let mut b = builder();
    fields(
        &mut b,
        &[
            row("Owner", 3, BOT),
            row("Instigator", 3, OLD),
            row("Instigator", 4, OLD),
            row("Instigator", 5, BODY),
            row("Instigator", 6, 0),
            row("Instigator", 7, 24),
            row("Instigator", 8, BODY),
            row("Owner", 8, BODY),
            row("Instigator", 8, OLD),
        ],
    );
    let c = b.finish(&roster(), &[]).unwrap();
    assert_eq!(c.owner_writes, 2);
    assert_eq!(c.intervals.len(), 6);
    let rows = &c.intervals;
    assert_eq!(rows[0].holder, SpikeHolder::Unknown);
    assert_eq!(rows[0].to_ms, Some(3));
    assert_eq!(rows[1].source, CustodySource::Instigator(1));
    assert_eq!(rows[1].owner_field_row, 0);
    assert_eq!(rows[1].to_ms, Some(5));
    assert!(matches!(
        rows[1].holder,
        SpikeHolder::Proxy {
            instigator_field_row: 1,
            ..
        }
    ));
    assert_eq!(rows[2].holder.carrier().unwrap().pawn_net_guid, BODY);
    assert_eq!(rows[3].holder, SpikeHolder::Unknown);
    assert_eq!(rows[4].to_ms, Some(8));
    assert!(matches!(rows[5].holder, SpikeHolder::Player(_)));
    for t in [3, 5, 6, 7, 8] {
        assert!(c.carrier_at(t).is_none(), "time {t}");
    }
    assert_eq!(c.carrier_at(4), Some(&rows[1]));
    assert_eq!(c.carrier_at(9), Some(&rows[5]));
}

#[test]
fn opens_clear_proxy_state_before_fields_and_closes_clear_after_fields() {
    let mut b = builder();
    b.actor(&actor(BOT, PROXY, "dormant", 4), 2);
    b.actor(&actor(BOT, PROXY, "open", 5), 3);
    b.actor(&actor(BOT, PROXY, "close", 7), 4);
    b.actor(&actor(ITEM, BOMB, "close", 7), 5);
    fields(
        &mut b,
        &[
            row("Instigator", 2, BODY),
            row("Owner", 3, BOT),
            row("Instigator", 5, BODY),
            row("Instigator", 7, OLD),
        ],
    );
    let c = b.finish(&roster(), &[]).unwrap();
    assert_eq!(c.intervals.len(), 5);
    assert!(c.carrier_at(4).is_some());
    assert_eq!(c.intervals[1].source, CustodySource::ActorOpen(3));
    assert_eq!(c.intervals[1].to_ms, Some(5));
    assert_eq!(c.intervals[2].source, CustodySource::Instigator(2));
    assert_eq!(c.intervals[3].source, CustodySource::Instigator(3));
    assert_eq!(c.intervals[4].source, CustodySource::ActorClose(4));
    assert_eq!(c.intervals[4].to_ms, Some(7));
    assert_eq!(c.intervals[4].holder, SpikeHolder::Unknown);
    assert!(c.carrier_at(5).is_none());
    assert!(c.carrier_at(6).is_some());
    assert!(c.carrier_at(7).is_none());
}

#[test]
fn pickup_classes_are_exact_and_missing_claims_stay_unknown() {
    let mut b = builder();
    b.actor(&actor(30, GROUND, "open", 1), 2);
    b.actor(&actor(32, PROJECTILE, "open", 1), 3);
    b.actor(&actor(34, &format!("{GROUND}_Other"), "open", 1), 4);
    for (i, id) in [30, 32, 34, 24, 0, 46].into_iter().enumerate() {
        b.field(&row("Owner", 10 + i as u32, id), i as u64).unwrap();
    }
    let c = b.finish(&roster(), &[]).unwrap();
    assert_eq!(c.intervals.len(), 6);
    for (i, r) in c.intervals.iter().enumerate() {
        assert_eq!(
            r.holder,
            if i < 2 {
                SpikeHolder::Loose
            } else {
                SpikeHolder::Unknown
            }
        );
        assert_eq!(r.holder.carrier(), None);
        assert!(c.carrier_at(r.from_ms).is_none());
    }
}

#[test]
fn inventory_uses_the_owner_and_bomb_and_includes_both_endpoints() {
    let mut b = builder();
    fields(
        &mut b,
        &[
            row("NewCurrentEquippable", 20, ITEM),
            row("CurrentEquippable", 12, ITEM),
            row("Owner", 10, OLD),
            row("Owner", 14, BODY),
            row("Owner", 20, BODY),
            row("Owner", 29, BODY),
            row("CurrentEquippable", 30, 16),
            row("CurrentEquippable", 30, 0),
        ],
    );
    let c = b.finish(&roster(), &[]).unwrap();
    assert_eq!(c.inventory_writes, 2);
    assert_eq!(
        c.intervals.iter().map(|i| i.in_hand).collect::<Vec<_>>(),
        [false, true, true, false]
    );
}

#[test]
fn overlapping_spikes_and_an_exact_close_have_no_unique_carrier() {
    let mut b = builder();
    b.actor(&actor(6, BOMB, "open", 3), 2);
    b.actor(&actor(6, BOMB, "close", 7), 3);
    b.actor(&actor(ITEM, BOMB, "close", 9), 4);
    let mut second = row("Owner", 4, BODY);
    second.actor_net_guid = 6;
    fields(&mut b, &[row("Owner", 4, BODY), second]);
    let c = b.finish(&roster(), &[]).unwrap();
    assert_eq!(c.intervals[0].bomb_net_guid, 6);
    assert_eq!(c.intervals[1].bomb_net_guid, ITEM);
    for t in [4, 6, 7, 9, 10] {
        assert!(c.carrier_at(t).is_none(), "time {t}");
    }
    assert_eq!(c.carrier_at(8), Some(&c.intervals[1]));
}

#[test]
fn declaration_scope_and_complete_guid_are_required_even_for_nulls() {
    for good in [
        row("Owner", 7, OLD),
        row("Instigator", 7, 0),
        row("CurrentEquippable", 7, ITEM),
        row("NewCurrentEquippable", 7, 0),
    ] {
        let mut other = good.clone();
        other.group_path = "/Script/Other.Other".into();
        let mut b = builder();
        b.field(&other, 1).unwrap();
        assert_eq!(b.finish(&roster(), &[]).unwrap(), SpikeCustody::default());
        for change in 0..10 {
            let mut bad = good.clone();
            match change {
                0 => bad.compatible_checksum = None,
                1 => bad.handle = 0,
                2 => bad.actor_net_guid = 0,
                3 => bad.actor_net_guid = 1,
                4 => bad.bit_count += 1,
                5 => bad.raw_bits = None,
                6 => bad.value = FieldValue::I64(999),
                7 => bad.object_net_guid = bad.object_net_guid.is_none().then_some(40),
                8 | 9 => {
                    let id = if change == 8 { 17 } else { bad.actor_net_guid };
                    bad.value = FieldValue::I64(i64::from(id));
                    bad.raw_bits = Some(packed(id).into());
                }
                _ => unreachable!(),
            }
            assert_eq!(
                builder().field(&bad, 0),
                Err(MatchError::Custody),
                "case {change}"
            );
        }
    }
}

#[test]
fn ownership_requires_a_matching_actor_lifetime_including_packet_ties() {
    for case in 0..6 {
        let mut b = builder();
        let mut owner = row("Owner", 4, BODY);
        match case {
            0 => b.actors.clear(),
            1 => b.actor(&actor(ITEM, GROUND, "close", 6), 4),
            2 => {
                owner.packet_id = 5;
                b.actor(&actor(ITEM, BOMB, "close", 4), 4);
            }
            3 => b.actors[0].packet = 5,
            4 => {
                b.actor(&actor(ITEM, BOMB, "close", 3), 3);
                b.actor(&actor(ITEM, BOMB, "open", 5), 4);
            }
            5 => b.actors[0].event = "dormant",
            _ => unreachable!(),
        }
        if case == 3 {
            owner.time_ms = 1;
        }
        b.field(&owner, 5).unwrap();
        assert_eq!(
            b.finish(&roster(), &[]),
            Err(MatchError::Custody),
            "case {case}"
        );
    }
    let mut b = builder();
    b.actor(&actor(ITEM, BOMB, "close", 1), 2);
    b.field(&row("Owner", 1, BODY), 0).unwrap();
    let c = b.finish(&roster(), &[]).unwrap();
    assert_eq!(c.intervals[0].to_ms, Some(1));
    assert!(c.carrier_at(1).is_none());
}

#[test]
fn a_proxy_cannot_inherit_an_instigator_across_a_lifetime_gap() {
    for t in [1, 5] {
        let mut b = builder();
        b.actor(&actor(BOT, PROXY, "close", 4), 2);
        fields(&mut b, &[row("Owner", 3, BOT), row("Instigator", t, OLD)]);
        assert_eq!(b.finish(&roster(), &[]), Err(MatchError::Custody));
    }
    let mut b = builder();
    fields(&mut b, &[row("Owner", 3, BOT), row("Owner", 4, BODY)]);
    b.actors[1].class = Some(GROUND.into());
    b.field(&row("Instigator", 3, OLD), 2).unwrap();
    assert_eq!(b.finish(&roster(), &[]), Err(MatchError::Custody));
}

#[test]
fn match_builder_includes_custody_without_companion_values_and_preserves_refusals() {
    let mut builder = MatchBuilder::default();
    let mut replay = ReplayReader
        .read(&replay_preamble(), |e| builder.observe(&e))
        .unwrap();
    let actors = [actor(ITEM, BOMB, "open", 1), actor(BOT, PROXY, "open", 1)];
    let mut fields = [
        subject(40, "a"),
        declaration(1, 40, BODY),
        row("Instigator", 1, BODY),
        row("Owner", 1, BOT),
    ];
    let event = ReplayEvent::Records(ReplayRecords {
        actors: &actors,
        fields: &fields,
        ..batch(&[], &[])
    });
    builder.observe(&event).unwrap();
    replay.actor_rows += actors.len() as u64;
    replay.field_rows += fields.len() as u64;
    let game = builder.finish(&replay).unwrap();
    assert_eq!(game.rewards, None);
    let r = game.custody.carrier_at(1).unwrap();
    assert_eq!(r.owner_field_row, 3);
    assert!(matches!(
        r.holder,
        SpikeHolder::Proxy {
            instigator_field_row: 2,
            ..
        }
    ));
    fields[2].raw_bits = None;
    let mut builder = MatchBuilder::default();
    builder
        .observe(&ReplayEvent::Metadata(&replay.metadata))
        .unwrap();
    let bad = ReplayEvent::Records(ReplayRecords {
        actors: &actors,
        fields: &fields,
        ..batch(&[], &[])
    });
    assert_eq!(builder.observe(&bad), Err(MatchError::Custody));
    assert_eq!(builder.observe(&bad), Err(MatchError::Custody));
    assert_eq!(builder.finish(&replay), Err(MatchError::Custody));
}

#[test]
fn ordered_inventory_separates_same_millisecond_transfers_and_superseded_equips() {
    let equip = |t| row("CurrentEquippable", t, ITEM);
    let end = || row("Owner", 20, OLD);
    let start = || row("Owner", 10, BODY);
    for (writes, expected) in [
        (vec![start(), end(), equip(20)], None),
        (vec![start(), equip(20), end()], Some(1)),
        (
            vec![
                equip(10),
                row("NewCurrentEquippable", 10, 0),
                start(),
                end(),
            ],
            None,
        ),
        (
            vec![
                equip(10),
                row("NewCurrentEquippable", 10, 16),
                start(),
                end(),
            ],
            None,
        ),
        (vec![equip(10), start(), end()], Some(0)),
        (vec![start(), equip(10), end()], Some(1)),
        (
            vec![
                start(),
                equip(10),
                row("NewCurrentEquippable", 10, 0),
                end(),
            ],
            Some(1),
        ),
    ] {
        let mut b = builder();
        fields(&mut b, &writes);
        let custody = b.finish(&roster(), &[]).unwrap();
        let interval = &custody.intervals[0];
        assert!(interval.in_hand);
        assert_eq!(interval.selection_field_row, expected);
        assert_eq!(interval.ordered_in_hand(), expected.is_some());
        assert_eq!(custody.inventory_writes, 1);
        assert!(custody.carrier_at(20).is_none());
    }
}

#[test]
fn ordered_inventory_respects_packet_order_at_the_actor_close() {
    for packet in [19, 20, 21] {
        let mut b = builder();
        b.actor(&actor(ITEM, BOMB, "close", 20), 2);
        let mut equip = row("CurrentEquippable", 20, ITEM);
        equip.packet_id = packet;
        fields(&mut b, &[row("Owner", 10, BODY), equip]);
        let custody = b.finish(&roster(), &[]).unwrap();
        assert!(custody.intervals[0].in_hand);
        assert_eq!(custody.intervals[0].ordered_in_hand(), packet <= 20);
    }
}

#[test]
fn pickup_identity_needs_an_earlier_open_or_a_unique_same_frame_open() {
    for (opened, close, expected) in [
        (8, false, SpikeHolder::Loose),
        (10, false, SpikeHolder::Loose),
        (10, true, SpikeHolder::Unknown),
        (50, false, SpikeHolder::Unknown),
    ] {
        let mut b = builder();
        let mut pickup = actor(30, GROUND, "open", opened);
        pickup.packet_id += 1;
        b.actor(&pickup, 2);
        if close {
            pickup.event = "close";
            b.actor(&pickup, 3);
        }
        fields(&mut b, &[row("Owner", 10, 30)]);
        let c = b.finish(&roster(), &[]).unwrap();
        assert_eq!(c.intervals[0].holder, expected);
        assert_eq!(c.intervals[0].owner_class.as_deref(), Some(GROUND));
    }
    let mut b = builder();
    b.actor(&actor(30, "", "open", 8), 2);
    b.actor(&actor(30, GROUND, "close", 50), 3);
    fields(&mut b, &[row("Owner", 10, 30)]);
    let c = b.finish(&roster(), &[]).unwrap();
    assert_eq!(c.intervals[0].holder, SpikeHolder::Unknown);
}

fn wake_builder() -> Builder {
    let mut b = builder();
    b.fold_wakes = true;
    fields(&mut b, &[row("Instigator", 2, BODY), row("Owner", 3, BOT)]);
    b
}

#[test]
fn compatible_wakes_retain_the_proxy_and_do_not_recycle_the_spike() {
    for channel in [0, 8] {
        let mut b = wake_builder();
        for (i, (id, class)) in [(BOT, PROXY), (ITEM, BOMB)].into_iter().enumerate() {
            let mut boundary = actor(id, class, "dormant", 4);
            b.actor(&boundary, 2 + i as u64);
            boundary = actor(id, class, "open", 5);
            boundary.channel_index = channel;
            b.actor(&boundary, 4 + i as u64);
            boundary = actor(id, class, "close", 7);
            boundary.channel_index = channel;
            b.actor(&boundary, 6 + i as u64);
        }
        let c = b.finish(&roster(), &[]).unwrap();
        let interval = c.carrier_at(6).unwrap();
        assert!(matches!(
            interval.holder,
            SpikeHolder::Proxy {
                instigator_field_row: 0,
                ..
            }
        ));
        assert_eq!(interval.from_ms, 3);
        assert_eq!(interval.to_ms, Some(7));
        assert!(c.carrier_at(7).is_none());
    }
    let mut b = wake_builder();
    b.actor(&actor(BOT, PROXY, "close", 4), 2);
    b.actor(&actor(BOT, PROXY, "open", 5), 3);
    let c = b.finish(&roster(), &[]).unwrap();
    assert!(c.carrier_at(3).is_some());
    assert!(c.carrier_at(6).is_none());
}

#[test]
fn wakes_reject_overlaps_changed_classes_regressions_and_recycled_spikes() {
    for i in 0..7 {
        let mut b = wake_builder();
        let mut sleep = actor(ITEM, BOMB, "dormant", 4);
        let mut wake = actor(ITEM, BOMB, "open", 5);
        match i {
            0 => sleep.event = "close",
            1 => sleep.channel_index = 4,
            2 => wake.class_path = Some(PROXY.into()),
            3 => wake.packet_id = 3,
            4 => wake.time_ms = 3,
            5 => wake.class_path = None,
            _ => {}
        }
        if i != 6 {
            b.actor(&sleep, 2);
        }
        b.actor(&wake, 3);
        assert_eq!(
            b.finish(&roster(), &[]),
            Err(MatchError::Custody),
            "case {i}"
        );
    }
    let mut b = wake_builder();
    b.actor(&actor(BOT, PROXY, "open", 5), 2);
    assert_eq!(b.finish(&roster(), &[]), Err(MatchError::Custody));
    let default = MatchBuilder::default();
    assert!(!default.custody.fold_wakes);
    assert!(default.with_custody_wakes(true).custody.fold_wakes);
}
