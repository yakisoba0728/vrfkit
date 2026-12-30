#![forbid(unsafe_code)]

//! Selective review, cross-history isolation and evidence boundaries.
use super::support::*;
use vrf_engine::{
    CheckpointMode, MovementMode, ReadError, ReadOptions, ReplayEvent, ReplayRecords, Route, Routes,
};
use vrf_game::{
    MatchError, RosterError,
    classes::Agent,
    combat, items,
    review::{self, Selection},
};
use vrf_records::FieldRecord;
use vrf_testkit::schema::{Group, Guid, Snapshot};

#[test]
fn bounded_review_preserves_the_input_error_and_result() {
    let bytes = vrf_testkit::replay_preamble();
    let selected = Selection::all();
    let slice = review::read(&bytes, selected).unwrap();
    let read = review::read_bounded(&mut &bytes[..], bytes.len(), selected).unwrap();
    assert_eq!(slice.value, read.value);
    assert_eq!(slice.summary.field_rows, read.summary.field_rows);
    let cap = bytes.len() - 1;
    assert!(
        matches!(review::read_bounded(&mut &bytes[..],cap,selected),Err(ReadError::InputLimit{limit}) if limit.get()==cap)
    );
    assert!(matches!(
        review::read(&[], selected),
        Err(ReadError::Replay(_))
    ));
    assert!(
        slice
            .value
            .items
            .is_some_and(|v| v.input_coverage.is_some())
    );
}

#[test]
fn review_can_extend_an_existing_projection_without_changing_its_policy() {
    let only = Selection {
        item_inputs: true,
        ..Selection::default()
    };
    assert!(only.resolved().items);
    assert_eq!(only.resolved(), only.resolved().resolved());
    let opts = only.options();
    assert_eq!(opts.checkpoints(), CheckpointMode::Skip);
    assert_eq!(opts.movement(), MovementMode::Counts);
    assert!(opts.routes().contains(Route::InputCapture));
    assert!(!opts.routes().contains(Route::DamageBase));
    let existing = ReadOptions::default()
        .with_checkpoints(CheckpointMode::Include)
        .with_movement(MovementMode::RowsWithWire)
        .with_routes(Routes::only(&[Route::BombBeep]));
    let merged = only.extend_options(existing);
    assert_eq!(merged, only.extend_options(merged));
    assert_eq!(merged.movement(), existing.movement());
    assert_eq!(merged.checkpoints(), existing.checkpoints());
    assert!(merged.routes().contains(Route::BombBeep));
    assert!(merged.routes().contains(Route::MultiContents));
    let simple = Selection {
        spike: true,
        ..Selection::default()
    };
    assert!(simple.wire_routes().is_empty());
    let res = review::read(&vrf_testkit::replay_preamble(), simple)
        .unwrap()
        .value;
    assert!(
        res.spike.is_some() && res.game.is_none() && res.combat.is_none() && res.items.is_none()
    );
}

#[test]
fn roster_failure_is_local_to_dependent_histories() {
    let mut b = review::Builder::default();
    let routes = b.requirements().routes();
    let mut r = summary(routes);
    b.observe(&ReplayEvent::Metadata(&r.metadata)).unwrap();
    let rows = [subject(2, 'a'), subject(2, 'b')];
    b.observe(&ReplayEvent::Records(ReplayRecords {
        fields: &rows,
        wire_routes: routes,
        wire_values: Some(&[]),
        ..Default::default()
    }))
    .unwrap();
    count(&mut r, &rows, &[], &[]);
    let h = b.finish(&r).unwrap();
    assert!(matches!(
        h.game,
        Some(Err(MatchError::Roster(RosterError::Conflict)))
    ));
    assert!(matches!(h.combat, Some(Err(combat::Error::Match))));
    assert!(matches!(h.economy, Some(Err(_))));
    assert!(!h.items.unwrap().combat_checked);
    assert!(h.spike.unwrap().windows.is_empty());
}

