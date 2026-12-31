#![forbid(unsafe_code)]

use super::support::{registry, row};
use serde_json::{Value, json};
use vrf_decode::{
    BuildId, Catalog,
    Scope::{self, Checkpoint, Main},
    wire::{PACKET_LIMIT, corpus_downed_combat::project},
};
use vrf_records::{FieldRecord, FieldValue, Registry};
use vrf_testkit::{
    BitBuf, BitWrite,
    replication::{dense, float, guid, layout, uint},
    schema::{Group, Guid, Snapshot},
};

const LIFE: &str = "/Script/ShooterGame.LifeStateEventsComponent_ClassNetCache";
const POINT: &str = "MulticastReceivePlayerDownedEvent_Point";
const BASE: &str = "MulticastReceivePlayerDownedEvent_Base";
const RECOVERY: &str = "MulticastReceivePlayerRecoveryEvent";
const DESTRUCTIBLE: &str =
    "/Game/Interactable/RespawningDestructible.RespawningDestructible_C_ClassNetCache";

fn catalog(version: &str, scope: Scope) -> Catalog {
    Catalog::new(BuildId::for_version(version).unwrap(), scope)
}

fn apply(version: &str, scope: Scope, registry: &Registry, rows: &mut [FieldRecord]) {
    let before = rows.to_vec();
    let run = |rows: &mut [FieldRecord]| {
        project(catalog(version, scope), registry.packet_schema(), rows);
    };
    run(rows);
    for (mut old, new) in before.into_iter().zip(rows.iter()) {
        if old.value.is_none() {
            old.value = new.value.clone();
        }
        assert_eq!(&old, new, "only previously empty values may change");
    }
    let once = rows.to_vec();
    run(rows);
    assert_eq!(rows, once);
}

fn as_json(row: &FieldRecord) -> Value {
    serde_json::from_str(row.value_str().unwrap()).unwrap()
}

fn component(mut r: FieldRecord) -> FieldRecord {
    r.object_net_guid = Some(68);
    r
}

fn life_schema(method: &str, handle: u32, checksum: u32, args: Group) -> Registry {
    registry(Snapshot {
        groups: vec![Group::new(1, LIFE, 4).field(handle, method, checksum), args],
        guids: vec![Guid::new(68, 66, "LifeStateEventsComponent")],
    })
}

fn fname(s: &str) -> BitBuf {
    let mut bits = vec![false];
    bits.fstring(s).i32(0);
    bits
}

fn changes(parent: u32) -> BitBuf {
    dense(&[514, 516, 18000].map(|id| {
        vec![
            (parent + 1, guid(id)),
            (parent + 2, float(0.)),
            (parent + 3, float(-0.5)),
            (parent + 4, vec![true]),
        ]
    }))
}

fn life_members(args: Group, parent: u32, base: bool) -> Group {
    let crcs = if base {
        [3104845624, 3993067715, 3252486140, 3294617829]
    } else {
        [2985638132, 2384793873, 1890135745, 592661714]
    };
    args.field(parent + 1, "ChangedComponent", crcs[0])
        .field(parent + 2, "LifeResult", crcs[1])
        .field(parent + 3, "DeltaLife", crcs[2])
        .field(parent + 4, "bAliveAfterChange", crcs[3])
}

