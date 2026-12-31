#![forbid(unsafe_code)]

use super::support::{registry, row};
use serde_json::{Value, json};
use vrf_decode::{
    BuildId, Catalog,
    Scope::{self, Checkpoint, Main},
    wire::{PACKET_LIMIT, corpus_match_cosmetics::project},
};
use vrf_records::{FieldRecord, FieldValue, Registry};
use vrf_testkit::{
    BitBuf, BitWrite,
    replication::{array, dense, float, guid, uint},
    schema::{Group, Guid, Name, Snapshot},
};

const GAME: &str = "/Game/GameModes/Bomb/BombGameState.BombGameState_C";
const PLAYER: &str = "/Game/GameModes/Bomb/BombPlayerState.BombPlayerState_C";
const REQUEST: &str = "/Script/ShooterGame.GunRequestComponent";
const TIMEOUT: &str = "/Game/Voting/TimeoutVote.TimeoutVote_C";
const RESTORE: &str = "/Script/ShooterGame.RoundRestoreManagerComponent";
const CAMERAS: &str =
    "/Game/GameModes/Bomb/BombCinematicsManagerComponent.BombCinematicsManagerComponent_C";
const GACHA: &str = "/Game/Equippables/Finishers/Gachapon/Functions/FXC_Gachapon_Finisher_Destructible.FXC_Gachapon_Finisher_Destructible_C";
const WATER: &str = "/Game/Equippables/Finishers/WaterBlaster/Functions/FXC_WaterBlaster_Finisher_Destructible.FXC_WaterBlaster_Finisher_Destructible_C";

fn apply(version: &str, scope: Scope, reg: &Registry, fields: &mut [FieldRecord]) {
    let catalog = Catalog::new(BuildId::for_version(version).unwrap(), scope);
    let before = fields.to_vec();
    project(catalog, reg, fields);
    for (mut old, new) in before.into_iter().zip(fields.iter()) {
        if old.value.is_none() {
            old.value = new.value.clone();
        }
        assert_eq!(&old, new);
    }
    let once = fields.to_vec();
    project(catalog, reg, fields);
    assert_eq!(once, fields);
}

fn live(group: Group, component: Option<&str>) -> Registry {
    registry(Snapshot {
        groups: vec![group],
        guids: component
            .into_iter()
            .map(|s| Guid::new(68, 66, s))
            .collect(),
    })
}

fn child(mut field: FieldRecord) -> FieldRecord {
    field.object_net_guid = Some(68);
    field
}

fn parsed(r: &FieldRecord) -> Value {
    serde_json::from_str(r.value_str().unwrap()).unwrap()
}

fn name(value: Name) -> BitBuf {
    let mut bits = vec![];
    value.write_bits(&mut bits);
    bits
}

// Share the large synthetic path while charging its full size on each row,
// as the production packet budget does.
fn with_allowance(rows: &[FieldRecord], bytes: usize) -> Vec<FieldRecord> {
    let mut shared = row("", 0, "", 0, &vec![]);
    shared.group_path = "x".repeat(1 << 20).into();
    let mut packet = vec![shared; 64];
    packet[0].group_path = "".into();
    packet[0].value = FieldValue::Str("existing".into());
    packet.extend_from_slice(rows);
    let used = packet.len() * size_of::<FieldRecord>()
        + packet
            .iter()
            .map(FieldRecord::variable_bytes)
            .sum::<usize>();
    packet[0].group_path = "x".repeat(PACKET_LIMIT - used - bytes).into();
    packet
}