const INVENTORY: &str = "/Script/ShooterGame.AresInventory";
const SLOT: &str = "/Script/ShooterGame.ItemSlot";
const GUN: &str = "/Game/Equippables/Guns/Rifles/AK/AssaultRifle_AK.AssaultRifle_AK_C";
fn owned(mut row: FieldRecord, id: u32) -> FieldRecord {
    row.object_net_guid = Some(id);
    row
}
fn inventory(delayed: bool, broken: bool) -> items::History {
    let body = Agent::Hunter.character_class();
    let registry = schema(&Snapshot {
        guids: vec![
            Guid::new(8, 4, "InventoryComponent"),
            Guid::new(10, 4, "ItemSlot"),
        ],
        groups: vec![
            Group::new(1, PLAYER, 199).field(198, "SpawnedCharacter", 1_413_303_948),
            Group::new(2, body, 15).field(14, "PlayerState", 3_964_024_390),
            Group::new(3, INVENTORY, 31)
                .field(2, "ItemSlots", 3_092_365_079)
                .field(22, "NewCurrentEquippable", 3_387_035_138)
                .field(30, "CurrentEquippable", 1_729_235_497),
            Group::new(4, SLOT, 1).field(0, "Contents", 914_122_246),
            Group::new(5, GUN, 14)
                .field(4, "AttachParent", 3_846_863_854)
                .field(11, "Owner", 1_022_089_157)
                .field(13, "Instigator", 220_456_479),
        ],
    });
    let mut b = review::Builder::new(Selection {
        items: true,
        ..Selection::default()
    });
    let routes = b.requirements().routes();
    let mut r = summary(routes);
    b.observe(&ReplayEvent::Metadata(&r.metadata)).unwrap();
    let mut packet = |time, actors: &[vrf_records::ActorRecord], mut fields: Vec<FieldRecord>| {
        for f in &mut fields {
            f.time_ms = time;
            f.packet_id = r.packets;
        }
        b.observe(&ReplayEvent::Records(ReplayRecords {
            fields: &fields,
            actors,
            schema: registry.packet_schema(),
            wire_routes: routes,
            wire_values: Some(&[]),
            ..Default::default()
        }))
        .unwrap();
        count(&mut r, &fields, actors, &[]);
    };
    let mut first = vec![
        spawned(2, 4),
        reference(field(4, body, 14, "PlayerState", 3_964_024_390), 2),
        owned(
            reference(field(4, INVENTORY, 2, "ItemSlots", 3_092_365_079), 10),
            8,
        ),
        reference(field(6, GUN, 11, "Owner", 1_022_089_157), 4),
        reference(field(6, GUN, 13, "Instigator", 220_456_479), 4),
        reference(field(6, GUN, 4, "AttachParent", 3_846_863_854), 4),
        owned(
            reference(
                field(4, INVENTORY, 22, "NewCurrentEquippable", 3_387_035_138),
                6,
            ),
            8,
        ),
    ];
    let contents = owned(reference(field(4, SLOT, 0, "Contents", 914_122_246), 6), 10);
    if !delayed {
        first.push(contents.clone());
    }
    packet(500, &[open(2, PLAYER), open(4, body), open(6, GUN)], first);
    if broken {
        packet(
            501,
            &[],
            vec![reference(field(6, GUN, 13, "Instigator", 220_456_479), 0)],
        );
    }
    if delayed {
        packet(502, &[], vec![contents]);
    }
    packet(
        503,
        &[],
        vec![owned(
            reference(
                field(4, INVENTORY, 30, "CurrentEquippable", 1_729_235_497),
                0,
            ),
            8,
        )],
    );
    packet(504, &[], vec![reference(field(6, GUN, 11, "Owner", 13), 4)]);
    b.finish(&r).unwrap().items.unwrap()
}

#[test]
fn hand_queries_ignore_other_clocks_and_preserve_primary_clears() {
    use items::Member::{Hand, LegacyHand};
    let mut history = inventory(false, false);
    let mut hand = history.hand_writes[0];
    let mut write = |body, time, ordinal, member, value| {
        hand.position.source.actor_net_guid = body;
        hand.position.source.time_ms = time;
        hand.position.field_row_ordinal = ordinal;
        hand.member = member;
        hand.value = value;
        hand
    };
    let future = write(4, 503, 1, Hand, Some(6));
    let other = write(8, 500, 2, Hand, Some(10));
    history.hand_writes = vec![future, other];
    assert_eq!(history.held_at(2, 501).count(), 1);
    assert_eq!(history.hand_evidence(4, 501), None);
    assert_eq!(history.equipped_at(2, 501).count(), 0);
    assert_eq!(history.hand_evidence(8, 501), Some(other));
    assert_eq!(history.equipped_at(2, 503).count(), 1);
    let fallback = write(4, 500, 3, LegacyHand, Some(6));
    let correction = write(4, 501, 5, Hand, Some(6));
    let clear = write(4, 502, 6, Hand, None);
    history.hand_writes.extend([
        fallback,
        write(4, 501, 4, Hand, Some(14)),
        correction,
        clear,
        write(4, 502, 7, LegacyHand, Some(6)),
    ]);
    assert_eq!(history.hand_evidence(4, 500), Some(fallback));
    assert_eq!(history.hand_evidence(4, 501), Some(correction));
    assert_eq!(history.equipped_at(2, 501).count(), 1);
    assert_eq!(history.hand_evidence(4, 502), Some(clear));
    assert_eq!(history.equipped_at(2, 502).count(), 0);
    assert_eq!(history.hand_evidence(4, 503), Some(future));
    assert_eq!(&history.hand_writes[..2], &[future, other]);
}

#[test]
fn ownership_requires_a_unique_slot_and_a_continuous_link_until_confirmation() {
    for delayed in [false, true] {
        let h = inventory(delayed, false);
        let item = &h.items[0];
        assert_eq!(item.weapon, "Vandal");
        assert_eq!(item.origin.unwrap().player, 2);
        assert!(item.edges[0].verified());
        assert_eq!(h.held_at(2, 500).count(), usize::from(!delayed));
        assert_eq!(h.equipped_at(2, 503).count(), 1);
        assert_eq!(h.hand_evidence(4, 503).unwrap().member, items::Member::Hand);
        assert_eq!(h.held_at(2, 504).count(), 0);
        assert_eq!(item.at(504).unwrap().kind, items::Kind::Unknown);
        assert_eq!(h.refused.len(), 1);
        assert!(h.receipts.is_empty() && h.releases.is_empty());
    }
    let broken = inventory(true, true);
    let item = &broken.items[0];
    assert!(item.origin.is_none());
    assert!(item.edges[0].failures.contains(&items::Issue::Holder));
    assert_eq!(broken.held_at(2, 502).count(), 0);
}
