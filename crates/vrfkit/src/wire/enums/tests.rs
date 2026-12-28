use super::*;
use crate::FieldValue;
use crate::gameplay::tests::group_sized;
use crate::wire::tests::{declare, field};
use vrf_schema::NetGuidCache;
use vrf_testkit::{BitWrite, BitWriter};

const SMOKES: [&str; 6] = [
    "/Game/Characters/Iris/S0/Ability_E/GameObject_Iris_E_Smoke.GameObject_Iris_E_Smoke_C",
    "/Game/Characters/Mage/S0/Ability_E/GameObject_Mage_E_WorldSmoke.GameObject_Mage_E_WorldSmoke_C",
    "/Game/Characters/Sarge/S0/Ability_MapTargetSmoke/GameObject_Sarge_4_Smoke_ProductionNEW.GameObject_Sarge_4_Smoke_ProductionNEW_C",
    "/Game/Characters/Smonk/S0/Ability_E/MapTargetSmoke/GameObject_Smonk_NewSmoke.GameObject_Smonk_NewSmoke_C",
    "/Game/Characters/Smonk/S0/Ability_E/MapTargetSmoke/GameObject_Smonk_NewSmoke_PDS.GameObject_Smonk_NewSmoke_PDS_C",
    "/Game/Characters/Wraith/S0/Ability_4/Zone_Wraith_4_Smoke.Zone_Wraith_4_Smoke_C",
];

const BUILD: &str = "++Ares-Core+release-13.11";

fn decoder() -> Decoder<'static> {
    Decoder::for_branch(BUILD).unwrap()
}

#[test]
fn descriptor_widths_and_negative_controls_cover_every_signature() {
    let mut ids = std::collections::BTreeSet::new();
    let mut nested = 0;
    for &crc in signatures::CHECKSUMS {
        let spec = signature(crc).unwrap();
        assert!(ids.insert(crc));
        nested += usize::from(spec.nested);
        assert!((1..=8).contains(&spec.width));
        let codes = (0..=u8::MAX).filter(|&v| spec.observed(v));
        assert!(codes.clone().count() > 0);
        for value in codes {
            assert!(u32::from(value) < 1 << spec.width);
        }
        if spec.generated {
            assert!(!spec.verifies(spec.property));
            assert!(!spec.verifies(&format!("{}_{}", spec.property, "0".repeat(32))));
            continue;
        }
        assert!(spec.verifies(spec.property));
        assert!(!spec.verifies(&format!("X{}", spec.property)));
        for width in 1..=8 {
            let actual =
                vrf_schema::enum_checksum(spec.property, spec.cpp_type, spec.parent, width);
            assert_eq!(actual == Some(crc), width == spec.width);
        }
        if spec.parent != 0 {
            assert_ne!(
                vrf_schema::enum_checksum(spec.property, spec.cpp_type, 0, spec.width),
                Some(crc)
            );
        }
    }
    assert_eq!((ids.len(), nested), (102, 44));
    for (crc, expected) in [
        (965928656, &[0, 1][..]),
        (1266963872, &[1, 2, 3, 4]),
        (2237993796, &[0, 1, 2, 5]),
        (3589631714, &[0, 1]),
        (1118571008, &[0, 1, 2, 3]),
    ] {
        let spec = signature(crc).unwrap();
        let observed = (0..=u8::MAX).filter(|&v| spec.observed(v));
        assert!(observed.eq(expected.iter().copied()), "crc {crc}");
    }
    assert!(signature(0).is_none());
    assert!(Decoder::for_branch("13.11").is_none());
    assert!(Decoder::for_branch("++Ares-Core+release-13.03").is_none());
}

