#![forbid(unsafe_code)]

use super::{
    STATE,
    support::{PLAYER, count, field, int, open, reference, schema, spawned, subject, summary},
};
use vrf_decode::Routes;
use vrf_engine::{RecordSink, ReplayEvent, ReplayReader, ReplayRecords};
use vrf_game::{
    Team, classes::Agent, loadout_state as loadout, random_state as random, recognition,
};
use vrf_records::{ActorRecord, FieldRecord, FieldValue};
use vrf_testkit::{
    BitBuf, BitWrite, Build, Replay,
    actor::{Actor, Spawn, Target},
    frame::Frame,
    replication::{calls, guid, layout, uint},
    schema::{Group, Guid, Snapshot},
};

const INFO: &str = "/Script/ShooterGame.OwnerExclusivePlayerInfo";
const AMMO: &str = "/Script/ShooterGame.AmmoComponent";
const CHARGE: &str = "/Script/ShooterGame.EquipmentChargeComponent";
const SIGNATURE: &str = "/Script/ShooterGame.SignatureAbilityResourceComponent";
const GUN: &str = "/Game/Characters/Components/Comp_Ability_GunAmmoResourceComponent.Comp_Ability_GunAmmoResourceComponent_C";
const AUTO: &str = "/Script/ShooterGame.AutoEquipTransitionContext";
const READY: &str = "/Script/ShooterGame.ReadyingStateComponent";
const INVENTORY: &str = "/Script/ShooterGame.AresInventory";
const ITEM: &str = "/Game/Example/Item.Item_C";
const RNG: &str = "/Script/ShooterGame.NetworkedRandomNumberGeneratorComponent";
const CHAMPION: &str =
    "/Game/GameModes/Components/Comp_GameState_KillChampion.Comp_GameState_KillChampion_C";

fn spawn(archetype: u32) -> Option<Spawn> {
    Some(Spawn {
        archetype,
        ..Spawn::default()
    })
}

fn component(mut row: FieldRecord, id: u32) -> FieldRecord {
    row.object_net_guid = Some(id);
    row
}

fn project<B: RecordSink + Default>(
    build: Build,
    declarations: &Snapshot,
    actors: &[ActorRecord],
    fields: &[FieldRecord],
) -> B::Output
where
    B::Error: std::fmt::Debug,
{
    let registry = schema(declarations);
    let mut builder = B::default();
    let mut replay = ReplayReader::default()
        .read(&Replay::new(build).finish(), &mut builder)
        .unwrap();
    count(&mut replay, fields, actors, &[]);
    builder
        .visit(ReplayEvent::Records(ReplayRecords {
            schema: registry.packet_schema(),
            fields,
            actors,
            ..Default::default()
        }))
        .unwrap();
    builder.finish(&replay).unwrap()
}

pub(super) fn champions(crc: u32, component_outer: u32) -> Vec<u8> {
    let build = Build::V1311;
    let declarations = Snapshot {
        guids: vec![
            Guid::new(3, 0, "/Game/GameModes/Bomb/BombGameState"),
            Guid::new(9, 3, "Default__BombGameState_C"),
            Guid::new(5, 0, "/Game/GameModes/Bomb/BombPlayerState"),
            Guid::new(11, 5, "Default__BombPlayerState_C"),
            Guid::new(7, 0, CHAMPION),
            Guid::new(12, component_outer, "Comp_GameState_KillChampion"),
        ],
        groups: vec![
            Group::new(1, PLAYER, 215).field(23, "Subject", 739_601_100),
            Group::cache(2, CHAMPION, 2)
                .field(0, "MulticastUpdateChampion", 1_370_850_487)
                .field(1, "MulticastUpdateTeamChampion", crc),
            Group::new(3, format!("{CHAMPION}:MulticastUpdateChampion"), 2).field(
                0,
                "NewChampion",
                4_086_908_247,
            ),
            Group::new(4, format!("{CHAMPION}:MulticastUpdateTeamChampion"), 3)
                .field(0, "Attacker Champion", 2_894_162_468)
                .field(1, "Defender Champion", 331_113_424),
            Group::new(5, STATE, 154).field(11, "Owner", 1_022_089_157),
        ],
    };
    let state = Actor::new(build, 3, 2);
    let player = Actor::new(build, 4, 4);
    let mut account = BitBuf::new();
    account.fstring(subject(4, 'a').value_str().unwrap());
    let block = state.block(
        Target::Subobject {
            id: 12,
            class: 7,
            outer: None,
        },
        false,
        &calls(
            2,
            &[
                (0, layout(&[(0, guid(4))])),
                (1, layout(&[(0, guid(4))])),
                (1, layout(&[(1, guid(6))])),
                (1, layout(&[(0, guid(0)), (1, guid(4))])),
            ],
        ),
    );
    let data = Frame::new(1.25)
        .schema(&declarations)
        .bunch(player.open(spawn(11), &player.properties(&[(23, account)])))
        .bunch(state.open(spawn(9), &block))
        .encode();
    let mut file = Replay::new(build);
    file.data(0, 1250, &data);
    file.finish()
}

