#![forbid(unsafe_code)]

use super::{STATE, support::*};
use vrf_engine::{ReplayEvent, ReplayReader, ReplayRecords};
use vrf_game::{
    RoundPhase,
    buy_requests::{self, Action, Outcome},
    classes::Asset,
    loot,
};
use vrf_records::{FieldRecord, FieldValue};
use vrf_testkit::{
    Build, Replay,
    event::EventKind,
    schema::{Group, Guid, Snapshot},
};

const CACHE: &str = "/Script/ShooterGame.GunRequestComponent_ClassNetCache";
const PAWN: &str = "/Game/Characters/Wushu/Wushu_PC.Wushu_PC_C";
const GUN: &str = "/Game/Equippables/Guns/Rifles/AK/AssaultRifle_AK.AssaultRifle_AK_C";
const INVENTORY: &str = "/Script/ShooterGame.AresInventory";
const SLOT: &str = "/Script/ShooterGame.ItemSlot";
const PURCHASE: &str = "/Script/ShooterGame.PurchasedItemComponent";
const TEAM: &str = "/Script/ShooterGame.BombTeamComponent";
const METHODS: [(&str, u32); 3] = [
    ("NetMulticastCancelGunRequest", 4_271_824_674),
    ("NetMulticastFulfillGunRequest", 1_564_672_233),
    ("NetMulticastMakeGunRequest", 1_542_813_171),
];

fn fixture() -> Snapshot {
    let mut cache = Group::new(1, CACHE, 3);
    let mut groups = vec![];
    for (i, (name, crc)) in METHODS.into_iter().enumerate() {
        cache = cache.field(i as u32, name, crc);
        let path = format!("/Script/ShooterGame.GunRequestComponent:{name}");
        let mut params = Group::new(2 + i as u32, path, if i == 1 { 4 } else { 3 })
            .field(0, "RequestedGun", 2_534_735_593)
            .field(1, "RequestState", 2_305_320_373);
        if i == 1 {
            params = params.field(2, "FulfillingPlayer", 570_991_431);
        }
        groups.push(params);
    }
    groups.extend([
        cache,
        Group::cache(5, STATE, 36).field(0, "ClientBuyPhaseEnd", 155_168_230),
        Group::cache(6, PAWN, 17).field(9, "MulticastItemPickedUp", 2_414_716_831),
        Group::new(
            7,
            "/Script/ShooterGame.ShooterCharacter:MulticastItemPickedUp",
            3,
        )
        .field(0, "Item", 605_665_233)
        .field(1, "bCurrentWasDropped", 2_730_324_422),
        Group::cache(8, GUN, 5).field(1, "MulticastOnItemMovedToPersistentData", 1_442_559_848),
        Group::new(9, PLAYER, 199).field(198, "SpawnedCharacter", 1_413_303_948),
        Group::new(10, PAWN, 15).field(14, "PlayerState", 3_964_024_390),
        Group::new(11, GUN, 56)
            .field(4, "AttachParent", 3_846_863_854)
            .field(11, "Owner", 1_022_089_157)
            .field(13, "Instigator", 220_456_479)
            .field(14, "bInPersistentData", 4_104_327_948)
            .field(55, "PreventPickupCharacter", 1_492_247_966),
        Group::new(12, INVENTORY, 3).field(2, "ItemSlots", 3_092_365_079),
        Group::new(13, SLOT, 1).field(0, "Contents", 914_122_246),
        Group::new(14, PURCHASE, 6)
            .field(2, "Purchaseable", 1_335_589_074)
            .field(4, "PurchasingPlayerState", 1_171_100_612),
        Group::new(15, TEAM, 3).field(2, "241", 965_928_656),
    ]);
    Snapshot {
        groups,
        guids: vec![
            Guid::new(8, 4, "GunRequestComponent"),
            Guid::new(20, 10, "InventoryComponent"),
            Guid::new(22, 14, "InventoryComponent"),
            Guid::new(24, 4, "BombTeam"),
            Guid::new(26, 6, "BombTeam"),
            Guid::new(
                151,
                0,
                "/Game/Equippables/Guns/Rifles/AK/AK47WeaponPurchase",
            ),
            Guid::new(153, 151, "Default__AK47WeaponPurchase_C"),
        ],
    }
}