// Choose bytes and expected values by meaning, independently of the
// catalog's scalar types. A changed layout must still pass every name.
fn argument(name: &str, base: bool) -> (BitBuf, FieldValue) {
    use FieldValue::{Bool, F64, I64, Str};
    match name {
        "DamageTaken" | "DamageDealt" | "NetTimestamp" | "FalloffMultiplier" => {
            (float(13.25), F64(13.25))
        }
        "RespawnNumber"
        | "VictimRespawnNumber"
        | "LifeChangeEventIndex"
        | "KillsForDowner"
        | "KillsForDowned" => (uint(0xffff_fff7, 32), I64(-9)),
        "DamageOrigin" | "DamageImpactLocation" | "DamageImpactBoneRelativeLocation" => {
            let mut bits = vec![];
            bits.quantized_vector([-125, 0, 375], true);
            let expected = if name == "DamageOrigin" {
                "(-1.25,0,3.75)"
            } else {
                "(-125,0,375)"
            };
            (bits, Str(expected.into()))
        }
        "DamageImpactNormal" | "DamageDirection" => {
            let mut bits = vec![];
            bits.u16(1).u16(32768).u16(32768);
            (bits, Str("(-1,0,0)".into()))
        }
        "DamagedBone" => (fname("L_Hand"), Str("L_Hand".into())),
        "RegionalDamage" if base => (uint(5, 8), I64(5)),
        "RegionalDamage" => (uint(2, 8), I64(2)),
        "bEquippableUsedInFocusMode"
        | "bEquippableUsedZoomed"
        | "bAliveAfterDamage"
        | "bDamageKilledTarget"
        | "bIsWallPenetration" => (vec![false], Bool(false)),
        "DamagerPlayer" | "DownedPlayer" | "EquippableUsed" => (guid(310), FieldValue::None),
        "Character"
        | "DamageCauser"
        | "DamageType"
        | "DamagedComponent"
        | "DamagerPlayerState"
        | "EventInstigator"
        | "EventInstigatorPawn"
        | "KillCreditPlayerState"
        | "DamagerCharacter"
        | "DownedCharacter"
        | "DamageIconOverride"
        | "RecoveredCharacter"
        | "RecoveredByCharacter" => (guid(302), I64(302)),
        _ => panic!("unexpected parameter {name}"),
    }
}

#[test]
fn all_life_arguments_use_their_measured_build_and_slot_counts() {
    for (version, method, handle, crc, slots, added) in [
        ("13.02", BASE, 0, 1184978359, 30, 20),
        ("13.02", POINT, 1, 2458579694, 38, 28),
        ("13.04", POINT, 1, 2458579694, 40, 32),
        ("13.11", POINT, 1, 2458579694, 41, 33),
        ("13.04", RECOVERY, 3, 1286229069, 3, 2),
    ] {
        let live = catalog(version, Main);
        let shape = live.methods(LIFE, handle).next().unwrap();
        let mut args = Group::new(
            2,
            format!("/Script/ShooterGame.LifeStateEventsComponent:{method}"),
            slots,
        );
        let mut rows = vec![];
        let mut expected = vec![];
        for h in shape.handles() {
            let p = live.parameter(shape, h).unwrap();
            args = args.field(h, p.name, p.compatible_checksum);
            let bits = if p.name == "LifeChangeEvents" {
                args = life_members(args, h, method == BASE);
                expected.push(None);
                changes(h)
            } else {
                let (bits, value) = argument(p.name, method == BASE);
                expected.push(Some(value));
                bits
            };
            rows.push(component(row(
                LIFE,
                handle,
                &format!("{method}.{}", p.name),
                p.compatible_checksum,
                &bits,
            )));
        }
        let reg = life_schema(method, handle, crc, args);
        apply(version, Checkpoint, &reg, &mut rows);
        apply("12.09", Main, &reg, &mut rows);
        assert!(rows.iter().all(|r| r.value.is_none()));
        apply(version, Main, &reg, &mut rows);
        for (r, want) in rows.iter().zip(expected) {
            if let Some(value) = want {
                assert_eq!(r.value, value, "{version} {:?}", r.field_name);
            } else {
                let h = if slots == 41 { 12 } else { 11 };
                let edits: Vec<_> = [514, 516, 18000]
                    .iter()
                    .enumerate()
                    .map(|(i, id)| {
                        json!({"index":i,"members":[
                            {"handle":h+1,"name":"ChangedComponent","value":id},
                            {"handle":h+2,"name":"LifeResult","value":0.0},
                            {"handle":h+3,"name":"DeltaLife","value":-0.5},
                            {"handle":h+4,"name":"bAliveAfterChange","value":true}
                        ]})
                    })
                    .collect();
                assert_eq!(as_json(r), json!({"capacity":3,"edits":edits}));
            }
        }
        assert_eq!(rows.iter().filter(|r| !r.value.is_none()).count(), added);
    }
}