#[test]
fn grouped_champions_keep_sparse_arguments_separate() {
    use recognition::{Attribution::Player, Kind::*};
    let data = champions(888_164_233, 2);
    let report = recognition::read(&data).unwrap().value;
    let rows = &report.observations;
    assert_eq!(report.refused, 0);
    assert_eq!(
        rows.iter()
            .map(|r| (r.kind, r.subject_net_guid))
            .collect::<Vec<_>>(),
        [
            (NewChampion, 4),
            (AttackerChampion, 4),
            (DefenderChampion, 6),
            (AttackerChampion, 0),
            (DefenderChampion, 4),
        ]
    );
    assert_eq!(rows[0].position.source.time_ms, 1250);
    assert_eq!(rows[0].position.source.object_net_guid, Some(12));
    assert_eq!(
        rows[0].attribution,
        Some(Player {
            player_state_net_guid: 4,
            subject_row_ordinal: 0
        })
    );
    assert_eq!(rows[2].attribution, None);
    assert_eq!(rows[3].attribution, None);
    assert_ne!(rows[1].call_row_ordinal, rows[2].call_row_ordinal);
    assert_eq!(
        rows[3].call_row_ordinal,
        Some(rows[3].position.field_row_ordinal)
    );
    assert_eq!(rows[4].call_row_ordinal, rows[3].call_row_ordinal);
    assert!(!format!("{report:?}").contains(subject(4, 'a').value_str().unwrap()));
    let bad_method = recognition::read(&champions(0, 2)).unwrap().value;
    assert_eq!(bad_method.observations.len(), 1);
    assert_eq!(bad_method.observations[0].kind, NewChampion);
    let bad_outer = recognition::read(&champions(888_164_233, 8)).unwrap().value;
    assert!(bad_outer.observations.is_empty());
}

#[test]
fn ceremonies_require_a_prior_player_or_registered_game_team() {
    use recognition::{Attribution, Kind::*};
    let mut declarations = Snapshot {
        guids: vec![Guid::new(8, 2, "BlueTeam"), Guid::new(10, 4, "RedTeam")],
        groups: vec![Group::new(1, PLAYER, 215).field(23, "Subject", 739_601_100)],
    };
    let mut actors = vec![open(2, STATE), open(4, PLAYER), open(6, PLAYER)];
    let mut fields = vec![subject(4, 'a')];
    let mut expected = Vec::new();
    for (path, name, crc, kind, id) in [
        (
            "UI/InGame/HUD/Ceremonies/AceCeremony.AceCeremony_C",
            "AcePlayer",
            1_841_902_276,
            AcePlayer,
            4,
        ),
        (
            "FlawlessCeremony.FlawlessCeremony_C",
            "FlawlessTeam",
            3_355_379_499,
            FlawlessTeam,
            8,
        ),
        (
            "ThriftyCeremony.ThriftyCeremony_C",
            "SalvagingTeam",
            936_511_401,
            SalvagingTeam,
            8,
        ),
        (
            "TeamAceCeremony.TeamAceCeremony_C",
            "TeamAcingTeam",
            1_655_581_842,
            TeamAcingTeam,
            8,
        ),
        (
            "CloserCeremony.CloserCeremony_C",
            "CloserPlayer",
            951_985_780,
            CloserPlayer,
            4,
        ),
        (
            "ClutchCeremony.ClutchCeremony_C",
            "ClutchPlayer",
            829_915_424,
            ClutchPlayer,
            4,
        ),
    ] {
        for prefix in ["", "Ceremonies/"] {
            if kind == AcePlayer && !prefix.is_empty() {
                continue;
            }
            let path = format!("/Game/{prefix}{path}");
            let index = declarations.groups.len() as u32 + 1;
            let actor = 20 + index * 2;
            let slots = if kind == SalvagingTeam { 19 } else { 17 };
            declarations
                .groups
                .push(Group::new(index, &path, slots).field(15, name, crc));
            actors.push(open(actor, &path));
            let row = field(actor, &path, 15, name, crc);
            fields.push(reference(row.clone(), id));
            expected.push((kind, id, true));
            for target in [0, 6, 10, if id == 8 { 4 } else { 8 }] {
                fields.push(reference(row.clone(), target));
                expected.push((kind, target, false));
            }
        }
    }
    let last = fields.last().unwrap().clone();
    fields.push(subject(6, 'a'));
    fields.push(reference(last.clone(), 4));
    expected.push((ClutchPlayer, 4, false));
    let mut dirty = reference(last.clone(), 4);
    dirty.value = FieldValue::I64(6);
    fields.push(dirty);
    fields.push(component(reference(last, 4), 12));
    let report = project::<recognition::Builder>(Build::V1311, &declarations, &actors, &fields);
    assert_eq!(report.refused, 2);
    assert_eq!(report.observations.len(), expected.len());
    for (r, (kind, id, linked)) in report.observations.iter().zip(expected) {
        assert_eq!((r.kind, r.subject_net_guid), (kind, id));
        assert_eq!(r.call_row_ordinal, None);
        let link = match (id, linked) {
            (4, true) => Some(Attribution::Player {
                player_state_net_guid: 4,
                subject_row_ordinal: 0,
            }),
            (8, true) => Some(Attribution::Team {
                game_state_net_guid: 2,
                team: Team::Blue,
            }),
            _ => None,
        };
        assert_eq!(r.attribution, link);
    }
}

