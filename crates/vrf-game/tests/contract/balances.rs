#![forbid(unsafe_code)]

use super::support::*;
use vrf_decode::Routes;
use vrf_engine::{ReplayEvent, ReplayReader, ReplayRecords};
use vrf_game::{
    MatchBuilder, Team,
    economy::{self, Credit, Reset},
    scores::{self, Counter, Origin},
};
use vrf_records::{FieldRecord, FieldValue, NetGuidRecord};
use vrf_testkit::{
    BitWrite, Build, Replay,
    event::EventKind,
    replication::{array, uint},
    schema::{Group, Guid, Snapshot},
};

const BASIC: &str = "/Script/ShooterGame.BasicCombatStatsComponent";
const TEAM: &str = "/Script/ShooterGame.BombTeamComponent";
const INFO: &str = "/Script/ShooterGame.OwnerExclusivePlayerInfo";
const MONEY: &str = "/Script/ShooterGame.MoneyManagementComponent";
const PURCHASE: &str = "/Script/ShooterGame.PurchasedItemComponent";

#[test]
fn score_first_write_is_not_zero_and_zero_requires_complete_transport() {
    let registry = schema(&Snapshot {
        guids: vec![
            Guid::new(10, 2, "BasicCombatStatsComponent"),
            Guid::new(12, 2, "BombTeam"),
        ],
        groups: vec![
            Group::new(1, BASIC, 5).field(2, "AggregateKills", 1_809_942_570),
            Group::new(2, TEAM, 4).field(2, "241", 965_928_656),
        ],
    });
    let mut side = field(2, TEAM, 2, "241", 965_928_656);
    side.object_net_guid = Some(12);
    side.raw_bits = Some(vec![1].into());
    side.bit_count = 8;
    let mut first = int(field(2, BASIC, 2, "AggregateKills", 1_809_942_570), 3);
    first.object_net_guid = Some(10);
    let fields = [first.clone(), side, int(first, 3)];
    let actors = [open(2, PLAYER)];
    for (origin, passed) in [
        (Origin::FirstWrite, false),
        (Origin::Zero, false),
        (Origin::Zero, true),
    ] {
        let mut builder = scores::Builder::new(origin);
        let routes = builder.requirements().routes();
        let mut r = summary(routes);
        if passed {
            r.network.rep_layout_blocks = 1;
        }
        builder
            .observe(&ReplayEvent::Metadata(&r.metadata))
            .unwrap();
        builder
            .observe(&ReplayEvent::Records(ReplayRecords {
                actors: &actors,
                fields: &fields,
                wire_routes: routes,
                wire_values: Some(&[]),
                schema: registry.packet_schema(),
                ..Default::default()
            }))
            .unwrap();
        count(&mut r, &fields, &actors, &[]);
        let history = vrf_engine::RecordSink::finish(builder, &r);
        if origin == Origin::Zero && !passed {
            assert_eq!(history, Err(scores::Error::Incomplete));
            continue;
        }
        let history = history.unwrap();
        assert_eq!(history.sides[&2].team, Team::Blue);
        assert_eq!(history.last(2, Counter::Kills).unwrap().value, 3);
        assert_eq!(
            history.intervals[0].matches(),
            (origin == Origin::Zero).then_some(false)
        );
        assert_eq!(history.intervals[1].matches(), Some(true));
        assert_eq!(
            history.coverage.no_baseline,
            u64::from(origin == Origin::FirstWrite)
        );
    }
}

fn credit(t: u32, slot: u32, n: i32) -> FieldRecord {
    let (label, crc) = match slot {
        2 => ("Money", 2_437_143_533),
        3 => ("StartOfRoundMoney", 920_301_311),
        _ => ("TotalMoneyGranted", 3_974_878_511),
    };
    let mut row = int(field(2, MONEY, slot, label, crc), n);
    row.time_ms = t;
    row.packet_id = t;
    row.object_net_guid = Some(32);
    row
}