#[test]
fn smoke_state_requires_the_numbered_name_on_the_exact_main_actor() {
    const CRC: u32 = 2_250_887_200;
    let check = |release: &str, path, name, slot, obj, scope, byte| {
        let branch = format!("++Ares-Core+release-{release}");
        let mut cache = NetGuidCache::new();
        group_sized(&mut cache, 1, path, 17, [(slot, name, CRC)]);
        let mut row = field(path, slot, name, CRC, &[byte]);
        row.bit_count = 3;
        row.object_net_guid = obj;
        Decoder::for_branch(&branch)
            .unwrap()
            .decode(PacketSchema(&cache), &row, scope)
            .unwrap()
    };
    for path in SMOKES {
        for branch in ["13.10", "13.11", "china-13.11"] {
            let result = check(branch, path, "200", 15, None, Scope::Main, 1);
            if branch == "china-13.11" && path == SMOKES[2] {
                assert_eq!(result, Err(Error::Scope));
                continue;
            }
            let Update::Direct(code) = result.unwrap() else {
                panic!()
            };
            assert!(code.observed());
            assert_eq!((code.value, code.signature.property), (1, "State"));
            assert!(code.signature.verifies("200"));
        }
    }
    let path = SMOKES[0];
    for (branch, group, name, slot, obj, scope, byte, error) in [
        ("13.09", path, "200", 15, None, Scope::Main, 1, Error::Scope),
        (
            "13.10",
            "Other",
            "200",
            15,
            None,
            Scope::Main,
            1,
            Error::Scope,
        ),
        (
            "13.11",
            path,
            "State",
            15,
            None,
            Scope::Main,
            1,
            Error::Declaration,
        ),
        ("13.11", path, "200", 14, None, Scope::Main, 1, Error::Scope),
        (
            "13.11",
            path,
            "200",
            15,
            Some(6),
            Scope::Main,
            1,
            Error::Scope,
        ),
        (
            "13.11",
            path,
            "200",
            15,
            None,
            Scope::Checkpoint,
            1,
            Error::Scope,
        ),
        ("13.11", path, "200", 15, None, Scope::Main, 9, Error::Value),
    ] {
        assert_eq!(
            check(branch, group, name, slot, obj, scope, byte),
            Err(error)
        );
    }
}

#[test]
fn external_slot_distinguishes_absent_subobjects_and_unknown_codes() {
    const PATH: &str = "/Script/ShooterGame.ExternalResourceComponent";
    const CRC: u32 = 4_096_927_958;
    let mut cache = NetGuidCache::new();
    group_sized(&mut cache, 1, PATH, 5, [(3, "ExternalSlot", CRC)]);
    let schema = PacketSchema(&cache);
    let mut row = field(PATH, 3, "ExternalSlot", CRC, &[4]);
    for scope in [Scope::Main, Scope::Checkpoint] {
        for version in [
            "13.02",
            "13.04",
            "13.05",
            "13.06",
            "13.08",
            "13.09",
            "13.10",
            "13.11",
            "china-13.11",
        ] {
            let branch = format!("++Ares-Core+release-{version}");
            let update = Decoder::for_branch(&branch)
                .unwrap()
                .decode(schema, &row, scope)
                .unwrap()
                .unwrap();
            assert!(
                update
                    .codes()
                    .map(|v| (v.value, v.observed()))
                    .eq([(4, true)])
            );
        }
    }
    let early = Decoder::for_branch("++Ares-Core+release-13.01").unwrap();
    assert_eq!(
        early.decode(schema, &row, Scope::Main),
        Some(Err(Error::Scope))
    );
    for obj in [None, Some(0), Some(row.actor_net_guid)] {
        row.object_net_guid = obj;
        assert_eq!(
            decoder().decode(schema, &row, Scope::Main),
            Some(Err(Error::Scope))
        );
    }
    row.object_net_guid = Some(8);
    row.value = FieldValue::I64(5);
    assert_eq!(
        decoder().decode(schema, &row, Scope::Main),
        Some(Err(Error::Value))
    );
    row.raw_bits.as_mut().unwrap()[0] = 5;
    let update = decoder()
        .decode(schema, &row, Scope::Main)
        .unwrap()
        .unwrap();
    assert!(
        update
            .codes()
            .map(|v| (v.value, v.observed()))
            .eq([(5, false)])
    );
}

#[test]
fn direct_codes_require_the_measured_group_bound() {
    for (path, h, crc, name, obj, width) in [
        (SMOKES[0], 15, 2250887200, "200", None, 3),
        (
            "/Script/ShooterGame.ExternalResourceComponent",
            3,
            4096927958,
            "ExternalSlot",
            Some(8),
            8,
        ),
    ] {
        let mut row = field(path, h, name, crc, &[1]);
        row.bit_count = width;
        row.object_net_guid = obj;
        for count in [h + 1, h + 3] {
            let mut cache = NetGuidCache::new();
            group_sized(&mut cache, 1, path, count, [(h, name, crc)]);
            assert_eq!(
                decoder().decode(PacketSchema(&cache), &row, Scope::Main),
                Some(Err(Error::Scope))
            );
        }
    }
}