fn owner(actor: u32, class: &str, target: u32) -> FieldRecord {
    reference(field(actor, class, 11, "Owner", 1_022_089_157), target)
}

fn amount(receiver: &str, id: u32, amount: i32) -> FieldRecord {
    component(
        int(
            field(6, receiver, 2, "AuthResourceAmount", 4_065_072_363),
            amount,
        ),
        id,
    )
}

fn code(mut row: FieldRecord, id: u32, value: u8, width: u32) -> FieldRecord {
    row.raw_bits = Some(vec![value].into());
    row.bit_count = width;
    row.value = FieldValue::I64(value.into());
    component(row, id)
}

fn inventory() -> Snapshot {
    let pawn = Agent::Hunter.character_class();
    let charges = |index, class, slots| {
        Group::new(index, class, slots)
            .field(2, "AuthResourceAmount", 4_065_072_363)
            .field(5, "ChargesBoughtThisRound", 3_155_560_253)
            .field(6, "CurrentTemporaryCharges", 3_985_094_246)
            .field(7, "TotalChargesAllowedToPurchaseThisRound", 3_388_344_896)
    };
    Snapshot {
        guids: vec![
            Guid::new(12, 4, "InventoryComponent"),
            Guid::new(14, 6, "MagazineAmmo"),
            Guid::new(16, 6, "ReserveAmmo"),
            Guid::new(18, 6, "EquipmentCharge"),
            Guid::new(20, 6, "Comp_Ability_GunAmmoResourceComponent"),
            Guid::new(22, 6, "SignatureAbilityResource"),
            Guid::new(26, 6, "ReadyingState"),
            Guid::new(28, 4, "MagazineAmmo"),
        ],
        groups: vec![
            Group::new(1, PLAYER, 215)
                .field(11, "Owner", 1_022_089_157)
                .field(198, "SpawnedCharacter", 1_413_303_948),
            Group::new(2, pawn, 15).field(14, "PlayerState", 3_964_024_390),
            Group::new(3, ITEM, 12).field(11, "Owner", 1_022_089_157),
            Group::new(4, INFO, 53)
                .field(11, "Owner", 1_022_089_157)
                .field(15, "NumDeathStreak", 1_425_653_254)
                .field(34, "EndOfRoundBeforeRewardsMoney", 3_193_971_073)
                .field(35, "bLoadoutFinalized", 3_566_035_942),
            Group::new(5, INVENTORY, 34).field(25, "RespawnNumber", 1_835_148_649),
            Group::new(6, AMMO, 6).field(2, "AuthResourceAmount", 4_065_072_363),
            charges(7, CHARGE, 9).field(3, "MaxCharges", 1_692_235_569),
            charges(8, GUN, 9),
            charges(9, SIGNATURE, 11).field(9, "AuthSignatureChargeAmount", 1_533_792_624),
            Group::new(10, AUTO, 4).field(2, "EquipSource", 107_481_604),
            Group::new(11, READY, 6).field(2, "AuthEquipSpeed", 3_151_779_304),
        ],
    }
}

