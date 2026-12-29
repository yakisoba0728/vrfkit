use super::*;
use crate::gameplay::tests::{batch, declaration, group, packet, refused, sample, subject};
use crate::groups::{BOMB_PLAYER_STATE as PLAYER, OWNER_EXCLUSIVE_PLAYER_INFO as VIEW};
use crate::{ActorRecord, FieldRecord, FieldValue, NetGuidRecord, PacketSchema};
use vrf_container::parse_event_chunk;
use vrf_schema::NetGuidCache;
use vrf_testkit::{BitWrite, BitWriter, add_f32, add_fstring, add_u32};

const MONEY: &str = "/Script/ShooterGame.MoneyManagementComponent";
const PURCHASE: &str = "/Script/ShooterGame.PurchasedItemComponent";
const EQUIPMENT: &str = "/Test/Equipment";
const OWNER: (u32, &str, u32) = (11, "Owner", 1022089157);
const INFO: [(&str, u32); 7] = [
    ("RoundInfos", 2783881932),
    ("RoundNumber", 3206196468),
    ("StartOfRoundMoney", 2663644575),
    ("StartOfRoundLoadoutValue", 645144304),
    ("EndOfRoundMoney", 37311277),
    ("EndOfRoundLoadoutValue", 1601533977),
    ("EndOfRoundBeforeRewardsMoney", 3193971073),
];
const ITEM: [(u32, &str, u32); 4] = [
    (2, "Purchaseable", 1335589074),
    (3, "bIsCurrentSessionPurchase", 813917227),
    (4, "PurchasingPlayerState", 1171100612),
    (5, "PurchasableTransactionSource", 2048697847),
];

struct Fixture {
    cache: NetGuidCache,
    replay: ReplaySummary,
    rows: Vec<FieldRecord>,
    actors: Vec<ActorRecord>,
    events: Vec<Vec<u8>>,
    parent: u32,
}

fn owner(actor: u32, controller: u32, time_ms: u32) -> FieldRecord {
    FieldRecord {
        time_ms,
        packet_id: time_ms,
        handle: OWNER.0,
        field_name: Some(OWNER.1.into()),
        compatible_checksum: Some(OWNER.2),
        group_path: match actor {
            2 | 4 => PLAYER,
            6 | 8 => VIEW,
            _ => EQUIPMENT,
        }
        .into(),
        ..declaration(0, actor, controller)
    }
}

impl Fixture {
    fn new(version: &str, parent: u32) -> Self {
        let replay = sample(version, &[]);
        let mut cache = NetGuidCache::new();
        group(&mut cache, 1, PLAYER, &[OWNER]);
        group(&mut cache, 2, EQUIPMENT, &[OWNER]);
        let mut fields = vec![OWNER];
        for (i, &(name, crc)) in INFO.iter().enumerate() {
            fields.push((
                if i == 6 {
                    parent - 5
                } else {
                    parent + i as u32
                },
                name,
                crc,
            ));
        }
        group(&mut cache, 3, VIEW, &fields);
        let mut fields = vec![(2, "Money", 2437143533)];
        if !version.starts_with("11.") {
            fields.push((3, "StartOfRoundMoney", 920301311));
        }
        fields.push((2 + fields.len() as u32, "TotalMoneyGranted", 3974878511));
        group(&mut cache, 4, MONEY, &fields);
        group(&mut cache, 5, PURCHASE, &ITEM);
        let rows = vec![
            subject(2, "a"),
            subject(4, "b"),
            owner(2, 20, 1),
            owner(6, 20, 1),
        ];
        Self {
            cache,
            replay,
            rows,
            actors: Vec::new(),
            events: Vec::new(),
            parent,
        }
    }

    fn recent() -> Self {
        Self::new("13.11", 39)
    }

    fn event(&mut self, time: u32, number: Option<u32>) {
        let (tag, name, group) = if number.is_some() {
            (2, "RoundStart", "roundStarted")
        } else {
            (3, "SwitchTeams", "switchTeams")
        };
        let mut payload = Vec::new();
        add_u32(&mut payload, tag);
        add_u32(&mut payload, number.unwrap_or(0));
        add_fstring(&mut payload, &format!("EReplayEventGroup::{name}"));
        add_f32(&mut payload, time as f32 / 1000.);
        let mut event = Vec::new();
        for value in ["id", group, "metadata"] {
            add_fstring(&mut event, value);
        }
        for word in [time, time, payload.len() as u32] {
            add_u32(&mut event, word);
        }
        event.extend(payload);
        self.events.push(event);
    }

