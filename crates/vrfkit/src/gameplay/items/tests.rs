use super::{
    capture::{FLIGHT, GROUND},
    index::Book,
    *,
};
use crate::{
    ActorRecord,
    gameplay::{
        RecordProvenance,
        health::{Evidence, EvidenceKind, EvidenceValue},
        review::{Context, Selection},
        tests::open,
    },
    groups::BOMB_PLAYER_STATE,
};

const BODY: &str = "/Game/Characters/Gumshoe/Gumshoe_PC.Gumshoe_PC_C";
const GUN: &str = "/Game/Equippables/Guns/Rifles/AK/AssaultRifle_AK.AssaultRifle_AK_C";

fn write(row: u64, actor: u32, member: Member, id: u32) -> Write {
    let clock = (row / 10) as u32;
    Write {
        position: Position {
            field_row_ordinal: row,
            source: RecordProvenance {
                time_ms: clock,
                packet_id: clock,
                channel_index: actor,
                actor_net_guid: actor,
                object_net_guid: match member {
                    Member::ItemSlot(_) => Some(200 + actor),
                    Member::Contents => Some(100 + actor),
                    _ => None,
                },
            },
        },
        member,
        value: Some(id),
    }
}

fn actor(context: &mut Context, id: u32, path: &str, status: &'static str, ms: u32) {
    context.stream.actors.observe(
        &ActorRecord {
            event: status,
            packet_id: ms,
            time_ms: ms,
            ..open(id, path)
        },
        |_| true,
    );
}

fn roles(b: &mut Book, start: u64, holder: u32) {
    b.push(write(start, 20, Member::Attachment, holder));
    b.push(write(start + 1, 20, Member::Owner, holder));
    b.push(write(
        start + 2,
        20,
        Member::Instigator,
        if matches!(holder, 2 | 4) { holder } else { 0 },
    ));
}

fn pickup(b: &mut Book, row: u64, target: u32) {
    b.output.pickups.push(Pickup {
        first: write(row, target, Member::Pickup, 20),
        last_row: row,
        dropped: None,
        player: None,
    });
}

fn initial() -> (Context, Book) {
    let mut c = Context::default();
    let mut b = Book::default();
    for i in [2, 4] {
        actor(&mut c, i, BODY, "open", 0);
        actor(&mut c, i + 10, BOMB_PLAYER_STATE, "open", 0);
        for (id, key, target) in [
            (i, EvidenceKind::PlayerState, i + 10),
            (i + 10, EvidenceKind::SpawnedCharacter, i),
        ] {
            let row = c.bindings.len() as u64;
            c.bindings.push(Evidence {
                row_ordinal: row,
                source: write(row, id, Member::Owner, target).position.source,
                kind: key,
                value: Some(EvidenceValue::Reference(target)),
            });
        }
        b.push(write(u64::from(i) + 4, i, Member::ItemSlot(0), 100 + i));
    }
    actor(&mut c, 20, GUN, "open", 1);
    b.guns.insert(20, ("Vandal", 0));
    b.push(write(11, 2, Member::Contents, 20));
    roles(&mut b, 12, 2);
    b.push(write(15, 2, Member::Hand, 20));
    (c, b)
}