fn respawn(number: i32) -> FieldRecord {
    component(
        int(
            field(4, INVENTORY, 25, "RespawnNumber", 1_835_148_649),
            number,
        ),
        12,
    )
}

#[test]
fn loadout_keeps_distinct_receivers_and_prior_context() {
    use loadout::{AmmoPool, Receiver::*, Value::*};
    let pawn = Agent::Hunter.character_class();
    let actors = [open(2, PLAYER), open(4, pawn), open(6, ITEM), open(8, INFO)];
    let mut finalized = field(8, INFO, 35, "bLoadoutFinalized", 3_566_035_942);
    finalized.raw_bits = Some(vec![1].into());
    finalized.bit_count = 1;
    finalized.value = FieldValue::Bool(true);
    let fields = [
        amount(AMMO, 14, 9),
        owner(2, PLAYER, 40),
        spawned(2, 4),
        reference(field(4, pawn, 14, "PlayerState", 3_964_024_390), 2),
        respawn(3),
        owner(6, ITEM, 4),
        owner(8, INFO, 40),
        int(field(8, INFO, 15, "NumDeathStreak", 1_425_653_254), 0),
        int(
            field(8, INFO, 34, "EndOfRoundBeforeRewardsMoney", 3_193_971_073),
            100,
        ),
        finalized,
        amount(AMMO, 14, 7),
        amount(AMMO, 16, 28),
        amount(CHARGE, 18, 2),
        amount(GUN, 20, 1),
        amount(SIGNATURE, 22, 3),
        component(int(field(6, CHARGE, 3, "MaxCharges", 1_692_235_569), 3), 18),
        component(
            int(
                field(6, CHARGE, 5, "ChargesBoughtThisRound", 3_155_560_253),
                1,
            ),
            18,
        ),
        component(
            int(
                field(6, SIGNATURE, 6, "CurrentTemporaryCharges", 3_985_094_246),
                -1,
            ),
            22,
        ),
        component(
            int(
                field(
                    6,
                    GUN,
                    7,
                    "TotalChargesAllowedToPurchaseThisRound",
                    3_388_344_896,
                ),
                2,
            ),
            20,
        ),
        component(
            int(
                field(6, SIGNATURE, 9, "AuthSignatureChargeAmount", 1_533_792_624),
                1,
            ),
            22,
        ),
        code(
            field(6, READY, 2, "AuthEquipSpeed", 3_151_779_304),
            26,
            2,
            3,
        ),
        code(field(6, AUTO, 2, "EquipSource", 107_481_604), 24, 9, 4),
        respawn(4),
        amount(AMMO, 14, 6),
        owner(6, ITEM, 0),
        amount(AMMO, 14, 5),
    ];
    let history = project::<loadout::Builder>(Build::V1311, &inventory(), &actors, &fields);
    assert_eq!(history.refused, 0);
    let writes = &history.writes;
    assert_eq!(writes.len(), 18);
    assert!(writes[0].owner.is_none() && writes[0].respawn.is_none());
    assert_eq!(writes[1].value, NumDeathStreak(0));
    assert_eq!(writes[2].value, EndOfRoundBeforeRewardsMoney(100));
    assert_eq!(writes[3].value, LoadoutFinalized(true));
    assert_eq!(writes[1].owner.unwrap().net_guid, 40);
    for row in &writes[1..16] {
        assert_eq!(row.character_net_guid, Some(4));
        assert_eq!(row.player_state_net_guid, Some(2));
        let life = row.respawn.unwrap();
        assert_eq!(life.number, 3);
        assert_eq!(life.position.source.object_net_guid, Some(12));
        assert!(life.position.precedes(row.position));
    }
    assert_eq!(writes[4].owner.unwrap().net_guid, 4);
    assert_eq!(writes[4].owner.unwrap().field_row_ordinal, 5);
    assert_eq!(writes[4].position.source.actor_net_guid, 6);
    assert_eq!(writes[4].position.source.object_net_guid, Some(14));
    assert_eq!(writes[4].receiver, AmmoComponent(Some(AmmoPool::Magazine)));
    assert_eq!(writes[5].receiver, AmmoComponent(Some(AmmoPool::Reserve)));
    assert_eq!(writes[6].receiver, EquipmentChargeComponent);
    assert_eq!(writes[7].receiver, GunAmmoResourceComponent);
    assert_eq!(writes[8].receiver, SignatureAbilityResourceComponent);
    assert_eq!(writes[8].receiver.class_path(), SIGNATURE);
    assert_eq!(
        writes[4..16].iter().map(|r| r.value).collect::<Vec<_>>(),
        [
            AuthResourceAmount(7),
            AuthResourceAmount(28),
            AuthResourceAmount(2),
            AuthResourceAmount(1),
            AuthResourceAmount(3),
            MaxCharges(3),
            ChargesBoughtThisRound(1),
            CurrentTemporaryCharges(-1),
            TotalChargesAllowedToPurchaseThisRound(2),
            AuthSignatureChargeAmount(1),
            AuthEquipSpeed(2),
            EquipSource(9),
        ]
    );
    assert_eq!(writes[16].respawn.unwrap().number, 4);
    assert_eq!(writes[17].owner.unwrap().net_guid, 0);
    assert!(writes[17].character_net_guid.is_none() && writes[17].respawn.is_none());
}