    fn info(&mut self, t: u32, index: u32, values: &[(u32, i32)]) {
        let mut row = FieldRecord {
            time_ms: t,
            packet_id: t,
            actor_net_guid: 6,
            group_path: VIEW.into(),
            object_net_guid: None,
            channel_index: 6,
            handle: 0,
            field_name: None,
            compatible_checksum: None,
            bit_count: 0,
            raw_bits: None,
            value: FieldValue::None,
        };
        let mut bits = BitWriter::new();
        bits.int_packed(index + 1).int_packed(index + 1);
        for &(i, n) in values {
            bits.int_packed(self.parent + i + 1)
                .int_packed(32)
                .u32(n as u32);
            self.rows.push(FieldRecord {
                field_name: Some(format!("RoundInfos[{index}].{}", INFO[i as usize].0).into()),
                value: FieldValue::I64(i64::from(n)),
                ..row.clone()
            });
        }
        let (raw, width) = bits.int_packed(0).int_packed(0).finish();
        row.handle = self.parent;
        row.field_name = Some(INFO[0].0.into());
        row.compatible_checksum = Some(INFO[0].1);
        row.raw_bits = Some(raw.into());
        row.bit_count = width;
        self.rows.push(row);
    }

    fn credit(&mut self, t: u32, handle: u32, value: i32) {
        let (path, actor, object) = if handle > 4 {
            (VIEW, 6, None)
        } else {
            (MONEY, 2, Some(10))
        };
        let (name, crc) = PacketSchema(&self.cache).field(path, handle).unwrap();
        self.rows.push(FieldRecord {
            time_ms: t,
            packet_id: t,
            actor_net_guid: actor,
            group_path: path.into(),
            object_net_guid: object,
            handle,
            field_name: Some(name.into()),
            compatible_checksum: Some(crc),
            bit_count: 32,
            raw_bits: Some(value.to_le_bytes().as_slice().into()),
            value: FieldValue::I64(i64::from(value)),
            channel_index: actor,
        });
    }

    fn item(&mut self, actor: u32, handle: u32, value: u32) {
        let (_, name, crc) = ITEM[handle as usize - 2];
        let mut row = FieldRecord {
            time_ms: 100,
            object_net_guid: Some(30),
            group_path: PURCHASE.into(),
            handle,
            field_name: Some(name.into()),
            compatible_checksum: Some(crc),
            ..declaration(1, actor, value)
        };
        if handle == 3 || handle == 5 {
            row.raw_bits = Some(vec![value as u8].into());
            row.bit_count = if handle == 3 { 1 } else { 5 };
            if handle == 3 {
                row.value = FieldValue::Bool(value != 0);
            }
        }
        self.rows.push(row);
    }

    fn collect(&mut self) -> Result<History, Error> {
        let mut b = Builder::default();
        self.replay.event_chunks = self.events.len() as u64;
        self.replay.field_rows = self.rows.len() as u64;
        self.replay.actor_rows = self.actors.len() as u64;
        b.observe(&ReplayEvent::Metadata(&self.replay.metadata))?;
        b.observe(&ReplayEvent::Records(packet(
            &self.cache,
            &self.actors,
            &self.rows,
        )))?;
        for body in &self.events {
            b.observe(&ReplayEvent::ContainerEvent(
                parse_event_chunk(body).unwrap(),
            ))?;
        }
        b.finish(&self.replay)
    }
}