fn transfer(route: Route, collect: bool) -> (Context, Book) {
    let (mut c, mut b) = initial();
    b.push(write(22, 2, Member::Contents, 0));
    roles(&mut b, 23, if route == Route::Direct { 4 } else { 22 });
    b.push(write(26, 20, Member::Restriction, 2));
    if route != Route::Direct {
        actor(&mut c, 22, FLIGHT, "open", 2);
        actor(&mut c, 22, FLIGHT, "close", 3);
        b.push(write(27, 22, Member::FlightItem, 20));
    }
    if matches!(route, Route::Ground | Route::Reland | Route::Pull) {
        actor(&mut c, 24, GROUND, "open", 3);
        actor(&mut c, 24, GROUND, "close", 4);
        b.push(write(30, 24, Member::GroundItem, 20));
        b.push(write(31, 24, Member::LastOwner, 2));
        roles(&mut b, 32, 24);
    }
    if route == Route::Reland {
        actor(&mut c, 28, FLIGHT, "open", 4);
        actor(&mut c, 28, FLIGHT, "close", 5);
        actor(&mut c, 30, GROUND, "open", 5);
        actor(&mut c, 30, GROUND, "close", 6);
        roles(&mut b, 42, 28);
        b.push(write(46, 28, Member::FlightItem, 20));
        b.push(write(51, 30, Member::GroundItem, 20));
        roles(&mut b, 52, 30);
    }
    if route == Route::Pull {
        actor(&mut c, 26, capture::PASSIVE, "open", 1);
        b.push(write(16, 26, Member::Owner, 4));
        b.push(write(17, 26, Member::Instigator, 4));
        b.push(write(18, 26, Member::Creator, 4));
        b.push(write(40, 20, Member::Attachment, 0));
        b.origins.insert(
            (26, 4),
            vec![Origin {
                position: write(41, 26, Member::Pulled, 20).position,
                location: [1., 2., 3.],
            }],
        );
        b.push(write(42, 26, Member::Pulled, 20));
        if collect {
            b.push(write(68, 26, Member::Pulled, 0));
        } else {
            actor(&mut c, 26, capture::PASSIVE, "close", 6);
            actor(&mut c, 20, GUN, "close", 6);
        }
    }
    if collect {
        let row = match route {
            Route::Direct => 20,
            Route::Air => 30,
            Route::Ground => 40,
            _ => 60,
        };
        pickup(&mut b, row, 4);
        if route != Route::Direct {
            roles(&mut b, row + 3, 4);
        }
        b.push(write(row + 7, 4, Member::Contents, 20));
    }
    (c, b)
}

#[test]
fn buyers_request_payers_and_outgoing_custodians_have_separate_queries() {
    let (context, b) = transfer(Route::Ground, true);
    let mut h = b.finish(&context, None, None);
    h.items[0].purchase = Some(Purchase {
        buyer: 12,
        asset: 3,
        component: 40,
        registered: true,
        buyer_row: 12,
        asset_row: 13,
        session: Some(true),
        transaction_source: None,
        payer: Some(16),
        fulfillment: Some(write(10, 16, Member::Buyer, 12).position),
        net: None,
    });
    assert_eq!(h.by_buyer(12).next(), Some(&h.items[0]));
    assert_eq!(h.by_request_payer(16).next(), Some(&h.items[0]));
    assert_eq!(h.releases_by(12).next(), Some(&h.releases[0]));
    assert_eq!(h.for_player(14).count(), 1);
    assert!(h.by_buyer(14).next().is_none());
    assert!(h.by_request_payer(12).next().is_none());
    assert!(h.releases_by(14).next().is_none());
    assert!(h.replacement_release(&h.receipts[0]).is_none());
}

fn cleared_and_refilled(call_row: Option<u64>, source: u32, duplicate: bool) -> History {
    let (mut context, mut b) = transfer(Route::Ground, false);
    actor(&mut context, 32, GUN, "open", 1);
    actor(&mut context, 34, FLIGHT, "open", 4);
    b.guns.insert(32, ("Vandal", 0));
    b.push(write(16, 4, Member::Contents, 32));
    b.push(write(17, 32, Member::Attachment, 4));
    b.push(write(18, 32, Member::Owner, 4));
    b.push(write(19, 32, Member::Instigator, 4));
    b.push(write(40, 4, Member::Contents, 0));
    b.push(write(41, 32, Member::Attachment, 34));
    b.push(write(42, 32, Member::Owner, 34));
    b.push(write(43, 32, Member::Instigator, 0));
    b.push(write(44, 32, Member::Restriction, 4));
    b.push(write(45, 34, Member::FlightItem, 32));
    if let Some(row) = call_row {
        pickup(&mut b, row, 4);
    }
    b.push(write(47, 4, Member::Contents, 20));
    b.push(write(48, 20, Member::Attachment, 4));
    b.push(write(49, 20, Member::Owner, 4));
    let mut w = write(50, 20, Member::Instigator, source);
    w.position.source.time_ms = 4;
    b.push(w);
    if duplicate {
        let mut w = write(51, 4, Member::Contents, 20);
        w.position.source.time_ms = 4;
        b.push(w);
    }
    b.finish(&context, None, None)
}