#[test]
fn early_layout_keeps_both_caches_and_original_equip_slot() {
    use loadout::Value::*;
    let declarations = Snapshot {
        guids: vec![],
        groups: vec![
            Group::new(1, INFO, 56)
                .field(18, "NumDeathStreak", 1_425_653_254)
                .field(19, "StartOfRoundMoneyCache", 2_290_153_656)
                .field(20, "StartOfRoundLoadoutValueCache", 3_549_149_446)
                .field(37, "EndOfRoundBeforeRewardsMoney", 3_193_971_073),
            Group::new(2, AUTO, 3).field(1, "EquipSource", 107_481_604),
        ],
    };
    let actors = [open(2, INFO), open(6, ITEM)];
    let fields = [
        int(field(2, INFO, 18, "NumDeathStreak", 1_425_653_254), 3),
        int(
            field(2, INFO, 19, "StartOfRoundMoneyCache", 2_290_153_656),
            125,
        ),
        int(
            field(2, INFO, 20, "StartOfRoundLoadoutValueCache", 3_549_149_446),
            450,
        ),
        int(
            field(2, INFO, 37, "EndOfRoundBeforeRewardsMoney", 3_193_971_073),
            55,
        ),
        code(field(6, AUTO, 1, "EquipSource", 107_481_604), 12, 4, 4),
    ];
    let early = project::<loadout::Builder>(Build::V1106, &declarations, &actors, &fields);
    assert_eq!(
        early.writes.iter().map(|w| w.value).collect::<Vec<_>>(),
        [
            NumDeathStreak(3),
            StartOfRoundMoneyCache(125),
            StartOfRoundLoadoutValueCache(450),
            EndOfRoundBeforeRewardsMoney(55),
            EquipSource(4),
        ]
    );
    let late = project::<loadout::Builder>(Build::V1311, &declarations, &actors, &fields);
    assert!(late.writes.is_empty());
    assert_eq!(late.refused, 5);
}

#[test]
fn loadout_invalid_writes_do_not_reuse_prior_links() {
    let actors = [
        open(2, PLAYER),
        open(4, Agent::Hunter.character_class()),
        open(6, ITEM),
        open(8, INFO),
        open(10, PLAYER),
    ];
    let mut wrong_value = amount(AMMO, 14, 2);
    wrong_value.value = FieldValue::I64(3);
    let mut bad_crc = amount(AMMO, 14, 2);
    bad_crc.compatible_checksum = Some(1);
    let mut bad_owner = owner(6, ITEM, 4);
    bad_owner.bit_count = 7;
    let mut bad_respawn = respawn(4);
    bad_respawn.value = FieldValue::I64(3);
    let fields = [
        owner(6, ITEM, 4),
        respawn(2),
        amount(AMMO, 14, 8),
        bad_respawn,
        amount(AMMO, 14, 7),
        bad_owner,
        amount(AMMO, 14, 6),
        owner(8, INFO, 40),
        owner(2, PLAYER, 40),
        owner(10, PLAYER, 40),
        int(field(8, INFO, 15, "NumDeathStreak", 1_425_653_254), 2),
        wrong_value,
        bad_crc,
        amount(AMMO, 28, 1),
        amount(AMMO, 0, 1),
        amount(AMMO, 6, 1),
        component(
            int(field(8, INFO, 15, "NumDeathStreak", 1_425_653_254), 1),
            24,
        ),
        code(
            field(6, READY, 2, "AuthEquipSpeed", 3_151_779_304),
            26,
            2,
            4,
        ),
        code(field(6, AUTO, 2, "EquipSource", 107_481_604), 24, 16, 4),
        amount("/Script/ShooterGame.UnrelatedComponent", 30, 3),
    ];
    let history = project::<loadout::Builder>(Build::V1311, &inventory(), &actors, &fields);
    assert_eq!(history.refused, 8);
    let writes = &history.writes;
    assert_eq!(writes.len(), 4);
    assert_eq!(writes[0].respawn.unwrap().number, 2);
    assert_eq!(writes[1].character_net_guid, Some(4));
    assert!(writes[1].respawn.is_none());
    assert!(writes[2].owner.is_none() && writes[2].character_net_guid.is_none());
    assert_eq!(writes[3].owner.unwrap().net_guid, 40);
    assert!(writes[3].player_state_net_guid.is_none());
}