#[test]
fn drift_in_a_numbered_name_is_still_counted() {
    let group = SMOKES[3];
    let mut cache = NetGuidCache::new();
    group_sized(&mut cache, 1, group, 17, [(15, "200", 42)]);
    let mut row = field(group, 15, "200", 42, &[1]);
    row.object_net_guid = None;
    let packet = ReplayRecords {
        schema: PacketSchema(&cache),
        fields: std::slice::from_ref(&row),
        ..crate::gameplay::tests::batch(&[], &[])
    };
    assert_eq!(decoder().coverage(packet, Scope::Main).unmatched, 1);
    assert_eq!(decoder().coverage(packet, Scope::Checkpoint).unmatched, 0);
}

#[test]
fn generated_names_require_the_full_spelling_parent_and_width() {
    // Independent CRC32 over lowercase UTF-32LE and the three suffix words.
    for (id, pair, expected) in [
        (4228208913, "A1", 4_135_309_798),
        (2267879547, "F1", 2_780_050_727),
    ] {
        let sig = Signature {
            compatible_checksum: expected,
            ..*signature(id).unwrap()
        };
        let prefix = sig.property;
        let suffix = pair.repeat(16);
        let full = format!("{prefix}_{suffix}");
        assert!(sig.generated && sig.verifies(&full) && sig.accepts(&full));
        assert!(sig.verifies(&format!("{prefix}_{}", suffix.to_lowercase())));
        for wrong in [
            format!("X{full}"),
            format!("{prefix}{suffix}"),
            format!("{prefix}_{}", &suffix[1..]),
            format!("{full}0"),
            format!("{prefix}_G{}", &suffix[1..]),
        ] {
            // A matching checksum must not excuse a bad spelling.
            assert!(!sig.verifies(&wrong));
            let matched =
                vrf_schema::enum_checksum(&wrong, sig.cpp_type, sig.parent, sig.width).unwrap();
            let bad = Signature {
                compatible_checksum: matched,
                ..sig
            };
            assert!(!bad.verifies(&wrong));
        }
        assert!(!sig.verifies(&format!("{prefix}_0{}", &suffix[1..])));
        for width in 1..=8 {
            assert_eq!(Signature { width, ..sig }.verifies(&full), width == 8);
        }
        assert!(!Signature { parent: 0, ..sig }.verifies(&full));
    }
}

#[test]
fn hardcoded_names_and_unseen_values_require_exact_raw_and_typed_agreement() {
    const GROUP: &str = "/Script/ShooterGame.BombTeamComponent";
    const CRC: u32 = 965928656;
    let mut cache = NetGuidCache::new();
    declare(&mut cache, 1, GROUP, 2, &[("241", CRC)]);
    let schema = PacketSchema(&cache);
    let mut row = field(GROUP, 2, "241", CRC, &[254]);
    let project = |r: &FieldRecord| decoder().decode(schema, r, Scope::Checkpoint).unwrap();
    let Update::Direct(code) = project(&row).unwrap() else {
        panic!()
    };
    assert_eq!((code.value, code.signature.property), (254, "Team"));
    assert!(!code.observed());
    assert!(code.signature.observed(0));
    assert!(code.signature.verifies("241"));
    assert!(!code.signature.verifies("215"));
    assert_eq!(row.value, FieldValue::None);
    row.value = FieldValue::I64(254);
    assert!(project(&row).is_ok());
    let legacy = Decoder::for_branch("++Ares-Core+release-12.10").unwrap();
    assert_eq!(
        legacy.decode(schema, &row, Scope::Main),
        Some(Err(Error::Scope))
    );
    row.value = FieldValue::I64(253);
    assert_eq!(project(&row), Err(Error::Value));
    row.value = FieldValue::Bool(true);
    assert_eq!(project(&row), Err(Error::Value));
    row.value = FieldValue::None;
    row.bit_count = 7;
    assert_eq!(project(&row), Err(Error::Value));
    row.field_name = Some("Team".into());
    assert_eq!(project(&row), Err(Error::Declaration));
    row.compatible_checksum = None;
    assert!(decoder().decode(schema, &row, Scope::Main).is_none());
}