#[test]
fn all_six_phase_slots_require_their_measured_build_and_live_group_size() {
    let label = "PhaseAllowedGameInput";
    for (version, h, slots) in [
        ("12.04", 123, 158),
        ("13.01", 126, 161),
        ("13.02", 114, 149),
        ("13.04", 115, 150),
        ("13.05", 119, 154),
        ("13.11", 107, 142),
    ] {
        let make = |n| live(Group::new(1, GAME, n).field(h, label, 4281356338), None);
        let mut r = row(GAME, h, label, 4281356338, &uint(u32::MAX.into(), 32));
        let rows = std::slice::from_mut(&mut r);
        apply(version, Main, &make(slots + 1), rows);
        apply("11.06", Main, &make(slots), rows);
        assert!(rows[0].value.is_none());
        apply(version, Main, &make(slots), rows);
        assert_eq!(rows[0].value_i64(), Some(-1));
    }
}

#[test]
fn enum_states_require_the_exact_owner_signature_and_observed_domain() {
    let cases = [
        (
            "/Script/ShooterGame.DownedComponent",
            Some("Downed"),
            5,
            2,
            "DownedTimerState",
            3603434984,
            2,
            2,
            "13.04",
        ),
        (
            REQUEST,
            Some("GunRequestComponent"),
            5,
            3,
            "RequestState",
            324659959,
            2,
            0,
            "13.04",
        ),
        (
            GAME,
            None,
            149,
            73,
            "MatchTimeoutState",
            1899373293,
            3,
            2,
            "13.02",
        ),
        (
            GAME,
            None,
            154,
            74,
            "MatchTimeoutState",
            1899373293,
            3,
            1,
            "13.05",
        ),
        (
            TIMEOUT,
            None,
            25,
            15,
            "CurrentState",
            299573704,
            3,
            1,
            "13.04",
        ),
        (
            "/Game/Voting/DrawVote/Vote_Draw_Round1.Vote_Draw_Round1_C",
            None,
            25,
            15,
            "CurrentState",
            299573704,
            3,
            4,
            "13.01",
        ),
        (
            "/Game/Voting/DrawVote/Vote_Draw_Round2.Vote_Draw_Round2_C",
            None,
            25,
            15,
            "CurrentState",
            299573704,
            3,
            3,
            "13.01",
        ),
        (
            "/Game/Voting/DrawVote/Vote_Draw_Round3.Vote_Draw_Round3_C",
            None,
            25,
            15,
            "CurrentState",
            299573704,
            3,
            2,
            "13.01",
        ),
    ];
    for (path, object, slots, h, field, crc, bits, valid, version) in cases {
        let reg = |c| live(Group::new(1, path, slots).field(h, field, c), object);
        let make = |n, b| {
            let r = row(path, h, field, crc, &uint(n, b));
            if object.is_some() { child(r) } else { r }
        };
        let mut rows = [
            make(valid, bits),
            make((1 << bits) - 1, bits),
            make(valid, bits + 1),
            make(valid, bits),
            make(valid, bits),
            make(valid, bits),
            make(valid, bits),
        ];
        rows[3].raw_bits.as_mut().unwrap()[0] |= 0x80;
        rows[4].compatible_checksum = Some(crc ^ 1);
        rows[5].object_net_guid = Some(70);
        rows[6].value = FieldValue::Bool(false);
        let original = rows.clone();
        apply(version, Checkpoint, &reg(crc ^ 1), &mut rows);
        apply("11.06", Checkpoint, &reg(crc), &mut rows);
        assert_eq!(rows, original);
        if path == REQUEST {
            apply(version, Main, &reg(crc), &mut rows);
            assert_eq!(rows, original);
        }
        apply(version, Checkpoint, &reg(crc), &mut rows);
        assert_eq!(rows[0].value_i64(), Some(valid as i64), "{path}");
        assert_eq!(rows[1..], original[1..]);
    }
}

#[test]
fn player_bytes_do_not_claim_another_field_with_the_same_name() {
    for (build, h, crc) in [("13.01", 183, 1036865991), ("13.11", 46, 237478091)] {
        let reg = live(
            Group::new(1, PLAYER, 215)
                .field(h, "A", crc)
                .field(207, "A", 988169428),
            None,
        );
        let mut rows = [
            row(PLAYER, h, "A", crc, &uint(253, 8)),
            row(PLAYER, 207, "A", 988169428, &float(1.0)),
            row(PLAYER, 207, "A", crc, &uint(0, 8)),
            row(PLAYER, h, "A", crc, &uint(1, 7)),
        ];
        apply(build, Main, &reg, &mut rows);
        assert_eq!(rows[0].value_i64(), Some(253));
        assert!(rows[1..].iter().all(|r| r.value.is_none()));
    }
}