fn call(handle: u32) -> Vec<FieldRecord> {
    let name = METHODS[handle as usize].0;
    let arg = |suffix: &str, crc| {
        let mut f = field(4, CACHE, handle, &format!("{name}.{suffix}"), crc);
        f.object_net_guid = Some(8);
        f
    };
    let mut state = arg("RequestState", 2_305_320_373);
    state.bit_count = 2;
    state.raw_bits = Some(vec![u8::from(handle != 0)].into());
    let mut fields = vec![
        reference(
            arg("RequestedGun", 2_534_735_593),
            if handle == 0 { 0 } else { 153 },
        ),
        state,
    ];
    if handle == 1 {
        fields.push(reference(arg("FulfillingPlayer", 570_991_431), 6));
    }
    fields
}

fn project(mut fields: Vec<FieldRecord>) -> (buy_requests::History, loot::History) {
    let registry = schema(&fixture());
    let actors = [
        open(2, STATE),
        open(4, PLAYER),
        open(6, PLAYER),
        open(10, PAWN),
        open(12, GUN),
        open(14, PAWN),
    ];
    let mut file = Replay::new(Build::V1311);
    file.event(&EventKind::RoundStarted(1).at(500));
    let mut buy = buy_requests::Builder::default();
    let mut loot = loot::Builder::default();
    let mut summary = ReplayReader::default()
        .read(&file.finish(), &mut |event: ReplayEvent<'_>| {
            buy.observe(&event)?;
            loot.observe(&event)
        })
        .unwrap();
    fields.splice(0..0, phase(3, 500));
    for f in &mut fields {
        f.packet_id = 0;
    }
    let batch = ReplayEvent::Records(ReplayRecords {
        fields: &fields,
        actors: &actors,
        schema: registry.packet_schema(),
        ..Default::default()
    });
    buy.observe(&batch).unwrap();
    loot.observe(&batch).unwrap();
    count(&mut summary, &fields, &actors, &[]);
    (
        buy.finish(&summary).unwrap(),
        loot.finish(&summary).unwrap(),
    )
}

#[test]
fn clear_then_fulfill_is_one_gift_and_preserves_both_calls() {
    let mut fields = call(2);
    fields.extend(call(0));
    fields.extend(call(1));
    fields.extend(call(2));
    fields.extend(call(0));
    fields.extend(call(2));
    fields.extend(phase(4, 600));
    let (h, _) = project(fields);
    assert_eq!(h.match_error, None);
    assert!(h.refused.is_empty());
    assert_eq!(h.events.len(), 7);
    assert_eq!(h.events[1].action, Action::Cancel);
    assert_eq!(h.events[2].requester(), Some(4));
    assert_eq!(h.events[6].action, Action::BuyPhaseEnd);
    assert_eq!(h.events[6].requester(), None);
    assert_eq!(h.events[6].time_ms(), 600);
    assert_eq!(h.requests[0].round_number, Some(1));
    assert_eq!(h.requests[0].asset, 153);
    assert_eq!(h.requests[1].weapon, Some("Vandal"));
    assert!(matches!(
        h.requests[0].outcome,
        Outcome::Fulfilled {
            payer: 6,
            item: None,
            ..
        }
    ));
    assert!(matches!(h.requests[1].outcome, Outcome::Cancelled(_)));
    assert!(matches!(h.requests[2].outcome, Outcome::Expired(_)));
    assert_eq!(h.players[&4].requested, 3);
    assert_eq!(h.players[&4].received, 1);
    assert_eq!(h.players[&4].cancelled, 1);
    assert_eq!(h.players[&6].given, 1);
    assert_eq!(h.players[&6].confirmed_given, 0);
}

#[test]
fn malformed_component_or_stale_clear_cannot_credit_a_payer() {
    let mut fields = call(2);
    let mut broken = call(0);
    broken[1].raw_bits = Some(vec![3].into());
    fields.extend(broken);
    fields.extend(call(1));
    fields.extend(call(2));
    fields.extend(call(0));
    fields.extend(call(1).into_iter().map(|f| at(f, 501)));
    let mut wrong = call(2);
    for row in &mut wrong {
        row.object_net_guid = Some(10);
    }
    fields.extend(wrong);
    let (h, _) = project(fields);
    assert_eq!(h.refused, [4, 16]);
    assert_eq!(h.requests.len(), 2);
    assert_eq!(h.requests[0].outcome, Outcome::Unresolved);
    assert!(matches!(h.requests[1].outcome, Outcome::Cancelled(_)));
    assert!(!h.players.contains_key(&6));
}