#[test]
fn two_downed_sections_preserve_the_last_change_and_require_distinct_components() {
    let path = format!("/Script/ShooterGame.LifeStateEventsComponent:{POINT}");
    let args = Group::new(2, path, 38).field(11, "LifeChangeEvents", 1586954979);
    let reg = life_schema(POINT, 1, 2458579694, life_members(args, 11, false));
    let make = |second, delta, alive| {
        let bits = dense(&[(514, 0.), (second, delta)].map(|(id, change)| {
            vec![
                (12, guid(id)),
                (13, float(0.)),
                (14, float(change)),
                (15, vec![alive]),
            ]
        }));
        component(row(
            LIFE,
            1,
            &format!("{POINT}.LifeChangeEvents"),
            1586954979,
            &bits,
        ))
    };
    let mut rows = [
        make(516, -0.125, true),
        make(514, -0.125, true),
        make(515, -0.125, true),
        make(516, -0.125, false),
        make(516, 0., true),
    ];
    apply("13.02", Main, &reg, &mut rows);
    let delta = as_json(&rows[0]);
    assert_eq!(delta["capacity"], 2);
    assert_eq!(delta["edits"][0]["members"][2]["value"], 0.);
    assert_eq!(delta["edits"][1]["members"][0]["value"], 516);
    assert_eq!(delta["edits"][1]["members"][2]["value"], -0.125);
    assert!(rows[1..].iter().all(|r| r.value.is_none()));
}

#[test]
fn reject_malformed_life_fields_and_mismatched_declarations() {
    let group = |slots| {
        Group::new(
            2,
            format!("/Script/ShooterGame.LifeStateEventsComponent:{POINT}"),
            slots,
        )
        .field(2, "DamageTaken", 3904310203)
        .field(4, "bDamageKilledTarget", 1588331396)
        .field(8, "DamageOrigin", 1546568306)
        .field(11, "LifeChangeEvents", 1586954979)
        .field(20, "RegionalDamage", 603356211)
        .field(29, "DamagedBone", 1332101232)
        .field(32, "DamageDirection", 769922031)
    };
    let make = |name: &str, crc, bits: &BitBuf| {
        component(row(LIFE, 1, &format!("{POINT}.{name}"), crc, bits))
    };
    let mut longer = changes(11);
    longer.push(false);
    let mut wrong_width = vec![];
    wrong_width.vector_with_width([1, 0, 0], 5, true);
    let mut unscaled = vec![];
    unscaled.quantized_vector([10, 3, 0], false);
    let mut wide = vec![];
    wide.vector_f64([1., 2., 3.]);
    let flag = make("bDamageKilledTarget", 1588331396, &vec![true]);
    let code = make("RegionalDamage", 603356211, &uint(1, 8));
    let array = make("LifeChangeEvents", 1586954979, &changes(11));
    let mut bad = vec![
        make("DamageTaken", 3904310203, &float(f32::NAN)),
        make("DamageOrigin", 1546568306, &unscaled),
        make("DamageOrigin", 1546568306, &wrong_width),
        make("DamageOrigin", 1546568306, &wide),
        make("DamagedBone", 1332101232, &fname("a/b")),
        make("DamageDirection", 769922031, &uint(0, 48)),
        make("DamageDirection", 769922031, &uint(1, 47)),
        make("RegionalDamage", 603356211, &uint(255, 8)),
        make("RegionalDamage", 603356211, &uint(1, 7)),
        make("LifeChangeEvents", 1586954979, &longer),
        make("LifeChangeEvents", 1586954979, &changes(12)),
        make("LifeChangeEvents", 1586954979, &dense(&[])),
    ];
    let mut faults = vec![flag.clone(); 7];
    faults[0].compatible_checksum = Some(1);
    faults[1].handle = 0;
    faults[2].actor_net_guid = 72;
    faults[3].object_net_guid = None;
    faults[4].raw_bits.as_mut().unwrap()[0] |= 0x80;
    faults[5].bit_count = 2;
    faults[6].raw_bits = None;
    bad.extend(faults);
    let args = life_members(group(40), 11, false);
    let reg = life_schema(POINT, 1, 2458579694, args.clone());
    apply("13.04", Main, &reg, &mut bad);
    assert!(bad.iter().all(|r| r.value.is_none()));
    let mut rows = [flag, code, array];
    for r in [
        life_schema(POINT, 1, 2458579694, group(38)),
        life_schema(POINT, 1, 2458579695, args.clone()),
        life_schema(POINT, 1, 2458579694, group(41)),
    ] {
        apply("13.04", Main, &r, &mut rows);
        assert!(rows.iter().all(|r| r.value.is_none()));
    }
    let wrong_member = args.field(13, "LifeResult", 2384793874);
    let wrong = life_schema(POINT, 1, 2458579694, wrong_member);
    apply("13.04", Main, &wrong, &mut rows[2..]);
    assert!(rows[2].value.is_none());
    apply("13.04", Main, &reg, &mut rows);
    assert!(rows.iter().all(|r| !r.value.is_none()));
}