#[test]
fn timeout_numbers_are_finite_and_object_references_are_minimal() {
    let expiry = "MatchTimeoutExpireTimeStamp";
    let caller = "MatchTimeoutCallingPlayer";
    let reg = live(
        Group::new(1, GAME, 150)
            .field(63, expiry, 4071635693)
            .field(57, caller, 333159265),
        None,
    );
    let mut fields = [
        row(GAME, 63, expiry, 4071635693, &float(-0.0)),
        row(GAME, 63, expiry, 4071635693, &float(f32::INFINITY)),
        row(GAME, 57, caller, 333159265, &guid(256)),
        row(GAME, 57, caller, 333159265, &uint(1, 16)),
    ];
    apply("13.04", Main, &reg, &mut fields);
    assert_eq!(
        fields[0].value_f64().unwrap().to_bits(),
        (-0.0_f64).to_bits()
    );
    assert!(fields[1].value.is_none());
    assert_eq!(fields[2].value_i64(), Some(256));
    assert!(fields[3].value.is_none());

    let reg = live(
        Group::new(1, REQUEST, 5).field(2, "RequestedGun", 3001727464),
        Some("GunRequestComponent"),
    );
    let mut gun = [child(row(REQUEST, 2, "RequestedGun", 3001727464, &guid(0)))];
    apply("13.04", Main, &reg, &mut gun);
    assert!(gun[0].value.is_none());
    apply("13.04", Checkpoint, &reg, &mut gun);
    assert_eq!(gun[0].value_i64(), Some(0));
}

#[test]
fn sparse_snapshots_validate_the_child_even_when_its_name_matches_the_parent() {
    const LABEL: &str = "SavedSnapshotIDs";
    let make = |bits: &BitBuf| child(row(RESTORE, 2, LABEL, 755671117, bits));
    let reg = |crc| {
        live(
            Group::new(1, RESTORE, 6)
                .field(2, LABEL, 755671117)
                .field(3, LABEL, crc),
            Some("RoundRestoreManager"),
        )
    };
    let update = array(8, &[(6, vec![(3, uint(0xffff_ffff, 32))])]);
    let mut extended = update.clone();
    extended.push(false);
    let mut rows = [
        make(&update),
        make(&extended),
        make(&dense(&[vec![(3, uint(1, 31))]])),
        make(&dense(&[vec![(3, uint(1, 32)), (3, uint(2, 32))]])),
        make(&uint(1, 16)),
        make(&update),
    ];
    rows[5].object_net_guid = Some(70);
    apply("13.04", Checkpoint, &reg(2612986042), &mut rows);
    assert!(rows.iter().all(|r| r.value.is_none()));
    apply("13.04", Checkpoint, &reg(2612986043), &mut rows);
    assert_eq!(
        parsed(&rows[0]),
        json!({"capacity":8,"edits":[{"index":6,"members":[{"handle":3,"name":LABEL,"value":-1}]}]})
    );
    assert!(rows[1..].iter().all(|r| r.value.is_none()));
}

