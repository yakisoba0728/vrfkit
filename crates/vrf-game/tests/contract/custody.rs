#![forbid(unsafe_code)]

//! The v1 default and opt-in folding of matching dormant opens.
use super::support::*;
use vrf_game::{CustodySource, MatchError, SpikeCustody, SpikeHolder};
use vrf_records::{ActorRecord, FieldRecord};
use vrf_testkit::event::EventKind::RoundStarted;

const ITEM: &str = "/Game/Equippables/Bomb/BombEquippable.BombEquippable_C";
const PROXY: &str =
    "/Game/Characters/AggroBot/S0/Ability_Q/Pawn_Aggrobot_SeekerNade.Pawn_Aggrobot_SeekerNade_C";
const GROUND: &str = "/Game/Weapons/WeaponPickups/EquippableGroundPickup.EquippableGroundPickup_C";
const INVENTORY: &str = "/Script/ShooterGame.AresInventory";
fn owner(t: u32, id: u32) -> FieldRecord {
    at(reference(field(8, ITEM, 11, "Owner", 1_022_089_157), id), t)
}
fn proxy(t: u32, id: u32) -> FieldRecord {
    at(
        reference(field(12, PROXY, 13, "Instigator", 220_456_479), id),
        t,
    )
}
fn equip(t: u32, id: u32) -> FieldRecord {
    let mut f = field(22, INVENTORY, 22, "NewCurrentEquippable", 3_387_035_138);
    f.object_net_guid = Some(28);
    at(reference(f, id), t)
}
fn observe(
    mut fields: Vec<FieldRecord>,
    mut actors: Vec<ActorRecord>,
    fold: bool,
) -> Result<SpikeCustody, MatchError> {
    // Roster evidence can arrive later. A final clear keeps the last
    // nonzero claim, and a pawn with no subject stays unattributed.
    fields.extend([
        subject(40, 'c'),
        spawned(40, 20),
        spawned(40, 22),
        spawned(40, 0),
        spawned(42, 24),
    ]);
    actors.splice(
        0..0,
        [boundary(8, ITEM, "open", 1), boundary(12, PROXY, "open", 2)],
    );
    match_history(
        &[(20, RoundStarted(7)), (20, RoundStarted(8))],
        &fields,
        &actors,
        fold,
    )
    .map(|h| h.custody)
}
#[test]
fn physical_ties_preserve_each_write_and_exclude_different_bodies() {
    let h = observe(
        vec![owner(40, 22), owner(10, 20), owner(20, 22), owner(20, 22)],
        vec![],
        false,
    )
    .unwrap();
    assert_eq!(h.owner_writes, 4);
    assert_eq!(
        h.intervals
            .iter()
            .map(|span| span.owner_field_row)
            .collect::<Vec<_>>(),
        [1, 2, 3, 0]
    );
    assert_eq!(h.intervals[1].round_number, Some(8));
    assert_eq!(h.intervals[1].to_ms, Some(20));
    let first = h.carrier_at(10).unwrap().holder.carrier().unwrap();
    assert!(first.earlier_body);
    assert_eq!(first.player_state_net_guid, 40);
    assert!(h.carrier_at(20).is_none());
    assert!(
        !h.carrier_at(21)
            .unwrap()
            .holder
            .carrier()
            .unwrap()
            .earlier_body
    );
    assert_eq!(h.carrier_index_at(40), Some(3));
    assert_eq!(h.carrier_index_at(u32::MAX), Some(3));
}
#[test]
fn same_time_hand_evidence_needs_ordered_ownership_and_survives_endpoint_queries() {
    for (log, expected) in [
        (vec![owner(10, 22), owner(20, 20), equip(20, 8)], None),
        (vec![owner(10, 22), equip(20, 8), owner(20, 20)], Some(1)),
        (
            vec![equip(10, 8), equip(10, 0), owner(10, 22), owner(20, 20)],
            None,
        ),
        (vec![equip(10, 8), owner(10, 22), owner(20, 20)], Some(0)),
        (
            vec![owner(10, 22), equip(10, 8), equip(10, 0), owner(20, 20)],
            Some(1),
        ),
    ] {
        let h = observe(log, vec![], false).unwrap();
        let span = &h.intervals[0];
        assert!(span.in_hand);
        assert_eq!(span.selection_field_row, expected);
        assert_eq!(span.ordered_in_hand(), expected.is_some());
        assert_eq!(h.inventory_writes, 1);
        assert!(h.carrier_at(20).is_none());
    }
    for packet in [19, 20, 21] {
        let mut f = equip(20, 8);
        f.packet_id = packet;
        let h = observe(
            vec![owner(10, 22), f],
            vec![boundary(8, ITEM, "close", 20)],
            false,
        )
        .unwrap();
        assert_eq!(h.intervals[0].ordered_in_hand(), packet <= 20);
        assert!(h.carrier_at(20).is_none());
    }
}