#[test]
fn recovery_requires_character_declarations_and_minimal_packed_references() {
    let path = format!("/Script/ShooterGame.LifeStateEventsComponent:{RECOVERY}");
    let reg = life_schema(
        RECOVERY,
        3,
        1286229069,
        Group::new(2, path, 3).field(0, "RecoveredCharacter", 3467957615),
    );
    let make = |bits: &BitBuf| {
        component(row(
            LIFE,
            3,
            &format!("{RECOVERY}.RecoveredCharacter"),
            3467957615,
            bits,
        ))
    };
    let mut rows = [
        make(&guid(0)),
        make(&guid(17000)),
        make(&uint(1, 16)),
        make(&uint(3, 8)),
        make(&guid(432)),
    ];
    rows[4].value = FieldValue::I64(7);
    apply("13.02", Main, &reg, &mut rows);
    assert!(rows[..4].iter().all(|r| r.value.is_none()));
    apply("13.11", Main, &reg, &mut rows);
    assert_eq!(rows[0].value_i64(), Some(0));
    assert_eq!(rows[1].value_i64(), Some(17000));
    assert!(rows[2..4].iter().all(|r| r.value.is_none()));
    assert_eq!(rows[4].value_i64(), Some(7));
}

#[test]
fn omitted_calls_distinguish_a_nine_bit_list_from_an_explicit_value() {
    for (receiver, method, slots, handle, crc) in [
        (DESTRUCTIBLE, "OnDie", 2, 0, 2178076575),
        (
            "/Game/Characters/Cable/S0/Ability_X/GameObject_FishingHook_CageSphere.GameObject_FishingHook_CageSphere_C_ClassNetCache",
            "Multicast Caged Player Died",
            3,
            0,
            215980662,
        ),
        (
            "/Game/Characters/Guide/S0/Ability_X/Ability_Guide_X_Pack.Ability_Guide_X_Pack_C_ClassNetCache",
            "ClientWolvesSummoned",
            5,
            0,
            4114269151,
        ),
        (
            "/Game/Characters/Breach/S0/Ability_E/GameObject_Breach_E_SweetSpotFissure.GameObject_Breach_E_SweetSpotFissure_C_ClassNetCache",
            "SetSizeFromCharge",
            2,
            1,
            3062871082,
        ),
    ] {
        let live = |n, checksum| {
            registry(Snapshot {
                groups: vec![Group::new(1, receiver, n).field(handle, method, checksum)],
                ..Default::default()
            })
        };
        let make = |bits: &BitBuf| {
            let mut r = row(receiver, handle, method, 0, bits);
            r.compatible_checksum = None;
            r
        };
        let omitted = make(&layout(&[]));
        let mut rows = [
            omitted.clone(),
            make(&vec![]),
            make(&uint(0, 8)),
            make(&uint(1, 9)),
            make(&uint(0, 10)),
            make(&layout(&[(0, vec![false])])),
            component(omitted.clone()),
            omitted.clone(),
            omitted.clone(),
            omitted,
        ];
        rows[7].raw_bits.as_mut().unwrap()[1] = 2;
        rows[8].compatible_checksum = Some(crc);
        rows[9].actor_net_guid = 0;
        apply("13.05", Main, &live(slots + 1, crc), &mut rows);
        apply("13.05", Main, &live(slots, crc + 1), &mut rows);
        let reg = live(slots, crc);
        apply("13.05", Checkpoint, &reg, &mut rows);
        assert!(rows.iter().all(|r| r.value.is_none()));
        apply("13.05", Main, &reg, &mut rows);
        assert_eq!(
            as_json(&rows[0]),
            json!({"method":method,"omitted":true,"arguments":{}})
        );
        assert!(rows[1..].iter().all(|r| r.value.is_none()));
    }
}