#[test]
fn both_layouts_retain_signed_sparse_writes_and_source_ordinals() {
    for (version, parent, grant) in [
        ("11.06", 42, 3),
        ("12.03", 42, 4),
        ("12.04", 39, 4),
        ("china-13.11", 39, 4),
    ] {
        let mut f = Fixture::new(version, parent);
        f.event(100, Some(5));
        f.info(120, 7, &[(4, -1)]);
        f.info(110, 7, &[(1, 5), (2, 0), (3, 100), (4, 900), (5, 20)]);
        f.credit(105, grant, 800);
        let history = f.collect().unwrap();
        assert_eq!(history.coverage.parents, 2);
        assert_eq!(history.coverage.children, 6);
        assert_eq!(history.coverage.nonzero_start_money, 0);
        assert_eq!(history.coverage.nonzero_start_loadout_values, 1);
        let [row] = history.snapshots() else { panic!() };
        assert_eq!(row.first_parent_row_ordinal, 11);
        assert_eq!(row.last_parent_row_ordinal, 5);
        assert_eq!(row.info.index, 7);
        assert_eq!(row.info.round_number, Some(5));
        assert_eq!(row.info.start_of_round_money, Some(0));
        assert_eq!(row.info.end_of_round_money, Some(-1));
        assert_eq!(row.info.end_of_round_loadout_value, Some(20));
        assert_eq!(row.player_state_net_guid, Some(2));
        assert_eq!(row.start_money, None);
        assert_eq!(row.money_low, None);
        assert_eq!(row.total_money_granted.unwrap().value, 800);
        assert_eq!(history.balance_at(2, 200), None);
    }
}

#[test]
fn owner_ambiguity_and_reconnects_are_local_but_any_gap_keeps_a_slot_unassigned() {
    let mut f = Fixture::recent();
    f.info(10, 0, &[(1, 1)]);
    f.info(20, 0, &[(4, 100)]);
    f.info(20, 1, &[(1, 2)]);
    f.info(30, 2, &[(1, 3)]);
    f.info(40, 3, &[(1, 4)]);
    f.info(50, 4, &[(1, 5)]);
    f.info(60, 5, &[(1, 6)]);
    // Physical order and owner order differ. Two inconsistent writes
    // at the same point invalidate that link until a later update.
    f.rows.extend([
        owner(2, 0, 50),
        owner(8, 0, 40),
        owner(6, 22, 30),
        owner(4, 22, 30),
        owner(6, 0, 20),
        owner(6, 20, 20),
        owner(8, 22, 30),
        owner(2, 22, 40),
        owner(6, 0, 60),
        owner(4, 22, 50),
    ]);
    let h = f.collect().unwrap();
    let players: Vec<_> = h
        .snapshots()
        .iter()
        .map(|s| s.player_state_net_guid)
        .collect();
    assert_eq!(players, [None, None, None, None, Some(4), None]);
    assert_eq!(h.coverage.ambiguous_owner_updates, 1);
    assert_eq!(h.coverage.snapshots_without_player, 5);
}

#[test]
fn carried_money_switches_and_exact_ties_keep_the_sources_distinct() {
    let mut f = Fixture::recent();
    for number in 1..=3 {
        f.event(100 * number, Some(number));
        f.info(100 * number, number - 1, &[(1, number as i32), (4, 500)]);
    }
    f.event(250, None);
    f.credit(120, 3, 800);
    f.credit(150, 2, 700);
    f.credit(150, 2, 450);
    f.credit(160, 34, 400);
    f.credit(200, 2, 600);
    f.credit(240, 4, 1200);
    f.credit(250, 3, 0);
    f.credit(250, 4, 5000);
    f.credit(250, 2, 0);
    f.credit(300, 2, 5000);
    f.credit(300, 34, 5000);
    let h = f.collect().unwrap();
    let [a, b, c] = h.snapshots() else { panic!() };
    assert_eq!(a.last_money.unwrap().value, 450);
    assert_eq!(a.money_low, Some(450));
    assert_eq!(h.balance_at(2, 149), None);
    assert_eq!(h.balance_at(2, 150).unwrap().value, 450);
    assert_eq!(h.balance_at(2, 250).unwrap().value, 0);
    assert_eq!(b.start_money, a.start_money);
    assert_eq!(b.money_low, Some(450));
    assert_eq!(b.last_money.unwrap().value, 0);
    assert_eq!(b.last_money.unwrap().reset, Some(Reset::SideSwitch));
    assert_eq!(b.info.end_of_round_money, Some(500));
    assert_eq!(b.end_money_before_rewards.unwrap().value, 400);
    assert_eq!(b.total_money_granted.unwrap().value, 1200);
    assert_eq!(c.start_money, None);
    assert_eq!(c.total_money_granted.unwrap().value, 5000);
    assert_eq!(c.end_money_before_rewards.unwrap().value, 5000);
    assert_eq!(c.money_low, Some(0));
    assert_eq!(h.coverage.side_switch_balances, 1);
    assert_eq!(h.coverage.paired_grants, 0);
    assert_eq!(h.before_rewards(6).len(), 2);
    assert!(h.before_rewards(2).is_empty());
    assert_eq!(h.writes().count(), 11);
    assert_eq!(h.money(2).len(), 9);
    assert!(h.money(6).is_empty());
}