fn ledger_snapshot() -> Snapshot {
    Snapshot {
        guids: vec![],
        groups: vec![
            Group::new(1, PLAYER, 200).field(11, "Owner", 1_022_089_157),
            Group::new(2, INFO, 45)
                .field(11, "Owner", 1_022_089_157)
                .field(39, "RoundInfos", 2_783_881_932)
                .field(40, "RoundNumber", 3_206_196_468)
                .field(41, "StartOfRoundMoney", 2_663_644_575)
                .field(42, "StartOfRoundLoadoutValue", 645_144_304)
                .field(43, "EndOfRoundMoney", 37_311_277)
                .field(44, "EndOfRoundLoadoutValue", 1_601_533_977),
            Group::new(3, MONEY, 5)
                .field(2, "Money", 2_437_143_533)
                .field(3, "StartOfRoundMoney", 920_301_311)
                .field(4, "TotalMoneyGranted", 3_974_878_511),
            Group::new(4, PURCHASE, 6)
                .field(2, "Purchaseable", 1_335_589_074)
                .field(4, "PurchasingPlayerState", 1_171_100_612)
                .field(5, "PurchasableTransactionSource", 2_048_697_847),
            Group::new(5, "/Synthetic/Item", 12).field(11, "Owner", 1_022_089_157),
        ],
    }
}

fn owner(actor: u32, target: u32) -> FieldRecord {
    let path = match actor {
        2 | 4 => PLAYER,
        6 => INFO,
        _ => "/Synthetic/Item",
    };
    reference(field(actor, path, 11, "Owner", 1_022_089_157), target)
}

fn sample(fields: &[FieldRecord]) -> Result<economy::History, economy::Error> {
    let registry = schema(&ledger_snapshot());
    let mut replay = Replay::new(Build::V1311);
    replay
        .event(&EventKind::RoundStarted(1).at(100))
        .event(&EventKind::RoundStarted(2).at(1000))
        .event(&EventKind::SwitchTeams(2).at(1200))
        .event(&EventKind::RoundStarted(3).at(1500));
    let mut builder = economy::Builder::default();
    let mut summary = ReplayReader::new(builder.requirements())
        .read(&replay.finish(), &mut builder)
        .unwrap();
    let actors = [open(40, "/Synthetic/Item")];
    builder.observe(&ReplayEvent::Records(ReplayRecords {
        schema: registry.packet_schema(),
        fields,
        actors: &actors,
        ..Default::default()
    }))?;
    count(&mut summary, fields, &actors, &[]);
    summary.net_guids.push(NetGuidRecord {
        net_guid: 51,
        path: "SyntheticAsset".into(),
        outer_net_guid: None,
    });
    builder.finish(&summary)
}

#[test]
fn grants_need_the_next_first_start_and_same_packet() {
    let fields = [
        credit(100, 2, 800),
        credit(995, 3, 0),
        credit(995, 4, 5000),
        credit(1000, 3, 5000),
        credit(1200, 2, 0),
        credit(1500, 2, 100),
    ];
    let history = sample(&fields).unwrap();
    assert_eq!(history.money(2)[1].reset, Some(Reset::PairedGrant));
    assert_eq!(history.money(2)[2].reset, Some(Reset::PairedGrant));
    assert_eq!(
        history.balance_at(2, 1200).unwrap().reset,
        Some(Reset::SideSwitch)
    );
    assert_eq!(history.balance_at(2, 1500).unwrap().reset, None);
    assert_eq!(history.coverage.paired_grants, 1);
    for i in 0..2 {
        let mut different = fields.clone();
        if i == 0 {
            different[1].packet_id -= 1;
        } else {
            different[3] = credit(1000, 3, 1000);
        }
        assert_eq!(sample(&different).unwrap().coverage.paired_grants, 0);
    }
}