#[test]
fn timeout_state_requires_both_a_measured_build_and_slot() {
    use crate::groups::BOMB_GAME_STATE as GROUP;
    const CRC: u32 = 1_899_373_293;
    const NAME: &str = "MatchTimeoutState";
    for (release, slot) in [
        ("13.01", None),
        ("13.02", Some(73)),
        ("13.04", Some(74)),
        ("13.05", Some(74)),
        ("13.06", None),
        ("13.11", None),
        ("china-13.11", None),
    ] {
        let branch = format!("++Ares-Core+release-{release}");
        let decoder = Decoder::for_branch(&branch).unwrap();
        for handle in [73, 74] {
            let mut cache = NetGuidCache::new();
            declare(&mut cache, 1, GROUP, handle, &[(NAME, CRC)]);
            let mut row = field(GROUP, handle, NAME, CRC, &[2]);
            row.bit_count = 3;
            row.object_net_guid = None;
            for scope in [Scope::Main, Scope::Checkpoint] {
                let code = decoder.decode(PacketSchema(&cache), &row, scope).unwrap();
                if Some(handle) == slot {
                    assert!(matches!(code, Ok(Update::Direct(Code { value: 2, .. }))));
                } else {
                    assert_eq!(code, Err(Error::Scope), "{release} {handle} {scope:?}");
                }
            }
        }
    }
}

#[test]
fn inherited_function_needs_both_its_declarations_and_a_clean_narrow_byte() {
    const BODY: &str = "/Game/GameModes/Bomb/TimedBomb.TimedBomb_C_ClassNetCache";
    const PARAMS: &str = "/Game/GameModes/Bomb/PlantedBomb.PlantedBomb_C:MulticastBeep";
    const CRC: u32 = 1266963872;
    for mutation in 0..=7 {
        let mut cache = NetGuidCache::new();
        declare(
            &mut cache,
            1,
            BODY,
            1,
            &[("MulticastBeep", 3522596993 + u32::from(mutation == 1))],
        );
        declare(
            &mut cache,
            2,
            PARAMS,
            u32::from(mutation == 2),
            &[("BombTickState", CRC)],
        );
        let mut row = field(
            BODY,
            1,
            "MulticastBeep.BombTickState",
            CRC,
            &[if mutation == 3 { 9 } else { 1 }],
        );
        row.bit_count = if mutation == 4 { 4 } else { 3 };
        if mutation == 5 {
            row.raw_bits = None;
        }
        if mutation == 6 {
            row.field_name = Some("Another.BombTickState".into());
        }
        let scope = if mutation == 7 {
            Scope::Checkpoint
        } else {
            Scope::Main
        };
        let result = decoder().decode(PacketSchema(&cache), &row, scope).unwrap();
        if mutation == 0 {
            let value = result.unwrap();
            let code = value.codes().next().unwrap();
            assert_eq!(code.value, 1);
            assert!(code.observed());
        } else {
            let expected = match mutation {
                1 | 2 | 7 => Error::Scope,
                6 => Error::Declaration,
                _ => Error::Value,
            };
            assert_eq!(result, Err(expected), "mutation {mutation}");
        }
    }
}

fn array(index: u32, handle: u32, value: &BitWriter) -> BitWriter {
    let mut w = BitWriter::new();
    w.int_packed(index + 1)
        .int_packed(index + 1)
        .int_packed(handle + 1)
        .int_packed(value.bit_len())
        .extend_bits(value)
        .int_packed(0)
        .int_packed(0);
    w
}

fn child(parent: &str, slot: u32, name: &str, crc: u32, bits: &BitWriter) -> FieldRecord {
    let (raw, bit_count) = bits.finish();
    FieldRecord {
        bit_count,
        ..field(parent, slot, name, crc, &raw)
    }
}

