#![forbid(unsafe_code)]

use super::support::{registry, row};
use serde_json::{Value, json};
use vrf_decode::{
    BuildId,
    Scope::{self, Checkpoint, Main},
    wire::final_economy::Projector,
};
use vrf_records::{
    ActorRecord, FieldRecord, FieldValue, Registry,
    UNRESOLVED_CLASS_NET_CACHE_PAYLOAD_FIELD_NAME as WHOLE,
};
use vrf_testkit::{
    BitBuf, BitWrite,
    replication::{array, calls, dense, float, guid, layout, uint},
    schema::{Group, Guid, Snapshot},
};

const INFO: &str = "/Script/ShooterGame.OwnerExclusivePlayerInfo";
const TEAM: &str = "/Script/ShooterGame.BaseTeamState";
const BOMB: &str = "/Game/GameModes/Bomb/BombGameState.BombGameState_C";
const BEEP: &str = "/Game/GameModes/Bomb/TimedBomb.TimedBomb_C_ClassNetCache";
const PLATE: &str =
    "/Game/Interactable/WallPlates/RespawningWallPlate.RespawningWallPlate_C_ClassNetCache";

fn projector(version: &str, scope: Scope) -> Projector {
    Projector::new(BuildId::for_version(version).unwrap(), scope)
}

fn open(row: &FieldRecord) -> ActorRecord {
    ActorRecord {
        actor_net_guid: row.actor_net_guid,
        channel_index: row.channel_index,
        time_ms: row.time_ms,
        packet_id: row.packet_id,
        event: "open",
        class_path: (row.actor_net_guid & 1 == 0).then(|| {
            row.group_path
                .strip_suffix("_ClassNetCache")
                .unwrap_or(&row.group_path)
                .into()
        }),
        ..Default::default()
    }
}

fn project(version: &str, scope: Scope, live: &Registry, fields: &mut [FieldRecord]) {
    let before = fields.to_vec();
    projector(version, scope).packet(live, &[open(&fields[0])], fields);
    for (mut old, new) in before.into_iter().zip(fields) {
        if old.value.is_none() {
            old.value = new.value.clone();
        }
        assert_eq!(&old, new);
    }
}

fn parsed(row: &FieldRecord) -> Value {
    serde_json::from_str(row.value_str().expect("expected a JSON companion")).unwrap()
}

fn tables(group: Group, guids: Vec<Guid>) -> Registry {
    registry(Snapshot {
        groups: vec![group],
        guids,
    })
}

fn rewards(h: u32) -> Group {
    Group::new(1, INFO, h + 35)
        .field(h, "TrackedRewards", 976048801)
        .field(h + 1, "Rewards", 580216021)
        .field(h + 2, "Rewards", 2586379184)
        .field(h + 10, "RewardName", 1337472711)
        .field(h + 11, "LocalizedRewardName", 483770233)
        .field(h + 12, "InstancesOfReward", 2922243316)
        .field(h + 13, "RewardGrantStrategy", 3589631714)
        .field(h + 14, "Source", 1118571008)
}

#[test]
fn sparse_rewards_use_unsigned_words_and_preserve_every_metadata_form() {
    let mut name = vec![false];
    name.fstring("test\"reward").i32(0);
    let mut text = vec![];
    text.u32(0)
        .u8(11)
        .bit(false)
        .fstring("Table")
        .i32(0)
        .fstring("Key");
    for (h, version) in [(21, "12.03"), (18, "12.04")] {
        let live = tables(rewards(h), vec![]);
        let raw = array(
            3,
            &[(
                2,
                vec![
                    (h + 1, uint(0, 32)),
                    (h + 2, uint(u32::MAX.into(), 32)),
                    (h + 10, name.clone()),
                    (h + 11, text.clone()),
                    (h + 12, uint(2, 32)),
                    (h + 13, uint(1, 2)),
                    (h + 14, uint(3, 3)),
                ],
            )],
        );
        let mut rows = [row(INFO, h, "TrackedRewards", 976048801, &raw)];
        project(version, Checkpoint, &live, &mut rows);
        assert_eq!(
            parsed(&rows[0]),
            json!({"capacity":3,"edits":[{"index":2,"members":[
                {"handle":h+1,"name":"Rewards","value":0},
                {"handle":h+2,"name":"Rewards","value":4294967295_u64},
                {"handle":h+10,"name":"RewardName","value":{"name":"test\"reward","number":0}},
                {"handle":h+11,"name":"LocalizedRewardName","value":{"flags":0,"history":11,"kind":"string_table","table":{"name":"Table","number":0},"key":"Key"}},
                {"handle":h+12,"name":"InstancesOfReward","value":2},
                {"handle":h+13,"name":"RewardGrantStrategy","value":1},
                {"handle":h+14,"name":"Source","value":3}
            ]}]})
        );
    }
}