#[test]
fn scalar_declarations_distinguish_actors_named_components_and_dynamic_skins() {
    const WATCH: &str = "/Script/ShooterGame.ObserverViewOptionsComponent";
    const SWIFT: &str = "/Game/GameModes/_Development/Swiftplay_EndOfRoundCredits/Swiftplay_EoRCredits_PlayerState.Swiftplay_EoRCredits_PlayerState_C";
    const EXTRA: &str = "/Game/GameModes/Components/Comp_GameMode_Overtime_WinByTwo_Capped.Comp_GameMode_Overtime_WinByTwo_Capped_C";
    const WINTER: &str =
        "/Game/Equippables/Melee/Winter/Levels/Melee_Winter_Lv1_Skin.Melee_Winter_Lv1_Skin_C";
    const MODEL: &str = "/Game/Equippables/Melee/ModelMaker/Levels/Melee_ModelMaker_Lv2_Skin.Melee_ModelMaker_Lv2_Skin_C";
    let flag = (uint(1, 1), FieldValue::Bool(true));
    let int = (uint(0x8000_0000, 32), FieldValue::I64(i32::MIN.into()));
    let reference = (guid(12345), FieldValue::I64(12345));
    let seconds = (float(13.5), FieldValue::F64(13.5));
    let game_1301 = ("13.01", GAME, 161);
    let game_1302 = ("13.02", GAME, 149);
    let extra = ("13.05", EXTRA, 5);
    let player_1200 = ("12.00", PLAYER, 212);
    let player_1302 = ("13.02", PLAYER, 215);
    let swift = ("13.05", SWIFT, 215);
    let watch = ("13.04", WATCH, 7);
    let timeout = ("13.05", TIMEOUT, 25);
    let winter = ("13.02", WINTER, 5);
    let model = ("13.01", MODEL, 4);
    let water = ("13.01", WATER, 172);
    let gacha = ("13.11", GACHA, 211);
    for ((build, path, slots), h, key, crc, (payload, expected)) in [
        (
            game_1301,
            77,
            "bIsInfiniteAbilitiesEnabled",
            3590220532,
            &flag,
        ),
        (game_1301, 78, "bIsInfiniteAmmoEnabled", 3676205479, &flag),
        (
            game_1301,
            79,
            "bIsInfiniteReserveEnabled",
            4288421792,
            &flag,
        ),
        (game_1301, 80, "bIsInfiniteMoneyEnabled", 3556173634, &flag),
        (
            game_1301,
            81,
            "bIsIgnoreShoppingRestrictionsEnabled",
            1500162287,
            &flag,
        ),
        (game_1301, 82, "bIsMatchTimerPaused", 3295680208, &flag),
        (game_1302, 70, "bIsMatchTimerPaused", 3295680208, &flag),
        (game_1301, 84, "bShowMegamapPingsInWorld", 15499048, &flag),
        (
            extra,
            2,
            "bHasOvertimePriorityBeenGranted",
            3860699473,
            &flag,
        ),
        (player_1200, 57, "bHideCrosshair", 1445466749, &flag),
        (player_1302, 60, "bHideCrosshair", 1445466749, &flag),
        (player_1302, 212, "bShouldInitCoach", 887110158, &flag),
        (swift, 60, "bHideCrosshair", 1445466749, &flag),
        (watch, 2, "bFriendlyOutlinesEnabled", 1292874448, &flag),
        (watch, 3, "bEnemyOutlinesEnabled", 803424963, &flag),
        (watch, 4, "bSightLinesEnabled", 803331672, &flag),
        (timeout, 14, "VotePeriodSeconds", 2354727697, &seconds),
        (
            game_1302,
            62,
            "MatchTimeoutExpireTimeStamp",
            4071635693,
            &seconds,
        ),
        (
            game_1302,
            56,
            "MatchTimeoutCallingPlayer",
            333159265,
            &reference,
        ),
        (winter, 2, "InitialSeed", 4279546795, &int),
        (winter, 3, "Seed", 1438399369, &int),
        (model, 2, "Random Mat Set", 316084167, &int),
        (
            water,
            154,
            "Animation SkelMesh Material",
            4067855684,
            &reference,
        ),
        (water, 170, "Animation_Audio", 1023655455, &reference),
        (gacha, 178, "Hidden in Game", 6924581, &flag),
        (gacha, 195, "Timer Control Enabled", 3065223203, &flag),
        (gacha, 201, "Shoot Cout Down", 4293490220, &int),
        (gacha, 208, "Chroma Level", 599126718, &int),
        (gacha, 209, "HISM Assets Index", 118087189, &int),
    ] {
        let reg = live(
            Group::new(1, path, slots).field(h, key, crc),
            (path == WATCH).then_some("ObserverViewOptions"),
        );
        let mut good = row(path, h, key, crc, payload);
        let mut wrong = child(good.clone());
        if matches!(path, WATCH | EXTRA | MODEL | WINTER) {
            std::mem::swap(&mut good, &mut wrong);
        }
        let mut rows = [good.clone(), wrong, good.clone(), good];
        rows[2].bit_count -= 1;
        rows[3].raw_bits = None;
        apply(build, Main, &reg, &mut rows);
        assert_eq!(&rows[0].value, expected, "{path}.{key}");
        assert!(rows[1..].iter().all(|r| r.value.is_none()));
    }
}