#[test]
fn clear_before_refill_keeps_each_physical_slot_write() {
    let h = cleared_and_refilled(Some(46), 4, false);
    let [receipt] = h.receipts.as_slice() else {
        panic!("missing receipt")
    };
    assert_eq!(receipt.replacement, Replacement::Unmarked);
    assert_eq!(receipt.previous_item, Some(32));
    let out = h.releases.iter().find(|r| r.item.guid == 32).unwrap();
    assert_eq!(
        (
            out.outgoing_slot.contents.value,
            out.outgoing_slot.contents.row()
        ),
        (Some(0), 40)
    );
    assert_eq!(
        (
            receipt.holder.slot.contents.value,
            receipt.holder.slot.contents.row()
        ),
        (Some(20), 47)
    );
    assert_eq!(h.item(out.item).unwrap().terminal.kind, Kind::Flight);
    assert_eq!(h.replacement_release(receipt), Some(out));
    assert_ne!(out.item, h.releases[receipt.release].item);
    let mut altered = receipt.clone();
    altered.item.opening += 1;
    assert!(h.replacement_release(&altered).is_none());
}

#[test]
fn same_clock_refill_requires_one_ordered_call_and_reciprocal_slot_owner() {
    for (row, source, duplicate) in [
        (None, 4, false),
        (Some(41), 4, false),
        (Some(46), 2, false),
        (Some(46), 4, true),
    ] {
        let h = cleared_and_refilled(row, source, duplicate);
        assert!(!h.releases.iter().any(|r| r.item.guid == 32));
    }
}

#[test]
fn five_routes_preserve_the_same_generation_and_order() {
    for (route, count) in [
        (Route::Ground, 2),
        (Route::Direct, 0),
        (Route::Air, 1),
        (Route::Pull, 2),
        (Route::Reland, 4),
    ] {
        let (context, b) = transfer(route, true);
        let h = b.finish(&context, None, None);
        let [r] = h.receipts.as_slice() else {
            panic!("{:?}", h.items[0].edges);
        };
        assert_eq!((r.route, r.proxies.len()), (route, count));
        assert_eq!(r.holder.player, 14);
        assert_eq!(r.holder.in_hand(r.item), None);
        assert_eq!(h.releases[r.release].sender.in_hand(r.item), Some(true));
        assert_eq!(r.pickup.dropped, None);
        assert_eq!(h.for_player(14).count(), 1);
        assert_eq!(h.for_item(r.item).count(), 1);
        assert_eq!(h.held_at(12, 1).count(), 1);
        assert_eq!(h.held_at(12, 2).count(), 0);
        assert_eq!(h.held_at(14, r.owner.time_ms()).count(), 1);
        assert!(
            h.item(Generation {
                guid: 20,
                opening: r.item.opening + 1
            })
            .is_none()
        );
        assert!(h.item(r.item).unwrap().terminal.censored());
        assert!(h.unconfirmed().next().is_none());
    }
}

#[test]
fn pull_origin_is_separate_from_a_completed_or_interrupted_receipt() {
    for collect in [true, false] {
        let (context, b) = transfer(Route::Pull, collect);
        let h = b.finish(&context, None, None);
        let p = h.pulls[0];
        assert_eq!(p.origin.unwrap().location, [1., 2., 3.]);
        assert_eq!(p.receipt_row.is_some(), collect);
        assert_eq!(p.ended_ms, Some(6));
        let item = &h.items[0];
        assert_eq!(item.at(3).unwrap().kind, Kind::Ground);
        assert_eq!(item.at(4).unwrap().kind, Kind::Pull);
        assert_eq!(item.at(6).map(|s| s.kind), collect.then_some(Kind::Body));
        assert_eq!(h.receipts.len(), usize::from(collect));
    }
}

#[test]
fn invalid_reciprocal_or_ambiguous_writes_break_the_chain() {
    for case in 0..9 {
        let (mut c, mut b) = transfer(Route::Ground, true);
        match case {
            0 => b.push(write(48, 2, Member::Contents, 20)),
            1 => b.push(write(48, 4, Member::Contents, 0)),
            2 => b.push(write(39, 24, Member::GroundItem, 20)),
            3 => pickup(&mut b, 41, 4),
            4 => {
                b.fields.remove(&(20, Member::Restriction));
            }
            5 => {
                b.fields.get_mut(&(20, Member::Attachment)).unwrap().pop();
            }
            6 => actor(&mut c, 24, GROUND, "open", 8),
            7 => {
                c.bindings.pop();
            }
            _ => {
                b.output.pickups[0].last_row = 45;
            }
        }
        let h = b.finish(&c, None, None);
        assert!(h.receipts.is_empty(), "case {case}");
        assert!(h.unconfirmed().next().is_some());
        assert!(h.items[0].edges.iter().any(|e| !e.verified()));
    }
}