fn seeds() -> Snapshot {
    Snapshot {
        guids: vec![
            Guid::new(3, 0, "/Game/Example/Item"),
            Guid::new(5, 3, "Default__Item_C"),
            Guid::new(7, 0, RNG),
        ],
        groups: vec![
            Group::new(1, ITEM, 12).field(11, "Owner", 1_022_089_157),
            Group::new(2, RNG, 5)
                .field(2, "AuthInitialRandomSeed", 1_366_626_417)
                .field(3, "AuthCurrentRandomSeed", 373_610_236),
        ],
    }
}

pub(super) fn seed_replay(word: u64) -> Vec<u8> {
    let item = Actor::new(Build::V1311, 3, 6);
    let block = |object, a, b| {
        item.block(
            Target::Subobject {
                id: object,
                class: 7,
                outer: None,
            },
            true,
            &layout(&[(2, uint(a, 32)), (3, uint(b, 32))]),
        )
    };
    let mut file = Replay::new(Build::V1311);
    let data = Frame::new(1.0)
        .schema(&seeds())
        .bunch(item.open(spawn(5), &block(10, word, word)))
        .encode();
    let later = Frame::new(2.5)
        .bunch(item.update([block(10, word, 1), block(12, word, 1), block(10, 2, 1)].concat()))
        .encode();
    file.data(0, 2500, &[data, later].concat());
    file.finish()
}

#[test]
fn seed_changes_are_independent_and_values_do_not_escape() {
    use random::{Change::*, Field::*};
    let word = 987_654_321;
    let bytes = seed_replay(word);
    let history = random::read(&bytes).unwrap().value;
    assert_eq!(
        history
            .writes
            .iter()
            .map(|w| (w.field, w.change))
            .collect::<Vec<_>>(),
        [
            (Initial, First),
            (Current, First),
            (Initial, Repeated),
            (Current, Changed),
            (Initial, First),
            (Current, First),
            (Initial, Changed),
            (Current, Repeated),
        ]
    );
    assert_eq!(history.writes[0].position.source.time_ms, 1000);
    assert_eq!(history.writes[4].position.source.time_ms, 2500);
    assert_eq!(history.writes[4].position.source.object_net_guid, Some(12));
    assert_eq!(history.initial.first, 2);
    assert_eq!(history.initial.changed, 1);
    assert_eq!(history.initial.repeated, 1);
    assert_eq!(history.current, history.initial);
    assert!(!format!("{history:?}").contains(&word.to_string()));
    let projected = vrf_game::read(&bytes).unwrap();
    assert_eq!(
        projected.summary.wire_counts.unwrap().routes,
        Routes::GAMEPLAY
    );
}

fn current(actor: u32, object: u32, n: i32) -> FieldRecord {
    component(
        int(
            field(actor, RNG, 3, "AuthCurrentRandomSeed", 373_610_236),
            n,
        ),
        object,
    )
}