#[test]
fn camera_edits_keep_indexed_names_doubles_and_compressed_angles() {
    let cameras = "CinematicCameras";
    let layers = "AuthActiveCinematicCameraLayers";
    let reg = live(
        Group::new(1, CAMERAS, 16)
            .field(2, cameras, 4026858086)
            .field(3, "58", 2811606401)
            .field(4, "Position", 3173489844)
            .field(5, "249", 763192279)
            .field(9, "IsValid", 2909269207)
            .field(10, "Layer", 3425805822)
            .field(12, layers, 3908449948)
            .field(13, layers, 1499282954),
        Some("BombCinematicsManagerComponent"),
    );
    let mut label = vec![];
    label.fstring("Example_1");
    let mut free_text = vec![];
    free_text.fstring("not a label");
    let mut xyz = vec![];
    xyz.f64(-0.0).f64(2.25).f64(-3500.5);
    let mut rot = vec![];
    rot.bit(false).bit(true).u16(16384).bit(false);
    let layer = name(Name::Index(256));
    let pose = dense(&[vec![
        (3, label),
        (4, xyz),
        (5, rot),
        (9, vec![true]),
        (10, layer.clone()),
    ]]);
    let mut rows = [
        child(row(CAMERAS, 2, cameras, 4026858086, &pose)),
        child(row(
            CAMERAS,
            12,
            layers,
            3908449948,
            &dense(&[vec![(13, layer)]]),
        )),
        child(row(
            CAMERAS,
            2,
            cameras,
            4026858086,
            &dense(&[vec![(4, uint(42, 32))]]),
        )),
        child(row(
            CAMERAS,
            2,
            cameras,
            4026858086,
            &dense(&[vec![(3, free_text)]]),
        )),
    ];
    apply("13.04", Main, &reg, &mut rows);
    let value = parsed(&rows[0]);
    let members = &value["edits"][0]["members"];
    assert_eq!(members[0]["value"], "Example_1");
    assert_eq!(members[1]["value"], json!([-0.0, 2.25, -3500.5]));
    assert_eq!(
        members[1]["value"][0].as_f64().unwrap().to_bits(),
        (-0.0_f64).to_bits()
    );
    assert_eq!(members[2]["value"], json!([0.0, 90.0, 0.0]));
    assert_eq!(members[3]["value"], true);
    assert_eq!(members[4]["value"], json!({"index":256}));
    assert_eq!(
        parsed(&rows[1])["edits"][0]["members"][0]["value"],
        members[4]["value"]
    );
    assert!(rows[2..].iter().all(|r| r.value.is_none()));
}