#[test]
fn paired_grant_needs_the_same_packet_and_next_first_start() {
    for (packet, following, switch, expected) in [
        (150, 5000, None, Some(Reset::PairedGrant)),
        (151, 5000, None, None),
        (150, 4999, None, None),
        (150, 5000, Some(100), Some(Reset::SideSwitch)),
    ] {
        let mut f = Fixture::recent();
        f.event(200, Some(2));
        f.event(100, Some(1));
        if let Some(time) = switch {
            f.event(time, None);
        }
        f.info(120, 0, &[(1, 1)]);
        f.credit(90, 2, 900);
        f.credit(150, 3, 0);
        f.credit(150, 4, 5000);
        f.rows.last_mut().unwrap().packet_id = packet;
        f.credit(150, 2, 400);
        f.credit(200, 3, following);
        f.credit(201, 3, 5000);
        let h = f.collect().unwrap();
        let row = &h.snapshots()[0];
        assert_eq!(row.last_money.unwrap().reset, expected);
        assert_eq!(
            row.money_low,
            Some(if expected.is_some() { 900 } else { 0 })
        );
        assert_eq!(
            h.coverage.paired_grants,
            u64::from(expected == Some(Reset::PairedGrant))
        );
    }
}

#[test]
fn purchases_use_initial_owner_final_properties_and_an_independent_buyer() {
    let mut f = Fixture::recent();
    f.event(100, Some(3));
    f.event(100, Some(2));
    f.event(200, Some(3));
    f.info(110, 0, &[(1, 3)]);
    f.credit(100, 2, 1000);
    f.actors = [Some("A"), Some("B")]
        .map(|name| ActorRecord {
            actor_net_guid: 12,
            class_path: name.map(Into::into),
            ..ActorRecord::default()
        })
        .to_vec();
    f.rows.extend([
        declaration(2, 2, 14),
        declaration(3, 2, 16),
        owner(12, 14, 110),
        owner(12, 16, 120),
    ]);
    f.item(12, 2, 33);
    f.item(12, 2, 35);
    f.item(12, 3, 0);
    f.item(12, 4, 4);
    f.item(12, 5, 2);
    f.item(10, 4, 0);
    f.rows.extend([owner(10, 0, 90), owner(10, 14, 100)]);
    f.replay.net_guids.push(NetGuidRecord {
        net_guid: 35,
        path: "purchase path".into(),
        outer_net_guid: None,
    });
    let h = f.collect().unwrap();
    let [clear, p] = h.purchases() else { panic!() };
    assert_eq!(clear.owner_net_guid, Some(0));
    assert_eq!(clear.buyer_player_state_net_guid, Some(0));
    assert_eq!(clear.purchased_for_other, None);
    assert_eq!(clear.is_current_session_purchase, None);
    assert_eq!(clear.transaction_source, None);
    assert_eq!(p.equippable_class_path.as_deref(), Some("A"));
    assert_eq!(p.purchaseable.as_deref(), Some("purchase path"));
    assert_eq!(p.purchaseable_net_guid, Some(35));
    assert_eq!(p.owner_player_state_net_guid, Some(2));
    assert_eq!(p.purchased_for_other, Some(true));
    assert_eq!(p.transaction_source, Some(2));
    assert_eq!(p.is_current_session_purchase, Some(false));
    assert_eq!(p.round.unwrap().round_number, 3);
    assert_eq!(h.snapshots()[0].round, None);
    assert_eq!(h.snapshots()[0].money_low, None);
    assert_eq!(h.coverage.purchases_without_buyer, 1);
    assert_eq!(h.coverage.purchases_without_item, 1);
    assert_eq!(h.coverage.purchases_for_others, 1);
}