#[test]
fn proxy_assignment_requires_prior_evidence_and_changes_split_the_span() {
    let log = vec![
        owner(3, 12),
        proxy(3, 20),
        proxy(4, 20),
        proxy(5, 22),
        proxy(6, 0),
        proxy(7, 24),
        proxy(8, 22),
        owner(8, 22),
        proxy(8, 20),
    ];
    let h = observe(log, vec![], false).unwrap();
    assert_eq!(h.intervals.len(), 6);
    assert_eq!(h.intervals[0].holder, SpikeHolder::Unknown);
    assert_eq!(h.intervals[1].source, CustodySource::Instigator(1));
    assert_eq!(h.intervals[1].to_ms, Some(5));
    assert_eq!(h.intervals[2].holder.carrier().unwrap().pawn_net_guid, 22);
    assert_eq!(h.intervals[3].holder, SpikeHolder::Unknown);
    for t in [3, 5, 6, 7, 8] {
        assert!(h.carrier_at(t).is_none());
    }
    assert_eq!(h.carrier_index_at(4), Some(1));
    assert!(matches!(
        h.carrier_at(9).unwrap().holder,
        SpikeHolder::Player(_)
    ));
}

#[test]
fn wake_folding_is_explicit_and_cross_channel_only_after_matching_dormancy() {
    let log = vec![proxy(2, 22), owner(3, 12)];
    let mut actors = vec![];
    for (id, class) in [(8, ITEM), (12, PROXY)] {
        actors.push(boundary(id, class, "dormant", 4));
        for (edge, t) in [("open", 5), ("close", 7)] {
            let mut f = boundary(id, class, edge, t);
            f.channel_index += 10;
            actors.push(f);
        }
    }
    assert_eq!(
        observe(log.clone(), actors.clone(), false),
        Err(MatchError::Custody)
    );
    let h = observe(log.clone(), actors.clone(), true).unwrap();
    let span = h.carrier_at(6).unwrap();
    assert_eq!((span.from_ms, span.to_ms), (3, Some(7)));
    assert!(matches!(
        span.holder,
        SpikeHolder::Proxy {
            instigator_field_row: 0,
            ..
        }
    ));
    assert!(h.carrier_at(7).is_none());
    for fault in 0..7 {
        let mut wrong = actors.clone();
        match fault {
            0 => wrong[0].event = "close",
            1 => wrong[0].channel_index += 2,
            2 => wrong[1].class_path = Some(PROXY.into()),
            3 => wrong[1].packet_id = 3,
            4 => wrong[1].time_ms = 3,
            5 => wrong[1].class_path = None,
            _ => {
                wrong.remove(0);
            }
        }
        assert_eq!(observe(log.clone(), wrong, true), Err(MatchError::Custody));
    }
    let h = observe(
        log,
        vec![
            boundary(12, PROXY, "close", 4),
            boundary(12, PROXY, "open", 5),
        ],
        true,
    )
    .unwrap();
    assert!(h.carrier_at(3).is_some() && h.carrier_at(6).is_none());
}

#[test]
fn a_later_pickup_only_counts_when_the_same_frame_open_is_unique() {
    for (t, close, expected) in [
        (7, false, SpikeHolder::Loose),
        (10, false, SpikeHolder::Loose),
        (10, true, SpikeHolder::Unknown),
        (30, false, SpikeHolder::Unknown),
    ] {
        let mut item = boundary(30, GROUND, "open", t);
        item.packet_id += 1;
        let mut actors = vec![item.clone()];
        if close {
            item.event = "close";
            actors.push(item);
        }
        let h = observe(vec![owner(10, 30)], actors, false).unwrap();
        assert_eq!(h.intervals[0].holder, expected);
        assert_eq!(h.intervals[0].owner_class.as_deref(), Some(GROUND));
    }
}
#[test]
fn an_invalid_null_owner_and_a_conflicting_bomb_cannot_clear_custody() {
    for invalid in 0..5 {
        let mut row = owner(10, 0);
        match invalid {
            0 => row.bit_count -= 1,
            1 => row.compatible_checksum = None,
            2 => row.object_net_guid = Some(8),
            3 => row = owner(10, 8),
            _ => row = owner(10, 7),
        }
        assert_eq!(observe(vec![row], vec![], false), Err(MatchError::Custody));
    }
    let mut second = owner(4, 22);
    second.actor_net_guid = 6;
    let life = vec![
        boundary(6, ITEM, "open", 3),
        boundary(6, ITEM, "close", 7),
        boundary(8, ITEM, "close", 9),
    ];
    let h = observe(vec![owner(4, 22), second], life, false).unwrap();
    for t in [4, 6, 7, 9, 10] {
        assert!(h.carrier_at(t).is_none());
    }
    assert_eq!(h.carrier_index_at(8), Some(1));
}