#[test]
fn combat_report_keeps_all_five_indices_and_rejects_bad_parent_edges() {
    const GROUP: &str = crate::groups::BOMB_COMBAT_REPORT;
    for mutation in 0..=4 {
        let mut cache = NetGuidCache::new();
        let mut group = vrf_schema::NetFieldExportGroup::new(GROUP.into(), 1, 50);
        for (h, name, crc) in [
            (2, "Rounds", 3363157907),
            (4, "Reports", 385022507),
            (10, "Interactions", 1722537436),
            (26, "DealtIteractions", 2666639944),
            (45, "RegionalDamageInteractions", 1079137736),
            (46, "Region", 2237993796),
        ] {
            assert!(
                group.set_field(vrf_schema::NetFieldExport {
                    handle: h,
                    name: if mutation == 1 && h == 26 {
                        "DealtInteractions"
                    } else {
                        name
                    }
                    .into(),
                    compatible_checksum: crc + u32::from(mutation == 2 && h == 10),
                })
            );
        }
        cache.add_export_group(group).unwrap();
        let mut bits = BitWriter::new();
        bits.bits(5, if mutation == 3 { 7 } else { 8 });
        for (index, h) in [(4, 46), (3, 45), (2, 26), (1, 10), (0, 4)] {
            bits = array(index, h, &bits);
        }
        if mutation == 4 {
            bits.bit(false);
        }
        let row = child(GROUP, 2, "Rounds", 3363157907, &bits);
        let result = decoder()
            .decode(PacketSchema(&cache), &row, Scope::Main)
            .unwrap();
        if mutation != 0 {
            let expected = match mutation {
                1 | 2 => Error::Declaration,
                3 => Error::Value,
                _ => Error::Framing,
            };
            assert_eq!(result, Err(expected), "mutation {mutation}");
            continue;
        }
        let Update::Array(items) = result.unwrap() else {
            panic!()
        };
        let [member] = &items[..] else { panic!() };
        assert_eq!((member.handle, member.code.value), (46, 5));
        assert!(member.path().iter().map(|p| (p.array_handle, p.index)).eq([
            (2, 0),
            (4, 1),
            (10, 2),
            (26, 3),
            (45, 4)
        ]));
        let older = Decoder::for_branch("++Ares-Core+release-13.09").unwrap();
        assert_eq!(
            older.decode(PacketSchema(&cache), &row, Scope::Main),
            Some(Err(Error::Declaration))
        );
    }
}

#[test]
fn sparse_rewards_keep_zero_and_unseen_codes_without_synthesizing_missing_slots() {
    use crate::groups::OWNER_EXCLUSIVE_PLAYER_INFO as GROUP;
    let mut cache = NetGuidCache::new();
    declare(
        &mut cache,
        1,
        GROUP,
        18,
        super::super::declarations::REWARDS,
    );
    let read = |bits: &BitWriter, scope| {
        let row = child(GROUP, 18, "TrackedRewards", 976048801, bits);
        decoder().decode(PacketSchema(&cache), &row, scope).unwrap()
    };
    let mut bits = BitWriter::new();
    bits.int_packed(5)
        .int_packed(3)
        .int_packed(32)
        .int_packed(2)
        .bits(0, 2)
        .int_packed(33)
        .int_packed(3)
        .bits(7, 3)
        .int_packed(0)
        .int_packed(0);
    let Update::Array(values) = read(&bits, Scope::Main).unwrap() else {
        panic!()
    };
    assert_eq!(values.len(), 2);
    for (i, v) in values.iter().enumerate() {
        assert_eq!(
            v.path(),
            &[Element {
                array_handle: 18,
                index: 2
            }]
        );
        assert_eq!(v.handle, 31 + i as u32);
        assert_eq!(v.code.value, [0, 7][i]);
        assert_eq!(v.code.observed(), i == 0);
    }
    let empty = Ok(Update::Array(Vec::new()));
    let mut clear = BitWriter::new();
    clear.int_packed(0).int_packed(0);
    assert_eq!(read(&clear, Scope::Checkpoint), empty);
    let mut no_edits = BitWriter::new();
    no_edits.int_packed(5).int_packed(0);
    assert_eq!(read(&no_edits, Scope::Main), Err(Error::Framing));
    no_edits.int_packed(0);
    assert_eq!(read(&no_edits, Scope::Main), empty);
    assert_eq!(read(&no_edits, Scope::Checkpoint), Err(Error::Framing));
    let mut large = BitWriter::new();
    large.int_packed(vrf_decode::MAX_ELEMENTS + 1).int_packed(0);
    assert_eq!(read(&large, Scope::Main), Err(Error::Limit));
    for (next, index) in [(33, 0), (34, 0), (0, 1), (0, 3)] {
        let mut bad = BitWriter::new();
        bad.int_packed(2)
            .int_packed(1)
            .int_packed(33)
            .int_packed(3)
            .bits(1, 3)
            .int_packed(next);
        if next > 0 {
            bad.int_packed(3).bits(1, 3).int_packed(0);
        }
        if index > 0 {
            bad.int_packed(index).int_packed(0);
        }
        bad.int_packed(0);
        let expected = if next == 34 {
            Error::Declaration
        } else {
            Error::Framing
        };
        assert_eq!(read(&bad, Scope::Main), Err(expected));
    }
}