#[test]
fn opening_a_generation_resets_the_baseline_and_retiring_a_channel_expires_it() {
    use random::Change::*;
    let registry = schema(&seeds());
    let mut replay = summary(Routes::NONE);
    let mut builder = random::Builder::default();
    builder
        .observe(&ReplayEvent::Metadata(&replay.metadata))
        .unwrap();
    let mut packet = |events: &[(u32, u32, &'static str)], writes: &[(u32, u32, i32)]| {
        let packet_id = replay.packets;
        let actors: Vec<_> = events
            .iter()
            .map(|&(id, channel_index, event)| ActorRecord {
                channel_index,
                event,
                packet_id,
                ..open(id, ITEM)
            })
            .collect();
        let fields: Vec<_> = writes
            .iter()
            .map(|&(id, channel_index, n)| FieldRecord {
                channel_index,
                packet_id,
                ..current(id, 17, n)
            })
            .collect();
        count(&mut replay, &fields, &actors, &[]);
        builder
            .observe(&ReplayEvent::Records(ReplayRecords {
                schema: registry.packet_schema(),
                fields: &fields,
                actors: &actors,
                ..Default::default()
            }))
            .unwrap();
    };
    packet(&[], &[(2, 5, 3)]);
    packet(&[(2, 5, "open")], &[(2, 5, 3), (2, 6, 4)]);
    packet(&[(2, 5, "dormant")], &[(2, 5, 4)]);
    packet(&[], &[(2, 5, 5)]);
    packet(&[(2, 9, "open")], &[(2, 9, 4), (2, 9, 4)]);
    packet(&[(4, 9, "open")], &[(4, 9, 4)]);
    packet(&[], &[(2, 9, 5)]);
    packet(&[(4, 9, "close")], &[]);
    packet(&[], &[(4, 9, 5)]);
    packet(&[(4, 9, "open")], &[(4, 9, 5)]);
    let history = builder.finish(&replay).unwrap();
    assert_eq!(history.current.unmatched, 5);
    assert_eq!(
        history
            .writes
            .iter()
            .map(|w| (w.actor_open_ordinal, w.change))
            .collect::<Vec<_>>(),
        [
            (0, First),
            (0, Changed),
            (2, First),
            (2, Repeated),
            (3, First),
            (5, First)
        ]
    );
}

#[test]
fn seed_refusals_break_only_the_affected_comparison() {
    use random::Change::*;
    let mut bad_crc = current(2, 8, 3);
    bad_crc.compatible_checksum = Some(1);
    let mut short = current(2, 8, 3);
    short.bit_count = 31;
    let mut conflict = current(2, 8, 3);
    conflict.value = FieldValue::I64(4);
    let fields = [
        current(2, 8, i32::MIN),
        current(2, 10, 0),
        bad_crc,
        short,
        conflict,
        current(2, 8, i32::MAX),
        current(2, 10, 1),
        current(2, 0, 3),
        current(2, 1, 3),
        current(2, 2, 3),
        current(2, 14, 3),
    ];
    let mut declarations = seeds();
    declarations.guids.push(Guid::new(14, 6, "OtherReceiver"));
    let history =
        project::<random::Builder>(Build::V1311, &declarations, &[open(2, ITEM)], &fields);
    assert_eq!(history.current.refused, 3);
    assert_eq!(history.current.unmatched, 4);
    assert_eq!(history.current.first, 2);
    assert_eq!(history.current.after_refusal, 1);
    assert_eq!(
        history.writes.iter().map(|w| w.change).collect::<Vec<_>>(),
        [First, First, AfterRefusal, Changed]
    );
}

#[test]
fn builders_reject_partial_streams_and_require_explicit_rpc_capture() {
    let empty = Replay::new(Build::V1311).finish();
    assert!(
        recognition::read(&empty)
            .unwrap()
            .value
            .observations
            .is_empty()
    );
    assert!(loadout::read(&empty).unwrap().value.writes.is_empty());
    assert!(random::read(&empty).unwrap().value.writes.is_empty());
    let mut replay = summary(Routes::NONE);
    let mut awards = recognition::Builder::default();
    assert!(awards.requirements().routes().groups_rpc_arguments());
    awards
        .observe(&ReplayEvent::Metadata(&replay.metadata))
        .unwrap();
    let group = format!("{CHAMPION}_ClassNetCache");
    let fields = [component(
        reference(
            field(
                2,
                &group,
                0,
                "MulticastUpdateChampion.NewChampion",
                4_086_908_247,
            ),
            4,
        ),
        12,
    )];
    let records = ReplayEvent::Records(ReplayRecords {
        fields: &fields,
        ..Default::default()
    });
    assert_eq!(
        awards.observe(&records),
        Err(recognition::Error::MissingWire)
    );
    assert_eq!(awards.finish(&replay), Err(recognition::Error::MissingWire));

    let mut loadout = loadout::Builder::default();
    assert_eq!(loadout.requirements().routes(), Routes::NONE);
    loadout
        .observe(&ReplayEvent::Metadata(&replay.metadata))
        .unwrap();
    loadout.observe(&records).unwrap();
    assert_eq!(loadout.finish(&replay), Err(loadout::Error::Incomplete));

    let mut seeds = random::Builder::default();
    assert_eq!(seeds.requirements().routes(), Routes::NONE);
    seeds
        .observe(&ReplayEvent::Metadata(&replay.metadata))
        .unwrap();
    seeds.observe(&records).unwrap();
    assert_eq!(seeds.observe(&records), Err(random::Error::Incomplete));
    count(&mut replay, &fields, &[], &[]);
    assert_eq!(seeds.finish(&replay), Err(random::Error::Incomplete));
}

#[test]
fn malformed_clocks_and_unmeasured_builds_fail_closed() {
    let mut replay = summary(Routes::NONE);
    replay.non_finite_frame_times = 1;
    let metadata = ReplayEvent::Metadata(&replay.metadata);
    let mut awards = recognition::Builder::default();
    let mut resources = loadout::Builder::default();
    let mut seeds = random::Builder::default();
    awards.observe(&metadata).unwrap();
    resources.observe(&metadata).unwrap();
    seeds.observe(&metadata).unwrap();
    assert_eq!(awards.finish(&replay), Err(recognition::Error::Clock));
    assert_eq!(resources.finish(&replay), Err(loadout::Error::Clock));
    assert_eq!(seeds.finish(&replay), Err(random::Error::Clock));

    replay.metadata.header.replay_version.branch = "unmeasured".into();
    let unknown = ReplayEvent::Metadata(&replay.metadata);
    assert_eq!(
        recognition::Builder::default().observe(&unknown),
        Err(recognition::Error::Unsupported)
    );
    assert_eq!(
        loadout::Builder::default().observe(&unknown),
        Err(loadout::Error::Unsupported)
    );
    assert_eq!(
        random::Builder::default().observe(&unknown),
        Err(random::Error::Unsupported)
    );
}

pub(super) fn loadout_replay() -> Vec<u8> {
    let mut declarations = inventory();
    declarations.guids.extend([
        Guid::new(3, 0, "/Script/ShooterGame"),
        Guid::new(5, 3, "Default__OwnerExclusivePlayerInfo"),
        Guid::new(7, 0, "/Game/Example/Item"),
        Guid::new(9, 7, "Default__Item_C"),
        Guid::new(11, 0, CHARGE),
    ]);
    let info = Actor::new(Build::V1311, 3, 8);
    let item = Actor::new(Build::V1311, 4, 6);
    let charges = item.block(
        Target::Subobject {
            id: 18,
            class: 11,
            outer: None,
        },
        true,
        &layout(&[(2, uint(1, 32)), (5, uint(0, 32))]),
    );
    let frame = Frame::new(1.0)
        .schema(&declarations)
        .bunch(info.open(
            spawn(5),
            &info.properties(&[(11, guid(40)), (15, uint(2, 32)), (35, vec![false])]),
        ))
        .bunch(item.open(spawn(9), &charges))
        .encode();
    let mut file = Replay::new(Build::V1311);
    file.data(0, 1000, &frame);
    file.finish()
}

#[test]
fn read_loadout_from_actor_and_component_blocks() {
    use loadout::{Receiver, Value};
    let data = loadout_replay();
    let decoded = loadout::read(&data).unwrap();
    assert!(decoded.summary.wire_counts.is_none());
    assert_eq!(decoded.value.refused, 0);
    let writes = &decoded.value.writes;
    assert_eq!(writes.len(), 4);
    assert_eq!(writes[0].receiver, Receiver::OwnerExclusivePlayerInfo);
    assert_eq!(writes[0].owner.unwrap().net_guid, 40);
    assert_eq!(writes[0].value, Value::NumDeathStreak(2));
    assert_eq!(writes[1].value, Value::LoadoutFinalized(false));
    assert_eq!(writes[2].receiver, Receiver::EquipmentChargeComponent);
    assert_eq!(writes[2].value, Value::AuthResourceAmount(1));
    assert_eq!(writes[3].value, Value::ChargesBoughtThisRound(0));
    assert_eq!(writes[3].position.source.object_net_guid, Some(18));
    assert!(writes[3].owner.is_none());
}