#[test]
fn pickup_marker_and_storage_do_not_imply_a_receipt_or_save() {
    let cache = format!("{PAWN}_ClassNetCache");
    let pickup = reference(
        field(10, &cache, 9, "MulticastItemPickedUp.Item", 605_665_233),
        12,
    );
    let mut flag = field(
        10,
        &cache,
        9,
        "MulticastItemPickedUp.bCurrentWasDropped",
        2_730_324_422,
    );
    flag.bit_count = 1;
    flag.raw_bits = Some(vec![1].into());
    flag.value = FieldValue::Bool(true);
    let mut store = field(
        12,
        &format!("{GUN}_ClassNetCache"),
        1,
        "MulticastOnItemMovedToPersistentData",
        0,
    );
    store.compatible_checksum = None;
    store.raw_bits = None;
    let mut invalid = store.clone();
    invalid.bit_count = 1;
    let mut fields = phase(4, 500);
    fields.extend(phase(5, 500));
    fields.extend([pickup.clone(), flag, store, invalid, reference(pickup, 11)]);
    let (_, h) = project(fields);
    assert_eq!(h.match_error, None);
    assert_eq!(h.refused, [8, 9]);
    assert_eq!(h.pickups.len(), 1);
    let p = &h.pickups[0];
    assert_eq!(p.asset, Some(Asset::Primary("Vandal")));
    assert_eq!(p.picker_actor_net_guid(), 10);
    assert_eq!(p.time_ms(), 500);
    assert_eq!(p.round_number, Some(1));
    assert_eq!(p.phase, Some(RoundPhase::UnnamedPostRound));
    assert_eq!(p.current_was_dropped, Some(true));
    assert_eq!(p.player_state_net_guid, None);
    assert_eq!(p.transfer, None);
    assert_eq!(p.is_post_round_save(), None);
    assert_eq!(p.is_upgrade_by(|_| Some(1)), None);
    assert_eq!(h.storage.len(), 1);
    assert_eq!(h.storage[0].class_path.as_ref(), GUN);
    assert_eq!(h.storage[0].previous_player_state_net_guid, None);
}

#[test]
fn empty_replay_and_incomplete_stream() {
    let bytes = Replay::new(Build::V1311).finish();
    assert!(buy_requests::read(&bytes).unwrap().value.events.is_empty());
    assert!(loot::read(&bytes).unwrap().value.pickups.is_empty());
    let mut builder = loot::Builder::default();
    let r = summary(Default::default());
    assert_eq!(
        builder.observe(&ReplayEvent::Records(Default::default())),
        Err(loot::Error::Incomplete)
    );
    assert_eq!(
        builder.observe(&ReplayEvent::Metadata(&r.metadata)),
        Err(loot::Error::Incomplete)
    );
}

fn component(mut row: FieldRecord, object: u32, target: u32) -> FieldRecord {
    row.object_net_guid = Some(object);
    reference(row, target)
}

fn contents(pawn: u32, slot: u32, id: u32) -> FieldRecord {
    component(field(pawn, SLOT, 0, "Contents", 914_122_246), slot, id)
}

fn ownership(pawn: u32) -> [FieldRecord; 3] {
    [
        reference(field(12, GUN, 11, "Owner", 1_022_089_157), pawn),
        reference(field(12, GUN, 13, "Instigator", 220_456_479), pawn),
        reference(field(12, GUN, 4, "AttachParent", 3_846_863_854), pawn),
    ]
}