#[test]
fn missing_pull_clear_or_prior_creator_is_not_a_pickup() {
    for remove in [Member::Creator, Member::Pulled] {
        let (c, mut b) = transfer(Route::Pull, true);
        b.fields.get_mut(&(26, remove)).unwrap().pop();
        let h = b.finish(&c, None, None);
        assert_eq!(h.receipts.len(), 0);
    }
}

#[test]
fn a_missing_second_last_owner_is_never_backfilled() {
    let (c, mut b) = transfer(Route::Reland, true);
    b.push(write(56, 30, Member::LastOwner, 2));
    let h = b.finish(&c, None, None);
    assert!(h.receipts.is_empty());
    assert!(
        h.items[0]
            .edges
            .iter()
            .any(|e| e.failures.contains(&Issue::LastOwner))
    );
}

#[test]
fn the_new_hand_can_explicitly_clear_the_legacy_hand() {
    let (c, mut b) = transfer(Route::Air, true);
    b.push(write(16, 2, Member::LegacyHand, 20));
    b.push(write(17, 2, Member::Hand, 0));
    let h = b.finish(&c, None, None);
    let r = &h.releases[0];
    assert_eq!(r.sender.in_hand(r.item), Some(false));
    assert!(r.death.is_none());
    assert!(!r.button());
}

#[test]
fn a_late_initial_slot_never_backdates_holding() {
    let (c, b) = initial();
    let mut original = Book::default();
    original.guns = b.guns;
    original.fields = b.fields;
    original.push(write(29, 2, Member::Contents, 20));
    let h = original.finish(&c, None, None);
    assert!(h.items[0].origin.is_some());
    assert_eq!(h.items[0].at(1).unwrap().kind, Kind::Unknown);
    assert_eq!(h.held_at(12, 1).count(), 0);
    assert_eq!(h.held_at(12, 2).count(), 1);
}

#[test]
fn input_routes_are_independent_of_custody() {
    use crate::wire::Route as Wire;
    for enabled in [false, true] {
        let selection = Selection {
            items: true,
            item_inputs: enabled,
            ..Default::default()
        };
        assert_eq!(
            selection.wire_routes().contains(&Wire::InputCapture),
            enabled
        );
        assert_eq!(
            selection.wire_routes().contains(&Wire::MultiContents),
            enabled
        );
        assert_eq!(
            selection
                .wire_routes()
                .iter()
                .filter(|r| **r == Wire::Resurrect)
                .count(),
            1
        );
    }
}

#[test]
fn delayed_slot_requires_a_stable_item_and_an_uninterrupted_recipient() {
    for case in 0..4 {
        let (mut c, mut b) = initial();
        b.push(write(22, 2, Member::Contents, 0));
        pickup(&mut b, 20, 4);
        roles(&mut b, 23, 4);
        b.push(write(26, 20, Member::Restriction, 2));
        match case {
            1 => {
                b.push(write(30, 20, Member::Attachment, 0));
                b.push(write(33, 20, Member::Attachment, 4));
            }
            2 => b.push(write(35, 4, Member::Contents, 0)),
            3 => {
                for (row, target) in [(32, 0), (33, 4)] {
                    c.bindings.push(Evidence {
                        row_ordinal: row,
                        source: write(row, 14, Member::Owner, target).position.source,
                        kind: EvidenceKind::SpawnedCharacter,
                        value: Some(EvidenceValue::Reference(target)),
                    });
                }
            }
            _ => {}
        }
        b.push(write(41, 4, Member::Contents, 20));
        let h = b.finish(&c, None, None);
        if case == 0 {
            let r = &h.receipts[0];
            assert_eq!((r.owner.time_ms(), r.confirmed_ms()), (2, 4));
            assert_eq!(h.items[0].at(3).unwrap().kind, Kind::Unknown);
            assert_eq!(h.held_at(14, 3).count(), 0);
            assert_eq!(h.held_at(14, 4).count(), 1);
            assert_eq!(h.equipped_at(14, 4).count(), 0);
            assert_eq!(h.equipped_at(12, 1).count(), 1);
        } else {
            assert!(h.receipts.is_empty());
        }
    }
}