#[test]
fn names_flags_and_scavenger_references_respect_owners_and_streams() {
    for class in [
        "/Game/Characters/Cashew/S0/Ability_Q/Projectile_Cashew_Q_ShellShockGrenade.Projectile_Cashew_Q_ShellShockGrenade_C",
        "/Game/Characters/Cashew/S0/Ability_Q/Projectile_Cashew_Q_ShellShockGrenade_Bounce.Projectile_Cashew_Q_ShellShockGrenade_Bounce_C",
        "/Game/Characters/Clay/S0/Ability_Q/Projectile_Clay_Q_Satchel_Arming.Projectile_Clay_Q_Satchel_Arming_C",
    ] {
        let name = "AttachSocket";
        let reg = registry(Snapshot {
            groups: vec![Group::new(1, class, 16).field(8, name, 435804554)],
            ..Default::default()
        });
        let make = |bits: &BitBuf| row(class, 8, name, 435804554, bits);
        let mut number = fname("Socket");
        let n = number.len();
        number[n - 32] = true;
        let mut rows = [
            make(&fname("Socket_1")),
            make(&number),
            make(&fname("bad.socket")),
            make(&fname("2socket")),
            make(&fname(&"x".repeat(32))),
            component(make(&fname("Socket"))),
        ];
        apply("13.01", Checkpoint, &reg, &mut rows);
        assert!(rows.iter().all(|r| r.value.is_none()));
        apply("13.01", Main, &reg, &mut rows);
        assert_eq!(rows[0].value_str(), Some("Socket_1"));
        assert!(rows[1..].iter().all(|r| r.value.is_none()));
    }
    for class in [
        "/Game/Characters/Sequoia/Sequoia_PC.Sequoia_PC_C",
        "/Game/Characters/Pandemic/Pandemic_PC.Pandemic_PC_C",
    ] {
        let name = "ScavengableCharacter";
        let reg = registry(Snapshot {
            groups: vec![Group::new(1, class, 62).field(59, name, 1757372979)],
            ..Default::default()
        });
        for (scope, id) in [(Main, 856), (Checkpoint, 0)] {
            let mut rows = [row(class, 59, name, 1757372979, &guid(id))];
            apply("13.02", scope, &reg, &mut rows);
            assert!(rows[0].value.is_none());
            apply("13.01", scope, &reg, &mut rows);
            assert_eq!(rows[0].value_i64(), Some(i64::from(id)));
        }
    }
    let disable = "/Game/Characters/Components/Comp_GameObject_DisableHandler.Comp_GameObject_DisableHandler_C";
    let trap = "/Game/Characters/Pine/S0/Ability_Q/GameObject_Pine_Q_SeizeTrap.GameObject_Pine_Q_SeizeTrap_C";
    let reg = registry(Snapshot {
        groups: vec![
            Group::new(1, disable, 4).field(2, "bIsDisabled", 3297519984),
            Group::new(2, trap, 17).field(15, "OwnerDiedOrSupressedBeforeFirstArm", 2763353151),
        ],
        guids: vec![Guid::new(68, 66, "Comp_GameObject_DisableHandler")],
    });
    let disabled = row(disable, 2, "bIsDisabled", 3297519984, &vec![false]);
    let mut rows = [
        component(disabled.clone()),
        disabled,
        row(
            trap,
            15,
            "OwnerDiedOrSupressedBeforeFirstArm",
            2763353151,
            &vec![true],
        ),
    ];
    apply("13.01", Main, &reg, &mut rows);
    assert_eq!(rows[0].value_bool(), Some(false));
    assert!(rows[1..].iter().all(|r| r.value.is_none()));
    apply("13.02", Main, &reg, &mut rows);
    assert_eq!(rows[2].value_bool(), Some(true));
}