#[test]
fn packet_offsets_and_valid_updates_survive_row_and_late_array_errors() {
    use crate::groups::OWNER_EXCLUSIVE_PLAYER_INFO as REWARDS;
    const TEAM: &str = "/Script/ShooterGame.BombTeamComponent";
    let mut cache = NetGuidCache::new();
    declare(&mut cache, 1, TEAM, 2, &[("241", 965928656)]);
    declare(
        &mut cache,
        2,
        REWARDS,
        18,
        super::super::declarations::REWARDS,
    );
    let team = field(TEAM, 2, "241", 965928656, &[1]);
    let mut disputed = team.clone();
    disputed.value = FieldValue::I64(0);
    let rewards = |width| {
        let mut bits = BitWriter::new();
        bits.int_packed(1)
            .int_packed(1)
            .int_packed(32)
            .int_packed(2)
            .bits(0, 2)
            .int_packed(33)
            .int_packed(width)
            .bits(3, width)
            .int_packed(0)
            .int_packed(0);
        child(REWARDS, 18, "TrackedRewards", 976048801, &bits)
    };
    let rows = [
        team,
        field("Other", 1, "Unrelated", 1, &[0]),
        disputed,
        rewards(2),
        rewards(3),
    ];
    let packet = ReplayRecords {
        fields: &rows,
        schema: PacketSchema(&cache),
        ..crate::gameplay::tests::batch(&[], &[])
    };
    let mut iter = decoder().observations(packet, Scope::Main);
    assert!(matches!(
        iter.next(),
        Some((0, Ok(Update::Direct(Code { value: 1, .. }))))
    ));
    assert_eq!(iter.next(), Some((2, Err(Error::Value))));
    assert_eq!(iter.next(), Some((3, Err(Error::Value))));
    let Some((4, Ok(Update::Array(items)))) = iter.next() else {
        panic!()
    };
    assert!(
        items
            .iter()
            .map(|m| (m.handle, m.code.value))
            .eq([(31, 0), (32, 3)])
    );
    assert!(iter.next().is_none());
}

#[test]
fn prototype_voice_receiver_and_early_priority_checksum_are_independent_checks() {
    const OWNER: &str = "/Game/Characters/_Prototypes/SherryPrototypes/Paprika/AudPaprikaVOComponent.AudPaprikaVOComponent_C_ClassNetCache";
    const PARAMS: &str =
        "/Game/Audio/VOComponent/BaseVOComponent.BaseVOComponent_C:TriggerVOLineToTeam";
    let mut cache = NetGuidCache::new();
    declare(
        &mut cache,
        1,
        OWNER,
        2,
        &[("TriggerVOLineToTeam", 2373596187)],
    );
    declare(&mut cache, 2, PARAMS, 1, &[("Priority", 2146801015)]);
    let mut row = field(OWNER, 2, "TriggerVOLineToTeam.Priority", 2146801015, &[3]);
    row.bit_count = 3;
    let old = Decoder::for_branch("++Ares-Core+release-12.07").unwrap();
    assert_eq!(
        old.decode(PacketSchema(&cache), &row, Scope::Main),
        Some(Err(Error::Scope))
    );
    let update = decoder()
        .decode(PacketSchema(&cache), &row, Scope::Main)
        .unwrap()
        .unwrap();
    assert_eq!(update.codes().next().unwrap().value, 3);
}