#[test]
fn a_relaunch_call_without_a_slot_is_not_a_player_interval() {
    let (c, mut b) = transfer(Route::Reland, true);
    pickup(&mut b, 40, 4);
    b.output.pickups.sort_by_key(|p| p.first.row());
    b.push(write(47, 20, Member::Restriction, 4));
    b.push(write(56, 30, Member::LastOwner, 4));
    let mut h = b.finish(&c, None, None);
    assert_eq!(h.receipts.len(), 1);
    let receipt = &h.receipts[0];
    assert_eq!(receipt.route, Route::Reland);
    assert_eq!(receipt.proxies[2].relaunch_call.unwrap().first.row(), 40);
    assert_eq!(h.releases[receipt.release].sender.body, 2);
    assert_eq!(h.unconfirmed().count(), 1);
    assert_eq!(h.held_at(14, 4).count(), 0);
    assert_eq!(h.held_at(14, 5).count(), 0);
    assert_eq!(h.held_at(14, 6).count(), 1);
    assert_eq!(h.unconfirmed().next().unwrap().first.row(), 40);
    assert_eq!(receipt.pickup.first.row(), 60);
    assert_eq!(h.gun_calls, h.receipts.len() + h.unconfirmed().count());
    let proof = h.unconfirmed_evidence().next().unwrap();
    assert_eq!(proof.call.first.row(), 40);
    assert_eq!(proof.relaunch.unwrap().after, Kind::Flight);
    assert!(proof.lift_at_close.is_none());
    let edge = proof.relaunch.unwrap().clone();
    h.items[0].edges.push(edge);
    assert!(h.unconfirmed_evidence().next().unwrap().relaunch.is_none());
    h.items[0].edges.pop();
    h.items[0]
        .edges
        .iter_mut()
        .for_each(|e| e.failures.push(Issue::ProxyLinks));
    assert!(h.unconfirmed_evidence().next().unwrap().relaunch.is_none());
}

#[test]
fn a_pull_cannot_use_an_inactive_slot_or_a_later_replacement() {
    for late in [false, true] {
        let (c, mut b) = transfer(Route::Pull, true);
        // The correct item was observed on the original slot after it was
        // replaced. The active slot acquired a different gun at that tick.
        b.push(write(55, 4, Member::ItemSlot(0), 108));
        let mut other = write(66, 4, Member::Contents, 32);
        other.position.source.object_net_guid = Some(108);
        b.push(other);
        if late {
            let mut after = write(77, 4, Member::Contents, 20);
            after.position.source.object_net_guid = Some(108);
            b.push(after);
        }
        let h = b.finish(&c, None, None);
        assert_eq!(h.gun_calls, 1);
        assert_eq!(h.unconfirmed().next().unwrap().first.row(), 60);
        assert!(h.receipts.is_empty());
        assert!(h.receipt_for_lift(&h.lifts[0]).is_none());
        assert_eq!(h.held_at(14, 6).count(), 0);
        assert!(
            h.unconfirmed_evidence()
                .next()
                .unwrap()
                .lift_at_close
                .is_none()
        );
    }
}

#[test]
fn a_lift_call_at_item_close_stays_out_of_custody() {
    let (mut c, mut b) = transfer(Route::Ground, false);
    actor(&mut c, 26, capture::PASSIVE, "open", 1);
    b.push(write(16, 26, Member::Owner, 4));
    b.push(write(17, 26, Member::Instigator, 4));
    b.push(write(18, 26, Member::Creator, 4));
    b.push(write(40, 20, Member::Attachment, 0));
    b.push(write(42, 26, Member::Pulled, 20));
    pickup(&mut b, 60, 4);
    b.push(write(68, 26, Member::Pulled, 0));
    actor(&mut c, 20, GUN, "close", 6);
    let mut h = b.finish(&c, None, None);
    let proof = h.unconfirmed_evidence().next().unwrap();
    assert_eq!(proof.call.first.row(), 60);
    assert!(proof.relaunch.is_none());
    assert_eq!(proof.lift_at_close.unwrap().closed_ms, Some(6));
    assert!(h.receipts.is_empty());
    assert!(h.held_at(14, 6).next().is_none());
    let lift = h.lifts[0];
    h.lifts.push(lift);
    assert!(
        h.unconfirmed_evidence()
            .next()
            .unwrap()
            .lift_at_close
            .is_none()
    );
    h.lifts.pop();
    h.lifts[0].item.opening += 1;
    assert!(
        h.unconfirmed_evidence()
            .next()
            .unwrap()
            .lift_at_close
            .is_none()
    );
    h.lifts[0] = lift;
    h.lifts[0].closed_ms = Some(7);
    assert!(
        h.unconfirmed_evidence()
            .next()
            .unwrap()
            .lift_at_close
            .is_none()
    );
    h.lifts[0] = lift;
    h.pickups[0].last_row += 1;
    assert!(
        h.unconfirmed_evidence()
            .next()
            .unwrap()
            .lift_at_close
            .is_none()
    );
}