#[test]
fn finisher_arrays_do_not_mix_indices_and_object_references() {
    let material = "Animation SkelMesh Material_Array";
    let index = "Anim SkelMesh MI Override Index_Array";
    let reg = live(
        Group::new(1, GACHA, 211)
            .field(202, material, 3245340449)
            .field(203, material, 3538608346)
            .field(205, index, 3199844936)
            .field(206, index, 3176223111),
        None,
    );
    let mut rows = [
        row(
            GACHA,
            202,
            material,
            3245340449,
            &dense(&[vec![(203, guid(2049))]]),
        ),
        row(
            GACHA,
            205,
            index,
            3199844936,
            &dense(&[vec![(206, uint(0xffff_ffff, 32))]]),
        ),
        row(
            GACHA,
            202,
            material,
            3245340449,
            &dense(&[vec![(206, guid(1))]]),
        ),
    ];
    apply("13.11", Checkpoint, &reg, &mut rows);
    assert_eq!(parsed(&rows[0])["edits"][0]["members"][0]["value"], 2049);
    assert_eq!(parsed(&rows[1])["edits"][0]["members"][0]["value"], -1);
    assert!(rows[2].value.is_none());
    for (version, path, slots, slot, key, crc) in [
        (
            "13.11",
            GACHA,
            211,
            102,
            "End Ground VFX Particle Info",
            1307891182,
        ),
        (
            "13.11",
            GACHA,
            211,
            131,
            "Get Damage VFX Particle Info",
            1006746728,
        ),
        (
            "13.01",
            WATER,
            172,
            102,
            "End Ground VFX Particle Info",
            1307891182,
        ),
    ] {
        let schema = live(Group::new(1, path, slots).field(slot, key, crc), None);
        let mut rows = [
            row(path, slot, key, crc, &dense(&[])),
            row(
                path,
                slot,
                key,
                crc,
                &dense(&[vec![(slot + 1, vec![false])]]),
            ),
        ];
        apply(version, Main, &schema, &mut rows);
        assert_eq!(parsed(&rows[0]), json!({"capacity":0,"edits":[]}));
        assert!(rows[1].value.is_none());
    }
}

#[test]
fn loaded_classes_and_rpc_arguments_preserve_their_distinct_outer_slots() {
    let package = "/Game/Characters/Example/Example_PC";
    let asset = "Example_PC_C";
    let values = [
        name(Name::text(package)),
        name(Name::text(asset)),
        uint(0, 32),
    ];
    let reg = live(
        Group::new(1, GAME, 161)
            .field(37, "LoadedClasses", 429907670)
            .field(38, "PackageName", 1205304175)
            .field(39, "AssetName", 1396434038)
            .field(40, "SubPathString", 864698195)
            .field(41, "bBlockingLoad", 2125720947),
        None,
    );
    let bits = dense(&[vec![
        (38, values[0].clone()),
        (39, values[1].clone()),
        (40, values[2].clone()),
        (41, vec![false]),
    ]]);
    let mut saved = [row(GAME, 37, "LoadedClasses", 429907670, &bits)];
    apply("13.01", Main, &reg, &mut saved);
    assert!(saved[0].value.is_none());
    apply("13.01", Checkpoint, &reg, &mut saved);
    let value = parsed(&saved[0]);
    let members = &value["edits"][0]["members"];
    assert_eq!(members[0]["value"], json!({"name":package,"number":0}));
    assert_eq!(members[1]["value"], json!({"name":asset,"number":0}));
    assert_eq!(members[2]["value"], "");
    assert_eq!(members[3]["value"], false);
    let mut malformed = vec![];
    for (h, bits) in [
        (38, name(Name::Index(1))),
        (38, name(Name::text("/Game/Characters/../Example"))),
        (39, name(Name::text("Example"))),
    ] {
        let edit = dense(&[vec![(h, bits)]]);
        malformed.push(row(GAME, 37, "LoadedClasses", 429907670, &edit));
    }
    apply("13.01", Checkpoint, &reg, &mut malformed);
    assert!(malformed.iter().all(|r| r.value.is_none()));

    let cache = format!("{GAME}_ClassNetCache");
    for (method, h, slots, crc) in [
        ("NetMulticastLoadClass", 34, 5, 3486663065),
        ("NetMulticastReleaseClass", 35, 4, 3689758281),
    ] {
        let path = format!("/Script/ShooterGame.AresGameStateBase:{method}");
        let reg = |checksum| {
            registry(Snapshot {
                groups: vec![
                    Group::cache(1, GAME, 36).field(h, method, checksum),
                    Group::new(2, &path, slots)
                        .field(0, "PackageName", 2011391719)
                        .field(1, "AssetName", 788429343)
                        .field(2, "SubPathString", 2670378707),
                ],
                ..Default::default()
            })
        };
        let make = |field, cs, b| row(&cache, h, &format!("{method}.{field}"), cs, b);
        let mut rows = [
            make("PackageName", 2011391719, &values[0]),
            make("AssetName", 788429343, &values[1]),
            make("SubPathString", 2670378707, &values[2]),
        ];
        apply("13.01", Main, &reg(crc ^ 1), &mut rows);
        apply("13.01", Checkpoint, &reg(crc), &mut rows);
        apply("13.01", Main, &reg(crc), &mut rows[..2]);
        assert!(rows.iter().all(|r| r.value.is_none()));
        let mut extra = rows.to_vec();
        extra.push(rows[2].clone());
        apply("13.01", Main, &reg(crc), &mut extra);
        assert!(extra.iter().all(|r| r.value.is_none()));
        let mut wrong = rows.clone();
        wrong[2].packet_id += 1;
        apply("13.01", Main, &reg(crc), &mut wrong);
        assert!(wrong.iter().all(|r| r.value.is_none()));
        wrong[2] = rows[2].clone();
        wrong[1] = make("AssetName", 788429343, &name(Name::text("Other_C")));
        apply("13.01", Main, &reg(crc), &mut wrong);
        assert!(wrong.iter().all(|r| r.value.is_none()));
        wrong[1] = rows[1].clone();
        wrong[2].value = FieldValue::Str("older".into());
        apply("13.01", Main, &reg(crc), &mut wrong);
        assert!(wrong[..2].iter().all(|r| r.value.is_none()));
        let mut short = with_allowance(&rows, package.len() + asset.len() - 1);
        apply("13.01", Main, &reg(crc), &mut short);
        assert_eq!(short[64..], rows);
        apply("13.01", Main, &reg(crc), &mut rows);
        assert_eq!(
            rows.each_ref().map(FieldRecord::value_str),
            [Some(package), Some(asset), Some("")]
        );
    }
}

