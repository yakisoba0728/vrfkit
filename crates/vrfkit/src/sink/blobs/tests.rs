use super::rules::{LEAF_RULES, Leaf, LeafDecision, NESTED_RULES, leaf_rule};
use super::single_object::single_object_array_spec;
use super::*;
use crate::sink::measured_routes::MeasuredArrayRoutes;
use crate::sink::test_fixtures::Rig;
use crate::sink::{ArrayRoutePlan, ExportStats, RecordBuffers};
use std::sync::Arc;
use vrf_bitio::BitReader;
use vrf_decode::{ArrayDecodeStats, FieldType};
use vrf_export::FieldRecord;
use vrf_net::field::FieldSink;
use vrf_testkit::{BitWrite, pack, unpack};

const OWNER: &str = "/Script/ShooterGame.OwnerExclusivePlayerInfo";
const OWNER_PARENT: &str = "AllPlayersObfuscatedPlayerInformation";
const OWNER_CHECKSUM: u32 = 1_349_268_968;
const REWARDS_PARENT: &str = "TrackedRewards";
const REWARDS_CHECKSUM: u32 = 976_048_801;
const SELECTED_GROUP: &str = "/Script/ShooterGame.PersonalizationComponent";
const SELECTED_PARENT: &str = "SelectedV2";
const SELECTED_CHECKSUM: u32 = 4_218_721_055;
const KILL_GROUP: &str = "/Script/ShooterGame.PlayerMatchStatsComponent";
const KILL_PARENT: &str = "KillData";
const KILL_CHECKSUM: u32 = 1_493_759_848;
const MEASURED_BUILD: &str = "++Ares-Core+release-13.05";
const FOCUS_BUILD: &str = "++Ares-Core+release-12.05";
const FOCUS_GROUP: &str = "/Game/Characters/Clay/Clay_PC.Clay_PC_C";
const FOCUS_PARENT: (&str, &str, u32) = (FOCUS_GROUP, "FocusProjectiles", 957_945_936);
const FOCUS_MEMBER: (u32, &str, u32) = (46, "FocusProjectiles", 831_657_485);
const VISIBLE: ((&str, &str, u32), (u32, &str, u32)) = (
    (
        "/Script/ShooterGame.ShooterCharacterVisionComponent",
        "VisibleCharacterOverrides",
        2_906_939_783,
    ),
    (3, "VisibleCharacterOverrides", 3_002_942_450),
);
const AUTH_USING: ((&str, &str, u32), (u32, &str, u32)) = (
    (
        "/Script/ShooterGame.UsableComponent",
        "AuthUsingCharacters",
        2_354_322_982,
    ),
    (6, "User", 467_255_569),
);
const SPAWNED: ((&str, &str, u32), (u32, &str, u32)) = (
    (
        "/Script/ShooterGame.AresAbilitySystemComponent",
        "SpawnedAttributes",
        3_532_347_751,
    ),
    (55, "SpawnedAttributes", 3_229_084_341),
);
const EFFECTS_GROUP: &str = "/Script/ShooterGame.EffectManagerComponent";
const IGNORE_GROUP: &str = "/Script/ShooterGame.FiniteSpeedMovementComponent";
const BLINDS: (&str, &str, u32) = (
    "/Script/ShooterGame.BlindManagerComponent",
    "ActiveBlinds",
    3_853_965_310,
);
/// The nine measured ActiveBlinds member declarations.
const BLIND_MEMBERS: [(u32, &str, u32); 9] = [
    (3, "BlindId", 2_836_858_544),
    (4, "EffectID", 3_321_413_110),
    (5, "SourceID", 4_130_766_059),
    (6, "bLocalEffect", 2_802_682_995),
    (7, "bTransient", 815_378_154),
    (8, "InitialDuration", 1_370_668_337),
    (9, "StartNetMovementTime", 2_358_118_895),
    (10, "BlindConfig", 4_121_438_116),
    (11, "CausingActor", 2_370_661_694),
];