#[test]
fn reward_children_require_the_whole_ordered_run_and_parent_bit_window() {
    let live = tables(rewards(18), vec![]);
    let first = uint(0x8000_0011, 32);
    let second = uint(0, 32);
    let payload = array(2, &[(1, vec![(19, first.clone()), (20, second.clone())])]);
    let child = |h, bits: &BitBuf| {
        let mut r = row(INFO, h, "TrackedRewards[1].Rewards", 0, bits);
        r.compatible_checksum = None;
        r
    };
    let sample = [
        child(19, &first),
        child(20, &second),
        row(INFO, 18, "TrackedRewards", 976048801, &payload),
    ];
    let mut rows = sample.clone();
    project("13.11", Main, &live, &mut rows);
    assert_eq!(rows[0].value_i64(), Some(0x8000_0011));
    assert_eq!(rows[1].value_i64(), Some(0));
    assert_eq!(
        parsed(&rows[2])["edits"][0]["members"][0]["value"],
        0x8000_0011_u32
    );
    for mutate in [
        |r: &mut FieldRecord| r.channel_index += 1,
        |r: &mut FieldRecord| r.actor_net_guid += 2,
        |r: &mut FieldRecord| r.handle -= 1,
        |r: &mut FieldRecord| r.bit_count -= 1,
        |r: &mut FieldRecord| r.raw_bits.as_mut().unwrap()[3] = 1,
        |r: &mut FieldRecord| r.field_name = Some("TrackedRewards[0].Rewards".into()),
        |r: &mut FieldRecord| r.compatible_checksum = Some(2586379184),
        |r: &mut FieldRecord| r.value = FieldValue::I64(1),
    ] {
        let mut bad = sample.clone();
        mutate(&mut bad[1]);
        project("13.11", Main, &live, &mut bad);
        assert!(bad[0].value.is_none());
        assert!(bad[1].value_i64() != Some(0));
    }
    let mut bad = sample.clone();
    bad[2].raw_bits.as_mut().unwrap().push(0);
    project("13.11", Main, &live, &mut bad);
    assert!(bad.iter().all(|r| r.value.is_none()));
    let mut orphan = [sample[0].clone()];
    project("13.11", Main, &live, &mut orphan);
    assert!(orphan[0].value.is_none());
}

#[test]
fn clears_and_double_zero_resizes_are_distinct_and_fail_closed() {
    let live = tables(rewards(18), vec![]);
    let mut resize = array(1, &[]);
    resize.int_packed(0);
    let mut rows = [
        array(0, &[]),
        resize,
        array(1, &[]),
        uint(4, 24),
        uint(0, 24),
        uint(1, 24),
    ]
    .map(|bits| row(INFO, 18, "TrackedRewards", 976048801, &bits));
    project("12.04", Main, &live, &mut rows);
    assert_eq!(parsed(&rows[0]), json!({"capacity":0,"edits":[]}));
    assert_eq!(parsed(&rows[1]), json!({"capacity":1,"edits":[]}));
    assert!(rows[2..].iter().all(|r| r.value.is_none()));
    let mut prior = [rows[0].clone()];
    prior[0].value = FieldValue::Str("already set".into());
    project("12.04", Main, &live, &mut prior);
    assert_eq!(prior[0].value_str(), Some("already set"));
}