#[test]
fn omitted_team_does_not_infer_a_team_or_overrun_the_packet() {
    let path = "/Game/Characters/_Core/BaseReplayController.BaseReplayController_C_ClassNetCache";
    let label = "ClientOnWinningTeam";
    let reg = live(Group::new(1, path, 138).field(27, label, 3240549190), None);
    let make = |b| {
        let mut r = row(path, 27, label, 0, &b);
        r.compatible_checksum = None;
        r
    };
    let mut rows = [
        make(uint(0, 9)),
        make(uint(1, 9)),
        make(uint(0, 8)),
        make(uint(0, 9)),
    ];
    rows[3].compatible_checksum = Some(3240549190);
    apply("13.01", Checkpoint, &reg, &mut rows);
    assert!(rows.iter().all(|r| r.value.is_none()));
    apply("13.01", Main, &reg, &mut rows);
    assert_eq!(
        parsed(&rows[0]),
        json!({"method":label,"body":"omitted","arguments":[]})
    );
    assert!(rows[1..].iter().all(|r| r.value.is_none()));

    let mut packet = with_allowance(
        &[make(uint(0, 9)), make(uint(0, 9))],
        rows[0].value_str().unwrap().len(),
    );
    apply("13.01", Main, &reg, &mut packet);
    assert_eq!(packet[64].value, rows[0].value);
    assert!(packet[65].value.is_none());
}