fn sparse() -> Vec<FieldRecord> {
    let mut parent = field(6, INFO, 39, "RoundInfos", 2_783_881_932);
    let (bytes, bits) = array(1, &[(0, vec![(40, uint(1, 32)), (41, uint(1000, 32))])]).finish();
    parent.bit_count = bits;
    parent.raw_bits = Some(bytes.into());
    let child = |label: &str, n: i64| FieldRecord {
        handle: 0,
        raw_bits: None,
        bit_count: 0,
        compatible_checksum: None,
        field_name: Some(format!("RoundInfos[0].{label}").into()),
        value: FieldValue::I64(n),
        ..parent.clone()
    };
    vec![
        subject(2, 'a'),
        owner(2, 20),
        owner(6, 20),
        credit(250, 3, 700),
        credit(251, 2, 450),
        child("RoundNumber", 1),
        child("StartOfRoundMoney", 1000),
        parent,
    ]
}

#[test]
fn sparse_info_requires_exact_member_windows_and_unique_controller() {
    let mut fields = sparse();
    let history = sample(&fields).unwrap();
    let row = &history.snapshots()[0];
    assert_eq!(row.player_state_net_guid, Some(2));
    assert_eq!(row.round.unwrap().round_number, 1);
    assert_eq!(row.info.start_of_round_money, Some(1000));
    assert_eq!(row.start_money.unwrap().value, 700);
    assert_eq!(row.last_money.unwrap().credit, Credit::Money);
    assert_eq!(row.money_low, Some(450));
    fields.push(owner(6, 22));
    let history = sample(&fields).unwrap();
    assert_eq!(history.coverage.ambiguous_owner_updates, 1);
    assert_eq!(history.snapshots()[0].player_state_net_guid, None);
    assert_eq!(history.snapshots()[0].money_low, None);
    fields[6].value = FieldValue::I64(700);
    assert_eq!(sample(&fields).unwrap_err(), economy::Error::RoundInfos);
}

#[test]
fn first_owner_differs_from_buyer_and_private_subjects_are_absent_from_json() {
    let mut buyer = reference(
        field(40, PURCHASE, 4, "PurchasingPlayerState", 1_171_100_612),
        2,
    );
    buyer.object_net_guid = Some(50);
    let mut item = reference(field(40, PURCHASE, 2, "Purchaseable", 1_335_589_074), 51);
    item.object_net_guid = Some(50);
    let mut code = field(
        40,
        PURCHASE,
        5,
        "PurchasableTransactionSource",
        2_048_697_847,
    );
    code.object_net_guid = Some(50);
    code.bit_count = 5;
    code.value = FieldValue::I64(31);
    code.raw_bits = Some(vec![31].into());
    let fields = [
        subject(2, 'a'),
        subject(4, 'b'),
        spawned(2, 8),
        spawned(4, 10),
        owner(40, 10),
        owner(40, 8),
        buyer,
        item,
        code,
    ];
    let result = sample(&fields).unwrap();
    let buy = &result.purchases()[0];
    assert_eq!(buy.purchased_for_other, Some(true));
    assert_eq!(buy.owner_player_state_net_guid, Some(4));
    assert_eq!(buy.transaction_source, Some(31));
    assert_eq!(buy.purchaseable.as_deref(), Some("SyntheticAsset"));
    let mut replay = summary(Routes::GAMEPLAY);
    let mut game = MatchBuilder::default();
    game.observe(&ReplayEvent::Metadata(&replay.metadata))
        .unwrap();
    game.observe(&ReplayEvent::Records(ReplayRecords {
        fields: &fields[..4],
        wire_routes: Routes::GAMEPLAY,
        wire_values: Some(&[]),
        ..Default::default()
    }))
    .unwrap();
    replay.field_rows = 4;
    let projection = game.finish(&replay).unwrap();
    let text = projection.to_json(&replay).unwrap();
    for id in &fields[..2] {
        assert!(!text.contains(id.value_str().unwrap()));
        assert!(!format!("{:?}", projection.roster).contains(id.value_str().unwrap()));
    }
}