#[test]
fn coverage_separates_unknown_checksums_from_refusals_and_unrelated_slots() {
    use crate::groups::{BOMB_GAME_STATE, OWNER_EXCLUSIVE_PLAYER_INFO as REWARDS};
    const TEAM: &str = "/Script/ShooterGame.BombTeamComponent";
    const BODY: &str = "/Game/GameModes/Bomb/TimedBomb.TimedBomb_C_ClassNetCache";
    const PARAM: &str = "/Game/GameModes/Bomb/PlantedBomb.PlantedBomb_C:MulticastBeep";
    let mut cache = NetGuidCache::new();
    declare(&mut cache, 1, TEAM, 2, &[("241", 965928656), ("241", 5)]);
    declare(&mut cache, 2, REWARDS, 18, &[("TrackedRewards", 7)]);
    declare(&mut cache, 3, BODY, 1, &[("MulticastBeep", 3522596993)]);
    declare(&mut cache, 4, PARAM, 0, &[("BombTickState", 10)]);
    declare(
        &mut cache,
        5,
        BOMB_GAME_STATE,
        74,
        &[("MatchTimeoutState", 1)],
    );
    let team = field(TEAM, 2, "241", 965928656, &[1]);
    let missing = FieldRecord {
        compatible_checksum: None,
        ..team.clone()
    };
    let rows = [
        team.clone(),
        missing,
        field(TEAM, 2, "241", 1, &[1]),
        field(TEAM, 3, "241", 5, &[1]),
        field(REWARDS, 18, "TrackedRewards", 7, &[0, 0]),
        field(BODY, 1, "MulticastBeep.BombTickState", 10, &[1]),
        FieldRecord {
            bit_count: 7,
            ..team
        },
        field(BOMB_GAME_STATE, 74, "MatchTimeoutState", 1, &[1]),
    ];
    let packet = ReplayRecords {
        fields: &rows,
        schema: PacketSchema(&cache),
        ..crate::gameplay::tests::batch(&[], &[])
    };
    let recognized = decoder().observations(packet, Scope::Main);
    assert!(recognized.map(|(i, _)| i).eq([0, 6]));
    let misses = decoder()
        .candidates(packet, Scope::Main)
        .filter_map(|(i, result)| (result == Err(Error::Unmatched)).then_some(i));
    assert!(misses.eq([1, 2, 4, 5]));
    for (scope, unmatched) in [(Scope::Main, 4), (Scope::Checkpoint, 3)] {
        assert_eq!(
            decoder().coverage(packet, scope),
            Coverage {
                accepted: 1,
                refused: 1,
                unmatched
            }
        );
    }
    assert_eq!(rows[1].compatible_checksum, None);
}

#[test]
fn valid_enum_does_not_validate_an_opaque_sibling() {
    use crate::groups::OWNER_EXCLUSIVE_PLAYER_INFO as GROUP;
    let mut cache = NetGuidCache::new();
    declare(
        &mut cache,
        1,
        GROUP,
        18,
        super::super::declarations::REWARDS,
    );
    let mut bits = BitWriter::new();
    bits.int_packed(1)
        .int_packed(1)
        .int_packed(31)
        .int_packed(1)
        .bit(true) // Too short for a reward count.
        .int_packed(32)
        .int_packed(2)
        .bits(1, 2)
        .int_packed(0)
        .int_packed(0);
    let row = child(GROUP, 18, "TrackedRewards", 976048801, &bits);
    let update = decoder()
        .decode(PacketSchema(&cache), &row, Scope::Main)
        .unwrap()
        .unwrap();
    assert!(update.codes().map(|c| c.value).eq([1]));
    let mut capture = crate::wire::Capture::new(BUILD, crate::wire::Routes::ALL);
    capture.block(&cache, std::slice::from_ref(&row));
    assert_eq!(capture.rows.len(), 1);
    assert_eq!(
        capture.rows[0].value,
        Err(crate::wire::Error::Array(
            vrf_decode::replicated::Error::Layout
        ))
    );
    assert_eq!(row.raw_bits.as_deref(), Some(bits.finish().0.as_slice()));
}