#[test]
fn round_writes_keep_signed_values_and_reject_wrong_declarations() {
    let raw = array(
        5,
        &[(4, vec![(40, uint(4, 32)), (43, uint(u32::MAX.into(), 32))])],
    );
    let sample = row(INFO, 39, "RoundInfos", 2783881932, &raw);
    let data = |crc| {
        tables(
            Group::new(1, INFO, 53)
                .field(39, "RoundInfos", 2783881932)
                .field(40, "RoundNumber", 3206196468)
                .field(43, "EndOfRoundMoney", crc),
            vec![],
        )
    };
    let mut rows = [sample.clone()];
    project("13.11", Main, &data(37311277), &mut rows);
    assert_eq!(
        parsed(&rows[0]),
        json!({"capacity":5,"edits":[{"index":4,"members":[
            {"handle":40,"name":"RoundNumber","value":4},
            {"handle":43,"name":"EndOfRoundMoney","value":-1}
        ]}]})
    );
    let mut rows = [sample];
    project("13.11", Checkpoint, &data(37311278), &mut rows);
    assert!(rows[0].value.is_none());
    project("12.03", Main, &data(37311277), &mut rows);
    assert!(rows[0].value.is_none());
}

#[test]
fn sparse_roster_and_inventory_references_preserve_explicit_nulls_and_appends() {
    let live = tables(
        Group::new(1, TEAM, 27)
            .field(14, "TeamPlayerStates", 980191012)
            .field(15, "TeamPlayerStates", 3871860030),
        vec![],
    );
    let mut rows = [row(
        TEAM,
        14,
        "TeamPlayerStates",
        980191012,
        &array(10, &[(1, vec![(15, guid(302))]), (5, vec![(15, guid(0))])]),
    )];
    project("13.11", Checkpoint, &live, &mut rows);
    assert_eq!(
        parsed(&rows[0]),
        json!({"capacity":10,"edits":[
        {"index":1,"members":[{"handle":15,"name":"TeamPlayerStates","value":302}]},
        {"index":5,"members":[{"handle":15,"name":"TeamPlayerStates","value":0}]}]})
    );
    let path = "/Script/ShooterGame.MultiItemSlot";
    let live = tables(
        Group::new(1, path, 5)
            .field(1, "MultiContents", 3216223256)
            .field(2, "MultiContents", 31807053),
        vec![],
    );
    let mut rows = [
        array(0, &[]),
        array(3, &[(2, vec![(2, guid(302))])]),
        array(2, &[(0, vec![(2, guid(303))])]),
    ]
    .map(|v| {
        let mut r = row(path, 1, "MultiContents", 3216223256, &v);
        r.object_net_guid = Some(100);
        r
    });
    project("13.11", Main, &live, &mut rows);
    assert_eq!(parsed(&rows[0]), json!({"capacity":0,"edits":[]}));
    assert_eq!(
        parsed(&rows[1]),
        json!({"capacity":3,"edits":[
        {"index":2,"members":[{"handle":2,"name":"MultiContents","value":302}]}]})
    );
    assert!(rows[2].value.is_none());
}