#[test]
fn a_return_can_be_verified_without_claiming_a_complete_storage_cycle() {
    use crate::{
        ReplayEvent,
        gameplay::{MatchBuilder, PhaseTransition, RoundStart, tests::sample},
    };
    let replay = sample("13.11", &[]);
    let mut builder = MatchBuilder::default();
    builder
        .observe(&ReplayEvent::Metadata(&replay.metadata))
        .unwrap();
    let mut game = builder.finish(&replay).unwrap();
    game.rounds.transitions = vec![
        PhaseTransition {
            field_row_ordinal: 66,
            time_ms: 7,
            phase: RoundPhase::Reset,
        },
        PhaseTransition {
            field_row_ordinal: 79,
            time_ms: 8,
            phase: RoundPhase::RoundStart,
        },
    ];
    game.rounds.starts = vec![RoundStart {
        event_row_ordinal: 1,
        time_ms: 8,
        round_number: 1,
    }];
    for empty in [true, false] {
        let (c, mut b) = transfer(Route::Ground, true);
        if empty {
            b.push(write(70, 4, Member::Contents, 0));
        }
        for (row, member, value) in [
            (71, Member::MoveToStorage, 1),
            (72, Member::Owner, 0),
            (73, Member::Instigator, 0),
            (74, Member::Persistent, 1),
            (81, Member::Owner, 4),
            (82, Member::Instigator, 4),
            (83, Member::Persistent, 0),
        ] {
            b.push(write(row, 20, member, value));
        }
        b.push(write(84, 4, Member::Contents, 20));
        let h = b.finish(&c, Some(&game), None);
        assert_eq!(h.storage.len(), 1);
        assert_eq!(h.storage[0].returned.unwrap().player, 14);
        assert_eq!(h.storage[0].rounds_later, Some(1));
        assert_eq!(h.complete_storage().count(), usize::from(empty));
        assert_eq!(h.receipts.len(), 1);
    }
}

#[test]
fn interrupted_pull_does_not_inherit_a_subsequent_receipt() {
    for clear in [Some(78), None, Some(58), Some(98)] {
        let (mut c, mut b) = transfer(Route::Ground, false);
        actor(&mut c, 26, capture::PASSIVE, "open", 1);
        b.push(write(16, 26, Member::Owner, 4));
        b.push(write(17, 26, Member::Instigator, 4));
        b.push(write(18, 26, Member::Creator, 4));
        b.push(write(40, 20, Member::Attachment, 0));
        b.push(write(42, 26, Member::Pulled, 20));
        actor(&mut c, 28, FLIGHT, "open", 6);
        actor(&mut c, 28, FLIGHT, "close", 9);
        roles(&mut b, 62, 28);
        b.push(write(66, 28, Member::FlightItem, 20));
        if let Some(row) = clear {
            b.push(write(row, 26, Member::Pulled, 0));
        }
        actor(&mut c, 30, GROUND, "open", 9);
        actor(&mut c, 30, GROUND, "close", 10);
        b.push(write(91, 30, Member::GroundItem, 20));
        roles(&mut b, 92, 30);
        pickup(&mut b, 100, 4);
        roles(&mut b, 103, 4);
        b.push(write(107, 4, Member::Contents, 20));
        let h = b.finish(&c, None, None);
        if clear != Some(78) {
            assert!(h.receipts.is_empty());
            continue;
        }
        let p = h.pulls[0];
        assert_eq!(
            (p.start.time_ms(), p.ended_ms, p.clear.unwrap().time_ms()),
            (4, Some(6), 7)
        );
        assert!(p.receipt_row.is_none());
        let r = &h.receipts[0];
        assert!(r.pull.is_none());
        assert_eq!(r.route, Route::Reland);
        assert_eq!(p.relaunch, Some(r.proxies[2].actor));
        assert_eq!(
            [5, 6, 9, 10].map(|m| h.items[0].at(m).unwrap().kind),
            [Kind::Pull, Kind::Flight, Kind::Ground, Kind::Body]
        );
        assert_eq!(h.pulled_writes.len(), 2);
    }
}