fn blind_declarations(source_first: bool) -> [(u32, &'static str, u32); 9] {
    let mut members = BLIND_MEMBERS;
    if source_first {
        members[1].0 = 5;
        members[2].0 = 4;
        members.swap(1, 2);
    }
    members
}

/// A row's four typed columns.
fn values(row: &FieldRecord) -> (Option<i64>, Option<f64>, Option<bool>, Option<&str>) {
    (
        row.value_i64(),
        row.value_f64(),
        row.value_bool(),
        row.value_str(),
    )
}

/// `leaf_rule` for a top-level leaf whose width no rule checks.
fn typed(
    route: MeasuredArrayRoute,
    handle: u32,
    name: &str,
    checksum: u32,
    resolved: Option<FieldType>,
) -> Option<Leaf> {
    leaf_rule(
        LEAF_RULES,
        route,
        handle,
        0,
        Some(name),
        Some(checksum),
        resolved,
    )
    .record(&mut 0)
}

fn one_leaf(handle: u32, payload: &[bool]) -> Vec<bool> {
    let mut bits = Vec::new();
    for value in [1, 1, handle + 1, payload.len() as u32] {
        bits.int_packed(value);
    }
    bits.extend_from_slice(payload);
    bits.int_packed(0);
    bits.int_packed(0);
    bits
}

fn one_element(fields: &[(u32, Vec<bool>)]) -> Vec<bool> {
    let mut bits = Vec::new();
    bits.int_packed(1);
    bits.int_packed(1);
    for (handle, payload) in fields {
        bits.int_packed(handle + 1);
        bits.int_packed(payload.len() as u32);
        bits.extend_from_slice(payload);
    }
    bits.int_packed(0);
    bits.int_packed(0);
    bits
}

/// One ActiveBlinds element with every member at its measured width.
fn blind_element(effect_id: i64) -> Vec<bool> {
    let mut source_id = vec![false];
    source_id.extend(unpack(&(29i32).to_le_bytes()));
    source_id.extend(unpack(b"DedicatedServerWorldSourceID\0"));
    source_id.extend(unpack(&0i32.to_le_bytes()));
    assert_eq!(source_id.len(), 297);
    let mut blind_config = Vec::new();
    blind_config.int_packed(256);
    let mut causing_actor = Vec::new();
    causing_actor.int_packed(257);
    one_element(&[
        (3, unpack(&7u32.to_le_bytes())),
        (4, unpack(&effect_id.to_le_bytes())),
        (5, source_id),
        (6, vec![true]),
        (7, vec![false]),
        (8, unpack(&1.5f32.to_le_bytes())),
        (9, unpack(&10.0f32.to_le_bytes())),
        (10, blind_config),
        (11, causing_actor),
    ])
}

fn kill_weapon_theme_payload(value: &str, utf16: bool) -> Vec<bool> {
    let mut bits = vec![true];
    let (length, body) = if value.is_empty() && !utf16 {
        (0, Vec::new())
    } else if utf16 {
        let units: Vec<u16> = value.encode_utf16().chain([0]).collect();
        let body = units.iter().flat_map(|v| v.to_le_bytes()).collect();
        (-(units.len() as i32), body)
    } else {
        let mut body = value.as_bytes().to_vec();
        body.push(0);
        (body.len() as i32, body)
    };
    bits.extend(unpack(&length.to_le_bytes()));
    bits.extend(unpack(&body));
    bits
}

fn export_array(
    identity: (&str, &str, u32),
    leaves: &[(u32, &str, u32)],
    bits: &[bool],
    branch: Option<&str>,
) -> (RecordBuffers, ExportStats) {
    let parent_handle = match identity.1 {
        "FocusProjectiles" => 45,
        "Actors" => 1,
        "AuthPlayspaces" | "VisibleCharacterOverrides" | "ActiveBlinds" => 2,
        "AttachChildren" => 4,
        "AttachmentDataAssets" => 19,
        _ => 0,
    };
    export_array_at(parent_handle, identity, leaves, bits, branch)
}

fn array_rig(parent_handle: u32, identity: (&str, &str, u32), leaves: &[(u32, &str, u32)]) -> Rig {
    let (group, parent, checksum) = identity;
    let mut rig = Rig::default();
    rig.declare_group(
        7,
        group,
        128,
        std::iter::once((parent_handle, parent, checksum)).chain(leaves.iter().copied()),
    );
    rig
}

fn export_array_at(
    parent_handle: u32,
    identity: (&str, &str, u32),
    leaves: &[(u32, &str, u32)],
    bits: &[bool],
    branch: Option<&str>,
) -> (RecordBuffers, ExportStats) {
    let mut rig = array_rig(parent_handle, identity, leaves);
    let mut sink = rig.sink();
    sink.set_current_group_path(Arc::from(identity.0));
    if let Some(branch) = branch {
        sink.enable_measured_array_routes(branch);
    }
    let raw = pack(bits);
    sink.on_field(
        parent_handle,
        bits.len() as u32,
        BitReader::with_bit_len(&raw, bits.len() as u64).unwrap(),
    );
    (rig.records, rig.stats)
}

#[test]
fn struct_blob_children_require_the_declaring_class() {
    let bomb = "/Game/GameModes/Bomb/BombGameState.BombGameState_C";
    let swift = "/Game/GameModes/_Development/Swiftplay_EndOfRoundCredits/\
                 Swiftplay_EoRCredits_GameState.Swiftplay_EoRCredits_GameState_C";
    let outcome = [false, true, false];
    let int = unpack(&4i32.to_le_bytes());
    for (class, parent, member, payload) in [
        (bomb, "RoundResults", "RoundResult", outcome.as_slice()),
        (swift, "RoundResults", "RoundResult", &outcome),
        (bomb, "TeamEconomy", "LoadoutValue", &int),
        (OWNER, "RoundInfos", "RoundNumber", &int),
    ] {
        let bits = one_leaf(1, payload);
        let raw = pack(&bits);
        for suffix in ["", "_ClassNetCache", ":SomeFunction"] {
            let group = format!("{class}{suffix}");
            let (records, stats) =
                export_array((&group, parent, 0), &[(1, member, 0)], &bits, None);
            let last = records.fields.last().unwrap();
            assert_eq!(last.field_name.as_deref(), Some(parent));
            assert_eq!(last.raw_bits.as_deref(), Some(raw.as_slice()));
            assert_eq!(last.bit_count as usize, bits.len());
            assert_eq!(stats.struct_blobs_failed, 0);
            assert_eq!(
                records.fields.len() > 1,
                suffix.is_empty(),
                "{group}.{parent}"
            );
            assert_eq!(stats.struct_blobs_decoded, u64::from(suffix.is_empty()));
        }
    }
}

#[test]
fn focus_projectiles_emits_exact_guids_in_wire_order_before_the_raw_parent() {
    let mut bits = Vec::new();
    bits.int_packed(3);
    let mut expected = Vec::new();
    for (index, guid) in [(2, 700), (0, 40_000)] {
        let mut payload = Vec::new();
        payload.int_packed(guid);
        bits.int_packed(index + 1);
        bits.int_packed(47);
        bits.int_packed(payload.len() as u32);
        bits.extend(&payload);
        bits.int_packed(0);
        expected.push((index, guid, payload));
    }
    bits.int_packed(0);
    let (records, stats) = export_array(FOCUS_PARENT, &[FOCUS_MEMBER], &bits, Some(FOCUS_BUILD));
    assert_eq!(records.fields.len(), 3);
    for (child, (index, guid, payload)) in records.fields.iter().zip(expected) {
        assert_eq!(child.handle, 46);
        assert_eq!(
            child.field_name.as_deref(),
            Some(format!("FocusProjectiles[{index}].FocusProjectiles").as_str())
        );
        assert_eq!(child.compatible_checksum, None);
        assert_eq!(child.bit_count, payload.len() as u32);
        assert_eq!(child.raw_bits.as_deref(), Some(pack(&payload).as_slice()));
        assert_eq!(values(child), (Some(i64::from(guid)), None, None, None));
    }
    let parent = &records.fields[2];
    assert_eq!(parent.field_name.as_deref(), Some("FocusProjectiles"));
    assert_eq!(parent.handle, 45);
    assert_eq!(parent.compatible_checksum, Some(957_945_936));
    assert_eq!(parent.bit_count, bits.len() as u32);
    assert_eq!(parent.raw_bits.as_deref(), Some(pack(&bits).as_slice()));
    assert_eq!(values(parent), (None, None, None, None));
    assert_eq!(stats.fields_emitted, 3);
    assert_eq!(stats.array.elements_decoded, 2);
    assert_eq!(stats.array.fields_emitted, 2);
    assert!(stats.array.is_clean());
    assert_eq!(stats.array_leaf_decode_errors, 0);
    assert_eq!(stats.route_children_focus_projectiles, 2);
    assert_eq!(stats.focus_projectiles_empty_trailers, 0);
    assert_eq!(stats.focus_projectiles_declaration_refusals, 0);
}

#[test]
fn focus_projectiles_empty_deltas_preserve_and_count_only_the_zero_trailer() {
    for (raw, trailers) in [(&[0, 0][..], 0), (&[2, 0, 0][..], 1), (&[4, 0, 0][..], 1)] {
        let (records, stats) = export_array(
            FOCUS_PARENT,
            &[FOCUS_MEMBER],
            &unpack(raw),
            Some(FOCUS_BUILD),
        );
        assert_eq!(records.fields.len(), 1);
        assert_eq!(records.fields[0].raw_bits.as_deref(), Some(raw));
        assert!(stats.array.is_clean());
        assert_eq!(stats.route_children_focus_projectiles, 0);
        assert_eq!(stats.focus_projectiles_empty_trailers, trailers);
        assert_eq!(stats.active_blinds_empty_trailers, 0);
    }
    for byte in 1..=255 {
        let raw = [2, 0, byte];
        let (records, stats) = export_array(
            FOCUS_PARENT,
            &[FOCUS_MEMBER],
            &unpack(&raw),
            Some(FOCUS_BUILD),
        );
        assert_eq!(records.fields.len(), 1, "trailer {byte}");
        assert_eq!(records.fields[0].raw_bits.as_deref(), Some(raw.as_slice()));
        assert_eq!(stats.array.errors, 1, "trailer {byte}");
        assert_eq!(stats.focus_projectiles_empty_trailers, 0, "trailer {byte}");
    }
}

/// The route is chosen by the parent's group, name and checksum on the
/// admitted build; the handle and member checks come after, so only those
/// cases are refusals. The others never reach the route. Both measured
/// layouts (45/46 and 47/48) and any inherited group are admitted.
#[test]
fn focus_projectiles_requires_both_exact_declarations_and_the_observed_build() {
    let raw = [2, 2, 94, 16, 14, 0, 0];
    let old_raw = [2, 2, 98, 16, 14, 0, 0];
    let wrong_name = [(46, "Other", 831_657_485)];
    let wrong_checksum = [(46, "FocusProjectiles", 831_657_484)];
    let wrong_handle = [(47, "FocusProjectiles", 831_657_485)];
    let right = [FOCUS_MEMBER];
    let old_right = [(48, "FocusProjectiles", 831_657_485)];
    for (parent_handle, identity, members, branch, children, refused) in [
        (44, FOCUS_PARENT, &right[..], Some(FOCUS_BUILD), 0, 1),
        (
            45,
            (FOCUS_GROUP, "FocusProjectiles", 957_945_937),
            &right,
            Some(FOCUS_BUILD),
            0,
            0,
        ),
        (
            45,
            ("/Other/Clay_PC.Clay_PC_C", "FocusProjectiles", 957_945_936),
            &right,
            Some(FOCUS_BUILD),
            1,
            0,
        ),
        (45, FOCUS_PARENT, &wrong_name, Some(FOCUS_BUILD), 0, 1),
        (45, FOCUS_PARENT, &wrong_checksum, Some(FOCUS_BUILD), 0, 1),
        (45, FOCUS_PARENT, &wrong_handle, Some(FOCUS_BUILD), 0, 1),
        (45, FOCUS_PARENT, &[], Some(FOCUS_BUILD), 0, 1),
        (
            45,
            FOCUS_PARENT,
            &right,
            Some("++Ares-Core+release-12.04"),
            1,
            0,
        ),
        (
            45,
            FOCUS_PARENT,
            &right,
            Some("++Ares-Core+release-13.09"),
            1,
            0,
        ),
        (
            45,
            FOCUS_PARENT,
            &right,
            Some("++Ares-Core+release-12.07"),
            1,
            0,
        ),
        (
            45,
            FOCUS_PARENT,
            &right,
            Some("++Ares-Core+release-12.10"),
            0,
            0,
        ),
        (45, FOCUS_PARENT, &right, None, 0, 0),
        // 11.06-12.03 declare the array at handles 47 and 48; every PC
        // group carries it, not only Clay.
        (
            47,
            (
                "/Game/Characters/Wraith/Wraith_PC.Wraith_PC_C",
                "FocusProjectiles",
                957_945_936,
            ),
            &old_right,
            Some("++Ares-Core+release-12.03"),
            1,
            0,
        ),
        // The old layout is refused when its member checksum differs.
        (
            47,
            (
                "/Game/Characters/Wraith/Wraith_PC.Wraith_PC_C",
                "FocusProjectiles",
                957_945_936,
            ),
            &[(48, "FocusProjectiles", 831_657_484)],
            Some("++Ares-Core+release-12.03"),
            0,
            1,
        ),
        // 12.04+ other character PC groups inherit the same array.
        (
            45,
            (
                "/Game/Characters/Wraith/Wraith_PC.Wraith_PC_C",
                "FocusProjectiles",
                957_945_936,
            ),
            &right,
            Some(FOCUS_BUILD),
            1,
            0,
        ),
    ] {
        let case = format!("{parent_handle} {identity:?} {members:?} {branch:?}");
        let raw = if parent_handle == 47 { old_raw } else { raw };
        let bits = unpack(&raw);
        let (records, stats) = export_array_at(parent_handle, identity, members, &bits, branch);
        assert_eq!(records.fields.len(), children + 1, "{case}");
        let parent = records.fields.last().unwrap();
        assert_eq!(parent.raw_bits.as_deref(), Some(raw.as_slice()), "{case}");
        assert_eq!(
            stats.route_children_focus_projectiles, children as u64,
            "{case}"
        );
        assert_eq!(stats.focus_projectiles_empty_trailers, 0, "{case}");
        assert_eq!(
            stats.focus_projectiles_declaration_refusals, refused,
            "{case}"
        );
        assert!(stats.array.is_clean(), "{case}");
    }
}

/// Append a redundant high group to each packed item in turn. The GUID
/// is itself a field window, so that case also needs a longer width.
fn overlong_array(index: usize, handle: u8) -> Vec<u8> {
    let mut raw = vec![2, 2, (handle + 1) << 1, 16, 4, 0, 0];
    if index == 4 {
        raw[3] = 32;
    }
    raw[index] |= 1;
    raw.insert(index + 1, 0);
    raw
}

#[test]
fn single_reference_arrays_reject_overlong_controls_and_values() {
    for i in 0..7 {
        let raw = overlong_array(i, 46);
        let (records, stats) = export_array(
            FOCUS_PARENT,
            &[FOCUS_MEMBER],
            &unpack(&raw),
            Some(FOCUS_BUILD),
        );
        assert_eq!(records.fields.len(), 1, "column {i}");
        assert_eq!(records.fields[0].raw_bits.as_deref(), Some(raw.as_slice()));
        assert_eq!(stats.array.errors, 1);
        assert_eq!(stats.route_children_focus_projectiles, 0);
        assert_eq!(stats.focus_projectiles_empty_trailers, 0);
    }
}

#[test]
fn exact_member_arrays_reject_overlong_controls_before_the_walk() {
    for i in [0, 1, 2, 3, 5, 6] {
        let raw = overlong_array(i, 11);
        let (records, stats) =
            export_array(BLINDS, &BLIND_MEMBERS, &unpack(&raw), Some(MEASURED_BUILD));
        assert_eq!(records.fields.len(), 1, "column {i}");
        assert_eq!(records.fields[0].raw_bits.as_deref(), Some(raw.as_slice()));
        assert_eq!(stats.array.errors, 1);
        assert_eq!(stats.array.fields_emitted, 0);
        assert_eq!(stats.route_children_active_blinds, 0);
    }
}

#[test]
fn empty_delta_exceptions_never_count_overlong_controls_as_trailers() {
    for raw in [[3, 0, 0, 0], [2, 1, 0, 0], [2, 0, 1, 0]] {
        let (records, stats) = export_array(BLINDS, &[], &unpack(&raw), Some(MEASURED_BUILD));
        assert_eq!(stats.active_blinds_empty_trailers, 0, "{raw:?}");
        assert_eq!(stats.array.errors, 1);
        assert_eq!(records.fields.len(), 1);
        assert_eq!(records.fields[0].raw_bits.as_deref(), Some(raw.as_slice()));
    }
}

#[test]
fn overlong_array_reference_leaves_keep_only_the_raw_child() {
    for encoded in [1, 5] {
        let bits = one_leaf(11, &unpack(&[encoded, 0]));
        let (records, stats) = export_array(BLINDS, &BLIND_MEMBERS, &bits, Some(MEASURED_BUILD));
        assert_eq!(records.fields.len(), 2);
        let child = &records.fields[0];
        assert_eq!(child.value_i64(), None);
        assert_eq!(child.raw_bits.as_deref(), Some([encoded, 0].as_slice()));
        assert_eq!(stats.array_leaf_decode_errors, 1);
        assert!(stats.array.is_clean());
    }
}

#[test]
fn focus_projectiles_malformed_windows_never_emit_partial_children() {
    let good = [2, 2, 94, 16, 14, 0, 0];
    let duplicate_index = [4, 2, 94, 16, 14, 0, 2, 94, 16, 16, 0, 0];
    let cases: &[&[u8]] = &[
        &good[..6],
        &[2, 2, 92, 16, 14, 0, 0],
        &[2, 2, 94, 80, 14, 0, 0],
        &[2, 4, 94, 16, 14, 0, 0],
        &[2, 2, 94, 16, 14, 0, 0, 0],
        &[2, 2, 94, 16, 14, 2, 0],
        &[2, 2, 94, 80, 255, 255, 255, 255, 255, 0, 0],
        &[2, 2, 94, 80, 255, 255, 255, 255, 32, 0, 0],
        &[2, 2, 94, 0, 0, 0],
        &[2, 2, 94, 32, 14, 0, 0, 0],
        &[2, 2, 94, 16, 14, 94, 16, 16, 0, 0],
        &duplicate_index,
    ];
    for raw in cases {
        let (records, stats) = export_array(
            FOCUS_PARENT,
            &[FOCUS_MEMBER],
            &unpack(raw),
            Some(FOCUS_BUILD),
        );
        assert_eq!(records.fields.len(), 1, "{raw:?}");
        assert_eq!(records.fields[0].raw_bits.as_deref(), Some(*raw));
        assert_eq!(stats.array.errors, 1, "{raw:?}");
        assert_eq!(stats.route_children_focus_projectiles, 0);
        assert_eq!(stats.focus_projectiles_empty_trailers, 0);
    }
    // Every nonempty bit truncation of a populated window is rejected.
    // A zero-width parent retains the existing absent-raw contract.
    let bits = unpack(&good);
    for width in 0..bits.len() {
        let (records, stats) = export_array(
            FOCUS_PARENT,
            &[FOCUS_MEMBER],
            &bits[..width],
            Some(FOCUS_BUILD),
        );
        assert_eq!(records.fields.len(), 1, "width {width}");
        assert_eq!(records.fields[0].bit_count, width as u32);
        if width == 0 {
            assert_eq!(records.fields[0].raw_bits, None);
        } else {
            assert_eq!(
                records.fields[0].raw_bits.as_deref(),
                Some(pack(&bits[..width]).as_slice())
            );
        }
        assert_eq!(stats.array.errors, u64::from(width != 0), "width {width}");
    }
}

#[test]
fn actor_list_and_playspace_routes_emit_single_object_children() {
    let mut reference = Vec::new();
    reference.int_packed(5);
    const ACTOR_LIST: (&str, &str, u32) = (
        "/Script/ShooterGame.ActorListTransitionContext",
        "Actors",
        898_531_397,
    );
    const ACTOR_MEMBER: (u32, &str, u32) = (2, "Actors", 4_246_115_841);
    const PLAYSPACE: (&str, &str, u32) = (
        "/Script/ShooterGame.PlayspaceComponent",
        "AuthPlayspaces",
        3_019_321_445,
    );
    const PLAYSPACE_MEMBER: (u32, &str, u32) = (3, "AuthPlayspaces", 2_423_962_200);

    // ActorListTransitionContext.Actors: 13.05 layout 1/2, child at 2.
    let (records, stats) = export_array(
        ACTOR_LIST,
        &[ACTOR_MEMBER],
        &one_leaf(2, &reference),
        Some(MEASURED_BUILD),
    );
    assert_eq!(records.fields.len(), 2);
    assert_eq!(records.fields[0].handle, 2);
    assert_eq!(
        records.fields[0].field_name.as_deref(),
        Some("Actors[0].Actors")
    );
    assert_eq!(values(&records.fields[0]), (Some(5), None, None, None));
    assert_eq!(stats.route_children_actor_list_actors, 1);
    assert_eq!(stats.actor_list_actors_declaration_refusals, 0);
    assert_eq!(stats.route_children_playspace_auth_playspaces, 0);

    // 11.06 declares the same property at parent 0 and member 1.
    let old_member = (1, "Actors", 4_246_115_841);
    let old_bits = one_leaf(1, &reference);
    let (records, stats) = export_array_at(
        0,
        ACTOR_LIST,
        &[old_member],
        &old_bits,
        Some("++Ares-Core+release-11.06"),
    );
    assert_eq!(records.fields.len(), 2);
    assert_eq!(records.fields[0].handle, 1);
    assert_eq!(
        records.fields[0].field_name.as_deref(),
        Some("Actors[0].Actors")
    );
    assert_eq!(stats.route_children_actor_list_actors, 1);

    // PlayspaceComponent.AuthPlayspaces: parent 2, member 3.
    let (records, stats) = export_array(
        PLAYSPACE,
        &[PLAYSPACE_MEMBER],
        &one_leaf(3, &reference),
        Some(MEASURED_BUILD),
    );
    assert_eq!(records.fields.len(), 2);
    assert_eq!(records.fields[0].handle, 3);
    assert_eq!(
        records.fields[0].field_name.as_deref(),
        Some("AuthPlayspaces[0].AuthPlayspaces")
    );
    assert_eq!(values(&records.fields[0]), (Some(5), None, None, None));
    assert_eq!(stats.route_children_playspace_auth_playspaces, 1);
    assert_eq!(stats.playspace_auth_playspaces_declaration_refusals, 0);

    // Empty deltas spare and count exactly one final zero byte.
    let (records, stats) = export_array(
        ACTOR_LIST,
        &[ACTOR_MEMBER],
        &unpack(&[2, 0, 0]),
        Some(MEASURED_BUILD),
    );
    assert_eq!(records.fields.len(), 1);
    assert_eq!(stats.route_children_actor_list_actors, 0);
    assert_eq!(stats.actor_list_actors_empty_trailers, 1);
    assert!(stats.array.is_clean());

    // A mismatched member checksum refuses the route and keeps the raw parent.
    let bad_member = (2, "Actors", 4_246_115_840);
    let (records, stats) = export_array(
        ACTOR_LIST,
        &[bad_member],
        &one_leaf(2, &reference),
        Some(MEASURED_BUILD),
    );
    assert_eq!(records.fields.len(), 1);
    assert_eq!(stats.route_children_actor_list_actors, 0);
    assert_eq!(stats.actor_list_actors_declaration_refusals, 1);
    assert!(stats.array.is_clean());

    // Malformed windows emit no partial children and move the array error.
    for raw in [
        &[2, 2, 6, 8, 14, 0][..],    // missing root terminator
        &[2, 2, 5, 8, 14, 0, 0][..], // wrong encoded member handle
        &[2, 0, 1][..],              // nonzero empty-delta trailer
    ] {
        let (records, stats) = export_array(
            ACTOR_LIST,
            &[ACTOR_MEMBER],
            &unpack(raw),
            Some(MEASURED_BUILD),
        );
        assert_eq!(records.fields.len(), 1, "{raw:?}");
        assert_eq!(stats.route_children_actor_list_actors, 0, "{raw:?}");
        assert_eq!(stats.array.errors, 1, "{raw:?}");
        assert_eq!(stats.actor_list_actors_empty_trailers, 0, "{raw:?}");
    }
}

#[test]
fn attach_children_and_attachment_data_assets_routes_emit_single_object_children() {
    let mut reference = Vec::new();
    reference.int_packed(5);
    const ATTACH: (&str, &str, u32) = (
        "/Script/InputTooling.AimToolingPointsTargetComponent",
        "AttachChildren",
        810_359_350,
    );
    const ATTACH_MEMBER: (u32, &str, u32) = (5, "AttachChildren", 204_961_225);
    const ASSETS: (&str, &str, u32) = (
        "/Script/ShooterGame.EquippableComponent",
        "AttachmentDataAssets",
        1_096_870_928,
    );
    const ASSETS_MEMBER_20: (u32, &str, u32) = (20, "AttachmentDataAssets", 412_140_949);
    const ASSETS_MEMBER_19: (u32, &str, u32) = (19, "AttachmentDataAssets", 412_140_949);

    // AttachChildren: 13.05 layout 4/5, typed child at handle 5.
    let (records, stats) = export_array(
        ATTACH,
        &[ATTACH_MEMBER],
        &one_leaf(5, &reference),
        Some(MEASURED_BUILD),
    );
    assert_eq!(records.fields.len(), 2);
    assert_eq!(records.fields[0].handle, 5);
    assert_eq!(
        records.fields[0].field_name.as_deref(),
        Some("AttachChildren[0].AttachChildren")
    );
    assert_eq!(values(&records.fields[0]), (Some(5), None, None, None));
    assert_eq!(stats.route_children_attach_children, 1);
    assert_eq!(stats.attach_children_declaration_refusals, 0);
    assert_eq!(stats.route_children_attachment_data_assets, 0);

    // AttachmentDataAssets: both measured layouts, 19/20 and 18/19.
    let (records, stats) = export_array(
        ASSETS,
        &[ASSETS_MEMBER_20],
        &one_leaf(20, &reference),
        Some(MEASURED_BUILD),
    );
    assert_eq!(records.fields.len(), 2);
    assert_eq!(records.fields[0].handle, 20);
    assert_eq!(
        records.fields[0].field_name.as_deref(),
        Some("AttachmentDataAssets[0].AttachmentDataAssets")
    );
    assert_eq!(values(&records.fields[0]), (Some(5), None, None, None));
    assert_eq!(stats.route_children_attachment_data_assets, 1);
    assert_eq!(stats.attachment_data_assets_declaration_refusals, 0);
    let (records, stats) = export_array_at(
        18,
        ASSETS,
        &[ASSETS_MEMBER_19],
        &one_leaf(19, &reference),
        Some(MEASURED_BUILD),
    );
    assert_eq!(records.fields.len(), 2);
    assert_eq!(stats.route_children_attachment_data_assets, 1);
    assert_eq!(stats.attachment_data_assets_declaration_refusals, 0);

    // Empty deltas spare and count exactly one final zero byte.
    let (records, stats) = export_array(
        ATTACH,
        &[ATTACH_MEMBER],
        &unpack(&[2, 0, 0]),
        Some(MEASURED_BUILD),
    );
    assert_eq!(records.fields.len(), 1);
    assert_eq!(stats.attach_children_empty_trailers, 1);
    assert!(stats.array.is_clean());
    let (records, stats) = export_array(
        ASSETS,
        &[ASSETS_MEMBER_20],
        &unpack(&[2, 0, 0]),
        Some(MEASURED_BUILD),
    );
    assert_eq!(records.fields.len(), 1);
    assert_eq!(stats.attachment_data_assets_empty_trailers, 1);
    assert!(stats.array.is_clean());

    // A mismatched declaration refuses the route and keeps the raw parent.
    let (records, stats) = export_array(
        ATTACH,
        &[(5, "AttachChildren", 204_961_224)],
        &one_leaf(5, &reference),
        Some(MEASURED_BUILD),
    );
    assert_eq!(records.fields.len(), 1);
    assert_eq!(stats.route_children_attach_children, 0);
    assert_eq!(stats.attach_children_declaration_refusals, 1);
    assert!(stats.array.is_clean());
    let (records, stats) = export_array(
        ASSETS,
        &[(20, "WrongName", 412_140_949)],
        &one_leaf(20, &reference),
        Some(MEASURED_BUILD),
    );
    assert_eq!(records.fields.len(), 1);
    assert_eq!(stats.route_children_attachment_data_assets, 0);
    assert_eq!(stats.attachment_data_assets_declaration_refusals, 1);
    assert!(stats.array.is_clean());

    // Non-admitting branch: raw parent, no child, no refusal.
    for (identity, member) in [(ATTACH, ATTACH_MEMBER), (ASSETS, ASSETS_MEMBER_20)] {
        let (records, stats) = export_array(
            identity,
            &[member],
            &one_leaf(member.0, &reference),
            Some("++Ares-Core+release-12.10"),
        );
        assert_eq!(records.fields.len(), 1, "{identity:?}");
        assert_eq!(stats.route_children_attach_children, 0);
        assert_eq!(stats.route_children_attachment_data_assets, 0);
        assert_eq!(stats.attach_children_declaration_refusals, 0);
        assert_eq!(stats.attachment_data_assets_declaration_refusals, 0);
    }
}

#[test]
fn subject_unique_id_route_types_exact_identity_and_width() {
    let mut subject = Vec::new();
    subject.u8(248);
    subject.fstring("Riot");
    subject.fstring("12345678-1234-1234-1234-123456789abc");
    assert_eq!(subject.len(), 408);
    let want = r#"{"prefix":248,"type":"Riot","id":"12345678-1234-1234-1234-123456789abc"}"#;

    let (records, stats) = export_array(
        (OWNER, OWNER_PARENT, OWNER_CHECKSUM),
        &[(48, "SubjectUniqueId", 436_080_552)],
        &one_leaf(48, &subject),
        Some(MEASURED_BUILD),
    );
    assert_eq!(records.fields.len(), 2);
    assert_eq!(records.fields[0].handle, 48);
    assert_eq!(
        records.fields[0].field_name.as_deref(),
        Some("AllPlayersObfuscatedPlayerInformation[0].SubjectUniqueId")
    );
    assert_eq!(values(&records.fields[0]), (None, None, None, Some(want)));
    assert_eq!(stats.route_children_player_information, 1);
    assert_eq!(stats.array_leaf_decode_errors, 0);

    // Wrong checksum, name or width leaves the child untyped but raw.
    for (member, payload) in [
        ((48, "SubjectUniqueId", 436_080_551), one_leaf(48, &subject)),
        ((48, "Other", 436_080_552), one_leaf(48, &subject)),
        (
            (48, "SubjectUniqueId", 436_080_552),
            one_leaf(48, &subject[..407]),
        ),
    ] {
        let (records, stats) = export_array(
            (OWNER, OWNER_PARENT, OWNER_CHECKSUM),
            &[member],
            &payload,
            Some(MEASURED_BUILD),
        );
        assert_eq!(records.fields.len(), 2, "{member:?}");
        assert_eq!(
            values(&records.fields[0]),
            (None, None, None, None),
            "{member:?}"
        );
        assert_eq!(stats.route_children_player_information, 1, "{member:?}");
        assert_eq!(stats.array_leaf_decode_errors, 0, "{member:?}");
    }
}

#[test]
fn measured_array_emits_typed_child_before_exact_raw_parent() {
    let bits = one_leaf(49, &[true]);
    let (records, stats) = export_array(
        (OWNER, OWNER_PARENT, OWNER_CHECKSUM),
        &[(49, "bIsAfk", 0)],
        &bits,
        Some(MEASURED_BUILD),
    );
    assert_eq!(records.fields.len(), 2);
    let child = &records.fields[0];
    assert_eq!(
        child.field_name.as_deref(),
        Some("AllPlayersObfuscatedPlayerInformation[0].bIsAfk")
    );
    assert_eq!(child.value_bool(), Some(true));
    assert_eq!(child.raw_bits.as_deref(), Some([1u8].as_slice()));
    assert_eq!(child.bit_count, 1);
    assert_eq!(child.compatible_checksum, None);
    let parent = &records.fields[1];
    assert_eq!(parent.field_name.as_deref(), Some(OWNER_PARENT));
    assert_eq!(parent.raw_bits.as_deref(), Some(pack(&bits).as_slice()));
    assert_eq!(parent.bit_count, bits.len() as u32);
    assert_eq!(stats.array.fields_emitted, 1);
    assert_eq!(stats.fields_emitted, 2);
}

#[test]
fn tracked_rewards_types_only_the_four_verified_leaf_identities() {
    let fname_zero = vec![true, false, false, false, false, false, false, false, false];
    for (handle, name, checksum, payload, want_i64, want_str) in [
        (28, "RewardName", 1_337_472_711, fname_zero, None, Some("0")),
        (
            30,
            "InstancesOfReward",
            2_922_243_316,
            vec![false; 32],
            Some(0),
            None,
        ),
        (
            31,
            "RewardGrantStrategy",
            3_589_631_714,
            vec![false; 2],
            Some(0),
            None,
        ),
        (
            32,
            "Source",
            1_118_571_008,
            vec![true, true, false],
            Some(3),
            None,
        ),
    ] {
        let bits = one_leaf(handle, &payload);
        let (records, _) = export_array(
            (OWNER, REWARDS_PARENT, REWARDS_CHECKSUM),
            &[(handle, name, checksum)],
            &bits,
            Some(MEASURED_BUILD),
        );
        let child = &records.fields[0];
        assert_eq!(child.value_i64(), want_i64, "{name}");
        assert_eq!(child.value_str(), want_str, "{name}");
        assert_eq!(child.raw_bits.as_deref(), Some(pack(&payload).as_slice()));
    }
}

#[test]
fn tracked_rewards_refuses_wrong_child_identity_or_resolved_type() {
    let bits = one_leaf(30, &[false; 32]);
    for (name, checksum) in [("OtherName", 2_922_243_316), ("InstancesOfReward", 0)] {
        let (records, _) = export_array(
            (OWNER, REWARDS_PARENT, REWARDS_CHECKSUM),
            &[(30, name, checksum)],
            &bits,
            Some(MEASURED_BUILD),
        );
        assert_eq!(records.fields[0].value_i64(), None, "{name}/{checksum}");
    }
    assert_eq!(
        typed(
            MeasuredArrayRoute::TrackedRewards,
            30,
            "InstancesOfReward",
            2_922_243_316,
            Some(FieldType::Float),
        ),
        None
    );
}

#[test]
fn tracked_rewards_localized_text_requires_its_raw_declaration() {
    let rewards = MeasuredArrayRoute::TrackedRewards;
    assert_eq!(
        typed(
            rewards,
            29,
            "LocalizedRewardName",
            483_770_233,
            Some(FieldType::Raw)
        ),
        Some(Leaf::Field(FieldType::FTextTree))
    );
    for (handle, name, checksum, resolved) in [
        (29, "Other", 483_770_233, FieldType::Raw),
        (29, "LocalizedRewardName", 0, FieldType::Raw),
        (29, "LocalizedRewardName", 483_770_233, FieldType::Skip),
        (29, "LocalizedRewardName", 483_770_233, FieldType::FText),
        (28, "LocalizedRewardName", 483_770_233, FieldType::Raw),
    ] {
        assert_eq!(typed(rewards, handle, name, checksum, Some(resolved)), None);
    }
}

#[test]
fn tracked_rewards_bad_typed_width_keeps_raw_leaf_and_counts_error() {
    let bits = one_leaf(30, &[false; 8]);
    let (records, stats) = export_array(
        (OWNER, REWARDS_PARENT, REWARDS_CHECKSUM),
        &[(30, "InstancesOfReward", 2_922_243_316)],
        &bits,
        Some(MEASURED_BUILD),
    );
    assert_eq!(records.fields.len(), 2);
    assert_eq!(records.fields[0].raw_bits.as_deref(), Some([0].as_slice()));
    assert_eq!(records.fields[0].value_i64(), None);
    assert_eq!(stats.array_leaf_decode_errors, 1);
}

#[test]
fn stats_only_children_preserve_counts_without_interning_their_paths() {
    let run = |retain| {
        let mut rig = array_rig(
            0,
            (OWNER, REWARDS_PARENT, REWARDS_CHECKSUM),
            &[(30, "InstancesOfReward", 2_922_243_316)],
        );
        let mut sink = rig.sink();
        sink.set_retain_rows(retain);
        sink.set_current_group_path(Arc::from(OWNER));
        sink.enable_measured_array_routes(MEASURED_BUILD);
        for width in [32, 8] {
            let bits = one_leaf(30, &vec![false; width]);
            let raw = pack(&bits);
            let reader = BitReader::with_bit_len(&raw, bits.len() as u64).unwrap();
            sink.on_field(0, bits.len() as u32, reader);
        }
        sink.emit_struct_sub_field(|s| s.push_str("A[0].Count"), Some(7), None);
        rig
    };
    let (rows, stats) = (run(true), run(false));
    assert_eq!(rows.stats.counters(), stats.stats.counters());
    assert_eq!(rows.records.fields.len(), 5);
    assert_eq!(stats.stats.array_leaf_decode_errors, 1);
    assert_eq!(stats.stats.route_children_tracked_rewards, 2);
    assert_eq!(stats.records.fields.capacity(), 0);
    assert_eq!(stats.state.names.len(), 1, "only the declared parent");
    assert_eq!(rows.state.names.len(), 3);
}

#[test]
fn stats_only_preserves_typed_string_and_vector_leaf_failures() {
    let valid_theme = kill_weapon_theme_payload("theme", false);
    let valid_vector = vector_bits([1.25, -0.0, -2.5]);
    let kill = (KILL_GROUP, KILL_PARENT, KILL_CHECKSUM);
    let effects = (EFFECTS_GROUP, "ServerActiveEffects", 3_301_618_856);
    for (identity, leaf, payload, errors) in [
        (
            kill,
            (5, "WeaponTheme", 1_839_952_321),
            valid_theme.as_slice(),
            0,
        ),
        (
            kill,
            (5, "WeaponTheme", 1_839_952_321),
            &valid_theme[..valid_theme.len() - 1],
            1,
        ),
        (effects, (30, "Translation", 0), valid_vector.as_slice(), 0),
        (effects, (30, "Translation", 0), &valid_vector[..8], 1),
    ] {
        let bits = one_leaf(leaf.0, payload);
        let run = |retain| {
            let mut rig = array_rig(0, identity, &[leaf]);
            let mut sink = rig.sink();
            sink.set_retain_rows(retain);
            sink.set_current_group_path(Arc::from(identity.0));
            sink.enable_measured_array_routes(MEASURED_BUILD);
            let raw = pack(&bits);
            let reader = BitReader::with_bit_len(&raw, bits.len() as u64).unwrap();
            sink.on_field(0, bits.len() as u32, reader);
            rig
        };
        let (rows, stats) = (run(true), run(false));
        assert_eq!(rows.stats.counters(), stats.stats.counters());
        assert_eq!(
            (rows.stats.fields_emitted, rows.stats.array.fields_emitted),
            (2, 1)
        );
        assert_eq!(rows.stats.array_leaf_decode_errors, errors);
        for (row, raw) in rows.records.fields.iter().zip([payload, &bits]) {
            assert_eq!(row.raw_bits.as_deref(), Some(pack(raw).as_slice()));
        }
        assert_eq!(stats.records.fields.len(), 0);
    }
}

#[test]
fn localized_reward_text_keeps_raw_on_success_and_failure() {
    let empty = unpack(&[0, 0, 0, 0, 255, 0, 0, 0, 0]);
    for (payload, errors, expected) in [
        (
            empty.clone(),
            0,
            Some(r#"{"flags":0,"history":255,"kind":"empty"}"#),
        ),
        (empty[..empty.len() - 1].to_vec(), 1, None),
    ] {
        let bits = one_leaf(29, &payload);
        let (records, stats) = export_array(
            (OWNER, REWARDS_PARENT, REWARDS_CHECKSUM),
            &[(29, "LocalizedRewardName", 483_770_233)],
            &bits,
            Some(MEASURED_BUILD),
        );
        assert_eq!(records.fields.len(), 2);
        assert_eq!(
            records.fields[0].raw_bits.as_deref(),
            Some(pack(&payload).as_slice())
        );
        assert_eq!(values(&records.fields[0]), (None, None, None, expected));
        assert_eq!(stats.array_leaf_decode_errors, errors);
        assert_eq!(
            records.fields[1].raw_bits.as_deref(),
            Some(pack(&bits).as_slice())
        );
    }
}

#[test]
fn selected_v2_types_only_the_six_qualified_object_net_guid_leaves() {
    let mut multi_byte = Vec::new();
    multi_byte.int_packed(128);
    let (records, _) = export_array(
        (SELECTED_GROUP, SELECTED_PARENT, SELECTED_CHECKSUM),
        &[(3, "EquippableDataAsset", 1_793_937_854)],
        &one_leaf(3, &multi_byte),
        Some(MEASURED_BUILD),
    );
    assert_eq!(records.fields[0].value_i64(), Some(128));
    assert_eq!(
        records.fields[0].raw_bits.as_deref(),
        Some([1, 2].as_slice())
    );

    let zero = vec![false; 8];
    let (records, _) = export_array(
        (SELECTED_GROUP, SELECTED_PARENT, SELECTED_CHECKSUM),
        &[(8, "EquippableCharmLevelDataAsset", 1_087_985_310)],
        &one_leaf(8, &zero),
        Some(MEASURED_BUILD),
    );
    assert_eq!(records.fields[0].value_i64(), Some(0));

    for (name, checksum) in [("Other", 1_793_937_854), ("EquippableDataAsset", 0)] {
        let (records, _) = export_array(
            (SELECTED_GROUP, SELECTED_PARENT, SELECTED_CHECKSUM),
            &[(3, name, checksum)],
            &one_leaf(3, &multi_byte),
            Some(MEASURED_BUILD),
        );
        assert_eq!(records.fields[0].value_i64(), None, "{name}/{checksum}");
    }
    for (handle, name, checksum) in [
        (9, "A", 3_055_317_389),
        (13, "EquippableAttachments", 3_137_596_882),
        (14, "SocketAsset", 3_666_994_016),
        (15, "AttachmentAsset", 856_446_005),
    ] {
        let (records, _) = export_array(
            (SELECTED_GROUP, SELECTED_PARENT, SELECTED_CHECKSUM),
            &[(handle, name, checksum)],
            &one_leaf(handle, &multi_byte),
            Some(MEASURED_BUILD),
        );
        assert_eq!(records.fields[0].value_i64(), None, "{name} remains raw");
    }
    // A contradictory overlay, or an explicit Raw/Skip (not an absent
    // overlay), leaves the leaf raw.
    for blocked in [FieldType::Float, FieldType::Raw, FieldType::Skip] {
        assert_eq!(
            typed(
                MeasuredArrayRoute::SelectedV2,
                3,
                "EquippableDataAsset",
                1_793_937_854,
                Some(blocked),
            ),
            None,
            "{blocked:?}"
        );
    }
}

#[test]
fn selected_v2_bad_object_net_guid_windows_stay_raw_and_count_errors() {
    for payload in [unpack(&[1]), unpack(&[1, 1, 1, 1, 0x20])] {
        let (records, stats) = export_array(
            (SELECTED_GROUP, SELECTED_PARENT, SELECTED_CHECKSUM),
            &[(3, "EquippableDataAsset", 1_793_937_854)],
            &one_leaf(3, &payload),
            Some(MEASURED_BUILD),
        );
        assert_eq!(records.fields[0].value_i64(), None);
        assert_eq!(stats.array_leaf_decode_errors, 1);
        assert_eq!(
            records.fields[0].raw_bits.as_deref(),
            Some(pack(&payload).as_slice())
        );
    }
}

#[test]
fn kill_data_types_only_qualified_primitive_leaves() {
    let mut object = Vec::new();
    object.int_packed(128);
    let float = unpack(&(-1.5f32).to_le_bytes());
    let int = unpack(&(-2i32).to_le_bytes());
    for (handle, name, checksum, payload, vi, vf, vb) in [
        (
            3,
            "Victim",
            3_990_035_472,
            object.clone(),
            Some(128),
            None,
            None,
        ),
        (
            4,
            "KillingEquippableClass",
            2_071_131_011,
            vec![false; 8],
            Some(0),
            None,
            None,
        ),
        (
            9,
            "DamageType",
            2_992_423_760,
            object.clone(),
            Some(128),
            None,
            None,
        ),
        (
            10,
            "DamageTaken",
            2_001_471_495,
            float.clone(),
            None,
            Some(-1.5),
            None,
        ),
        (
            11,
            "DamageRegion",
            3_229_265_809,
            vec![true, false, true],
            Some(5),
            None,
            None,
        ),
        (
            12,
            "GameTimeElapsed",
            3_684_431_363,
            float.clone(),
            None,
            Some(-1.5),
            None,
        ),
        (
            13,
            "RoundTimestamp",
            2_328_473_242,
            float,
            None,
            Some(-1.5),
            None,
        ),
        (14, "RoundNumber", 843_024_485, int, Some(-2), None, None),
        (
            15,
            "bDidKillTriggerFinisher",
            2_795_684_046,
            vec![false],
            None,
            None,
            Some(false),
        ),
    ] {
        let (records, _) = export_array(
            (KILL_GROUP, KILL_PARENT, KILL_CHECKSUM),
            &[(handle, name, checksum)],
            &one_leaf(handle, &payload),
            Some(MEASURED_BUILD),
        );
        let child = &records.fields[0];
        assert_eq!(child.value_i64(), vi, "{name}");
        assert_eq!(child.value_f64(), vf, "{name}");
        assert_eq!(child.value_bool(), vb, "{name}");
        assert_eq!(child.raw_bits.as_deref(), Some(pack(&payload).as_slice()));
    }
}

#[test]
fn kill_data_weapon_theme_decodes_exact_prefixed_fstrings() {
    for (value, utf16) in [
        ("/Game/Themes/Standard", false),
        ("\u{d14c}\u{b9c8}", true),
        ("", false),
    ] {
        let payload = kill_weapon_theme_payload(value, utf16);
        let (records, stats) = export_array(
            (KILL_GROUP, KILL_PARENT, KILL_CHECKSUM),
            &[(5, "WeaponTheme", 1_839_952_321)],
            &one_leaf(5, &payload),
            Some(MEASURED_BUILD),
        );
        assert_eq!(records.fields[0].value_str(), Some(value));
        assert_eq!(
            records.fields[0].raw_bits.as_deref(),
            Some(pack(&payload).as_slice())
        );
        assert_eq!(stats.array_leaf_decode_errors, 0);
    }
}

#[test]
fn kill_data_weapon_theme_rejects_bad_flag_terminator_and_residual() {
    let mut bad_flag = kill_weapon_theme_payload("x", false);
    bad_flag[0] = false;
    let mut bad_terminator = kill_weapon_theme_payload("x", false);
    // Use a valid UTF-8 byte so rejection cannot come from UTF decoding.
    let last = bad_terminator.len() - 8;
    bad_terminator[last] = true;
    let mut bad_wide_terminator = kill_weapon_theme_payload("x", true);
    let last_wide = bad_wide_terminator.len() - 16;
    bad_wide_terminator[last_wide] = true;
    let mut residual = kill_weapon_theme_payload("x", false);
    residual.push(false);
    let mut invalid_utf8 = vec![true];
    invalid_utf8.extend(unpack(&2i32.to_le_bytes()));
    invalid_utf8.extend(unpack(&[0xff, 0]));
    for payload in [
        bad_flag,
        bad_terminator,
        bad_wide_terminator,
        residual,
        invalid_utf8,
    ] {
        let (records, stats) = export_array(
            (KILL_GROUP, KILL_PARENT, KILL_CHECKSUM),
            &[(5, "WeaponTheme", 1_839_952_321)],
            &one_leaf(5, &payload),
            Some(MEASURED_BUILD),
        );
        assert_eq!(records.fields[0].value_str(), None);
        assert_eq!(
            records.fields[0].raw_bits.as_deref(),
            Some(pack(&payload).as_slice())
        );
        assert_eq!(stats.array_leaf_decode_errors, 1);
    }
}

#[test]
fn kill_data_refuses_wrong_child_identity_and_any_overlay_disagreement() {
    let kill = MeasuredArrayRoute::KillData;
    assert!(typed(kill, 10, "DamageTaken", 2_001_471_495, None).is_some());
    for (name, checksum) in [("Other", 2_001_471_495), ("DamageTaken", 0)] {
        assert!(typed(kill, 10, name, checksum, None).is_none());
        let payload = unpack(&1.5f32.to_le_bytes());
        let (records, _) = export_array(
            (KILL_GROUP, KILL_PARENT, KILL_CHECKSUM),
            &[(10, name, checksum)],
            &one_leaf(10, &payload),
            Some(MEASURED_BUILD),
        );
        assert_eq!(records.fields[0].value_f64(), None);
        assert_eq!(
            records.fields[0].raw_bits.as_deref(),
            Some(pack(&payload).as_slice())
        );
    }
    let payload = kill_weapon_theme_payload("theme", false);
    let (records, _) = export_array(
        (KILL_GROUP, KILL_PARENT, KILL_CHECKSUM),
        &[(5, "Other", 1_839_952_321)],
        &one_leaf(5, &payload),
        Some(MEASURED_BUILD),
    );
    assert_eq!(records.fields[0].value_str(), None);
    for blocked in [FieldType::Int32, FieldType::Raw, FieldType::Skip] {
        assert!(typed(kill, 10, "DamageTaken", 2_001_471_495, Some(blocked)).is_none());
    }
    let theme = Some(FieldType::FString);
    assert!(typed(kill, 5, "WeaponTheme", 1_839_952_321, theme).is_none());
}

#[test]
fn measured_nested_arrays_emit_after_their_preserved_raw_containers() {
    let mut first = Vec::new();
    first.int_packed(128);
    let mut second = Vec::new();
    second.int_packed(9);
    let selected_nested = one_element(&[(14, first.clone()), (15, second.clone())]);
    let (records, stats) = export_array(
        (SELECTED_GROUP, SELECTED_PARENT, SELECTED_CHECKSUM),
        &[
            (13, "EquippableAttachments", 3_137_596_882),
            (14, "SocketAsset", 3_666_994_016),
            (15, "AttachmentAsset", 856_446_005),
        ],
        &one_leaf(13, &selected_nested),
        Some(MEASURED_BUILD),
    );
    assert_eq!(records.fields.len(), 4);
    assert_eq!(
        records.fields[0].field_name.as_deref(),
        Some("SelectedV2[0].EquippableAttachments")
    );
    assert_eq!(
        records.fields[0].raw_bits.as_deref(),
        Some(pack(&selected_nested).as_slice())
    );
    assert_eq!(
        records.fields[1].field_name.as_deref(),
        Some("SelectedV2[0].EquippableAttachments[0].SocketAsset")
    );
    assert_eq!(records.fields[1].value_i64(), Some(128));
    assert_eq!(
        records.fields[1].raw_bits.as_deref(),
        Some(pack(&first).as_slice())
    );
    assert_eq!(
        records.fields[2].field_name.as_deref(),
        Some("SelectedV2[0].EquippableAttachments[0].AttachmentAsset")
    );
    assert_eq!(records.fields[2].value_i64(), Some(9));
    assert_eq!(
        records.fields[3].field_name.as_deref(),
        Some(SELECTED_PARENT)
    );
    assert_eq!(stats.array.fields_emitted, 3);

    let kill_nested = one_element(&[(7, first.clone())]);
    let (records, stats) = export_array(
        (KILL_GROUP, KILL_PARENT, KILL_CHECKSUM),
        &[
            (6, "AssistingPlayers", 1_689_463_717),
            (7, "AssistingPlayers", 1_417_448_159),
        ],
        &one_leaf(6, &kill_nested),
        Some(MEASURED_BUILD),
    );
    assert_eq!(records.fields.len(), 3);
    assert_eq!(
        records.fields[0].field_name.as_deref(),
        Some("KillData[0].AssistingPlayers")
    );
    assert_eq!(
        records.fields[1].field_name.as_deref(),
        Some("KillData[0].AssistingPlayers[0].AssistingPlayers")
    );
    assert_eq!(records.fields[1].value_i64(), Some(128));
    assert_eq!(records.fields[2].field_name.as_deref(), Some(KILL_PARENT));
    assert_eq!(stats.array.fields_emitted, 2);
}

#[test]
fn selected_v2_nested_failure_is_isolated_in_one_outer_delta() {
    let first = one_element(&[(14, packed(128)), (15, packed(9))]);
    // A valid prefix followed by a truncated object reference.
    let bad = one_element(&[(14, packed(11)), (15, unpack(&[1]))]);
    let last = one_leaf(15, &packed(201));
    let bits = elements(
        6,
        &[
            (0, 13, first.clone()),
            (2, 13, bad.clone()),
            (5, 13, last.clone()),
        ],
    );
    let (records, stats) = export_array(
        (SELECTED_GROUP, SELECTED_PARENT, SELECTED_CHECKSUM),
        &[
            (13, "EquippableAttachments", 3_137_596_882),
            (14, "SocketAsset", 3_666_994_016),
            (15, "AttachmentAsset", 856_446_005),
        ],
        &bits,
        Some(MEASURED_BUILD),
    );
    let rows = &records.fields;
    assert_eq!(rows.len(), 7);
    for (row, index, payload) in [(0, 0, first), (3, 2, bad), (4, 5, last)] {
        let path = format!("SelectedV2[{index}].EquippableAttachments");
        assert_eq!(rows[row].field_name.as_deref(), Some(path.as_str()));
        assert_eq!(
            rows[row].raw_bits.as_deref(),
            Some(pack(&payload).as_slice())
        );
    }
    for (row, index, name, value) in [
        (1, 0, "SocketAsset", 128),
        (2, 0, "AttachmentAsset", 9),
        (5, 5, "AttachmentAsset", 201),
    ] {
        let path = format!("SelectedV2[{index}].EquippableAttachments[0].{name}");
        assert_eq!(rows[row].field_name.as_deref(), Some(path.as_str()));
        assert_eq!(rows[row].value_i64(), Some(value));
    }
    assert_eq!(rows[6].raw_bits.as_deref(), Some(pack(&bits).as_slice()));
    assert_eq!(stats.route_children_selected_v2, 6);
    assert_eq!(stats.array.fields_emitted, 8);
    assert_eq!(stats.array.elements_decoded, 6);
    assert_eq!(stats.array.errors, 0);
    assert_eq!(stats.array_leaf_decode_errors, 1);
}

#[test]
fn selected_v2_nested_repeated_indices_and_handles_stay_raw() {
    let cases = [
        (
            "repeated_index",
            elements(2, &[(0, 14, packed(128)), (0, 15, packed(9))]),
        ),
        (
            "repeated_handle",
            one_element(&[(14, packed(128)), (14, packed(9))]),
        ),
    ];
    let leaves = [
        (13, "EquippableAttachments", 3_137_596_882),
        (14, "SocketAsset", 3_666_994_016),
        (15, "AttachmentAsset", 856_446_005),
    ];
    for (case, inner) in cases {
        let outer = one_leaf(13, &inner);
        let (records, stats) = export_array(
            (SELECTED_GROUP, SELECTED_PARENT, SELECTED_CHECKSUM),
            &leaves,
            &outer,
            Some(MEASURED_BUILD),
        );
        let expected = [
            ("SelectedV2[0].EquippableAttachments", pack(&inner)),
            (SELECTED_PARENT, pack(&outer)),
        ];
        assert_eq!(records.fields.len(), expected.len(), "{case}");
        for (row, (name, raw)) in records.fields.iter().zip(expected) {
            assert_eq!(row.field_name.as_deref(), Some(name), "{case}");
            assert_eq!(row.raw_bits.as_deref(), Some(raw.as_slice()), "{case}");
        }
        assert!(stats.array.is_clean(), "{case}");
        assert_eq!(stats.array.fields_emitted, 3, "{case}");
        assert_eq!(stats.array_leaf_decode_errors, 1, "{case}");
    }
}

#[test]
fn nested_array_preflight_requires_bounds_nonzero_windows_and_terminators() {
    let valid = one_element(&[(7, unpack(&[2]))]);
    assert!(strict_nested_array_preflight(
        &pack(&valid),
        valid.len() as u32,
        &[7]
    ));
    assert!(!strict_nested_array_preflight(&[], 0, &[7]));
    assert!(!strict_nested_array_preflight(
        &pack(&valid[..valid.len() - 8]),
        (valid.len() - 8) as u32,
        &[7]
    ));
    let mut suffix = valid.clone();
    suffix.extend([false; 8]);
    assert!(!strict_nested_array_preflight(
        &pack(&suffix),
        suffix.len() as u32,
        &[7]
    ));
    let zero_width = one_element(&[(7, Vec::new())]);
    assert!(!strict_nested_array_preflight(
        &pack(&zero_width),
        zero_width.len() as u32,
        &[7]
    ));
    let unexpected = one_element(&[(8, unpack(&[2]))]);
    assert!(!strict_nested_array_preflight(
        &pack(&unexpected),
        unexpected.len() as u32,
        &[7]
    ));
    // The generic array walker skips zero-width members. The projectile
    // route must reject one even when all three expected members follow.
    let path_with_unknown_zero = one_element(&[
        (4, Vec::new()),
        (1, unpack(&[0; 4])),
        (2, unpack(&[0; 24])),
        (3, unpack(&[0; 24])),
    ]);
    assert!(!strict_nested_array_preflight(
        &pack(&path_with_unknown_zero),
        path_with_unknown_zero.len() as u32,
        &[1, 2, 3]
    ));
    let mut capacity_limit = Vec::new();
    capacity_limit.int_packed(vrf_decode::MAX_ELEMENTS + 1);
    capacity_limit.int_packed(0);
    assert!(!strict_nested_array_preflight(
        &pack(&capacity_limit),
        capacity_limit.len() as u32,
        &[7]
    ));
    let mut index_range = Vec::new();
    index_range.int_packed(1);
    index_range.int_packed(2);
    assert!(!strict_nested_array_preflight(
        &pack(&index_range),
        index_range.len() as u32,
        &[7]
    ));
    let fields = (0..=vrf_decode::MAX_FIELDS_PER_ELEMENT)
        .map(|_| (7, unpack(&[0])))
        .collect::<Vec<_>>();
    let field_limit = one_element(&fields);
    assert!(!strict_nested_array_preflight(
        &pack(&field_limit),
        field_limit.len() as u32,
        &[7]
    ));
}

#[test]
fn active_blinds_empty_delta_with_zero_trailer_is_complete() {
    let identity = BLINDS;
    // Captured shape: capacity one or two, no changed elements, zero trailer.
    for capacity in [1, 2] {
        let mut bits = Vec::new();
        bits.int_packed(capacity);
        bits.int_packed(0);
        let (_, control) = export_array(identity, &[], &bits, Some(MEASURED_BUILD));
        assert_eq!(control.array.errors, 0);
        assert_eq!(
            control.active_blinds_empty_trailers, 0,
            "no trailer to spare"
        );
        bits.int_packed(0);
        let (records, stats) = export_array(identity, &[], &bits, Some(MEASURED_BUILD));
        assert_eq!(stats.array.errors, 0, "capacity {capacity}");
        assert_eq!(
            stats.active_blinds_empty_trailers, 1,
            "the tolerance must be seen firing"
        );
        assert_eq!(stats.array.unconsumed_root_bits, 0);
        assert_eq!(stats.array_leaf_decode_errors, 0);
        assert_eq!(
            records.fields.len(),
            1,
            "unchanged elements add no children"
        );
        assert_eq!(
            records.fields[0].raw_bits.as_deref(),
            Some(pack(&bits).as_slice())
        );
    }
}

#[test]
fn active_blinds_repeated_handle_refuses_the_entire_delta() {
    let bits = one_element(&[(11, packed(257)), (11, packed(0))]);
    let (records, stats) = export_array(
        BLINDS,
        &[(11, "CausingActor", 2_370_661_694)],
        &bits,
        Some(MEASURED_BUILD),
    );
    assert_eq!(records.fields.len(), 1);
    assert_eq!(
        records.fields[0].raw_bits.as_deref(),
        Some(pack(&bits).as_slice())
    );
    assert!(stats.array.is_clean());
    assert_eq!(stats.array.fields_emitted, 2);
    assert_eq!(stats.array_leaf_decode_errors, 1);
    assert_eq!(stats.route_children_active_blinds, 0);
}

#[test]
fn active_blinds_null_causing_actor_is_a_decoded_reference() {
    let identity = BLINDS;
    // A one-byte IntPacked zero is the null actor; the positive reference
    // is a control through the same sink.
    for reference in [257, 0] {
        let mut payload = Vec::new();
        payload.int_packed(reference);
        let bits = one_leaf(11, &payload);
        let (records, stats) = export_array(
            identity,
            &[(11, "CausingActor", 2_370_661_694)],
            &bits,
            Some(MEASURED_BUILD),
        );
        assert_eq!(stats.array.errors, 0);
        assert_eq!(stats.array_leaf_decode_errors, 0, "reference {reference}");
        assert_eq!(records.fields.len(), 2);
        assert_eq!(records.fields[0].value_i64(), Some(i64::from(reference)));
        assert_eq!(
            records.fields[0].raw_bits.as_deref(),
            Some(pack(&payload).as_slice())
        );
        assert_eq!(
            records.fields[1].raw_bits.as_deref(),
            Some(pack(&bits).as_slice())
        );
    }
}

#[test]
fn active_blinds_invalid_trailers_and_references_still_fail() {
    let identity = BLINDS;
    // An empty delta with a two-byte zero trailer; the nonzero one-byte
    // trailers are `active_blinds_empty_delta_rejects_every_nonzero_trailer_byte`.
    let bits = unpack(&[2, 0, 0, 0]);
    let (records, stats) = export_array(identity, &[], &bits, Some(MEASURED_BUILD));
    assert_eq!(stats.array.errors, 1);
    assert_eq!(stats.active_blinds_empty_trailers, 0, "refused, not spared");
    assert_eq!(records.fields.len(), 1);
    assert_eq!(
        records.fields[0].raw_bits.as_deref(),
        Some(pack(&bits).as_slice())
    );
    for payload in [unpack(&[1]), unpack(&[0, 0]), vec![false; 7]] {
        let bits = one_leaf(11, &payload);
        let (records, stats) = export_array(
            identity,
            &[(11, "CausingActor", 2_370_661_694)],
            &bits,
            Some(MEASURED_BUILD),
        );
        assert_eq!(stats.array_leaf_decode_errors, 1);
        assert!(records.fields.iter().all(|row| row.value_i64().is_none()));
        // A width refusal blocks expansion. An admitted width with a
        // malformed GUID still leaves the complete raw child available.
        if payload.len() == 7 {
            assert_eq!(records.fields.len(), 1);
        } else {
            assert_eq!(records.fields.len(), 2);
            assert_eq!(
                records.fields[0].raw_bits.as_deref(),
                Some(pack(&payload).as_slice())
            );
        }
        assert_eq!(
            records.fields.last().unwrap().raw_bits.as_deref(),
            Some(pack(&bits).as_slice())
        );
    }
    let mut populated = one_leaf(11, &unpack(&[0]));
    populated.int_packed(0);
    let (_, stats) = export_array(
        identity,
        &[(11, "CausingActor", 2_370_661_694)],
        &populated,
        Some(MEASURED_BUILD),
    );
    assert_eq!(
        stats.array.errors, 1,
        "only empty deltas admit the zero trailer"
    );
    assert_eq!(stats.active_blinds_empty_trailers, 0);
    assert!(
        !strict_nested_array_preflight(&[2, 0, 0], 24, &[11]),
        "other array routes retain the exact-window contract"
    );
}

#[test]
fn active_blinds_every_truncated_null_update_retains_only_raw_parent() {
    let identity = BLINDS;
    let bits = one_leaf(11, &unpack(&[0]));
    for length in 1..bits.len() {
        let truncated = &bits[..length];
        let (records, stats) = export_array(
            identity,
            &[(11, "CausingActor", 2_370_661_694)],
            truncated,
            Some(MEASURED_BUILD),
        );
        assert_eq!(stats.array.errors, 1, "cut at {length}");
        assert_eq!(records.fields.len(), 1, "cut at {length}");
        assert_eq!(records.fields[0].bit_count, length as u32);
        assert_eq!(
            records.fields[0].raw_bits.as_deref(),
            Some(pack(truncated).as_slice())
        );
    }
}

#[test]
fn active_blinds_empty_delta_rejects_every_nonzero_trailer_byte() {
    for trailer in 1..=255u8 {
        let bits = unpack(&[2, 0, trailer]);
        let (records, stats) = export_array(BLINDS, &[], &bits, Some(MEASURED_BUILD));
        assert_eq!(stats.array.errors, 1, "trailer {trailer}");
        assert_eq!(stats.active_blinds_empty_trailers, 0, "trailer {trailer}");
        assert_eq!(records.fields.len(), 1);
    }
}

#[test]
fn active_blinds_sparse_updates_keep_indices_and_packed_reference_boundaries() {
    let identity = BLINDS;
    for reference in [0, 1, 127, 128, 16_383, 16_384, 2_097_151] {
        let mut bits = Vec::new();
        bits.int_packed(3);
        for index in [0, 2] {
            bits.int_packed(index + 1);
            bits.int_packed(12);
            let mut payload = Vec::new();
            payload.int_packed(reference);
            bits.int_packed(payload.len() as u32);
            bits.extend(payload);
            bits.int_packed(0);
        }
        bits.int_packed(0);
        let (records, stats) = export_array(
            identity,
            &[(11, "CausingActor", 2_370_661_694)],
            &bits,
            Some(MEASURED_BUILD),
        );
        assert_eq!(stats.array.errors + stats.array_leaf_decode_errors, 0);
        assert_eq!(records.fields.len(), 3);
        for (row, index) in records.fields[..2].iter().zip([0, 2]) {
            assert_eq!(
                row.field_name.as_deref(),
                Some(format!("ActiveBlinds[{index}].CausingActor").as_str())
            );
            assert_eq!(row.value_i64(), Some(i64::from(reference)));
        }
        assert_eq!(
            records.fields[2].raw_bits.as_deref(),
            Some(pack(&bits).as_slice())
        );
    }
}

#[test]
fn active_blinds_changed_member_declaration_retains_only_raw_parent() {
    let bits = blind_element(8);
    let (valid, clean) = export_array(BLINDS, &BLIND_MEMBERS, &bits, Some(MEASURED_BUILD));
    assert_eq!(valid.fields.len(), 10);
    assert_eq!(clean.array_leaf_decode_errors, 0);
    assert_eq!(valid.fields[0].value_i64(), Some(7));
    assert_eq!(valid.fields[8].value_i64(), Some(257));

    let mut changed = BLIND_MEMBERS;
    changed[0].2 += 1;
    let (refused, stats) = export_array(BLINDS, &changed, &bits, Some(MEASURED_BUILD));
    assert_eq!(refused.fields.len(), 1);
    assert_eq!(refused.fields[0].field_name.as_deref(), Some(BLINDS.1));
    assert_eq!(
        refused.fields[0].raw_bits.as_deref(),
        Some(pack(&bits).as_slice())
    );
    assert_eq!(stats.array_leaf_decode_errors, 1);
}

#[test]
fn indexed_blinds_use_physical_handles_and_preserve_sparse_nulls() {
    for (release, first) in [
        ("11.06", true),
        ("12.04", true),
        ("12.05", false),
        ("12.09", false),
    ] {
        let build = format!("++Ares-Core+release-{release}");
        let members = blind_declarations(first);
        let source = (if first { 4 } else { 5 }, {
            let mut bits = vec![true];
            bits.int_packed(0);
            bits
        });
        let effect = (if first { 5 } else { 4 }, unpack(&19i64.to_le_bytes()));
        let fields = if first {
            [source, effect]
        } else {
            [effect, source]
        };
        for patch in [one_element(&fields), one_leaf(11, &packed(0))] {
            let (rows, stats) = export_array(BLINDS, &members, &patch, Some(&build));
            let (parent, children) = rows.fields.split_last().unwrap();
            assert_eq!(stats.route_children_active_blinds, children.len() as u64);
            assert_eq!(parent.raw_bits.as_deref(), Some(pack(&patch).as_slice()));
            assert_eq!(parent.handle, 2);
            if children.len() == 2 {
                let source = &children[usize::from(!first)];
                let effect = &children[usize::from(first)];
                assert_eq!(
                    source.field_name.as_deref(),
                    Some("ActiveBlinds[0].SourceID")
                );
                assert_eq!((source.bit_count, source.value_str()), (9, Some("0")));
                assert_eq!((effect.bit_count, effect.value_i64()), (64, Some(19)));
                for (row, (handle, raw)) in children.iter().zip(&fields) {
                    assert_eq!(row.handle, *handle);
                    assert_eq!(row.raw_bits.as_deref(), Some(pack(raw).as_slice()));
                    assert_eq!(row.compatible_checksum, None);
                }
            } else {
                assert_eq!(children.len(), 1);
                assert_eq!((children[0].handle, children[0].value_i64()), (11, Some(0)));
            }
        }
    }
}

#[test]
fn indexed_blinds_require_complete_declarations_and_measured_source() {
    let branch = Some("++Ares-Core+release-12.04");
    let members = blind_declarations(true);
    let mut wrong = members;
    wrong[3].2 += 1;
    let patch = one_leaf(11, &packed(0));
    for leaves in [&members[1..], &BLIND_MEMBERS[..], &wrong[..]] {
        let (rows, stats) = export_array(BLINDS, leaves, &patch, branch);
        assert_eq!(rows.fields.len(), 1);
        assert_eq!(stats.array_leaf_refusals, 1);
    }
    let mut other_index = vec![true];
    other_index.int_packed(1);
    for (handle, bits, branch) in [
        (3, patch.clone(), branch),
        (2, one_leaf(4, &other_index), branch),
        (2, one_leaf(4, &[false; 297]), branch),
        (2, one_leaf(5, &[false; 9]), branch),
        (2, patch, Some("++Ares-Core+release-12.10")),
    ] {
        let (rows, stats) = export_array_at(handle, BLINDS, &members, &bits, branch);
        assert_eq!(stats.route_children_active_blinds, 0);
        assert_eq!(rows.fields.len(), 1);
        assert_eq!(
            rows.fields[0].raw_bits.as_deref(),
            Some(pack(&bits).as_slice())
        );
    }
}

#[test]
fn active_blinds_effect_id_is_signed() {
    let (valid, stats) = export_array(
        BLINDS,
        &BLIND_MEMBERS,
        &blind_element(-2),
        Some(MEASURED_BUILD),
    );
    assert_eq!(stats.array_leaf_decode_errors, 0);
    let effect_id = valid
        .fields
        .iter()
        .find(|f| f.field_name.as_deref() == Some("ActiveBlinds[0].EffectID"))
        .expect("the EffectID leaf is emitted");
    assert_eq!(effect_id.value_i64(), Some(-2));
    assert_eq!(effect_id.bit_count, 64);
}

#[test]
fn nested_array_identity_and_overlay_disagreements_are_refused() {
    let kill = MeasuredArrayRoute::KillData;
    let container = |name, checksum, resolved| typed(kill, 6, name, checksum, resolved);
    assert_eq!(
        container("AssistingPlayers", 1_689_463_717, None),
        Some(Leaf::Nested)
    );
    assert_eq!(container("Other", 1_689_463_717, None), None);
    assert_eq!(container("AssistingPlayers", 0, None), None);
    for blocked in [FieldType::ObjectNetGuid, FieldType::Raw, FieldType::Skip] {
        assert_eq!(
            container("AssistingPlayers", 1_689_463_717, Some(blocked)),
            None
        );
    }
    for blocked in [FieldType::Float, FieldType::Raw, FieldType::Skip] {
        let member = leaf_rule(
            NESTED_RULES,
            MeasuredArrayRoute::SelectedV2,
            14,
            0,
            Some("SocketAsset"),
            Some(3_666_994_016),
            Some(blocked),
        );
        assert_eq!(member, LeafDecision::Refused, "{blocked:?}");
    }
}

#[test]
fn malformed_nested_value_is_transactional_and_keeps_outer_raw() {
    let malformed = one_element(&[(7, unpack(&[2])), (7, unpack(&[1]))]);
    let (records, stats) = export_array(
        (KILL_GROUP, KILL_PARENT, KILL_CHECKSUM),
        &[
            (6, "AssistingPlayers", 1_689_463_717),
            (7, "AssistingPlayers", 1_417_448_159),
        ],
        &one_leaf(6, &malformed),
        Some(MEASURED_BUILD),
    );
    assert_eq!(records.fields.len(), 2);
    assert_eq!(
        records.fields[0].raw_bits.as_deref(),
        Some(pack(&malformed).as_slice())
    );
    assert_eq!(records.fields[1].field_name.as_deref(), Some(KILL_PARENT));
    assert_eq!(stats.array_leaf_decode_errors, 1);
    assert_eq!(
        stats.array.fields_emitted, 3,
        "walker count includes attempted leaves, while no row prefix leaks"
    );

    let valid = one_element(&[(14, unpack(&[2])), (15, unpack(&[4]))]);
    let (records, stats) = export_array(
        (SELECTED_GROUP, SELECTED_PARENT, SELECTED_CHECKSUM),
        &[
            (13, "EquippableAttachments", 3_137_596_882),
            (14, "SocketAsset", 3_666_994_016),
            (15, "AttachmentAsset", 0),
        ],
        &one_leaf(13, &valid),
        Some(MEASURED_BUILD),
    );
    assert_eq!(
        records.fields.len(),
        2,
        "wrong nested checksum emits no prefix"
    );
    assert_eq!(
        records.fields[0].raw_bits.as_deref(),
        Some(pack(&valid).as_slice())
    );
    assert_eq!(stats.array_leaf_decode_errors, 1);
    assert_eq!(stats.array_leaf_refusals, 1);
}

/// Only on its measured group, parent, checksum and branch; anywhere else
/// the literal is an ordinary raw field.
#[test]
fn tracked_rewards_literal_opaque_empty_variant_keeps_only_parent_raw() {
    let bits = unpack(&[0x02, 0x00, 0x00]);
    let (o, p, c) = (OWNER, REWARDS_PARENT, REWARDS_CHECKSUM);
    let b = Some(MEASURED_BUILD);
    for (identity, branch) in [
        ((o, p, c + 1), b),
        (("/Script/ShooterGame.Other", p, c), b),
        ((o, "OtherRewards", c), b),
        ((o, p, c), None),
    ] {
        let (records, stats) = export_array(identity, &[(49, "Rewards", 0)], &bits, branch);
        let at = format!("{identity:?} {branch:?}");
        assert_eq!(records.fields.len(), 1, "{at}");
        assert_eq!(stats.tracked_rewards_opaque_empty_variants, 0, "{at}");
    }
    let (records, stats) = export_array((o, p, c), &[(49, "Rewards", 0)], &bits, b);
    assert_eq!(records.fields.len(), 1);
    assert_eq!(records.fields[0].field_name.as_deref(), Some(p));
    assert_eq!(
        records.fields[0].raw_bits.as_deref(),
        Some([2, 0, 0].as_slice())
    );
    assert_eq!(stats.tracked_rewards_opaque_empty_variants, 1);
    assert_eq!(stats.array.fields_emitted, 0);
}

#[test]
fn empty_tracked_rewards_preserves_the_array_decoder_scratch() {
    let mut rig = array_rig(0, (OWNER, REWARDS_PARENT, REWARDS_CHECKSUM), &[]);
    // Grow one reusable slot well beyond the next name, below the trim limit.
    let label = "x".repeat(120);
    let bits = one_leaf(0, &[true]);
    let raw = pack(&bits);
    let mut stats = ArrayDecodeStats::default();
    rig.state.arrays.outer.decode_exact(
        &raw,
        bits.len() as u32,
        &[Some(label.as_str())],
        &mut stats,
    );
    rig.state.arrays.outer.trim();
    let empty = [2, 0, 0];
    {
        let mut sink = rig.sink();
        sink.set_current_group_path(Arc::from(OWNER));
        sink.enable_measured_array_routes(MEASURED_BUILD);
        sink.on_field(0, 24, BitReader::new(&empty));
    }
    assert_eq!(rig.stats.tracked_rewards_opaque_empty_variants, 1);
    let short = rig
        .state
        .arrays
        .outer
        .decode_exact(&raw, bits.len() as u32, &[], &mut stats);
    assert_eq!(short[0].path, "[0]._h0");
    let capacity = short[0].path.capacity();
    assert!(capacity >= 120, "reused path capacity was {capacity}");
    assert_eq!(rig.records.fields.len(), 1);
    assert_eq!(rig.records.fields[0].raw_bits.as_deref(), Some(&empty[..]));
}

/// A different trailing byte, a nonempty extension, or no zero index
/// terminator: none becomes an accepted optional trailer, and each keeps
/// the exact decoder's diagnostic.
#[test]
fn flat_rewards_reject_overlong_terminators_after_valid_leaves() {
    let mut raw = pack(&one_leaf(19, &[false; 32]));
    raw.pop();
    raw.extend([1, 0]);
    let (records, stats) = export_array(
        (OWNER, REWARDS_PARENT, REWARDS_CHECKSUM),
        &[(19, "Rewards", 0)],
        &unpack(&raw),
        Some(MEASURED_BUILD),
    );
    assert_eq!(records.fields.len(), 1);
    assert_eq!(records.fields[0].raw_bits.as_deref(), Some(raw.as_slice()));
    assert_eq!(stats.array.errors, 1);
    assert_eq!(stats.array.fields_emitted, 1);
}

#[test]
fn tracked_rewards_residual_variants_keep_exact_diagnostics() {
    for bits in [
        unpack(&[0x02, 0x00, 0x01]),
        unpack(&[0x02, 0x00, 0x00, 0x00]),
        unpack(&[0x02]),
    ] {
        let (records, stats) = export_array(
            (OWNER, REWARDS_PARENT, REWARDS_CHECKSUM),
            &[(49, "Rewards", 0)],
            &bits,
            Some(MEASURED_BUILD),
        );
        assert_eq!(records.fields.len(), 1);
        assert_eq!(stats.tracked_rewards_opaque_empty_variants, 0);
        assert_eq!(stats.array.fields_emitted, 0);
        assert!(
            stats.array.unconsumed_root_bits > 0
                || stats.array.errors > 0
                || stats.array.implicit_terminations > 0,
            "residual window lost its exact-decoder diagnostic: {stats:?}"
        );
    }
    // A complete nonempty array followed by a zero byte is not the measured
    // empty variant. Walking a child does not authorize emitting it when
    // the enclosing array retains unexplained bits.
    let mut bits = one_leaf(19, &[false; 32]);
    bits.extend(unpack(&[0]));
    let (records, stats) = export_array(
        (OWNER, REWARDS_PARENT, REWARDS_CHECKSUM),
        &[(19, "Rewards", 0)],
        &bits,
        Some(MEASURED_BUILD),
    );
    assert_eq!(records.fields.len(), 1);
    assert_eq!(stats.tracked_rewards_opaque_empty_variants, 0);
    assert_eq!(stats.array.fields_emitted, 1);
    assert_eq!(stats.array.unconsumed_root_bits, 8);
}

#[test]
fn measured_effect_and_ignore_routes_emit_expected_leaf_values() {
    let payload: Vec<bool> = (0..32)
        .map(|bit| (-0.0f32).to_bits() & (1 << bit) != 0)
        .collect();
    let bits = one_leaf(33, &payload);
    let (records, _) = export_array(
        (EFFECTS_GROUP, "ServerActiveEffects", 3_301_618_856),
        &[(33, "StartTimeStamp", 0)],
        &bits,
        Some(MEASURED_BUILD),
    );
    assert_eq!(records.fields.len(), 2);
    assert_eq!(
        records.fields[0].value_f64().unwrap().to_bits(),
        (-0.0f64).to_bits()
    );

    let mut payload = Vec::new();
    payload.int_packed(700);
    let bits = one_leaf(5, &payload);
    let (records, _) = export_array(
        (IGNORE_GROUP, "RequestedIgnoreActors", 1_063_739_204),
        &[(5, "RequestedIgnoreActors", 3_344_674_359)],
        &bits,
        Some(MEASURED_BUILD),
    );
    assert_eq!(records.fields.len(), 2);
    let child = &records.fields[0];
    assert_eq!(child.raw_bits.as_deref(), Some(pack(&payload).as_slice()));
    assert_eq!(values(child), (Some(700), None, None, None));
}

#[test]
fn existing_ability_array_keeps_its_float_type_without_measured_route() {
    let payload: Vec<bool> = (0..32)
        .map(|bit| 12.5f32.to_bits() & (1 << bit) != 0)
        .collect();
    let bits = one_leaf(7, &payload);
    let (records, _) = export_array(
        (
            "/Game/Characters/_Core/Comp_AbilityStatisticsReplicator.Comp_AbilityStatisticsReplicator_C",
            "AbilityCastsThisRound",
            0,
        ),
        &[(7, "CastTime_4_5AE288704801A9B74D6D159DFC2BD147", 0)],
        &bits,
        None,
    );
    assert_eq!(records.fields.len(), 2);
    assert_eq!(records.fields[0].value_f64(), Some(12.5));
    assert_eq!(
        records.fields[0].field_name.as_deref(),
        Some("AbilityCastsThisRound[0].CastTime_4_5AE288704801A9B74D6D159DFC2BD147")
    );
    // Elsewhere its handles mean something else: one raw row.
    let (records, _) = export_array(
        (
            "/Script/ShooterGame.SomeOtherComponent",
            "AbilityCastsThisRound",
            0,
        ),
        &[(7, "CastTime_4_5AE288704801A9B74D6D159DFC2BD147", 0)],
        &bits,
        None,
    );
    assert_eq!(records.fields.len(), 1);
}

/// A route's identity, child declaration and a one-leaf array it types.
type Case = (
    (&'static str, &'static str, u32),
    (u32, &'static str, u32),
    Vec<bool>,
);

/// One typed case per flattened route. No wildcard: a new route does not
/// compile until it has one.
fn case_for(route: MeasuredArrayRoute) -> Option<Case> {
    let mut reference = Vec::new();
    reference.int_packed(5);
    // The 16-bit packed reference the two player-list properties carry.
    let mut wide = Vec::new();
    wide.int_packed(700);
    let case = match route {
        MeasuredArrayRoute::KillData => (
            (KILL_GROUP, KILL_PARENT, KILL_CHECKSUM),
            (3, "Victim", 3_990_035_472),
            one_leaf(3, &reference),
        ),
        MeasuredArrayRoute::SelectedV2 => (
            (SELECTED_GROUP, SELECTED_PARENT, SELECTED_CHECKSUM),
            (3, "EquippableDataAsset", 1_793_937_854),
            one_leaf(3, &reference),
        ),
        MeasuredArrayRoute::TrackedRewards => (
            (OWNER, REWARDS_PARENT, REWARDS_CHECKSUM),
            (30, "InstancesOfReward", 2_922_243_316),
            one_leaf(30, &[false; 32]),
        ),
        MeasuredArrayRoute::ActiveBlinds => (
            BLINDS,
            (11, "CausingActor", 2_370_661_694),
            one_leaf(11, &unpack(&[0])),
        ),
        MeasuredArrayRoute::ServerActiveEffects => (
            (EFFECTS_GROUP, "ServerActiveEffects", 3_301_618_856),
            (33, "StartTimeStamp", 0),
            one_leaf(33, &unpack(&1.5f32.to_le_bytes())),
        ),
        MeasuredArrayRoute::RequestedIgnoreActors => (
            (IGNORE_GROUP, "RequestedIgnoreActors", 1_063_739_204),
            (5, "RequestedIgnoreActors", 3_344_674_359),
            one_leaf(5, &reference),
        ),
        MeasuredArrayRoute::AllPlayersObfuscatedPlayerInformation => (
            (OWNER, OWNER_PARENT, OWNER_CHECKSUM),
            (49, "bIsAfk", 0),
            one_leaf(49, &[true]),
        ),
        MeasuredArrayRoute::FocusProjectiles => {
            (FOCUS_PARENT, FOCUS_MEMBER, one_leaf(46, &reference))
        }
        MeasuredArrayRoute::ActorListActors => (
            (
                "/Script/ShooterGame.ActorListTransitionContext",
                "Actors",
                898_531_397,
            ),
            (2, "Actors", 4_246_115_841),
            one_leaf(2, &reference),
        ),
        MeasuredArrayRoute::PlayspaceAuthPlayspaces => (
            (
                "/Script/ShooterGame.PlayspaceComponent",
                "AuthPlayspaces",
                3_019_321_445,
            ),
            (3, "AuthPlayspaces", 2_423_962_200),
            one_leaf(3, &reference),
        ),
        MeasuredArrayRoute::AttachChildren => (
            (
                "/Script/InputTooling.AimToolingPointsTargetComponent",
                "AttachChildren",
                810_359_350,
            ),
            (5, "AttachChildren", 204_961_225),
            one_leaf(5, &reference),
        ),
        MeasuredArrayRoute::AttachmentDataAssets => (
            (
                "/Script/ShooterGame.EquippableComponent",
                "AttachmentDataAssets",
                1_096_870_928,
            ),
            (20, "AttachmentDataAssets", 412_140_949),
            one_leaf(20, &reference),
        ),
        MeasuredArrayRoute::VisibleCharacterOverrides => {
            (VISIBLE.0, VISIBLE.1, one_leaf(VISIBLE.1.0, &wide))
        }
        MeasuredArrayRoute::AuthUsingCharacters => {
            (AUTH_USING.0, AUTH_USING.1, one_leaf(AUTH_USING.1.0, &wide))
        }
        MeasuredArrayRoute::SpawnedAttributes => {
            (SPAWNED.0, SPAWNED.1, one_leaf(SPAWNED.1.0, &reference))
        }
        // An RPC parameter, not a flattened property; its gate is
        // `projectile_path_rpc_expands_only_on_admitting_branches`.
        MeasuredArrayRoute::NetworkedProjectilePath => return None,
        // The alarm is an RPC parameter (its gate is
        // `spotted_characters_rpc_expands_only_on_admitting_branches`);
        // the effect locations sit inside AbilityCastsThisRound, which no
        // `export_array` case reaches (`effect_locations_*` tests).
        MeasuredArrayRoute::SpottedCharactersOnDeath
        | MeasuredArrayRoute::AbilityEffectLocations => return None,
    };
    Some(case)
}

/// The gate is per route, not per build: a typed child (a leaf the 13.05
/// route types) appears exactly where the branch admits its route. Admission
/// and the exact walker both take the route from `measured_array_route`, so
/// this checks each parent reads its own route's bit: every flattened route
/// has a case (no wildcard), every supported branch runs plus none, against
/// `ArrayRoutePlan::for_branch`. Two pairs share their branches
/// (PlayerInfo/TrackedRewards, KillData/RequestedIgnoreActors), so only the
/// identity pin below sees a swap inside one.
#[test]
fn legacy_branches_expand_only_their_admitted_routes() {
    // The identity pin: each case must map to its own route.
    for route in MeasuredArrayRoute::ALL {
        if let Some(((group, parent, checksum), _, _)) = case_for(route) {
            assert_eq!(
                measured_array_route(group, parent, Some(checksum)),
                Some(route),
                "{route:?}"
            );
        }
    }
    let branches = vrf_transform::ALL_VERSIONS
        .iter()
        .map(|version| Some(version.branch()))
        .chain([None]);
    let mut expanded = Vec::new();
    for branch in branches {
        let admitted = branch.map_or(MeasuredArrayRoutes::NONE, |b| {
            ArrayRoutePlan::for_branch(b).routes()
        });
        for route in MeasuredArrayRoute::ALL {
            let Some((identity, leaf, bits)) = case_for(route) else {
                continue;
            };
            let members;
            let leaves = if route == MeasuredArrayRoute::ActiveBlinds {
                let first = branch
                    .and_then(vrf_decode::continuous_effects::Layout::for_branch)
                    .is_some_and(|layout| layout.source_first());
                members = blind_declarations(first);
                &members[..]
            } else {
                std::slice::from_ref(&leaf)
            };
            let (records, stats) = export_array(identity, leaves, &bits, branch);
            let at = format!("{branch:?} {route:?}");
            // One child, counted on its own route alone. The fields are read
            // directly, in `ALL` order: `route_children` would read back any
            // swap of its own arms as consistent.
            let counted = [
                stats.route_children_player_information,
                stats.route_children_tracked_rewards,
                stats.route_children_selected_v2,
                stats.route_children_kill_data,
                stats.route_children_server_active_effects,
                stats.route_children_requested_ignore_actors,
                stats.route_children_active_blinds,
                stats.route_children_projectile_path,
                stats.route_children_focus_projectiles,
                stats.route_children_visible_character_overrides,
                stats.route_children_auth_using_characters,
                stats.route_children_spawned_attributes,
                stats.route_children_spotted_characters,
                stats.route_children_ability_effect_locations,
                stats.route_children_actor_list_actors,
                stats.route_children_playspace_auth_playspaces,
                stats.route_children_attach_children,
                stats.route_children_attachment_data_assets,
            ];
            let want =
                MeasuredArrayRoute::ALL.map(|r| u64::from(r == route && admitted.admits(route)));
            assert_eq!(counted, want, "{at}");
            let parent = records.fields.last().unwrap();
            assert_eq!(parent.field_name.as_deref(), Some(identity.1), "{at}");
            assert_eq!(parent.raw_bits.as_deref(), Some(pack(&bits).as_slice()));
            assert_eq!(stats.array_leaf_decode_errors, 0, "{at}");
            if admitted.admits(route) {
                if !expanded.contains(&route) {
                    expanded.push(route);
                }
                assert_eq!(records.fields.len(), 2, "{at}");
                let child = &records.fields[0];
                assert!(
                    child.value_i64().is_some()
                        || child.value_f64().is_some()
                        || child.value_bool().is_some(),
                    "{at}: the admitted child is typed"
                );
            } else {
                assert_eq!(records.fields.len(), 1, "{at}");
                assert_eq!(stats.array.fields_emitted, 0, "{at}");
            }
        }
    }
    // Not vacuous: each of the fifteen flattened routes expanded on some
    // branch, and the run with no branch kept every one of them raw.
    assert_eq!(expanded.len(), 15, "{expanded:?}");
}

/// Every flattened route keeps only its raw parent when the group, parent
/// or checksum differs, and when its exact window has 8 bits too many or
/// too few, which must also move a walker diagnostic.
#[test]
fn measured_routes_refuse_changed_identity_and_inexact_windows() {
    for route in MeasuredArrayRoute::ALL {
        let Some(((group, parent, checksum), leaf, valid)) = case_for(route) else {
            continue;
        };
        let other_group = format!("{group}Other");
        let mut extra = valid.clone();
        extra.extend([false; 8]);
        let cut = valid[..valid.len() - 8].to_vec();
        // FocusProjectiles is inherited by every character PC, so its
        // group is deliberately not part of the identity; the parent name
        // and checksum cases still refuse it.
        let mut cases = vec![
            ((group, "Other", checksum), &valid, false),
            ((group, parent, checksum + 1), &valid, false),
            ((group, parent, checksum), &extra, true),
            ((group, parent, checksum), &cut, true),
        ];
        if single_object_array_spec(route).is_none() {
            cases.insert(0, ((other_group.as_str(), parent, checksum), &valid, false));
        }
        for (identity, bits, inexact) in cases {
            let branch = if route == MeasuredArrayRoute::FocusProjectiles {
                FOCUS_BUILD
            } else {
                MEASURED_BUILD
            };
            let (records, stats) = export_array(identity, &[leaf], bits, Some(branch));
            let at = format!("{route:?} {identity:?} {} bits", bits.len());
            assert_eq!(records.fields.len(), 1, "{at}");
            assert_eq!(
                records.fields[0].raw_bits.as_deref(),
                Some(pack(bits).as_slice()),
                "{at}"
            );
            assert_eq!(stats.tracked_rewards_opaque_empty_variants, 0, "{at}");
            assert_eq!(stats.active_blinds_empty_trailers, 0, "{at}");
            assert_eq!(stats.visible_character_overrides_empty_trailers, 0, "{at}");
            if inexact {
                assert!(
                    stats.array.unconsumed_root_bits > 0
                        || stats.array.errors > 0
                        || stats.array.implicit_terminations > 0,
                    "{at}: {stats:?}"
                );
            } else {
                assert_eq!(stats.array.fields_emitted, 0, "{at}");
            }
        }
    }
}

/// A leaf no rule types stays an exact raw child on every admitted route
/// (ActiveBlinds refuses the whole array instead), beside its raw parent.
#[test]
fn an_untyped_leaf_on_an_admitted_route_stays_raw() {
    for route in MeasuredArrayRoute::ALL {
        let Some((identity, _, _)) = case_for(route) else {
            continue;
        };
        if route.requires_exact_members() || single_object_array_spec(route).is_some() {
            continue;
        }
        let bits = one_leaf(19, &[true, false, true]);
        let (records, stats) = export_array(
            identity,
            &[(19, "Unlisted", 0)],
            &bits,
            Some(MEASURED_BUILD),
        );
        assert_eq!(records.fields.len(), 2, "{route:?}");
        let child = &records.fields[0];
        assert_eq!(child.raw_bits.as_deref(), Some([5].as_slice()), "{route:?}");
        assert_eq!(values(child), (None, None, None, None), "{route:?}");
        assert_eq!(
            records.fields[1].raw_bits.as_deref(),
            Some(pack(&bits).as_slice())
        );
        assert_eq!(stats.array.fields_emitted, 1, "{route:?}");
        assert_eq!(stats.tracked_rewards_opaque_empty_variants, 0);
    }
}

/// An array of `(index, handle, payload)` elements under `capacity`, with
/// the explicit element and root terminators.
fn elements(capacity: u32, items: &[(u32, u32, Vec<bool>)]) -> Vec<bool> {
    let mut bits = Vec::new();
    bits.int_packed(capacity);
    for (index, handle, payload) in items {
        for value in [index + 1, handle + 1, payload.len() as u32] {
            bits.int_packed(value);
        }
        bits.extend_from_slice(payload);
        bits.int_packed(0);
    }
    bits.int_packed(0);
    bits
}

fn packed(value: u32) -> Vec<bool> {
    let mut bits = Vec::new();
    bits.int_packed(value);
    bits
}

const ABILITY_GROUP: &str =
    "/Game/Characters/_Core/Comp_AbilityStatisticsReplicator.Comp_AbilityStatisticsReplicator_C";
const EFFECT_NAME: &str = "EffectLocations_43_87E1E5154C2FB9C8A2D7FABF07AB5AF2";

fn vector_bits(vector: [f64; 3]) -> Vec<bool> {
    unpack(
        &vector
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect::<Vec<u8>>(),
    )
}

/// One `AbilityCastsThisRound` element whose `EffectLocations` container
/// (handle 9) holds `container`, exported on `branch` with the container
/// and element declared under `name` and `checksums`.
fn effect_locations_export(
    container: &[bool],
    branch: &str,
    name: &str,
    checksums: (u32, u32),
) -> (RecordBuffers, ExportStats) {
    export_array(
        (ABILITY_GROUP, "AbilityCastsThisRound", 0),
        &[(9, name, checksums.0), (10, name, checksums.1)],
        &one_leaf(9, container),
        Some(branch),
    )
}

#[test]
fn effect_locations_type_each_vector_only_on_admitting_branches() {
    let container = elements(
        2,
        &[
            (0, 10, vector_bits([1.5, -2.0, 3.25])),
            (1, 10, vector_bits([0.0, 0.5, 1.0])),
        ],
    );
    let checksums = (4_177_120_669, 157_437_919);
    for (branch, children) in [
        ("++Ares-Core+release-13.05", 2),
        ("++Ares-Core+release-11.06", 2),
        ("++Ares-Core+release-china-13.11", 2),
        ("++Ares-Core+release-12.10", 0),
        ("++Ares-Core+release-13.00", 0),
    ] {
        let (records, stats) = effect_locations_export(&container, branch, EFFECT_NAME, checksums);
        assert_eq!(
            stats.route_children_ability_effect_locations, children as u64,
            "{branch}"
        );
        assert_eq!(stats.array.errors, 0, "{branch}");
        assert_eq!(stats.array_leaf_decode_errors, 0, "{branch}");
        // The raw container row and the raw parent always remain.
        assert_eq!(records.fields.len(), children + 2, "{branch}");
        let container_row = &records.fields[0];
        assert_eq!(
            container_row.field_name.as_deref(),
            Some("AbilityCastsThisRound[0].EffectLocations_43_87E1E5154C2FB9C8A2D7FABF07AB5AF2"),
            "{branch}"
        );
        assert_eq!(container_row.bit_count, container.len() as u32, "{branch}");
        if children > 0 {
            for (index, row) in records.fields[1..3].iter().enumerate() {
                assert_eq!(
                    row.field_name
                        .as_deref()
                        .map(|name| name.rsplit_once('.').unwrap().1),
                    Some(format!("{EFFECT_NAME}[{index}]").as_str()),
                    "{branch}"
                );
                assert_eq!(row.bit_count, 192, "{branch}");
                let element = [[1.5_f64, -2.0, 3.25], [0.0, 0.5, 1.0]][index];
                let bytes = element.map(f64::to_le_bytes).concat();
                assert_eq!(row.raw_bits.as_deref(), Some(&bytes[..]), "{branch}");
                let typed = vrf_decode::decode_field(FieldType::VectorDouble, &bytes, 192).unwrap();
                assert_eq!(
                    row.value_str(),
                    typed.into_columns().3.as_deref(),
                    "{branch}"
                );
            }
        }
    }
}

#[test]
fn effect_locations_require_the_measured_component() {
    // The script class can carry the outer array. Only the measured
    // Blueprint declares the nested vector layout.
    let container = elements(1, &[(0, 10, vector_bits([1.0, 2.0, 3.0]))]);
    let bits = one_leaf(9, &container);
    let (records, stats) = export_array(
        (
            "/Script/ShooterGame.Comp_AbilityStatisticsReplicator",
            "AbilityCastsThisRound",
            0,
        ),
        &[
            (9, EFFECT_NAME, 4_177_120_669),
            (10, EFFECT_NAME, 157_437_919),
        ],
        &bits,
        Some("++Ares-Core+release-13.05"),
    );
    assert_eq!(stats.route_children_ability_effect_locations, 0);
    assert_eq!(records.fields.len(), 2);
    assert_eq!(
        records.fields[0].raw_bits.as_deref(),
        Some(pack(&container).as_slice())
    );
    assert_eq!(
        records.fields[1].raw_bits.as_deref(),
        Some(pack(&bits).as_slice())
    );
}

#[test]
fn effect_locations_refuse_changed_declarations_and_shapes() {
    let branch = "++Ares-Core+release-13.05";
    let good = elements(1, &[(0, 10, vector_bits([1.0, 2.0, 3.0]))]);
    let checksums = (4_177_120_669, 157_437_919);
    // Declaration: another name or either checksum changed.
    for (name, checksums) in [
        (
            "EffectLocations_44_87E1E5154C2FB9C8A2D7FABF07AB5AF2",
            checksums,
        ),
        (EFFECT_NAME, (checksums.0 + 1, checksums.1)),
        (EFFECT_NAME, (checksums.0, checksums.1 + 1)),
    ] {
        let (records, stats) = effect_locations_export(&good, branch, name, checksums);
        assert_eq!(records.fields.len(), 2, "{name} {checksums:?}");
        assert_eq!(stats.route_children_ability_effect_locations, 0);
    }
    // Shape: a non-finite component, a short vector, an unknown member
    // handle, a duplicate index and a leftover byte keep the raw
    // container alone and move a diagnostic.
    let mut leftover = good.clone();
    leftover.extend([false; 8]);
    let cases = [
        (
            "nan",
            elements(1, &[(0, 10, vector_bits([f64::NAN, 2.0, 3.0]))]),
        ),
        ("short", elements(1, &[(0, 10, vec![false; 96])])),
        (
            "unknown_member",
            elements(1, &[(0, 11, vector_bits([1.0, 2.0, 3.0]))]),
        ),
        (
            "duplicate_index",
            elements(
                2,
                &[
                    (0, 10, vector_bits([1.0, 2.0, 3.0])),
                    (0, 10, vector_bits([4.0, 5.0, 6.0])),
                ],
            ),
        ),
        ("leftover", leftover),
    ];
    for (case, container) in cases {
        let (records, stats) = effect_locations_export(&container, branch, EFFECT_NAME, checksums);
        assert_eq!(records.fields.len(), 2, "{case}");
        assert_eq!(stats.route_children_ability_effect_locations, 0, "{case}");
        assert!(
            stats.array.errors
                + stats.array_leaf_decode_errors
                + stats.array.unconsumed_nested_bits
                + stats.array.unconsumed_root_bits
                + stats.array.implicit_terminations
                > 0,
            "{case}: a refused window must move a diagnostic: {stats:?}"
        );
    }
}

/// An empty delta with exactly one extra zero IntPacked after its index
/// terminator is spared, counted, and emits no vector rows; any other
/// trailer or a non-empty array is not.
#[test]
fn effect_locations_spare_only_the_measured_empty_trailer() {
    let branch = "++Ares-Core+release-13.05";
    let checksums = (4_177_120_669, 157_437_919);
    let empty_with_trailer = unpack(&[2, 0, 0]);
    let (records, stats) =
        effect_locations_export(&empty_with_trailer, branch, EFFECT_NAME, checksums);
    assert_eq!(stats.ability_effect_locations_empty_trailers, 1);
    assert_eq!(stats.array.errors, 0);
    assert_eq!(stats.array_leaf_decode_errors, 0);
    assert_eq!(stats.route_children_ability_effect_locations, 0);
    assert_eq!(records.fields.len(), 2);
    assert_eq!(records.fields[0].bit_count, 24);

    // Not admitted: the byte is left to the raw rows and nothing counts.
    let (_, stats) = effect_locations_export(
        &empty_with_trailer,
        "++Ares-Core+release-12.10",
        EFFECT_NAME,
        checksums,
    );
    assert_eq!(stats.ability_effect_locations_empty_trailers, 0);

    for (case, bytes) in [
        ("two_zero_bytes", vec![2u8, 0, 0, 0]),
        ("nonzero_trailer", vec![2, 0, 1]),
        ("no_trailer", vec![2, 0]),
    ] {
        let (_, stats) = effect_locations_export(&unpack(&bytes), branch, EFFECT_NAME, checksums);
        assert_eq!(stats.ability_effect_locations_empty_trailers, 0, "{case}");
    }
    let mut nonempty = elements(1, &[(0, 10, vector_bits([1.0, 2.0, 3.0]))]);
    nonempty.extend([false; 8]);
    let (_, stats) = effect_locations_export(&nonempty, branch, EFFECT_NAME, checksums);
    assert_eq!(stats.ability_effect_locations_empty_trailers, 0);
}

#[test]
fn selected_v2_words_a_to_d_are_int32_at_exactly_32_bits() {
    let word = unpack(&(-5i32).to_le_bytes());
    for (handle, name, checksum) in [
        (9, "A", 3_055_317_389),
        (10, "B", 3_032_643_242),
        (11, "C", 3_044_510_647),
        (12, "D", 2_977_855_716),
    ] {
        let (records, stats) = export_array(
            (SELECTED_GROUP, SELECTED_PARENT, SELECTED_CHECKSUM),
            &[(handle, name, checksum)],
            &one_leaf(handle, &word),
            Some(MEASURED_BUILD),
        );
        assert_eq!(records.fields[0].value_i64(), Some(-5), "{name}");
        assert_eq!(stats.array_leaf_decode_errors, 0, "{name}");
        // Another width, name or checksum stays raw.
        for (wrong_name, wrong_checksum, payload) in [
            (name, checksum, unpack(&[1, 0])),
            ("Other", checksum, word.clone()),
            (name, checksum + 1, word.clone()),
        ] {
            let (records, _) = export_array(
                (SELECTED_GROUP, SELECTED_PARENT, SELECTED_CHECKSUM),
                &[(handle, wrong_name, wrong_checksum)],
                &one_leaf(handle, &payload),
                Some(MEASURED_BUILD),
            );
            assert_eq!(
                records.fields[0].value_i64(),
                None,
                "{wrong_name}/{wrong_checksum}/{} bits",
                payload.len()
            );
        }
    }
}

#[test]
fn combat_report_hud_config_is_an_object_net_guid() {
    let group = "/Game/GameModes/Bomb/Bomb_CombatReportComponent.Bomb_CombatReportComponent_C";
    let mut hud = Vec::new();
    hud.int_packed(700);
    let reports = one_leaf(6, &hud);
    let bits = one_leaf(4, &reports);
    let (records, stats) = export_array(
        (group, "Rounds", 0),
        &[(4, "Reports", 385_022_507), (6, "HUDConfig", 0)],
        &bits,
        None,
    );
    let hud_row = records
        .fields
        .iter()
        .find(|row| row.field_name.as_deref() == Some("Rounds[0].Reports[0].HUDConfig"))
        .expect("the HUDConfig child");
    assert_eq!(hud_row.value_i64(), Some(700));
    assert_eq!(stats.array_leaf_decode_errors, 0);
    // Another group keeps the same name untyped.
    let (records, _) = export_array(
        (
            "/Game/GameModes/Bomb/Other_CombatReportComponent.Other_CombatReportComponent_C",
            "Rounds",
            0,
        ),
        &[(4, "Reports", 385_022_507), (6, "HUDConfig", 0)],
        &bits,
        None,
    );
    let hud_row = records
        .fields
        .iter()
        .find(|row| row.field_name.as_deref() == Some("Rounds[0].Reports[0].HUDConfig"))
        .expect("the HUDConfig child");
    assert_eq!(hud_row.value_i64(), None);
}

/// A CombatReport class with no overlay entries: every leaf is typed by
/// the fallback or not at all.
const OTHER_COMBAT: &str =
    "/Game/GameModes/Bomb/Other_CombatReportComponent.Other_CombatReportComponent_C";

/// The value of the row named `name`, after checking it was emitted.
fn child<'a>(records: &'a RecordBuffers, name: &str) -> &'a FieldRecord {
    records
        .fields
        .iter()
        .find(|row| row.field_name.as_deref() == Some(name))
        .unwrap_or_else(|| panic!("no row {name}"))
}

#[test]
fn combat_report_13_10_hits_at_a_legacy_damage_handle_is_not_a_float() {
    // 13.10 moved Hits to 47, the legacy handle of the float Damage.
    let regions = one_leaf(47, &unpack(&3i32.to_le_bytes()));
    let dealt = one_leaf(45, &regions);
    let interactions = one_leaf(26, &dealt);
    let reports = one_leaf(10, &interactions);
    let bits = one_leaf(4, &reports);
    let (records, stats) = export_array(
        (OTHER_COMBAT, "Rounds", 0),
        &[
            (4, "Reports", 385_022_507),
            (10, "Interactions", 1_722_537_436),
            (26, "DealtIteractions", 2_666_639_944),
            (45, "RegionalDamageInteractions", 1_079_137_736),
            (47, "Hits", 0),
        ],
        &bits,
        Some("++Ares-Core+release-13.10"),
    );
    let hits = child(
        &records,
        "Rounds[0].Reports[0].Interactions[0].DealtInteractions[0]\
         .RegionalDamageInteractions[0].Hits",
    );
    assert_eq!(values(hits), (None, None, None, None));
    assert_eq!(stats.array_leaf_decode_errors, 0);
}

#[test]
fn combat_report_fallback_needs_the_declared_legacy_name() {
    let word = unpack(&7i32.to_le_bytes());
    // Legacy handle 3 is RoundNum; another name there is another member.
    let (records, stats) = export_array(
        (OTHER_COMBAT, "Rounds", 0),
        &[(3, "SomethingElse", 0)],
        &one_leaf(3, &word),
        Some(MEASURED_BUILD),
    );
    let row = child(&records, "Rounds[0].SomethingElse");
    assert_eq!(values(row), (None, None, None, None));
    assert_eq!(stats.array_leaf_decode_errors, 0);

    // The legacy name types on either layout.
    for branch in [MEASURED_BUILD, "++Ares-Core+release-13.10"] {
        let (records, _) = export_array(
            (OTHER_COMBAT, "Rounds", 0),
            &[(3, "RoundNum", 0)],
            &one_leaf(3, &word),
            Some(branch),
        );
        assert_eq!(child(&records, "Rounds[0].RoundNum").value_i64(), Some(7));
    }

    // With no declared name, only the legacy layout vouches for the handle.
    for (branch, expected) in [
        (MEASURED_BUILD, Some(7)),
        ("++Ares-Core+release-13.10", None),
    ] {
        let (records, _) = export_array(
            (OTHER_COMBAT, "Rounds", 0),
            &[],
            &one_leaf(3, &word),
            Some(branch),
        );
        assert_eq!(
            child(&records, "Rounds[0]._h3").value_i64(),
            expected,
            "{branch}"
        );
    }
}

#[test]
fn combat_report_fallback_leaves_a_raw_overlay_entry_alone() {
    // The Bomb class keeps this container name Raw in the overlay; legacy
    // handle 45 is the Region byte.
    let (records, stats) = export_array(
        (
            "/Game/GameModes/Bomb/Bomb_CombatReportComponent.Bomb_CombatReportComponent_C",
            "Rounds",
            0,
        ),
        &[(45, "RegionalDamageInteractions", 1_079_137_736)],
        &one_leaf(45, &unpack(&[2u8])),
        Some(MEASURED_BUILD),
    );
    let row = child(&records, "Rounds[0].RegionalDamageInteractions");
    assert_eq!(values(row), (None, None, None, None));
    assert_eq!(stats.array_leaf_decode_errors, 0);
}

/// The nested array has a complete leaf followed by a second handle
/// whose payload width is cut off at the nested window boundary.
#[test]
fn malformed_nested_arrays_keep_only_the_raw_parent() {
    let combat = "/Game/GameModes/Bomb/Bomb_CombatReportComponent.Bomb_CombatReportComponent_C";
    for (group, name, nested, leaf) in [
        (combat, "Rounds", 4, 5),
        (ABILITY_GROUP, "AbilityCastsThisRound", 13, 14),
    ] {
        let mut inner = one_leaf(leaf, &unpack(&7u32.to_le_bytes()));
        inner.truncate(inner.len() - 16); // Remove both terminators.
        inner.int_packed(leaf + 2);
        let outer = one_leaf(nested, &inner);
        let slots = [
            (4, "Reports", 385_022_507),
            (13, "Effects_16_X", 4_212_215_710),
            (14, "Statistic_2_X", 1_046_360_960),
        ];
        let (rows, stats) = export_array((group, name, 0), &slots, &outer, None);
        assert_eq!(stats.array.errors, 1, "{name}");
        assert_eq!(stats.array.fields_emitted, 1, "attempted leaf");
        assert_eq!(stats.fields_emitted, 1, "only the parent of {name}");
        assert_eq!(rows.fields.len(), 1);
        assert_eq!(rows.fields[0].field_name.as_deref(), Some(name));
        assert_eq!(
            rows.fields[0].raw_bits.as_deref(),
            Some(pack(&outer).as_slice())
        );
    }
}

#[test]
fn property_routes_type_every_element_at_the_measured_widths() {
    // 5 is one byte, 700 two, 70,000 three.
    for (route, (identity, member), widths) in [
        (
            MeasuredArrayRoute::VisibleCharacterOverrides,
            VISIBLE,
            vec![700, 70_000],
        ),
        (
            MeasuredArrayRoute::AuthUsingCharacters,
            AUTH_USING,
            vec![700, 70_000],
        ),
        (
            MeasuredArrayRoute::SpawnedAttributes,
            SPAWNED,
            vec![5, 700, 70_000],
        ),
    ] {
        let items: Vec<_> = widths
            .iter()
            .enumerate()
            .map(|(i, value)| (i as u32 * 3, member.0, packed(*value)))
            .collect();
        let bits = elements(10, &items);
        let (records, stats) = export_array(identity, &[member], &bits, Some(MEASURED_BUILD));
        let at = format!("{route:?}");
        assert_eq!(records.fields.len(), widths.len() + 1, "{at}");
        for (i, value) in widths.iter().enumerate() {
            let child = &records.fields[i];
            let want = format!("{}[{}].{}", identity.1, i * 3, member.1);
            assert_eq!(child.field_name.as_deref(), Some(want.as_str()), "{at}");
            assert_eq!(
                values(child),
                (Some(i64::from(*value)), None, None, None),
                "{at}"
            );
        }
        assert_eq!(
            records.fields.last().unwrap().raw_bits.as_deref(),
            Some(pack(&bits).as_slice()),
            "{at}"
        );
        assert_eq!(stats.array_leaf_decode_errors, 0, "{at}");
        assert!(stats.array.is_clean(), "{at}");
        let counted = [
            stats.route_children_visible_character_overrides,
            stats.route_children_auth_using_characters,
            stats.route_children_spawned_attributes,
        ];
        let want = [
            u64::from(route == MeasuredArrayRoute::VisibleCharacterOverrides),
            u64::from(route == MeasuredArrayRoute::AuthUsingCharacters),
            u64::from(route == MeasuredArrayRoute::SpawnedAttributes),
        ];
        assert_eq!(counted, want.map(|n| n * widths.len() as u64), "{at}");
    }
}

#[test]
fn property_routes_refuse_the_whole_array_for_one_unmeasured_leaf() {
    // 2,097,152 is a four-byte (32-bit) reference: no route measured one.
    let four_bytes = packed(2_097_152);
    assert_eq!(four_bytes.len(), 32);
    for (identity, member) in [VISIBLE, AUTH_USING, SPAWNED] {
        let good = (0, member.0, packed(700));
        let at = identity.1;
        // A width no rule lists, after one that decodes.
        let bits = elements(4, &[good.clone(), (1, member.0, four_bytes.clone())]);
        let (records, stats) = export_array(identity, &[member], &bits, Some(MEASURED_BUILD));
        assert_eq!(records.fields.len(), 1, "{at}");
        assert_eq!(stats.array_leaf_decode_errors, 1, "{at}");
        assert_eq!(stats.array_leaf_refusals, 1, "{at}");
        // A handle the rules do not list.
        let bits = elements(4, &[good.clone(), (1, 19, packed(700))]);
        let (records, stats) = export_array(identity, &[member], &bits, Some(MEASURED_BUILD));
        assert_eq!(records.fields.len(), 1, "{at}");
        assert!(stats.array.errors > 0, "{at}");
        // The declaration at the leaf handle differs in name or checksum.
        let bits = elements(4, &[good.clone()]);
        for declared in [
            (member.0, "Other", member.2),
            (member.0, member.1, member.2 + 1),
        ] {
            let (records, stats) = export_array(identity, &[declared], &bits, Some(MEASURED_BUILD));
            assert_eq!(records.fields.len(), 1, "{at} {declared:?}");
            assert_eq!(stats.array_leaf_decode_errors, 1, "{at} {declared:?}");
            assert_eq!(stats.array_leaf_refusals, 1, "{at} {declared:?}");
        }
    }
}

#[test]
fn legacy_visibility_preserves_sparse_indices_clears_and_empty_updates() {
    let (identity, member) = VISIBLE;
    for branch in [
        "++Ares-Core+release-11.09",
        "++Ares-Core+release-12.06",
        "++Ares-Core+release-12.09",
    ] {
        let bits = elements(2, &[(1, member.0, packed(700))]);
        let (wrong, stats) = export_array_at(1, identity, &[member], &bits, Some(branch));
        assert_eq!(wrong.fields.len(), 1);
        assert_eq!(stats.array_leaf_refusals, 1);
        let (records, stats) = export_array(identity, &[member], &bits, Some(branch));
        assert_eq!(stats.route_children_visible_character_overrides, 1);
        assert_eq!(records.fields.len(), 2);
        assert_eq!(
            records.fields[0].field_name.as_deref(),
            Some("VisibleCharacterOverrides[1].VisibleCharacterOverrides")
        );
        assert_eq!(records.fields[0].value_i64(), Some(700));
        assert_eq!(
            records.fields[1].raw_bits.as_deref(),
            Some(pack(&bits).as_slice())
        );
        let (records, stats) = export_array(identity, &[], &elements(0, &[]), Some(branch));
        assert_eq!(records.fields.len(), 1);
        assert_eq!(stats.visible_character_overrides_empty_trailers, 0);
        assert!(stats.array.is_clean());
    }
    let mut bits = elements(2, &[]);
    bits.extend(packed(0));
    for expected in [1, 0] {
        let (_, stats) = export_array(identity, &[], &bits, Some("++Ares-Core+release-12.06"));
        assert_eq!(stats.visible_character_overrides_empty_trailers, expected);
        assert_eq!(stats.array.is_clean(), expected == 1);
        *bits.last_mut().unwrap() = true;
    }
}

#[test]
fn only_visible_overrides_spares_the_empty_delta_trailer() {
    // Capacity two, the index terminator, one extra zero byte.
    let mut shape = packed(2);
    shape.extend(packed(0));
    shape.extend(packed(0));
    assert_eq!(shape.len(), 24);
    let (identity, member) = VISIBLE;
    let (records, stats) = export_array(identity, &[member], &shape, Some(MEASURED_BUILD));
    assert_eq!(records.fields.len(), 1);
    assert_eq!(
        records.fields[0].raw_bits.as_deref(),
        Some(pack(&shape).as_slice()),
        "the parent keeps the spared byte"
    );
    assert_eq!(stats.visible_character_overrides_empty_trailers, 1);
    assert_eq!(stats.active_blinds_empty_trailers, 0);
    assert_eq!(stats.route_children_visible_character_overrides, 0);
    assert!(stats.array.is_clean());
    // A nonzero byte is refused and spared nowhere.
    let mut nonzero = packed(2);
    nonzero.extend(packed(0));
    nonzero.extend(packed(1));
    let (_, stats) = export_array(identity, &[member], &nonzero, Some(MEASURED_BUILD));
    assert_eq!(stats.visible_character_overrides_empty_trailers, 0);
    assert!(stats.array.errors > 0 || stats.array.unconsumed_root_bits > 0);
    // The other two property routes carry no such tolerance.
    for (identity, member) in [AUTH_USING, SPAWNED] {
        let (_, stats) = export_array(identity, &[member], &shape, Some(MEASURED_BUILD));
        assert_eq!(
            stats.visible_character_overrides_empty_trailers, 0,
            "{identity:?}"
        );
        assert_eq!(stats.active_blinds_empty_trailers, 0, "{identity:?}");
        assert!(stats.array.errors > 0, "{identity:?}");
    }
}

#[test]
fn new_routes_type_only_the_verified_leaf_windows() {
    let effects = |handle, resolved| {
        leaf_rule(
            LEAF_RULES,
            MeasuredArrayRoute::ServerActiveEffects,
            handle,
            0,
            None,
            None,
            resolved,
        )
    };
    assert_eq!(
        effects(33, Some(FieldType::Float)),
        LeafDecision::Typed(Leaf::Field(FieldType::Float))
    );
    assert_eq!(effects(33, Some(FieldType::Double)), LeafDecision::Refused);
    assert_eq!(
        effects(99, Some(FieldType::Float)),
        LeafDecision::Unmeasured
    );
}

#[test]
fn requested_ignore_actor_requires_exact_child_identity_and_non_raw_resolution() {
    let ignore = MeasuredArrayRoute::RequestedIgnoreActors;
    assert_eq!(
        typed(ignore, 5, "RequestedIgnoreActors", 3_344_674_359, None),
        Some(Leaf::Field(FieldType::ObjectNetGuid))
    );
    for (handle, name, checksum, resolved) in [
        (
            5,
            "RequestedIgnoreActors",
            3_344_674_359,
            Some(FieldType::Raw),
        ),
        (
            5,
            "RequestedIgnoreActors",
            3_344_674_359,
            Some(FieldType::Skip),
        ),
        (
            5,
            "RequestedIgnoreActors",
            3_344_674_359,
            Some(FieldType::Int32),
        ),
        (5, "Other", 3_344_674_359, None),
        (5, "RequestedIgnoreActors", 0, None),
        (4, "RequestedIgnoreActors", 3_344_674_359, None),
    ] {
        assert_eq!(typed(ignore, handle, name, checksum, resolved), None);
    }
}

#[test]
fn requested_ignore_actor_bad_packed_child_keeps_raw_rows_and_counts_error() {
    // 0xff is an unterminated IntPacked value: its continuation bit is
    // set, but the exact leaf window ends before another packed byte.
    let bits = one_leaf(5, &[true; 8]);
    let (records, stats) = export_array(
        (IGNORE_GROUP, "RequestedIgnoreActors", 1_063_739_204),
        &[(5, "RequestedIgnoreActors", 3_344_674_359)],
        &bits,
        Some(MEASURED_BUILD),
    );
    assert_eq!(records.fields.len(), 2);
    let child = &records.fields[0];
    assert_eq!(child.raw_bits.as_deref(), Some([0xff].as_slice()));
    assert_eq!(values(child), (None, None, None, None));
    let parent = &records.fields[1];
    assert_eq!(parent.raw_bits.as_deref(), Some(pack(&bits).as_slice()));
    assert_eq!(stats.array_leaf_decode_errors, 1);
}

/// `FloatValues` (9) and `ObjectValues` (17) are effect arrays: the effect
/// decoder's JSON, only under the declared name and checksum, and a blob
/// it refuses counts as a leaf error.
#[test]
fn measured_effect_value_arrays_render_as_effect_json() {
    let float = unpack(&[
        2, 2, 0x10, 0x20, 0x39, 4, 0x12, 0x40, 0, 0, 0x80, 0x3f, 0, 0,
    ]);
    let object = unpack(&[2, 2, 0x20, 0x20, 0x37, 4, 0x22, 0x20, 0x1d, 0x30, 0, 0]);
    let identity = (EFFECTS_GROUP, "ServerActiveEffects", 3_301_618_856);
    for (handle, name, checksum, payload, want, errors) in [
        (
            9,
            "FloatValues",
            3_597_032_544,
            &float,
            Some("[{\"tag\":284,\"value\":1}]"),
            0,
        ),
        (
            17,
            "ObjectValues",
            865_691_585,
            &object,
            Some("[{\"tag\":283,\"value\":3086}]"),
            0,
        ),
        (9, "FloatValues", 0, &float, None, 0),
        (17, "ObjectValues", 865_691_585, &float, None, 1),
    ] {
        let bits = one_leaf(handle, payload);
        let leaves = [(handle, name, checksum)];
        let (records, stats) = export_array(identity, &leaves, &bits, Some(MEASURED_BUILD));
        let child = &records.fields[0];
        assert_eq!(child.value_str(), want, "{name} {checksum}");
        assert_eq!(child.raw_bits.as_deref(), Some(pack(payload).as_slice()));
        assert_eq!(stats.array_leaf_decode_errors, errors, "{name} {checksum}");
    }
}

#[test]
fn measured_leaf_rules_are_unambiguous_even_with_wildcards() {
    for rules in [LEAF_RULES, NESTED_RULES] {
        for (i, rule) in rules.iter().enumerate() {
            for other in &rules[..i] {
                if (rule.0, rule.1) == (other.0, other.1) {
                    assert!(rule.2.is_some() && other.2.is_some() && rule.2 != other.2);
                }
            }
        }
    }
}

#[test]
fn refused_effect_leaves_stay_raw_and_count_separately_from_unmeasured_handles() {
    let identity = (EFFECTS_GROUP, "ServerActiveEffects", 3_301_618_856);
    let members = [
        (3, "Other", 1_129_645_208),     // name
        (4, "SourceID", 0),              // checksum
        (29, "249", 4_117_640_325),      // width
        (32, "Socket", 1_606_293_411),   // valid width, bad payload
        (33, "EffectID", 1_129_645_208), // overlay disagrees
        (35, "Other", 0),                // no rule
    ];
    let fields = [
        (3, vec![false; 64]),
        (4, vec![true; 9]),
        (29, vec![false; 191]),
        (32, vec![false; 9]),
        (33, vec![false; 32]),
        (35, vec![false; 8]),
    ];
    let bits = one_element(&fields);
    let run = |retain| {
        let mut rig = array_rig(0, identity, &members);
        let mut sink = rig.sink();
        sink.set_retain_rows(retain);
        sink.set_current_group_path(Arc::from(identity.0));
        sink.enable_measured_array_routes(MEASURED_BUILD);
        let raw = pack(&bits);
        let reader = BitReader::with_bit_len(&raw, bits.len() as u64).unwrap();
        sink.on_field(0, bits.len() as u32, reader);
        rig
    };
    let rows = run(true);
    assert_eq!(rows.stats.counters(), run(false).stats.counters());
    assert_eq!(rows.stats.route_children_server_active_effects, 6);
    assert_eq!(rows.stats.array_leaf_refusals, 4);
    assert_eq!(rows.stats.array_leaf_decode_errors, 1);
    assert_eq!(rows.records.fields.len(), 7);
    for ((_, raw), row) in fields.iter().zip(&rows.records.fields) {
        assert_eq!(values(row), (None, None, None, None));
        assert_eq!(row.raw_bits.as_deref(), Some(pack(raw).as_slice()));
    }
    assert_eq!(
        rows.records.fields[6].raw_bits.as_deref(),
        Some(pack(&bits).as_slice())
    );
}

#[test]
fn server_effect_rules_compare_each_name_to_its_own_checksum_and_width() {
    let rule = |handle, name, checksum, width, overlay| {
        leaf_rule(
            LEAF_RULES,
            MeasuredArrayRoute::ServerActiveEffects,
            handle,
            width,
            Some(name),
            Some(checksum),
            Some(overlay),
        )
    };
    for handle in [3, 4] {
        for (name, checksum, width, overlay) in [
            ("EffectID", 1_889_256_837, 64, FieldType::Int64),
            ("SourceID", 1_129_645_208, 9, FieldType::FName),
            ("EffectID", 1_129_645_208, 9, FieldType::Int64),
            ("SourceID", 1_889_256_837, 64, FieldType::FName),
            ("EffectID", 1_129_645_208, 64, FieldType::FName),
            ("SourceID", 1_889_256_837, 9, FieldType::Int64),
        ] {
            assert_eq!(
                rule(handle, name, checksum, width, overlay),
                LeafDecision::Refused
            );
        }
    }
    assert_eq!(
        rule(3, "SourceID", 1_889_256_837, 297, FieldType::FName),
        LeafDecision::Refused
    );
    assert_eq!(
        rule(32, "Socket", 1_606_293_411, 169, FieldType::FName),
        LeafDecision::Refused
    );
}

#[test]
fn server_effects_follow_names_across_swapped_handles_and_preserve_payloads() {
    let identity = (EFFECTS_GROUP, "ServerActiveEffects", 3_301_618_856);
    let named = |text: &str| {
        let mut bits = vec![false];
        bits.extend(unpack(&(text.len() as i32 + 1).to_le_bytes()));
        bits.extend(unpack(text.as_bytes()));
        bits.extend(unpack(&[0; 5]));
        bits
    };
    let indexed = || {
        let mut bits = vec![true];
        bits.int_packed(0);
        bits
    };
    for (id, source, source_bits, source_name) in [
        (
            3,
            4,
            named("DedicatedServerWorldSourceID"),
            "DedicatedServerWorldSourceID",
        ),
        (3, 4, indexed(), "0"),
        (4, 3, indexed(), "0"),
    ] {
        for socket in ["0", "abcd", "abcdefghijk", "abcdefghijklmnop"] {
            let members = [
                (id, "EffectID", 1_129_645_208),
                (source, "SourceID", 1_889_256_837),
                (29, "249", 4_117_640_325),
                (32, "Socket", 1_606_293_411),
            ];
            let mut fields = [
                (id, unpack(&i64::MIN.to_le_bytes())),
                (source, source_bits.clone()),
                (29, vector_bits([1.25, -0.0, 2.0])),
                (
                    32,
                    if socket == "0" {
                        indexed()
                    } else {
                        named(socket)
                    },
                ),
            ];
            fields.sort_by_key(|f| f.0);
            let bits = one_element(&fields);
            let (records, stats) = export_array(identity, &members, &bits, Some(MEASURED_BUILD));
            assert_eq!(records.fields.len(), 5);
            for ((handle, raw), row) in fields.iter().zip(&records.fields) {
                let want = match *handle {
                    29 => (None, None, None, Some("(1.25,-0,2)")),
                    32 => (None, None, None, Some(socket)),
                    h if h == source => (None, None, None, Some(source_name)),
                    _ => (Some(i64::MIN), None, None, None),
                };
                assert_eq!(values(row), want, "handle {handle}");
                assert_eq!(row.raw_bits.as_deref(), Some(pack(raw).as_slice()));
            }
            assert_eq!(
                records.fields[4].raw_bits.as_deref(),
                Some(pack(&bits).as_slice())
            );
            assert_eq!(stats.route_children_server_active_effects, 4);
            assert_eq!(stats.array_leaf_refusals, 0);
            assert_eq!(stats.array_leaf_decode_errors, 0);
        }
    }
}

#[test]
fn measured_effect_vectors_are_typed_without_a_top_level_overlay() {
    let payload: Vec<bool> = [1.25f64, -0.0, -2.5]
        .iter()
        .flat_map(|value| (0..64).map(move |bit| value.to_bits() & (1 << bit) != 0))
        .collect();
    for (handle, name) in [(30, "Translation"), (31, "Scale3D")] {
        let bits = one_leaf(handle, &payload);
        let (records, _) = export_array(
            (EFFECTS_GROUP, "ServerActiveEffects", 3_301_618_856),
            &[(handle, name, 0)],
            &bits,
            Some(MEASURED_BUILD),
        );
        assert_eq!(records.fields.len(), 2);
        assert_eq!(records.fields[0].value_str(), Some("(1.25,-0,-2.5)"));
    }
    let effects = MeasuredArrayRoute::ServerActiveEffects;
    let member = Some("DifferentMember");
    assert_eq!(
        leaf_rule(LEAF_RULES, effects, 30, 192, member, None, None),
        LeafDecision::Refused
    );
}

#[test]
fn array_routes_require_the_component_or_slot_class() {
    let bits = one_leaf(2, &unpack(&[10]));
    let mut unexpected = Vec::new();
    for (class, name) in [
        ("/Script/ShooterGame.MultiItemSlot", "MultiContents"),
        (
            "/Game/GameModes/Bomb/Bomb_CombatReportComponent.Bomb_CombatReportComponent_C",
            "Rounds",
        ),
        (ABILITY_GROUP, "AbilityCastsThisRound"),
    ] {
        for suffix in ["", "_ClassNetCache", ":SomeFunction", "Extra"] {
            let group = format!("{class}{suffix}");
            let (records, stats) = export_array((&group, name, 0), &[], &bits, None);
            let parent = records.fields.last().unwrap();
            assert_eq!(parent.field_name.as_deref(), Some(name));
            assert_eq!(parent.raw_bits.as_deref(), Some(pack(&bits).as_slice()));
            assert_eq!(parent.bit_count as usize, bits.len());
            if suffix.is_empty() {
                assert_eq!(records.fields.len(), 2, "{group}");
            } else if records.fields.len() != 1 || stats.array.fields_emitted != 0 {
                unexpected.push(group);
            }
        }
    }
    assert!(unexpected.is_empty(), "{unexpected:?}");
}

#[test]
fn multi_contents_duplicate_wire_index_keeps_only_raw_parent() {
    let identity = ("/Script/ShooterGame.MultiItemSlot", "MultiContents", 0);
    let duplicate = elements(
        3,
        &[(0, 2, packed(128)), (1, 2, packed(9)), (0, 2, packed(10))],
    );
    let (records, stats) = export_array(identity, &[], &duplicate, None);
    assert_eq!(records.fields.len(), 1);
    assert_eq!(
        records.fields[0].field_name.as_deref(),
        Some("MultiContents")
    );
    assert_eq!(
        records.fields[0].raw_bits.as_deref(),
        Some(pack(&duplicate).as_slice())
    );
    assert_eq!(stats.multi_contents_items_emitted, 0);
    assert_eq!(stats.array.fields_emitted, 3, "attempted leaves");
    assert_eq!(stats.array_leaf_decode_errors, 1);

    // A truncated terminator after the repeat is a framing refusal.
    let cut = &duplicate[..duplicate.len() - 1];
    let (records, stats) = export_array(identity, &[], cut, None);
    assert_eq!(records.fields.len(), 1);
    assert_eq!(
        records.fields[0].raw_bits.as_deref(),
        Some(pack(cut).as_slice())
    );
    assert_eq!(stats.array.fields_emitted, 3);
    assert_eq!(stats.array.errors, 1);
    assert_eq!(stats.array_leaf_decode_errors, 0);

    let reordered = elements(
        3,
        &[(2, 2, packed(128)), (0, 2, packed(9)), (1, 2, packed(10))],
    );
    let (records, stats) = export_array(identity, &[], &reordered, None);
    assert_eq!(records.fields.len(), 4);
    assert_eq!(
        records.fields[0].field_name.as_deref(),
        Some("MultiContents[2]")
    );
    assert_eq!(stats.multi_contents_items_emitted, 3);
    assert_eq!(stats.array_leaf_decode_errors, 0);
}

#[test]
fn multi_contents_requires_its_array_terminator_and_keeps_sparse_index() {
    let identity = ("/Script/ShooterGame.MultiItemSlot", "MultiContents", 0);
    let mut missing = Vec::new();
    for value in [1, 1, 3, 8, 5, 0] {
        missing.int_packed(value);
    }
    let mut sparse = Vec::new();
    for value in [3, 2, 3, 16, 5150, 0, 0] {
        sparse.int_packed(value);
    }
    let run = |retain| {
        let mut rig = array_rig(0, identity, &[]);
        let mut sink = rig.sink();
        sink.set_retain_rows(retain);
        sink.set_current_group_path(Arc::from(identity.0));
        // A bad walk must not suppress a later well-framed delta.
        for bits in [&missing, &sparse] {
            let raw = pack(bits);
            let reader = BitReader::with_bit_len(&raw, bits.len() as u64).unwrap();
            sink.on_field(0, bits.len() as u32, reader);
        }
        rig
    };
    let (rows, checked) = (run(true), run(false));
    assert!(checked.records.fields.is_empty());
    assert_eq!(checked.stats.counters(), rows.stats.counters());
    let fields = rows.records.fields;
    assert_eq!(fields.len(), 3);
    assert_eq!(fields[0].field_name.as_deref(), Some("MultiContents"));
    assert_eq!(
        fields[0].raw_bits.as_deref(),
        Some(pack(&missing).as_slice())
    );
    assert_eq!(fields[1].field_name.as_deref(), Some("MultiContents[1]"));
    assert_eq!(fields[1].value_i64(), Some(5150));
    assert_eq!(
        fields[2].raw_bits.as_deref(),
        Some(pack(&sparse).as_slice())
    );
    assert_eq!(rows.stats.multi_contents_items_emitted, 1);
    assert_eq!(rows.stats.array.implicit_terminations, 1);
    assert_eq!(rows.stats.array.fields_emitted, 2, "attempted leaves");
    assert_eq!(rows.stats.array.errors, 0);
}

#[test]
fn declared_names_preserves_sparse_slots_beyond_inline_storage() {
    let mut group = NetFieldExportGroup::new("Sparse".into(), 7, 130);
    for (handle, name) in [(2, "Alpha"), (127, "NearTail"), (129, "Tail")] {
        assert!(group.set_field(vrf_schema::NetFieldExport {
            handle,
            compatible_checksum: handle,
            name: name.into(),
        }));
    }
    let names = declared_names(Some(&group));
    assert_eq!(declared_at(&names, 2), Some("Alpha"));
    assert_eq!(declared_at(&names, 127), Some("NearTail"));
    assert_eq!(declared_at(&names, 129), Some("Tail"));
    for hole in [0, 1, 126, 128] {
        assert_eq!(declared_at(&names, hole), None, "hole {hole}");
    }
    assert_eq!(declared_at(&names, 130), None);
    let unknown = declared_names(None);
    assert!(unknown.is_empty());
    assert_eq!(declared_at(&unknown, 0), None);
}

#[test]
fn schema_checks_precede_descent_even_for_an_empty_nested_array() {
    let mut empty = Vec::new();
    empty.int_packed(0).int_packed(0);
    let reports = one_leaf(6, &packed(700));
    for inner in [&empty, &reports] {
        for declaration in [
            None,
            Some((4, "Other", 385_022_507)),
            Some((4, "Reports", 7)),
        ] {
            let mut slots = vec![(6, "HUDConfig", 0)];
            slots.extend(declaration);
            let bits = one_leaf(4, inner);
            let (records, stats) = export_array(
                (OTHER_COMBAT, "Rounds", 0),
                &slots,
                &bits,
                Some(MEASURED_BUILD),
            );
            assert_eq!(stats.array_leaf_refusals, 1, "{declaration:?}");
            assert_eq!(stats.array_leaf_decode_errors, 1);
            assert_eq!(records.fields.len(), 1);
            assert_eq!(
                records.fields[0].raw_bits.as_deref(),
                Some(pack(&bits).as_slice())
            );
        }
    }
    let (records, stats) = export_array(
        (OTHER_COMBAT, "Rounds", 0),
        &[(4, "Reports", 385_022_507)],
        &one_leaf(4, &[]),
        Some(MEASURED_BUILD),
    );
    assert_eq!(stats.array.implicit_terminations, 1);
    assert_eq!(records.fields.len(), 1);
}

#[test]
fn combat_participants_require_their_live_declaration_and_interaction_depth() {
    let group = "/Game/GameModes/Bomb/Bomb_CombatReportComponent.Bomb_CombatReportComponent_C";
    let mut subject = Vec::new();
    subject.fstring("synthetic");
    let mut team = Vec::new();
    team.bit(false).fstring("Red").i32(0);
    let participants = one_element(&[(11, subject), (12, team)]);
    let proper = one_leaf(4, &one_leaf(10, &participants));
    for mutation in 0..5 {
        let mut members = [
            (4, "Reports", 385_022_507),
            (10, "Interactions", 1_722_537_436),
            (11, "ParticipantSubject", 1_665_285_997),
            (12, "ParticipantTeamName", 857_091_899),
        ];
        let mut bits = &proper;
        match mutation {
            0 => {}
            1 => members[2].2 ^= 1,
            2 => members[3].2 ^= 1,
            3 => members[3].1 = "Other",
            _ => bits = &participants,
        }
        let (records, stats) = export_array_at(
            2,
            (group, "Rounds", 3_363_157_907),
            &members,
            bits,
            Some(MEASURED_BUILD),
        );
        let parent = records.fields.last().unwrap();
        assert_eq!(parent.raw_bits.as_deref(), Some(pack(bits).as_slice()));
        if mutation == 0 {
            assert_eq!(records.fields.len(), 3);
            assert_eq!(records.fields[0].value_str(), Some("synthetic"));
            assert_eq!(records.fields[1].value_str(), Some("Red"));
            assert_eq!(stats.array_leaf_refusals, 0);
        } else {
            assert_eq!(records.fields.len(), 1, "mutation {mutation}");
            assert_eq!(stats.array_leaf_refusals, 1 + u64::from(mutation == 4));
            assert_eq!(stats.array_leaf_decode_errors, 1);
        }
    }
}