#[test]
fn inventory_corroborates_the_gift_and_later_direct_transfer() {
    let mut fields = vec![];
    for (player, pawn, inventory, slot, team) in [(4, 10, 20, 30, 24), (6, 14, 22, 32, 26)] {
        let mut side = field(player, TEAM, 2, "241", 965_928_656);
        side.object_net_guid = Some(team);
        side.raw_bits = Some(vec![1].into());
        side.bit_count = 8;
        fields.extend([
            spawned(player, pawn),
            reference(field(pawn, PAWN, 14, "PlayerState", 3_964_024_390), player),
            component(
                field(pawn, INVENTORY, 2, "ItemSlots", 3_092_365_079),
                inventory,
                slot,
            ),
            side,
        ]);
    }
    fields.extend(call(2));
    fields.extend(call(0));
    fields.extend(call(1));
    fields.extend(ownership(10));
    fields.extend([
        contents(10, 30, 12),
        component(
            field(12, PURCHASE, 2, "Purchaseable", 1_335_589_074),
            34,
            153,
        ),
        component(
            field(12, PURCHASE, 4, "PurchasingPlayerState", 1_171_100_612),
            34,
            6,
        ),
    ]);
    let pickup_at = fields.len();
    let pickup = reference(
        field(
            14,
            &format!("{PAWN}_ClassNetCache"),
            9,
            "MulticastItemPickedUp.Item",
            605_665_233,
        ),
        12,
    );
    fields.push(at(pickup, 800));
    fields.extend(ownership(14).map(|f| at(f, 800)));
    fields.extend([
        at(
            reference(
                field(12, GUN, 55, "PreventPickupCharacter", 1_492_247_966),
                10,
            ),
            800,
        ),
        at(contents(10, 30, 0), 800),
        at(contents(14, 32, 12), 800),
    ]);
    // The same transfer before buy close is an allied drop, independent
    // of the purchase by the original payer.
    let (early, _) = project(fields.clone());
    assert_eq!(early.players[&4].team_drops_given, 1);
    assert_eq!(early.players[&6].team_drops_received, 1);
    fields.splice(
        pickup_at..pickup_at,
        phase(4, 600).into_iter().chain(phase(5, 700)),
    );
    fields.extend(phase(2, 900));
    let mut store = field(
        12,
        &format!("{GUN}_ClassNetCache"),
        1,
        "MulticastOnItemMovedToPersistentData",
        0,
    );
    store.compatible_checksum = None;
    store.raw_bits = None;
    let mut flag = field(12, GUN, 14, "bInPersistentData", 4_104_327_948);
    flag.bit_count = 1;
    flag.raw_bits = Some(vec![1].into());
    fields.extend(ownership(0).map(|f| at(f, 900)));
    fields.extend([store, flag, contents(14, 32, 0)].map(|f| at(f, 900)));
    let (buy, loot) = project(fields);
    assert_eq!(buy.match_error, None);
    assert_eq!(buy.requests[0].weapon, Some("Vandal"));
    assert_eq!(buy.players[&4].team_drops_given, 0);
    assert_eq!(buy.players[&6].confirmed_given, 1);
    assert_eq!(buy.players[&4].confirmed_received, 1);
    let pickup = &loot.pickups[0];
    assert_eq!(pickup.player_state_net_guid, Some(6));
    let transfer = pickup.transfer.unwrap();
    assert_eq!(transfer.relation, Some(loot::Relation::Ally));
    assert_eq!(transfer.route, loot::Route::Direct);
    assert_eq!(transfer.sender_player_state_net_guid, 4);
    assert_eq!(loot.drops[0].received_at, Some(pickup.position));
    assert_eq!(loot.drops[0].ground, None);
    assert_eq!(pickup.is_post_round_save(), Some(true));
    assert_eq!(loot.storage[0].previous_player_state_net_guid, Some(6));
}

#[test]
fn replacements_expire_and_later_orphan_calls_remain_visible() {
    let mut fields = call(2);
    fields.extend(call(2));
    fields.extend(phase(4, 510));
    fields.extend(call(0).into_iter().map(|row| at(row, 510)));
    fields.extend(call(1).into_iter().map(|row| at(row, 510)));
    let (buy, _) = project(fields);
    assert_eq!(buy.events.len(), 5);
    assert_eq!(buy.requests.len(), 2);
    assert!(matches!(buy.requests[0].outcome, Outcome::Superseded(_)));
    assert!(matches!(buy.requests[1].outcome, Outcome::Expired(_)));
    assert_eq!(buy.players[&4].cancelled, 0);
    assert_eq!(buy.players[&4].received, 0);
}