#[test]
fn playspace_requires_matching_component_and_registered_asset() {
    let path = "/Script/ShooterGame.PlayspaceComponent";
    let live = tables(
        Group::new(1, path, 6)
            .field(2, "AuthPlayspaces", 3019321445)
            .field(3, "AuthPlayspaces", 2423962200),
        vec![
            Guid::new(102, 66, "PlayspaceComponent"),
            Guid::new(104, 88, "PlayspaceComponent"),
            Guid::new(101, 103, "Example_C"),
            Guid::new(103, 0, "/Game/Example"),
            Guid::new(105, 107, "DefaultPlayspace"),
            Guid::new(107, 0, "/Script/ShooterGame"),
            Guid::new(109, 103, "DefaultPlayspace"),
            Guid::new(111, 103, "Wrong_C"),
        ],
    );
    let mut rows = [
        (102, 101),
        (102, 105),
        (104, 101),
        (102, 109),
        (102, 111),
        (102, 113),
    ]
    .map(|(obj, id)| {
        let mut r = row(
            path,
            2,
            "AuthPlayspaces",
            3019321445,
            &dense(&[vec![(3, guid(id))]]),
        );
        r.object_net_guid = Some(obj);
        r
    });
    projector("13.11", Main).packet(&live, &[], &mut rows);
    assert!(rows.iter().all(|r| r.value.is_none()));
    project("13.11", Main, &live, &mut rows);
    assert_eq!(parsed(&rows[0])["edits"][0]["members"][0]["value"], 101);
    assert_eq!(parsed(&rows[1])["edits"][0]["members"][0]["value"], 105);
    assert!(rows[2..].iter().all(|r| r.value.is_none()));
}

#[test]
fn slot_modifiers_are_scoped_to_all_three_inventory_layouts() {
    let path = "/Script/ShooterGame.AresInventory";
    for (version, h, slots, start) in [
        ("12.03", 25, 32, 0),
        ("12.04", 25, 33, 14),
        ("13.09", 26, 34, 15),
    ] {
        let group = Group::new(1, path, slots).field(h, "SlotModifiers", 94312920);
        let (group, items) = if start == 0 {
            (
                group.field(h + 1, "SlotModifiers", 92768346),
                [vec![(h + 1, guid(300))], vec![(h + 1, guid(302))]],
            )
        } else {
            (
                group.field(h + 1, "TargetSlot", 117149320).field(
                    h + 2,
                    "AddedCompatibility",
                    615017706,
                ),
                [0, 1].map(|j| vec![(h + 1, uint(start + j, 8)), (h + 2, uint(j, 8))]),
            )
        };
        let live = tables(group, vec![Guid::new(102, 66, "InventoryComponent")]);
        let mut rows = [row(path, h, "SlotModifiers", 94312920, &dense(&items))];
        rows[0].object_net_guid = Some(102);
        project(version, Checkpoint, &live, &mut rows);
        let decoded = parsed(&rows[0]);
        assert_eq!(
            decoded["edits"][1]["members"][0]["value"],
            if start == 0 { 302 } else { start + 1 }
        );
        assert_eq!(decoded["edits"][1]["members"][0]["handle"], h + 1);
        if start != 0 {
            assert_eq!(
                decoded["edits"][1]["members"][1],
                json!({"handle":h+2,"name":"AddedCompatibility","value":1})
            );
        }
    }
}

#[test]
fn checkpoint_banner_and_match_point_use_their_own_slots() {
    let group = Group::new(1, BOMB, 142)
        .field(98, "Type", 2716306929)
        .field(99, "TeamsOnMatchPoint", 2574452279)
        .field(100, "TeamsOnMatchPoint", 872622565);
    let live = tables(group, vec![]);
    let mut rows = [
        row(BOMB, 98, "Type", 2716306929, &uint(2, 3)),
        row(BOMB, 98, "Type", 2716306929, &uint(7, 3)),
        row(
            BOMB,
            99,
            "TeamsOnMatchPoint",
            2574452279,
            &dense(&[vec![(100, uint(2, 32))], vec![(100, uint(1, 32))]]),
        ),
    ];
    project("13.11", Main, &live, &mut rows);
    assert!(rows.iter().all(|r| r.value.is_none()));
    project("13.11", Checkpoint, &live, &mut rows);
    assert_eq!(rows[0].value_i64(), Some(2));
    assert!(rows[1].value.is_none());
    assert_eq!(parsed(&rows[2])["edits"][1]["members"][0]["handle"], 100);
    let receiver = format!("{BOMB}_ClassNetCache");
    let live = registry(Snapshot {
        groups: vec![
            Group::new(1, &receiver, 36).field(14, "MulticastEndRound", 838897005),
            Group::new(
                2,
                "/Script/ShooterGame.ShooterGameState:MulticastEndRound",
                6,
            )
            .field(2, "TeamsOnMatchPoint", 3749552011)
            .field(3, "TeamsOnMatchPoint", 3383395063),
        ],
        guids: vec![],
    });
    let mut rpc = [row(
        &receiver,
        14,
        "MulticastEndRound.TeamsOnMatchPoint",
        3749552011,
        &dense(&[vec![(3, uint(2, 32))]]),
    )];
    project("13.11", Main, &live, &mut rpc);
    assert_eq!(parsed(&rpc[0])["edits"][0]["members"][0]["handle"], 3);
}