#[test]
fn an_unknown_branch_or_mismatched_summary_cannot_publish_a_partial_history() {
    let mut f = Fixture::new("13.03", 39);
    assert_eq!(f.collect(), Err(Error::Unsupported));
    let f = Fixture::recent();
    let metadata = ReplayEvent::Metadata(&f.replay.metadata);
    let mut b = Builder::default();
    refused(
        |event| b.observe(event),
        batch(&[], &[]),
        &f.replay,
        Error::Incomplete,
    );
    assert_eq!(b.finish(&f.replay), Err(Error::Incomplete));
    let mut b = Builder::default();
    b.observe(&metadata).unwrap();
    assert_eq!(b.observe(&metadata), Err(Error::Incomplete));
    let mut b = Builder::default();
    b.observe(&metadata).unwrap();
    let mut summary = f.replay;
    summary.field_rows += 1;
    assert_eq!(b.finish(&summary), Err(Error::Incomplete));
    let mut f = Fixture::recent();
    f.event(1000, Some(1));
    f.events[0].push(0);
    assert_eq!(f.collect(), Err(Error::Event(GameplayError::TrailingBytes)));
}

#[test]
fn header_or_typed_member_mutations_invalidate_the_whole_array() {
    for edit in 0..13 {
        let mut f = Fixture::recent();
        f.info(20, 2, &[(1, 4), (5, 0)]);
        let count = f.rows.len();
        let parent = count - 1;
        let child = parent - 1;
        match edit {
            0 => f.rows[child].value = FieldValue::I64(1),
            1 => f.rows[child].field_name = Some("RoundInfos[02].EndOfRoundLoadoutValue".into()),
            2 => f.rows[child].bit_count = 1,
            3 => f.rows[child].raw_bits = Some(vec![0].into()),
            4 => f.rows[child].packet_id += 1,
            5 => f.rows[parent].raw_bits.as_mut().unwrap().push(0),
            6 => f.rows[parent].bit_count -= 1,
            7 => f.rows[parent].raw_bits.as_mut().unwrap()[3] = 62,
            8 => f.rows[parent].value = FieldValue::I64(4),
            9 => {
                f.rows.remove(parent);
            }
            10 => {
                f.rows.remove(child);
            }
            11 => f.rows.swap(child, child - 1),
            _ => f.rows.push(f.rows[child].clone()),
        }
        assert_eq!(f.collect(), Err(Error::RoundInfos), "mutation {edit}");
    }
}

#[test]
fn declarations_and_component_layouts_are_checked_even_if_values_look_plausible() {
    for edit in 0..10 {
        let mut f = Fixture::recent();
        f.info(30, 1, &[(1, 2)]);
        f.credit(20, 3, 200);
        let row = f.rows.last_mut().unwrap();
        match edit {
            0 => row.value = FieldValue::I64(201),
            1 => row.value = FieldValue::I64(i64::MAX),
            2 => row.handle = 2,
            3 => row.bit_count = 31,
            4 => row.object_net_guid = None,
            5 => row.compatible_checksum = Some(1),
            6 => row.field_name = Some("NotCredit".into()),
            7 => f.rows[5].handle = 42,
            8 => f.cache = NetGuidCache::new(),
            _ => {
                let changed = vrf_schema::NetFieldExport {
                    handle: 41,
                    name: INFO[2].0.into(),
                    compatible_checksum: 0,
                };
                assert!(f.cache.set_field_on_group(3, changed).unwrap());
            }
        }
        assert_eq!(f.collect(), Err(Error::Field), "mutation {edit}");
    }
    let mut f = Fixture::new("12.03", 42);
    f.item(12, 5, 2);
    assert_eq!(f.collect(), Err(Error::Field));
    let mut f = Fixture::new("11.07", 42);
    f.credit(30, 3, 1);
    f.rows.last_mut().unwrap().field_name = Some("StartOfRoundMoney".into());
    assert_eq!(f.collect(), Err(Error::Field));
}

#[test]
fn unknown_five_bit_source_is_retained_and_extra_bits_refused() {
    let mut f = Fixture::recent();
    f.item(12, 5, 31);
    f.item(12, 3, 1);
    f.item(12, 4, 2);
    let h = f.collect().unwrap();
    let p = &h.purchases()[0];
    assert_eq!(p.transaction_source, Some(31));
    assert_eq!(p.owner_net_guid, None);
    assert_eq!(p.purchased_for_other, None);
    assert_eq!(p.is_current_session_purchase, Some(true));
    f.rows[4].raw_bits.as_mut().unwrap()[0] = 63;
    assert_eq!(f.collect(), Err(Error::Field));
    f.rows[4].raw_bits.as_mut().unwrap()[0] = 31;
    f.rows[5].value = FieldValue::Bool(false);
    assert_eq!(f.collect(), Err(Error::Field));
    f.rows[5].value = FieldValue::Bool(true);
    f.rows[6].object_net_guid = Some(32);
    assert_eq!(f.collect(), Err(Error::Reference));
    f.rows[6].object_net_guid = Some(30);
    f.rows[6].raw_bits.as_mut().unwrap()[0] = 8;
    assert_eq!(f.collect(), Err(Error::Reference));
}