#[test]
fn ability_parameters_require_the_exact_method_and_argument_pair() {
    let seeker = "/Game/Characters/AggroBot/S0/Ability_Q/Pawn_Aggrobot_SeekerNade.Pawn_Aggrobot_SeekerNade_C";
    for (class, slots, method, h, crc, params, k, name, arg_crc, value) in [
        (
            seeker,
            25,
            "HandleTargetDeath",
            4,
            3511562160,
            3,
            0,
            "Character",
            3100711439,
            FieldValue::I64(502),
        ),
        (
            seeker,
            25,
            "HandleTargetDeath",
            4,
            3511562160,
            3,
            1,
            "Response",
            1483554659,
            FieldValue::I64(0),
        ),
        (
            "/Game/Characters/Clay/S0/Ability_Q/Projectile_Clay_Q_Satchel_Arming.Projectile_Clay_Q_Satchel_Arming_C",
            5,
            "HideSatchelStuckToLocalPawn",
            0,
            247259586,
            2,
            0,
            "108",
            615243487,
            FieldValue::I64(310),
        ),
        (
            "/Game/Characters/Pine/S0/Ability_4/Ability_Pine_4_UsableTP.Ability_Pine_4_UsableTP_C",
            5,
            "Multicast Event Usable Teleporter Spawned",
            0,
            3318046273,
            3,
            1,
            "bWasTemporaryCharge",
            1072855582,
            FieldValue::Bool(true),
        ),
        (
            "/Game/Characters/Mage/Mage_PC.Mage_PC_C",
            19,
            "SetBracelet3PParticlesVisible",
            0,
            3674652886,
            2,
            0,
            "Visible",
            343773536,
            FieldValue::Bool(false),
        ),
    ] {
        let reg = |receiver_slots, slot| {
            registry(Snapshot {
                groups: vec![
                    Group::cache(1, class, receiver_slots).field(h, method, crc),
                    Group::new(2, format!("{class}:{method}"), params).field(slot, name, arg_crc),
                ],
                ..Default::default()
            })
        };
        let bits = match value {
            FieldValue::Bool(b) => vec![b],
            FieldValue::I64(n) => guid(n as u32),
            _ => unreachable!(),
        };
        let mut rows = [row(
            &format!("{class}_ClassNetCache"),
            h,
            &format!("{method}.{name}"),
            arg_crc,
            &bits,
        )];
        apply("13.01", Main, &reg(slots, 1 - k), &mut rows);
        apply("13.01", Checkpoint, &reg(slots, k), &mut rows);
        if class == seeker {
            apply("13.01", Main, &reg(24, k), &mut rows);
            apply("13.05", Main, &reg(25, k), &mut rows);
            let mut later = rows.clone();
            apply("13.05", Main, &reg(24, k), &mut later);
            assert_eq!(later[0].value, value);
        }
        assert!(rows[0].value.is_none());
        apply("13.01", Main, &reg(slots, k), &mut rows);
        assert_eq!(rows[0].value, value);
    }
}

#[test]
fn text_budget_counts_preexisting_strings_and_never_commits_a_prefix() {
    let reg = registry(Snapshot {
        groups: vec![Group::new(1, DESTRUCTIBLE, 2).field(0, "OnDie", 2178076575)],
        ..Default::default()
    });
    let mut r = row(DESTRUCTIBLE, 0, "OnDie", 0, &layout(&[]));
    r.compatible_checksum = None;
    let mut filler = row("", 0, "", 0, &vec![]);
    filler.group_path = "x".repeat(64 << 10).into();
    let mut rows = vec![filler; 1016];
    rows[0].group_path = "".into();
    rows[0].value = FieldValue::Str("prior".into());
    rows.extend([r.clone(), r]);
    let used = std::mem::size_of_val(rows.as_slice())
        + rows.iter().map(FieldRecord::variable_bytes).sum::<usize>();
    let expected = r#"{"method":"OnDie","omitted":true,"arguments":{}}"#;
    rows[0].group_path = "x".repeat(PACKET_LIMIT - used - expected.len()).into();
    apply("13.02", Main, &reg, &mut rows);
    assert_eq!(rows[1016].value_str(), Some(expected));
    assert!(rows[1017].value.is_none());
}