#[test]
fn handle_only_changes_require_the_whole_inherited_schema_and_a_matching_head() {
    let dir = "/Game/GameModes/Modifiers";
    let method = "ClientNotifyValueChanged";
    let bool_group = |id, stem| {
        Group::new(id, format!("{dir}/{stem}.{stem}_C:{method}"), 3)
            .field(0, "CallingPlayer", 1044773357)
            .field(1, "NewValue", 2686166430)
    };
    for modifier in ["GhostInputModifier", "CharacterChangeModifier"] {
        let ghost = modifier == "GhostInputModifier";
        let cache = format!("{dir}/{modifier}.{modifier}_C_ClassNetCache");
        let mut setup = Snapshot {
            groups: vec![
                Group::new(1, &cache, 1).field(0, method, 1213481835),
                bool_group(2, "BaseBoolInputModifier"),
                bool_group(3, "BaseBoolModifier"),
                Group::new(
                    4,
                    format!("{dir}/BaseChoicesModifier.BaseChoicesModifier_C:{method}"),
                    3,
                )
                .field(0, "CallingPlayer", 1044773357)
                .field(1, "SelectedDisplayName", 1039992496),
            ],
            guids: vec![Guid::new(68, 66, modifier)],
        };
        let make = |h, b| {
            let mut r = child(row(&cache, 0, &format!("{method}._h{h}"), 0, &b));
            r.compatible_checksum = None;
            r
        };
        let table = "/Game/Characters/Example/Local_Name.Local_Name";
        let key = "k".repeat(67 - table.len());
        let mut selected = vec![];
        selected
            .u32(0)
            .u8(11)
            .bit(false)
            .fstring(table)
            .i32(0)
            .fstring(&key);
        assert_eq!(selected.len(), 689);
        let mut rows = [
            make(0, guid(42)),
            make(1, if ghost { vec![true] } else { selected }),
        ];
        let reg = registry(setup.clone());
        let mut head = [rows[0].clone()];
        apply("13.01", Main, &reg, &mut head);
        assert_eq!(head[0].value_i64(), ghost.then_some(42));
        apply("13.01", Main, &reg, &mut rows[1..]);
        apply("13.01", Checkpoint, &reg, &mut rows);
        apply("13.00", Main, &reg, &mut rows);
        assert!(rows.iter().all(|r| r.value.is_none()));
        for n in 1..=2 {
            let mut extra = rows[..n].to_vec();
            extra.push(make(2, vec![false]));
            apply("13.01", Main, &reg, &mut extra);
            assert!(extra.iter().all(|r| r.value.is_none()));
        }
        let mut typed = rows.clone();
        typed[1].value = FieldValue::Bool(false);
        apply("13.01", Main, &reg, &mut typed);
        assert!(typed[0].value.is_none());
        if !ghost {
            let mut flagged = rows.clone();
            flagged[1].raw_bits.as_mut().unwrap()[0] = 1;
            apply("13.01", Main, &reg, &mut flagged);
            assert!(flagged.iter().all(|r| r.value.is_none()));
            let mut no_space = with_allowance(&rows, 0);
            apply("13.01", Main, &reg, &mut no_space);
            assert_eq!(no_space[64..], rows);
        }
        for i in 0..5 {
            let mut bad = rows.clone();
            match i {
                0 => bad[0] = make(0, guid(43)),
                1 => bad[1].channel_index += 1,
                2 => bad[1].compatible_checksum = Some(1),
                3 => bad[1].bit_count += 1,
                _ => bad[0].object_net_guid = Some(70),
            }
            apply("13.01", Main, &reg, &mut bad);
            assert!(bad.iter().all(|r| r.value.is_none()));
        }
        setup.groups.push(bool_group(5, "Unexpected"));
        apply("13.01", Main, &registry(setup), &mut rows);
        assert!(rows.iter().all(|r| r.value.is_none()));
        apply("13.01", Main, &reg, &mut rows);
        assert_eq!(rows[0].value_i64(), Some(42));
        if ghost {
            assert_eq!(rows[1].value_bool(), Some(true));
        } else {
            assert_eq!(
                parsed(&rows[1]),
                json!({"flags":0,"history":11,"kind":"string_table",
                "table":{"name":table,"number":0},"key":key})
            );
        }
    }
}