fn placed(name: &str, level: &str) -> Vec<Guid> {
    vec![
        Guid::new(101, 103, name),
        Guid::new(103, 105, "PersistentLevel"),
        Guid::new(105, 0, level),
    ]
}

fn anonymous(path: &str, h: u32, name: Option<&str>, bits: &BitBuf) -> FieldRecord {
    let mut r = row(path, h, "", 0, bits);
    r.field_name = name.map(Into::into);
    r.actor_net_guid = 101;
    r.compatible_checksum = None;
    r
}

#[test]
fn beep_checks_omitted_body_lifetime_receiver_and_schema() {
    let live = tables(
        Group::new(1, BEEP, 3).field(1, "MulticastBeep", 3522596993),
        vec![],
    );
    let mut sample = row(BEEP, 1, "MulticastBeep", 0, &layout(&[]));
    sample.compatible_checksum = None;
    let mut rows = vec![sample.clone(); 5];
    rows[1].bit_count = 8;
    rows[2].raw_bits.as_mut().unwrap()[1] = 2;
    rows[3].raw_bits.as_mut().unwrap()[0] = 1;
    rows[4].compatible_checksum = Some(3522596993);
    let mut reader = projector("13.09", Main);
    let mut actor = open(&sample);
    actor.packet_id -= 1;
    reader.packet(&live, &[actor.clone()], &mut []);
    actor.event = "dormant";
    actor.packet_id += 1;
    reader.packet(&live, &[actor], &mut rows);
    assert_eq!(
        rows[0].value_str(),
        Some(r#"{"method":"MulticastBeep","omitted":true,"arguments":{}}"#)
    );
    assert!(rows[1..].iter().all(|r| r.value.is_none()));
    sample.packet_id += 1;
    reader.packet(&live, &[], std::slice::from_mut(&mut sample));
    assert!(sample.value.is_none());
    let mut wrong = open(&sample);
    wrong.class_path = Some("Other".into());
    projector("13.09", Main).packet(&live, &[wrong], std::slice::from_mut(&mut sample));
    assert!(sample.value.is_none());
    let wrong = tables(
        Group::new(1, BEEP, 3).field(1, "MulticastBeep", 3522596994),
        vec![],
    );
    project("13.09", Main, &wrong, std::slice::from_mut(&mut sample));
    assert!(sample.value.is_none());
}

#[test]
fn omitted_static_calls_require_level_registration() {
    let window = "/Game/Interactable/WindowShield.WindowShield_C_ClassNetCache";
    for (version, receiver, instance, level, slots, h, name, crc) in [
        (
            "13.11",
            window,
            "WindowShieldA3",
            "Juliett_Gameplay",
            5,
            3,
            "PlayDoorSounds",
            992499355,
        ),
        (
            "12.06",
            PLATE,
            "RespawningWallPlate_2",
            "Jam_Gameplay",
            3,
            1,
            "OnDie",
            2178076575,
        ),
    ] {
        let schema = |level| {
            tables(
                Group::new(1, receiver, slots).field(h, name, crc),
                placed(instance, level),
            )
        };
        let mut rows = [anonymous(receiver, h, Some(name), &layout(&[]))];
        project(version, Main, &schema("WrongLevel"), &mut rows);
        assert!(rows[0].value.is_none());
        project(version, Main, &schema(level), &mut rows);
        assert_eq!(
            parsed(&rows[0]),
            json!({"method":name,"omitted":true,"arguments":{}})
        );
    }
}

#[test]
fn phase_arguments_need_live_support_and_exact_framing() {
    let plate = "RespawningWallPlate2_2";
    let schema = |crc| {
        registry(Snapshot {
        groups: vec![
            Group::new(1, PLATE, 3).field(0, "OnPhaseChangeEvent", 314737066),
            Group::new(2, "/Game/Interactable/WallPlates/RespawningWallPlate.RespawningWallPlate_C:OnPhaseChangeEvent", 2)
                .field(0, "NewPhase", 3954716686),
            Group::new(3, "/Script/ShooterGame.ShooterGameState:MulticastSetPhase", 2)
                .field(0, "NewPhase", 3954716686),
            Group::new(4, "/Script/ShooterGame.AresPlayerController:ClientGamePhaseBegin", 2)
                .field(0, "NewPhase", crc),
        ],
        guids: placed(plate, "Triad_Gameplay"),
    })
    };
    let mut rows = [(2, 8), (6, 8), (1, 8), (2, 7), (2, 9)].map(|(code, width)| {
        let body = layout(&[(0, uint(code, width))]);
        anonymous(plate, u32::MAX, Some(WHOLE), &calls(3, &[(0, body)]))
    });
    project("13.11", Main, &schema(3954716687), &mut rows);
    assert!(rows.iter().all(|r| r.value.is_none()));
    project("13.11", Main, &schema(3954716686), &mut rows);
    assert_eq!(
        parsed(&rows[0]),
        json!({"method":"OnPhaseChangeEvent","body":"parameters",
        "arguments":[{"handle":0,"name":"NewPhase","value":2}]})
    );
    assert_eq!(parsed(&rows[1])["arguments"][0]["value"], 6);
    assert!(rows[2..].iter().all(|r| r.value.is_none()));
}

#[test]
fn switch_checks_only_the_transmitted_method_in_a_sparse_cache() {
    let cache = "/Game/Interactable/Switch_BlackMarket_2.Switch_BlackMarket_2_C_ClassNetCache";
    let instance = "B_Site_Door_Switch_0";
    let live = tables(
        Group::new(1, cache, 4).field(2, "ToggleLightOff", 3995605328),
        placed(instance, "Ascent_Gameplay_Dynamic"),
    );
    let mut rows =
        [2, 3].map(|h| anonymous(instance, u32::MAX, Some(WHOLE), &calls(4, &[(h, vec![])])));
    project("12.11", Main, &live, &mut rows);
    assert_eq!(parsed(&rows[0])["method"], "ToggleLightOff");
    assert!(rows[1].value.is_none());
}

#[test]
fn level_envelopes_keep_unresolved_damage_causer_and_reject_other_switch_methods() {
    let plate = "RespawningWallPlate2_2";
    let live = registry(Snapshot {
        groups: vec![
            Group::new(1, PLATE, 3).field(1, "OnDie", 2178076575).field(
                2,
                "RoundBeginBroadcast",
                3486129426,
            ),
            Group::new(
                2,
                "/Game/Interactable/RespawningDestructible.RespawningDestructible_C:OnDie",
                2,
            )
            .field(0, "DamageCauser", 60302591),
        ],
        guids: placed(plate, "Triad_Gameplay"),
    });
    let mut rows = [
        (1, layout(&[(0, guid(20002))])),
        (1, layout(&[])),
        (2, vec![]),
    ]
    .map(|c| anonymous(plate, u32::MAX, Some(WHOLE), &calls(3, &[c])));
    project("13.11", Main, &live, &mut rows);
    assert_eq!(
        parsed(&rows[0]),
        json!({"method":"OnDie","body":"parameters",
        "arguments":[{"handle":0,"name":"DamageCauser","value":20002}]})
    );
    assert_eq!(parsed(&rows[1])["body"], "omitted");
    assert_eq!(parsed(&rows[2])["body"], "empty");
    let cache = "/Game/Interactable/Switch_BlackMarket_2.Switch_BlackMarket_2_C_ClassNetCache";
    for (version, instance, level, n) in [
        (
            "13.10",
            "B_Site_Door_Switch_0",
            "Ascent_Gameplay_Dynamic",
            4,
        ),
        ("11.11", "Switch_BlackMarket_5", "Juliett_Gameplay", 6),
    ] {
        let live = tables(
            Group::new(1, cache, n)
                .field(0, " MulticastPlayAnimation", 845264923)
                .field(n - 2, "ToggleLightOff", 3995605328)
                .field(n - 1, "ToggleLightOn", 3904026802),
            placed(instance, level),
        );
        let mut rows = [0, n - 2, n - 1]
            .map(|h| anonymous(instance, u32::MAX, Some(WHOLE), &calls(n, &[(h, vec![])])));
        project(version, Main, &live, &mut rows);
        assert!(rows[0].value.is_none());
        assert_eq!(parsed(&rows[1])["method"], "ToggleLightOff");
        assert_eq!(parsed(&rows[2])["method"], "ToggleLightOn");
    }
}

#[test]
fn drawbridge_support_cannot_be_borrowed_by_a_sibling_instance() {
    let path = "/Game/Maps/Jam/Drawbridge.Drawbridge_C";
    let data = |instance| {
        tables(
            Group::new(1, path, 26)
                .field(3, "216", 4109980037)
                .field(12, "215", 1710918439)
                .field(19, "DoorOpenStartTime", 3711280657)
                .field(21, "CharactersBeingPushed", 2716083325)
                .field(22, "CharactersBeingPushed", 1552144222)
                .field(24, "Rotated", 1308555297),
            placed(instance, "Jam_Gameplay"),
        )
    };
    for instance in ["Drawbridge5", "Drawbridge6"] {
        let mut rows = [
            (3, uint(1, 3)),
            (19, float(-f32::MAX)),
            (21, dense(&[vec![(22, guid(302))]])),
            (24, vec![true]),
        ]
        .map(|(h, bits)| anonymous(instance, h, None, &bits));
        project("12.06", Main, &data(instance), &mut rows);
        if instance == "Drawbridge5" {
            assert!(rows.iter().all(|r| r.value.is_none()));
        } else {
            assert_eq!(rows[0].value_i64(), Some(1));
            assert_eq!(rows[1].value_f64(), Some(f64::from(-f32::MAX)));
            assert_eq!(parsed(&rows[2])["edits"][0]["members"][0]["value"], 302);
            assert_eq!(rows[3].value_bool(), Some(true));
        }
    }
}

#[test]
fn packet_budget_counts_all_original_evidence_and_new_strings() {
    let live = tables(rewards(18), vec![]);
    let clear = row(INFO, 18, "TrackedRewards", 976048801, &array(0, &[]));
    let text = r#"{"capacity":0,"edits":[]}"#;
    // A shared path counts per occurrence without allocating 64 MiB.
    let mut filler = clear.clone();
    filler.group_path = "x".repeat((1 << 20) - size_of::<FieldRecord>() - 10).into();
    filler.field_name = None;
    filler.raw_bits = None;
    let mut rows = vec![filler; 64];
    let used =
        66 * size_of::<FieldRecord>() + 64 * rows[0].variable_bytes() + 2 * clear.variable_bytes();
    rows[0].value = FieldValue::Str("x".repeat((64 << 20) - used - text.len()));
    rows.extend([clear.clone(), clear.clone()]);
    projector("13.11", Main).packet(&live, &[open(&clear)], &mut rows);
    assert_eq!(rows[64].value_str(), Some(text));
    assert!(rows[65].value.is_none());
    assert_eq!(
        rows.len() * size_of::<FieldRecord>()
            + rows.iter().map(FieldRecord::variable_bytes).sum::<usize>(),
        64 << 20
    );
}