#[test]
fn a_lift_alone_never_proves_a_gun_receipt() {
    for valid in [false, true] {
        let (c, mut b) = transfer(Route::Pull, true);
        if !valid {
            b.fields.remove(&(4, Member::ItemSlot(0)));
        }
        let h = b.finish(&c, None, None);
        let lift = h.lifts_by(14).next().unwrap();
        assert_eq!(lift.kind, LiftKind::Gun);
        assert_eq!(lift.body, 4);
        assert_eq!(lift.pickup.unwrap().first.row(), 60);
        assert_eq!(h.receipt_for_lift(lift).is_some(), valid);
        let mut different = *lift;
        different.item.opening += 1;
        assert!(h.receipt_for_lift(&different).is_none());
    }
}

#[test]
fn item_close_bounds_a_lift_before_the_later_passive_clear() {
    let (mut c, mut b) = transfer(Route::Ground, false);
    actor(&mut c, 26, capture::PASSIVE, "open", 1);
    b.push(write(16, 26, Member::Owner, 4));
    b.push(write(17, 26, Member::Instigator, 4));
    b.push(write(18, 26, Member::Creator, 4));
    b.push(write(40, 20, Member::Attachment, 0));
    b.push(write(42, 26, Member::Pulled, 20));
    actor(&mut c, 20, GUN, "close", 5);
    b.push(write(78, 26, Member::Pulled, 0));
    let h = b.finish(&c, None, None);
    let p = h.pulls[0];
    assert_eq!((p.ended_ms, p.clear.unwrap().time_ms()), (Some(5), 7));
    assert_eq!(h.lifts[0].closed_ms, Some(5));
    assert!(h.receipts.is_empty());
    assert_eq!(h.items[0].at(4).unwrap().kind, Kind::Pull);
    assert!(h.items[0].at(5).is_none());
}

#[test]
fn a_spike_lift_is_not_a_gun_even_with_a_matching_call() {
    let (mut c, mut b) = initial();
    actor(
        &mut c,
        24,
        "/Game/Equippables/Bomb/BombEquippable.BombEquippable_C",
        "open",
        1,
    );
    actor(&mut c, 26, capture::PASSIVE, "open", 1);
    b.push(write(16, 26, Member::Owner, 4));
    b.push(write(17, 26, Member::Instigator, 4));
    b.push(write(18, 26, Member::Creator, 4));
    b.push(write(42, 26, Member::Pulled, 24));
    b.push(write(68, 26, Member::Pulled, 0));
    b.output.pickups.push(Pickup {
        first: write(60, 4, Member::Pickup, 24),
        last_row: 60,
        dropped: None,
        player: None,
    });
    let h = b.finish(&c, None, None);
    let lift = h.lifts[0];
    assert_eq!(lift.kind, LiftKind::Spike);
    assert!(lift.origin.is_none());
    assert_eq!(lift.pickup.unwrap().player, Some(14));
    assert!(h.receipt_for_lift(&lift).is_none());
    assert!(h.pulls.is_empty());
}

#[test]
fn only_a_unique_prior_origin_from_the_exact_same_packet_can_join() {
    for case in 0..5 {
        let (c, mut b) = transfer(Route::Pull, true);
        let entries = b.origins.get_mut(&(26, 4)).unwrap();
        match case {
            0 => entries[0].position.source.packet_id -= 1,
            1 => entries[0].position.field_row_ordinal += 2,
            2 => entries[0].position.source.channel_index += 1,
            3 => entries.push(entries[0]),
            _ => {
                b.invalid_origins.insert((26, 4));
            }
        }
        let h = b.finish(&c, None, None);
        assert!(h.lifts[0].origin.is_none());
        assert!(h.pulls[0].origin.is_none());
        assert_eq!(h.receipts.len(), 1);
    }
}

#[test]
fn a_future_source_or_competing_positive_write_cannot_establish_a_lift() {
    for case in 0..3 {
        let (mut c, mut b) = transfer(Route::Pull, true);
        match case {
            0 => {
                b.fields.get_mut(&(26, Member::Creator)).unwrap()[0]
                    .position
                    .source
                    .packet_id = 9
            }
            1 => b.push(write(43, 28, Member::Pulled, 20)),
            _ => actor(&mut c, 20, GUN, "open", 8),
        }
        let h = b.finish(&c, None, None);
        assert!(h.lifts.is_empty());
        assert!(h.pulls.is_empty());
        assert!(h.receipts.is_empty());
    }
}