#[test]
fn invalid_unrelated_owner_is_deferred_and_the_first_purchase_owner_cannot_be_replaced() {
    let mut f = Fixture::recent();
    let mut bad = owner(12, 14, 100);
    bad.value = FieldValue::None;
    f.rows.extend([bad, owner(12, 14, 120)]);
    f.item(10, 4, 2);
    assert_eq!(f.collect().unwrap().purchases().len(), 1);
    f.item(12, 4, 2);
    assert_eq!(f.collect(), Err(Error::Reference));
}

#[test]
fn owner_controllers_cannot_be_static_or_certify_themselves() {
    for (slot, actor) in [(2, 2), (3, 6)] {
        for controller in [actor, 21] {
            let mut f = Fixture::recent();
            f.rows[slot] = owner(actor, controller, 1);
            assert_eq!(f.collect(), Err(Error::Reference));
        }
        let mut f = Fixture::recent();
        f.rows[slot] = owner(actor, 0, 1);
        f.info(10, 0, &[(1, 1)]);
        assert_eq!(
            f.collect().unwrap().snapshots()[0].player_state_net_guid,
            None
        );
    }
}

#[test]
fn a_shared_controller_cannot_join_an_info_actor_to_itself() {
    let mut f = Fixture::recent();
    f.rows[3].actor_net_guid = 2;
    f.info(10, 0, &[(1, 1)]);
    for row in &mut f.rows[4..] {
        row.actor_net_guid = 2;
    }
    let h = f.collect().unwrap();
    assert_eq!(h.snapshots()[0].owner_info_net_guid, 2);
    assert_eq!(h.snapshots()[0].player_state_net_guid, None);
    assert_eq!(h.coverage.snapshots_without_player, 1);
}

#[test]
fn a_purchase_cannot_select_one_of_two_definitions_for_the_same_guid() {
    let mut f = Fixture::recent();
    f.item(12, 2, 35);
    f.replay
        .net_guids
        .extend(["A", "B"].map(|name| NetGuidRecord {
            net_guid: 35,
            path: name.into(),
            outer_net_guid: None,
        }));
    assert_eq!(f.collect(), Err(Error::Reference));
}

#[test]
fn purchase_references_are_distinct_from_both_source_ids() {
    for id in [12, 30, 31] {
        for handle in [2, 4, 11] {
            let mut f = Fixture::recent();
            if handle == 11 {
                f.rows.push(owner(12, id, 1));
                f.item(12, 4, 2);
            } else {
                f.item(12, handle, id);
            }
            if id == 31 && handle == 2 {
                assert_eq!(
                    f.collect().unwrap().purchases()[0].purchaseable_net_guid,
                    Some(31)
                );
            } else {
                assert_eq!(f.collect(), Err(Error::Reference));
            }
        }
    }
}

#[test]
fn external_roster_retains_unmapped_snapshots_and_invalid_arrays() {
    for malformed in [false, true] {
        let mut f = Fixture::recent();
        f.rows[3].actor_net_guid = 2;
        f.info(10, 0, &[(1, 1)]);
        for row in &mut f.rows[4..] {
            row.actor_net_guid = 2;
        }
        if malformed {
            f.rows.pop();
        }
        let expected = f.collect();
        if let Ok(h) = &expected {
            assert_eq!(h.coverage.snapshots_without_player, 1);
        }
        assert_eq!(expected.is_err(), malformed);
        let mut roster = crate::gameplay::RosterBuilder::default();
        let mut shared = Builder::without_roster();
        let actual = (|| {
            for event in [
                ReplayEvent::Metadata(&f.replay.metadata),
                ReplayEvent::Records(packet(&f.cache, &f.actors, &f.rows)),
            ] {
                roster.observe(&event)?;
                shared.observe(&event)?;
            }
            shared.finish_with_roster(&f.replay, &roster.finish()?)
        })();
        assert_eq!(actual, expected);
    }
}
