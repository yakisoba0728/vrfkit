//! Additive decoders for two payload shapes the field stream hands over whole:
//! the parent row keeps its `raw_bits` and is emitted either way, these only
//! add rows, and a decoder that fails leaves the export as it would have been.
//!
//! - **Flattened arrays.** UE flattens a `TArray` element's members onto
//!   consecutive handles of the enclosing group, whose net field exports name
//!   them; `decode_struct_array` walks that, and this module types the leaves.
//! - **Struct blobs.** `RoundResults`, `TeamEconomy` and `RoundInfos`, opaque
//!   to the overlay, have dedicated decoders in `vrf-decode`.

use smallvec::SmallVec;
use vrf_bitio::BitReader;
use vrf_decode::{
    ABILITY_CASTS_SCHEMA, ArrayDecodeStats, COMBAT_ROUNDS_SCHEMA, COMBAT_ROUNDS_SCHEMA_1310,
    EffectArrayKind, FieldType, FlattenedField, GroupHashState, StructArrayDecoder, structs,
};
use vrf_schema::NetFieldExportGroup;

use vrf_export::FieldValue;

use super::intern::push_u32;
use super::{ArrayDecoders, ExportSink, ExportStats, FieldValues, MeasuredArrayRoute, TABLE};
use crate::groups::{BOMB_GAME_STATE, OWNER_EXCLUSIVE_PLAYER_INFO};

// Stage just one container. Only a fully typed set can follow its raw row.
type NestedMembers<'a> = SmallVec<[(&'a FlattenedField, &'a str, FieldValue); 4]>;

/// Over 99% of the declaration lists on the reference builds fit inline.
/// Larger groups keep all their slots, including unnamed gaps.
type DeclaredNames<'g> = SmallVec<[Option<&'g str>; 128]>;

/// What the replay declares at `handle`.
fn declared_at<T: Copy>(slots: &[Option<T>], handle: u32) -> Option<T> {
    slots.get(handle as usize).copied().flatten()
}

/// How a measured-route leaf is typed.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Leaf {
    Field(FieldType),
    /// KillData `WeaponTheme`: an FString that must carry its null terminator.
    WeaponTheme,
    /// An `FEffectData*` array, as the RPC parameters of the same name.
    Effect(EffectArrayKind),
    /// A raw container whose own array is typed by [`NESTED_RULES`].
    Nested,
}

/// What the overlay may say about a leaf a rule types.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Overlay {
    NoEntry,
    NoneOrSame,
    SameType,
    /// Exactly `Raw`: a descriptor kept raw in the table that the rule reads.
    RawEntry,
}

/// `(route, handle, declared name, declared checksum, leaf, overlay, widths)`.
/// A leaf is typed only when every column matches; `None` and `&[]` leave that
/// column unchecked. Anything else stays an exact raw child.
type LeafRule = (
    MeasuredArrayRoute,
    u32,
    Option<&'static str>,
    Option<u32>,
    Leaf,
    Overlay,
    &'static [u32],
);

/// The leaf windows the measured routes type: wire types measured across the
/// corpus, not the values' meaning or units.
#[rustfmt::skip]
const LEAF_RULES: &[LeafRule] = {
    use FieldType::{Bool, Byte, EnumByte, FName, FTextTree, Float, Int32, Int64, ObjectNetGuid, UInt32, UniqueNetIdRepl, VectorDouble};
    use EffectArrayKind::{Float as Floats, Object as Objects};
    use Leaf::{Effect, Field, Nested, WeaponTheme};
    use MeasuredArrayRoute::*;
    use Overlay::*;
    &[
        (AllPlayersObfuscatedPlayerInformation, 48, Some("SubjectUniqueId"), Some(436_080_552), Field(UniqueNetIdRepl), NoneOrSame, &[408]),
        (AllPlayersObfuscatedPlayerInformation, 49, None, None, Field(Bool), SameType, &[]),
        (AllPlayersObfuscatedPlayerInformation, 50, None, None, Field(EnumByte), SameType, &[]),
        (TrackedRewards, 28, Some("RewardName"), Some(1_337_472_711), Field(FName), SameType, &[]),
        (TrackedRewards, 29, Some("LocalizedRewardName"), Some(483_770_233), Field(FTextTree), RawEntry, &[]),
        (TrackedRewards, 30, Some("InstancesOfReward"), Some(2_922_243_316), Field(Int32), SameType, &[]),
        (TrackedRewards, 31, Some("RewardGrantStrategy"), Some(3_589_631_714), Field(EnumByte), SameType, &[]),
        (TrackedRewards, 32, Some("Source"), Some(1_118_571_008), Field(EnumByte), SameType, &[]),
        (SelectedV2, 3, Some("EquippableDataAsset"), Some(1_793_937_854), Field(ObjectNetGuid), NoneOrSame, &[]),
        (SelectedV2, 4, Some("EquippableSkinDataAsset"), Some(3_765_038_216), Field(ObjectNetGuid), NoneOrSame, &[]),
        (SelectedV2, 5, Some("EquippableSkinLevelDataAsset"), Some(603_923_741), Field(ObjectNetGuid), NoneOrSame, &[]),
        (SelectedV2, 6, Some("EquippableSkinChromaDataAsset"), Some(3_166_589_204), Field(ObjectNetGuid), NoneOrSame, &[]),
        (SelectedV2, 7, Some("EquippableCharmDataAsset"), Some(3_345_806_642), Field(ObjectNetGuid), NoneOrSame, &[]),
        (SelectedV2, 8, Some("EquippableCharmLevelDataAsset"), Some(1_087_985_310), Field(ObjectNetGuid), NoneOrSame, &[]),
        // The four words of an `FGuid`. Declared `int32`: the four checksums imply
        // one parent seed only under the int32 spelling (uint32 implies four).
        (SelectedV2, 9, Some("A"), Some(3_055_317_389), Field(Int32), NoneOrSame, &[32]),
        (SelectedV2, 10, Some("B"), Some(3_032_643_242), Field(Int32), NoneOrSame, &[32]),
        (SelectedV2, 11, Some("C"), Some(3_044_510_647), Field(Int32), NoneOrSame, &[32]),
        (SelectedV2, 12, Some("D"), Some(2_977_855_716), Field(Int32), NoneOrSame, &[32]),
        (SelectedV2, 13, Some("EquippableAttachments"), Some(3_137_596_882), Nested, NoEntry, &[]),
        (KillData, 3, Some("Victim"), Some(3_990_035_472), Field(ObjectNetGuid), NoneOrSame, &[]),
        (KillData, 4, Some("KillingEquippableClass"), Some(2_071_131_011), Field(ObjectNetGuid), NoneOrSame, &[]),
        (KillData, 5, Some("WeaponTheme"), Some(1_839_952_321), WeaponTheme, NoEntry, &[]),
        (KillData, 6, Some("AssistingPlayers"), Some(1_689_463_717), Nested, NoEntry, &[]),
        (KillData, 9, Some("DamageType"), Some(2_992_423_760), Field(ObjectNetGuid), NoneOrSame, &[]),
        (KillData, 10, Some("DamageTaken"), Some(2_001_471_495), Field(Float), NoneOrSame, &[]),
        // The observed byte code; no enum label is claimed.
        (KillData, 11, Some("DamageRegion"), Some(3_229_265_809), Field(Byte), NoneOrSame, &[]),
        (KillData, 12, Some("GameTimeElapsed"), Some(3_684_431_363), Field(Float), NoneOrSame, &[]),
        (KillData, 13, Some("RoundTimestamp"), Some(2_328_473_242), Field(Float), NoneOrSame, &[]),
        (KillData, 14, Some("RoundNumber"), Some(843_024_485), Field(Int32), NoneOrSame, &[]),
        (KillData, 15, Some("bDidKillTriggerFinisher"), Some(2_795_684_046), Field(Bool), NoneOrSame, &[]),
        (ServerActiveEffects, 5, None, None, Field(Bool), SameType, &[]),
        (ServerActiveEffects, 6, None, None, Field(Bool), SameType, &[]),
        (ServerActiveEffects, 7, None, None, Field(ObjectNetGuid), SameType, &[]),
        (ServerActiveEffects, 8, None, None, Field(ObjectNetGuid), SameType, &[]),
        (ServerActiveEffects, 9, Some("FloatValues"), Some(3_597_032_544), Effect(Floats), NoEntry, &[]),
        (ServerActiveEffects, 17, Some("ObjectValues"), Some(865_691_585), Effect(Objects), NoEntry, &[]),
        // No top-level overlay; the exact 192-bit windows decode on every measured build.
        (ServerActiveEffects, 30, Some("Translation"), None, Field(VectorDouble), NoneOrSame, &[]),
        (ServerActiveEffects, 31, Some("Scale3D"), None, Field(VectorDouble), NoneOrSame, &[]),
        (ServerActiveEffects, 33, None, None, Field(Float), SameType, &[]),
        (ServerActiveEffects, 34, None, None, Field(EnumByte), SameType, &[]),
        (RequestedIgnoreActors, 5, Some("RequestedIgnoreActors"), Some(3_344_674_359), Field(ObjectNetGuid), NoneOrSame, &[]),
        // All or nothing (`emit_flattened_array`), at the measured widths.
        (ActiveBlinds, 3, Some("BlindId"), Some(2_836_858_544), Field(UInt32), NoneOrSame, &[32]),
        // Signed: 3321413110 reproduces only as int64 (uint64 gives 2854897423),
        // recomputed in tools/tests/test_compatible_checksum_facts.py.
        (ActiveBlinds, 4, Some("EffectID"), Some(3_321_413_110), Field(Int64), NoneOrSame, &[64]),
        (ActiveBlinds, 5, Some("SourceID"), Some(4_130_766_059), Field(FName), NoneOrSame, &[297]),
        (ActiveBlinds, 6, Some("bLocalEffect"), Some(2_802_682_995), Field(Bool), NoneOrSame, &[1]),
        (ActiveBlinds, 7, Some("bTransient"), Some(815_378_154), Field(Bool), NoneOrSame, &[1]),
        (ActiveBlinds, 8, Some("InitialDuration"), Some(1_370_668_337), Field(Float), NoneOrSame, &[32]),
        (ActiveBlinds, 9, Some("StartNetMovementTime"), Some(2_358_118_895), Field(Float), NoneOrSame, &[32]),
        (ActiveBlinds, 10, Some("BlindConfig"), Some(4_121_438_116), Field(ObjectNetGuid), NoneOrSame, &[16]),
        // A null actor is the one-byte IntPacked zero.
        (ActiveBlinds, 11, Some("CausingActor"), Some(2_370_661_694), Field(ObjectNetGuid), NoneOrSame, &[8, 16, 24]),
        // The property arrays hold one object reference per element, at the
        // widths measured on every build that declares them (no table entry).
        (VisibleCharacterOverrides, 3, Some("VisibleCharacterOverrides"), Some(3_002_942_450), Field(ObjectNetGuid), NoEntry, &[16, 24]),
        (AuthUsingCharacters, 6, Some("User"), Some(467_255_569), Field(ObjectNetGuid), NoEntry, &[16, 24]),
        (SpawnedAttributes, 55, Some("SpawnedAttributes"), Some(3_229_084_341), Field(ObjectNetGuid), NoEntry, &[8, 16, 24]),
    ]
};

/// The members of a [`Leaf::Nested`] container's array, apart from
/// [`LEAF_RULES`] so a top-level leaf at the same handle is never typed.
#[rustfmt::skip]
const NESTED_RULES: &[LeafRule] = {
    use FieldType::ObjectNetGuid;
    use Leaf::Field;
    use MeasuredArrayRoute::{KillData, SelectedV2};
    use Overlay::NoneOrSame;
    &[
        (SelectedV2, 14, Some("SocketAsset"), Some(3_666_994_016), Field(ObjectNetGuid), NoneOrSame, &[]),
        (SelectedV2, 15, Some("AttachmentAsset"), Some(856_446_005), Field(ObjectNetGuid), NoneOrSame, &[]),
        (KillData, 7, Some("AssistingPlayers"), Some(1_417_448_159), Field(ObjectNetGuid), NoneOrSame, &[]),
    ]
};

/// The rule in `rules` for `route`'s `handle`, if the leaf meets every column.
fn leaf_rule(
    rules: &[LeafRule],
    route: MeasuredArrayRoute,
    handle: u32,
    width: u32,
    name: Option<&str>,
    checksum: Option<u32>,
    resolved: Option<FieldType>,
) -> Option<Leaf> {
    let &(_, _, want_name, want_checksum, leaf, overlay, widths) = rules
        .iter()
        .find(|rule| rule.0 == route && rule.1 == handle)?;
    let wanted = match leaf {
        Leaf::Field(field_type) => Some(field_type),
        _ => None,
    };
    let overlay_agrees = match overlay {
        Overlay::NoEntry => resolved.is_none(),
        Overlay::NoneOrSame => resolved.is_none() || resolved == wanted,
        Overlay::SameType => resolved.is_some() && resolved == wanted,
        Overlay::RawEntry => resolved == Some(FieldType::Raw),
    };
    (overlay_agrees
        && want_name.is_none_or(|want| name == Some(want))
        && want_checksum.is_none_or(|want| checksum == Some(want))
        && (widths.is_empty() || widths.contains(&width)))
    .then_some(leaf)
}

/// The handles `rules` types for `route`: all a strict preflight admits.
fn rule_handles(rules: &[LeafRule], route: MeasuredArrayRoute) -> SmallVec<[u32; 16]> {
    rules
        .iter()
        .filter(|rule| rule.0 == route)
        .map(|rule| rule.1)
        .collect()
}

pub(super) fn strict_nested_array_preflight(raw: &[u8], bit_count: u32, allowed: &[u32]) -> bool {
    // These routes require explicit terminators, known handles and nonempty
    // windows. Reject framing errors before the walker counts any leaves.
    if bit_count == 0 {
        return false;
    }
    let Ok(mut reader) = BitReader::with_bit_len(raw, u64::from(bit_count)) else {
        return false;
    };
    let Ok(capacity) = reader.read_int_packed() else {
        return false;
    };
    if capacity > vrf_decode::MAX_ELEMENTS {
        return false;
    }
    let mut elements = 0;
    loop {
        if reader.at_end() {
            return false;
        }
        let Ok(encoded_index) = reader.read_int_packed() else {
            return false;
        };
        if encoded_index == 0 {
            return reader.at_end();
        }
        if encoded_index > capacity || elements == vrf_decode::MAX_ELEMENTS {
            return false;
        }
        elements += 1;
        let mut fields = 0;
        loop {
            if reader.at_end() {
                return false;
            }
            let Ok(encoded_handle) = reader.read_int_packed() else {
                return false;
            };
            if encoded_handle == 0 {
                break;
            }
            if fields == vrf_decode::MAX_FIELDS_PER_ELEMENT {
                return false;
            }
            fields += 1;
            let handle = encoded_handle - 1;
            if !allowed.contains(&handle) {
                return false;
            }
            let Ok(payload_bits) = reader.read_int_packed() else {
                return false;
            };
            if payload_bits == 0 || reader.skip_bits(u64::from(payload_bits)).is_err() {
                return false;
            }
        }
    }
}

/// Preflight the complete window, including zero-width fields, before
/// borrowing a clean walk. Charge the walk even when a later member fails.
fn nested_fields<'a>(
    decoder: &'a mut StructArrayDecoder,
    container: &FlattenedField,
    handles: &[u32],
    names: &[Option<&str>],
    stats: &mut ExportStats,
) -> Option<&'a [FlattenedField]> {
    let (raw, bits) = (&container.raw_bits, container.bit_count);
    if !strict_nested_array_preflight(raw, bits, handles) {
        stats.array.errors += 1;
        return None;
    }
    let mut walk = ArrayDecodeStats::default();
    let fields = decoder.decode_unique(raw, bits, None, names, &mut walk);
    stats.accept_array(&walk, fields)
}

/// Nested fields require the same name, checksum and overlay checks as
/// their raw container. A refused member counts as one leaf error.
fn decode_nested<'a>(
    decoder: &'a mut StructArrayDecoder,
    route: MeasuredArrayRoute,
    container: &FlattenedField,
    group: Option<&NetFieldExportGroup>,
    (group_path, group_hash): (&str, GroupHashState),
    stats: &mut ExportStats,
) -> Option<NestedMembers<'a>> {
    let handles = rule_handles(NESTED_RULES, route);
    // Only these handles can reach the walk. Avoid rebuilding the entire
    // declaration list for every element of a large delta.
    let mut names: SmallVec<[Option<&str>; 16]> = SmallVec::new();
    for &handle in &handles {
        let index = handle as usize;
        if index >= names.len() {
            names.resize(index + 1, None);
        }
        names[index] = group
            .and_then(|g| g.get_field(handle))
            .map(|f| f.name.as_str());
    }
    let flattened = nested_fields(decoder, container, &handles, &names, stats)?;
    let failures = &mut stats.array_leaf_decode_errors;
    let mut members = NestedMembers::with_capacity(flattened.len());
    for leaf in flattened {
        let name = declared_at(&names, leaf.handle);
        let resolved = vrf_decode::resolve_field_type_with_checksum_hashed(
            &TABLE,
            group_path,
            group_hash,
            name,
            Some(leaf.handle),
            None,
        );
        let checksum = group
            .and_then(|group| group.get_field(leaf.handle))
            .map(|field| field.compatible_checksum);
        let rule = leaf_rule(
            NESTED_RULES,
            route,
            leaf.handle,
            leaf.bit_count,
            name,
            checksum,
            resolved,
        );
        let Some(Leaf::Field(field_type)) = rule else {
            *failures += 1;
            return None;
        };
        // A failed decode is already counted.
        let value = decode_leaf_with_stats(field_type, leaf, failures, true);
        if value.is_none() {
            return None;
        }
        members.push((leaf, leaf.path.as_str(), value));
    }
    Some(members)
}

/// The declared identity of `AbilityCastsThisRound`'s `EffectLocations` array
/// and its element, one Blueprint property GUID apart from every other name:
/// the array at handle 9, its `FVector` element at handle 10.
const EFFECT_LOCATIONS_ARRAY: u32 = 9;
/// The measured identity of `MeasuredArrayRoute::AbilityEffectLocations`: the
/// replicating component group, the one declared array name and its checksum.
/// `tools/check_entry_survival.py` reads this triple.
const ABILITY_EFFECT_LOCATIONS_ROUTE: (&str, &str, u32) = (
    "/Game/Characters/_Core/Comp_AbilityStatisticsReplicator.Comp_AbilityStatisticsReplicator_C",
    "EffectLocations_43_87E1E5154C2FB9C8A2D7FABF07AB5AF2",
    4_177_120_669,
);
const EFFECT_LOCATIONS_ELEMENT: (u32, u32) = (10, 157_437_919);

/// Check the declaring group and both member handles. The outer array
/// can also occur on a class with a different nested layout.
fn effect_locations_declared(group: &NetFieldExportGroup) -> bool {
    let (owner, name, checksum) = ABILITY_EFFECT_LOCATIONS_ROUTE;
    group.path == owner
        && [(EFFECT_LOCATIONS_ARRAY, checksum), EFFECT_LOCATIONS_ELEMENT]
            .into_iter()
            .all(|(handle, checksum)| {
                group.get_field(handle).is_some_and(|field| {
                    field.name == name && field.compatible_checksum == checksum
                })
            })
}

/// The measured array routes require three finite doubles. The general
/// VectorDouble decoder also accepts non-finite values. Checking all three
/// components here suffices when the formatted value would be discarded.
pub(super) fn finite_vector(field: &FlattenedField, retain: bool) -> Option<FieldValue> {
    if field.bit_count != 192 || field.raw_bits.len() != 24 {
        return None;
    }
    for chunk in field.raw_bits.chunks_exact(8) {
        if !f64::from_le_bytes(chunk.try_into().ok()?).is_finite() {
            return None;
        }
    }
    if !retain {
        return Some(FieldValue::None);
    }
    let value =
        vrf_decode::decode_field(FieldType::VectorDouble, &field.raw_bits, field.bit_count).ok()?;
    Some(FieldValue::from_columns(value.into_columns()))
}

/// The `FVector` elements of one cast's `EffectLocations` container, all or
/// nothing: the strict preflight, a clean exact walk, and every element a
/// finite 192-bit window at the element handle with a unique index. Each
/// member's path is shortened to `[index]`. An empty delta carrying one extra
/// zero IntPacked after its index terminator counts one empty trailer.
fn decode_effect_locations<'a>(
    decoder: &'a mut StructArrayDecoder,
    container: &FlattenedField,
    stats: &mut ExportStats,
    retain: bool,
) -> Option<NestedMembers<'a>> {
    let (raw, bit_count) = (&container.raw_bits, container.bit_count);
    if active_blind_array_bits(raw, bit_count) != bit_count {
        stats.ability_effect_locations_empty_trailers += 1;
        return Some(NestedMembers::new());
    }
    // The child's suffix is just the canonical [index] prefix. No member
    // name is needed once the caller has checked the declarations.
    let flattened = nested_fields(
        decoder,
        container,
        &[EFFECT_LOCATIONS_ELEMENT.0],
        &[],
        stats,
    )?;
    let mut members = NestedMembers::with_capacity(flattened.len());
    for member in flattened {
        let (Some((path, _)), Some(value)) =
            (member.path.split_once('.'), finite_vector(member, retain))
        else {
            stats.array_leaf_decode_errors += 1;
            return None;
        };
        members.push((member, path, value));
    }
    Some(members)
}

/// The array bits minus the one extra zero IntPacked an empty ActiveBlinds delta
/// may carry after its index terminator (main pass only). The parent keeps its bits and each spared byte is
/// counted (`ExportStats::active_blinds_empty_trailers`); every other shape
/// keeps the exact-window checks.
fn active_blind_array_bits(raw: &[u8], bit_count: u32) -> u32 {
    let without_empty_trailer = (|| {
        let mut reader = BitReader::with_bit_len(raw, u64::from(bit_count)).ok()?;
        let capacity = reader.read_int_packed().ok()?;
        if capacity > vrf_decode::MAX_ELEMENTS || reader.read_int_packed().ok()? != 0 {
            return None;
        }
        if reader.bits_remaining() != 8 || reader.read_int_packed().ok()? != 0 {
            return None;
        }
        Some(bit_count - 8)
    })();
    without_empty_trailer.unwrap_or(bit_count)
}

/// One measured single-object-member array route: the parent property and its
/// element member share `name`, with the measured parent/member checksums and
/// live declaration handle pairs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct SingleObjectArraySpec {
    route: MeasuredArrayRoute,
    name: &'static str,
    parent_checksum: u32,
    member_checksum: u32,
    layouts: &'static [(u32, u32)],
}

fn single_object_array_spec(route: MeasuredArrayRoute) -> Option<SingleObjectArraySpec> {
    let spec = match route {
        MeasuredArrayRoute::FocusProjectiles => SingleObjectArraySpec {
            route,
            name: "FocusProjectiles",
            parent_checksum: 957_945_936,
            member_checksum: 831_657_485,
            layouts: &[(45, 46), (47, 48)],
        },
        MeasuredArrayRoute::ActorListActors => SingleObjectArraySpec {
            route,
            name: "Actors",
            parent_checksum: 898_531_397,
            member_checksum: 4_246_115_841,
            layouts: &[(0, 1), (1, 2)],
        },
        MeasuredArrayRoute::PlayspaceAuthPlayspaces => SingleObjectArraySpec {
            route,
            name: "AuthPlayspaces",
            parent_checksum: 3_019_321_445,
            member_checksum: 2_423_962_200,
            layouts: &[(2, 3)],
        },
        MeasuredArrayRoute::AttachChildren => SingleObjectArraySpec {
            route,
            name: "AttachChildren",
            parent_checksum: 810_359_350,
            member_checksum: 204_961_225,
            layouts: &[(4, 5)],
        },
        MeasuredArrayRoute::AttachmentDataAssets => SingleObjectArraySpec {
            route,
            name: "AttachmentDataAssets",
            parent_checksum: 1_096_870_928,
            member_checksum: 412_140_949,
            layouts: &[(18, 19), (19, 20)],
        },
        _ => return None,
    };
    Some(spec)
}

/// The exact single-object-member array grammar: one packed NetGUID member per
/// changed index, explicit element/root terminators, and one final zero byte
/// only on an empty delta. `member_encoded` is the member declaration handle
/// plus one. The ordinary array walker remains unchanged.
fn single_object_array_bits(raw: &[u8], bit_count: u32, member_encoded: u32) -> Option<u32> {
    if raw.len() != (bit_count as usize).div_ceil(8) {
        return None;
    }
    let mut reader = BitReader::with_bit_len(raw, u64::from(bit_count)).ok()?;
    let capacity = reader.read_int_packed().ok()?;
    if capacity > vrf_decode::MAX_ELEMENTS {
        return None;
    }
    // Indices are 1..=capacity <= MAX_ELEMENTS, so a 4096-bit stack set
    // replaces a heap hash table for every routed parent.
    let mut seen = [0u64; (vrf_decode::MAX_ELEMENTS as usize).div_ceil(64)];
    let mut elements = 0u32;
    loop {
        let encoded_index = reader.read_int_packed().ok()?;
        if encoded_index == 0 {
            if elements == 0 && reader.bits_remaining() == 8 {
                return (reader.read_int_packed().ok()? == 0).then_some(bit_count - 8);
            }
            return reader.at_end().then_some(bit_count);
        }
        if encoded_index > capacity {
            return None;
        }
        let bit = encoded_index - 1;
        let word = &mut seen[(bit / 64) as usize];
        let mask = 1u64 << (bit % 64);
        if *word & mask != 0 {
            return None;
        }
        *word |= mask;
        elements += 1;
        if reader.read_int_packed().ok()? != member_encoded {
            return None;
        }
        let width = reader.read_int_packed().ok()?;
        if ![8, 16, 24, 32, 40].contains(&width) {
            return None;
        }
        let mut member = reader.sub_reader(u64::from(width)).ok()?;
        member.read_int_packed().ok()?;
        if !member.at_end() || reader.read_int_packed().ok()? != 0 {
            return None;
        }
    }
}

/// Decode a typed leaf. A failure is counted and leaves the value absent.
fn decode_leaf(leaf: Leaf, field: &FlattenedField, failures: &mut u64, retain: bool) -> FieldValue {
    let raw = &field.raw_bits;
    let bit_count = field.bit_count;
    let text = match leaf {
        Leaf::Field(field_type) => {
            return decode_leaf_with_stats(field_type, field, failures, retain);
        }
        Leaf::Nested => return FieldValue::None,
        Leaf::WeaponTheme => kill_weapon_theme(raw, bit_count, retain),
        Leaf::Effect(kind) if !retain => {
            let valid = BitReader::with_bit_len(raw, u64::from(bit_count))
                .is_ok_and(|reader| vrf_decode::validate_effect_blob_reader(kind, reader).is_ok());
            if valid {
                return FieldValue::None;
            }
            None
        }
        Leaf::Effect(kind) => vrf_decode::decode_effect_blob_json(kind, raw, bit_count).ok(),
    };
    if text.is_none() {
        *failures = failures.saturating_add(1);
    }
    text.map_or(FieldValue::None, FieldValue::Str)
}

/// A set bit, then an FString whose null terminator is required for every
/// nonzero length (the generic reader tolerates its absence) and checked, a
/// valid character in its slot included, before decoding; nothing may follow.
fn kill_weapon_theme(raw: &[u8], bit_count: u32, retain: bool) -> Option<String> {
    let mut reader = BitReader::with_bit_len(raw, u64::from(bit_count)).ok()?;
    if !reader.read_bit().ok()? {
        return None;
    }
    let value = if retain {
        reader.read_terminated_fstring(64 * 1024).ok()?
    } else {
        reader.validate_terminated_fstring(64 * 1024).ok()?;
        String::new()
    };
    reader.at_end().then_some(value)
}

/// The measured route a flattened-array parent belongs to, from its exact
/// group, name and checksum. Whether the replay's branch admits that route is
/// a separate question, answered by `ExportSink::admits`.
fn measured_array_route(
    group: &str,
    parent: &str,
    checksum: Option<u32>,
) -> Option<MeasuredArrayRoute> {
    let route = match (group, parent, checksum) {
        (
            "/Script/ShooterGame.OwnerExclusivePlayerInfo",
            "AllPlayersObfuscatedPlayerInformation",
            Some(1_349_268_968),
        ) => MeasuredArrayRoute::AllPlayersObfuscatedPlayerInformation,
        ("/Script/ShooterGame.OwnerExclusivePlayerInfo", "TrackedRewards", Some(976_048_801)) => {
            MeasuredArrayRoute::TrackedRewards
        }
        ("/Script/ShooterGame.PersonalizationComponent", "SelectedV2", Some(4_218_721_055)) => {
            MeasuredArrayRoute::SelectedV2
        }
        ("/Script/ShooterGame.PlayerMatchStatsComponent", "KillData", Some(1_493_759_848)) => {
            MeasuredArrayRoute::KillData
        }
        (
            "/Script/ShooterGame.EffectManagerComponent",
            "ServerActiveEffects",
            Some(3_301_618_856),
        ) => MeasuredArrayRoute::ServerActiveEffects,
        (
            "/Script/ShooterGame.FiniteSpeedMovementComponent",
            "RequestedIgnoreActors",
            Some(1_063_739_204),
        ) => MeasuredArrayRoute::RequestedIgnoreActors,
        ("/Script/ShooterGame.BlindManagerComponent", "ActiveBlinds", Some(3_853_965_310)) => {
            MeasuredArrayRoute::ActiveBlinds
        }
        (_, "FocusProjectiles", Some(957_945_936)) => MeasuredArrayRoute::FocusProjectiles,
        ("/Script/ShooterGame.ActorListTransitionContext", "Actors", Some(898_531_397)) => {
            MeasuredArrayRoute::ActorListActors
        }
        ("/Script/ShooterGame.PlayspaceComponent", "AuthPlayspaces", Some(3_019_321_445)) => {
            MeasuredArrayRoute::PlayspaceAuthPlayspaces
        }
        (
            "/Script/InputTooling.AimToolingPointsTargetComponent",
            "AttachChildren",
            Some(810_359_350),
        ) => MeasuredArrayRoute::AttachChildren,
        (_, "AttachmentDataAssets", Some(1_096_870_928)) => {
            MeasuredArrayRoute::AttachmentDataAssets
        }
        (
            "/Script/ShooterGame.ShooterCharacterVisionComponent",
            "VisibleCharacterOverrides",
            Some(2_906_939_783),
        ) => MeasuredArrayRoute::VisibleCharacterOverrides,
        ("/Script/ShooterGame.UsableComponent", "AuthUsingCharacters", Some(2_354_322_982)) => {
            MeasuredArrayRoute::AuthUsingCharacters
        }
        (
            "/Script/ShooterGame.AresAbilitySystemComponent",
            "SpawnedAttributes",
            Some(3_532_347_751),
        ) => MeasuredArrayRoute::SpawnedAttributes,
        _ => return None,
    };
    Some(route)
}

/// Which `PlayerIdentity` field a row is, on a BombPlayerState group.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub(super) enum PlayerField {
    /// Not a BombPlayerState group (through `canonical_group`), or no name:
    /// nothing is recorded.
    NotPlayerState,
    /// Another named field of that group: it still opens the actor's entry.
    Other,
    Subject,
    SpawnedCharacter,
}

/// Every additive pass's verdict on one declared field, a pure function of the
/// group path, the field's name and its declared checksum, so the memo computes
/// it once per handle instead of string-matching each row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct FieldRoute {
    pub(super) expansion: Option<Expansion>,
    pub(super) player: PlayerField,
}

impl FieldRoute {
    /// A field no additive pass owns.
    pub(super) const PLAIN: Self = Self {
        expansion: None,
        player: PlayerField::NotPlayerState,
    };
}

/// Only one decoder expands a given parent. Player tracking is independent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Expansion {
    Array(ArrayKind),
    Blob(StructBlob),
    MultiContents,
}

/// The two component arrays also occur under class names with a Blueprint
/// suffix. A function name or the package prefix cannot supply the class.
fn component_class(group: &str) -> Option<&str> {
    if group.contains(':') {
        return None;
    }
    let class = group.rsplit_once('.').map_or(group, |(_, name)| name);
    Some(class.strip_suffix("_C").unwrap_or(class))
}

/// Classify a field of `group` named `name` with declared `checksum`. Must stay
/// the one place these tests live: the memo's cached copy and the differential
/// test both call it.
pub(super) fn classify_field_route(
    group: &str,
    name: Option<&str>,
    checksum: Option<u32>,
) -> FieldRoute {
    let Some(parent) = name else {
        return FieldRoute::PLAIN;
    };
    let canonical = vrf_decode::canonical_group(group);
    let player = if canonical == super::stream::BOMB_PLAYER_STATE {
        match parent {
            "Subject" => PlayerField::Subject,
            "SpawnedCharacter" => PlayerField::SpawnedCharacter,
            _ => PlayerField::Other,
        }
    } else {
        PlayerField::NotPlayerState
    };
    // A class name can also occur in a ClassNetCache or RPC path.
    // Only the declaring class (including its exact aliases) owns these blobs.
    let expansion = match parent {
        "RoundResults" if canonical == BOMB_GAME_STATE => {
            Some(Expansion::Blob(StructBlob::RoundResults))
        }
        "TeamEconomy" if canonical == BOMB_GAME_STATE => {
            Some(Expansion::Blob(StructBlob::TeamEconomy))
        }
        "RoundInfos" if canonical == OWNER_EXCLUSIVE_PLAYER_INFO => {
            Some(Expansion::Blob(StructBlob::RoundInfos))
        }
        "MultiContents" if canonical == "/Script/ShooterGame.MultiItemSlot" => {
            Some(Expansion::MultiContents)
        }
        "Rounds"
            if component_class(canonical).is_some_and(|class| {
                class == "CombatReportComponent" || class.ends_with("_CombatReportComponent")
            }) =>
        {
            Some(Expansion::Array(ArrayKind::Rounds))
        }
        "AbilityCastsThisRound"
            if component_class(canonical) == Some("Comp_AbilityStatisticsReplicator") =>
        {
            Some(Expansion::Array(ArrayKind::AbilityCasts))
        }
        _ => measured_array_route(group, parent, checksum)
            .map(|route| Expansion::Array(ArrayKind::Measured(route))),
    };
    FieldRoute { expansion, player }
}

/// A flattened array this module expands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ArrayKind {
    /// `CombatReportComponent.Rounds`: the overlay, then
    /// [`combat_report_fallback`] where it has no entry.
    Rounds,
    /// `AbilityCastsThisRound`, whose `Effects` array the walker sees only
    /// through [`ABILITY_CASTS_SCHEMA`].
    AbilityCasts,
    /// A checksum-gated route this replay's branch admits.
    Measured(MeasuredArrayRoute),
}

/// The struct-blob fields that have a dedicated decoder in `vrf-decode`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum StructBlob {
    RoundResults,
    TeamEconomy,
    RoundInfos,
}

/// Replay names by handle. Read checksums directly from the same group.
fn declared_names(group: Option<&NetFieldExportGroup>) -> DeclaredNames<'_> {
    let Some(group) = group else {
        return DeclaredNames::new();
    };
    group
        .fields
        .iter()
        .map(|slot| slot.as_ref().map(|field| field.name.as_str()))
        .collect()
}

impl ExportSink<'_> {
    /// Emit the children of a routed parent before the unmodified raw row.
    #[cold]
    pub(super) fn expand_field(
        &mut self,
        handle: u32,
        parent: &str,
        expansion: Expansion,
        raw: &[u8],
        bit_count: u32,
    ) {
        match expansion {
            Expansion::Array(kind) => self.with_array_decoders(|sink, arrays| {
                sink.emit_flattened_array(arrays, handle, parent, kind, raw, bit_count)
            }),
            Expansion::Blob(kind) => self.decode_struct_blob(parent, kind, raw, bit_count),
            Expansion::MultiContents => self.emit_multi_contents(raw, bit_count),
        }
    }

    /// Flatten a known array field, emitting nested rows after their raw containers.
    fn emit_flattened_array(
        &mut self,
        ArrayDecoders {
            outer: decoder,
            nested,
        }: &mut ArrayDecoders,
        parent_handle: u32,
        parent: &str,
        kind: ArrayKind,
        raw: &[u8],
        bit_count: u32,
    ) {
        if let ArrayKind::Measured(route) = kind {
            if !self.admits(route) {
                return;
            }
            if let Some(spec) = single_object_array_spec(route) {
                self.emit_single_object_array(decoder, parent_handle, raw, bit_count, spec);
                return;
            }
        }
        let group = self.cache.get_group_by_path(&self.current_group_path);
        let names = declared_names(group);
        let route = match kind {
            ArrayKind::Measured(route) => Some(route),
            ArrayKind::Rounds | ArrayKind::AbilityCasts => None,
        };
        let mut walk = ArrayDecodeStats::default();
        let flattened = match route {
            None => {
                let schema = match kind {
                    ArrayKind::Rounds if self.release_1310_layouts() => &COMBAT_ROUNDS_SCHEMA_1310,
                    ArrayKind::Rounds => &COMBAT_ROUNDS_SCHEMA,
                    ArrayKind::AbilityCasts => &ABILITY_CASTS_SCHEMA,
                    ArrayKind::Measured(_) => unreachable!("measured route handled separately"),
                };
                decoder.decode_unique(raw, bit_count, Some(schema), &names, &mut walk)
            }
            Some(route) => {
                let blinds = route == MeasuredArrayRoute::ActiveBlinds;
                let visible = route == MeasuredArrayRoute::VisibleCharacterOverrides;
                let array_bits = if blinds || visible {
                    active_blind_array_bits(raw, bit_count)
                } else {
                    bit_count
                };
                if array_bits != bit_count {
                    if visible {
                        self.stats.visible_character_overrides_empty_trailers += 1;
                    } else {
                        self.stats.active_blinds_empty_trailers += 1;
                    }
                }
                // Require declared handles and explicit terminators on these routes.
                if route.requires_exact_members()
                    && !strict_nested_array_preflight(
                        raw,
                        array_bits,
                        &rule_handles(LEAF_RULES, route),
                    )
                {
                    self.stats.array.errors += 1;
                    return;
                }
                // The sole measured empty variant: capacity one, the index-zero
                // terminator and an opaque zero byte. A literal, not a relaxation.
                if route == MeasuredArrayRoute::TrackedRewards
                    && bit_count == 24
                    && raw == [2, 0, 0]
                {
                    self.stats.tracked_rewards_opaque_empty_variants += 1;
                    return;
                }
                decoder.decode_unique(raw, array_bits, None, &names, &mut walk)
            }
        };
        let Some(flattened) = self.stats.accept_array(&walk, flattened) else {
            return;
        };

        // Every leaf is typed before any row is pushed, by the overlay keyed on
        // the declared name: an ordinary field's resolution order minus the
        // checksum-keyed steps (scoped types, checksum fallback), which type
        // none of the untyped array leaves measured.
        let effect_locations = kind == ArrayKind::AbilityCasts
            && self.admits(MeasuredArrayRoute::AbilityEffectLocations)
            && group.is_some_and(effect_locations_declared);
        let group_path = &*self.current_group_path;
        let group_hash = self.current_group_hash;
        let mut leaves: SmallVec<[Option<Leaf>; 16]> = SmallVec::new();
        let legacy = !self.release_1310_layouts();
        let mut resolved_cache: SmallVec<[(u32, Option<FieldType>); 16]> = SmallVec::new();
        for f in flattened {
            let name = declared_at(&names, f.handle);
            let resolved = match resolved_cache.iter().find(|(h, _)| *h == f.handle) {
                Some((_, resolved)) => *resolved,
                None => {
                    let resolved = vrf_decode::resolve_field_type_with_checksum_hashed(
                        &TABLE,
                        group_path,
                        group_hash,
                        name,
                        Some(f.handle),
                        None,
                    );
                    resolved_cache.push((f.handle, resolved));
                    resolved
                }
            };
            // Treat a placeholder Raw overlay entry for this measured
            // leaf as no entry: the route's exact checksum and 408-bit
            // width are the evidence.
            let resolved = match route {
                Some(MeasuredArrayRoute::AllPlayersObfuscatedPlayerInformation)
                    if f.handle == 48 =>
                {
                    resolved.filter(|t| *t != FieldType::Raw)
                }
                _ => resolved,
            };
            let leaf = match route {
                // An entry that says Raw or Skip is a decision, not a gap:
                // only no entry at all falls through to the CombatReport names.
                None => match resolved {
                    None if kind == ArrayKind::Rounds => {
                        combat_report_fallback(f.handle, name, legacy)
                    }
                    Some(FieldType::Raw | FieldType::Skip) => None,
                    typed => typed,
                }
                .map(Leaf::Field),
                Some(route) => {
                    let checksum = group
                        .and_then(|group| group.get_field(f.handle))
                        .map(|field| field.compatible_checksum);
                    leaf_rule(
                        LEAF_RULES,
                        route,
                        f.handle,
                        f.bit_count,
                        name,
                        checksum,
                        resolved,
                    )
                }
            };
            leaves.push(leaf);
        }
        drop(names);
        if route.is_some_and(MeasuredArrayRoute::requires_exact_members)
            && leaves.iter().any(|leaf| leaf.is_none())
        {
            self.stats.array_leaf_decode_errors += 1;
            return;
        }

        let rows_before = self.stats.fields_emitted;
        for (f, leaf) in flattened.iter().zip(leaves) {
            let value = {
                let errors = &mut self.stats.array_leaf_decode_errors;
                leaf.map_or(FieldValue::None, |leaf| {
                    decode_leaf(leaf, f, errors, self.retain_rows)
                })
            };
            // `f.path` carries its own leading separator: "Rounds[0].RoundNumber".
            self.push_child(f.handle, &[parent, &f.path], f, value);
            // Validate one container at a time. A refusal preserves this
            // raw row and cannot suppress the next container's children.
            let members = if effect_locations && f.handle == EFFECT_LOCATIONS_ARRAY {
                decode_effect_locations(nested, f, self.stats, self.retain_rows)
            } else if let (Some(Leaf::Nested), Some(route)) = (leaf, route) {
                decode_nested(
                    nested,
                    route,
                    f,
                    self.cache.get_group_by_path(&self.current_group_path),
                    (&self.current_group_path, self.current_group_hash),
                    self.stats,
                )
            } else {
                continue;
            };
            if let Some(members) = members {
                for (member, suffix, value) in members {
                    self.push_child(member.handle, &[parent, &f.path, suffix], member, value);
                    if kind == ArrayKind::AbilityCasts {
                        self.stats.route_children_ability_effect_locations += 1;
                    }
                }
            }
        }
        if let Some(route) = route {
            *self.stats.route_children(route) += self.stats.fields_emitted - rows_before;
        }
    }

    /// Expand only the measured parent and member declarations, before the
    /// unchanged raw parent. A malformed array emits no partial child list.
    /// A routed parent whose handles or member declaration differ is counted,
    /// so a refused route cannot read as "no array in the match".
    ///
    /// The array is inherited by every character PC (and the possessable
    /// camera pawn), so the group is not part of the route identity; the live
    /// declarations must both carry the measured checksums and match the row's
    /// parent handle.
    fn emit_single_object_array(
        &mut self,
        decoder: &mut StructArrayDecoder,
        parent_handle: u32,
        raw: &[u8],
        bit_count: u32,
        spec: SingleObjectArraySpec,
    ) {
        let Some((parent, member)) = spec
            .layouts
            .iter()
            .copied()
            .find(|&(parent, _)| parent == parent_handle)
        else {
            self.note_single_object_array_refusal(spec.route);
            return;
        };
        let group = self.cache.get_group_by_path(&self.current_group_path);
        let matches = |handle: u32, checksum: u32| {
            group
                .and_then(|group| group.get_field(handle))
                .is_some_and(|field| {
                    field.name.as_str() == spec.name && field.compatible_checksum == checksum
                })
        };
        if !matches(parent, spec.parent_checksum) || !matches(member, spec.member_checksum) {
            self.note_single_object_array_refusal(spec.route);
            return;
        }
        let Some(array_bits) = single_object_array_bits(raw, bit_count, member + 1) else {
            self.stats.array.errors += 1;
            return;
        };
        let mut walk = ArrayDecodeStats::default();
        let flattened = decoder.decode_exact(raw, array_bits, &declared_names(group), &mut walk);
        self.stats.array.merge_from(&walk);
        if !walk.is_clean() {
            return;
        }
        let mut decoded: SmallVec<[i64; 16]> = SmallVec::with_capacity(flattened.len());
        for field in flattened {
            let FieldValue::I64(value) = decode_leaf_with_stats(
                FieldType::ObjectNetGuid,
                field,
                &mut self.stats.array_leaf_decode_errors,
                true,
            ) else {
                return;
            };
            decoded.push(value);
        }
        match spec.route {
            MeasuredArrayRoute::FocusProjectiles => {
                self.stats.focus_projectiles_empty_trailers += u64::from(array_bits != bit_count);
            }
            MeasuredArrayRoute::ActorListActors => {
                self.stats.actor_list_actors_empty_trailers += u64::from(array_bits != bit_count);
            }
            MeasuredArrayRoute::PlayspaceAuthPlayspaces => {
                self.stats.playspace_auth_playspaces_empty_trailers +=
                    u64::from(array_bits != bit_count);
            }
            MeasuredArrayRoute::AttachChildren => {
                self.stats.attach_children_empty_trailers += u64::from(array_bits != bit_count);
            }
            MeasuredArrayRoute::AttachmentDataAssets => {
                self.stats.attachment_data_assets_empty_trailers +=
                    u64::from(array_bits != bit_count);
            }
            _ => unreachable!("not a single-object array route"),
        }
        *self.stats.route_children(spec.route) += flattened.len() as u64;
        for (field, value) in flattened.iter().zip(decoded) {
            self.push_child(
                field.handle,
                &[spec.name, &field.path],
                field,
                FieldValue::I64(value),
            );
        }
    }

    fn note_single_object_array_refusal(&mut self, route: MeasuredArrayRoute) {
        match route {
            MeasuredArrayRoute::FocusProjectiles => {
                self.stats.focus_projectiles_declaration_refusals += 1;
            }
            MeasuredArrayRoute::ActorListActors => {
                self.stats.actor_list_actors_declaration_refusals += 1;
            }
            MeasuredArrayRoute::PlayspaceAuthPlayspaces => {
                self.stats.playspace_auth_playspaces_declaration_refusals += 1;
            }
            MeasuredArrayRoute::AttachChildren => {
                self.stats.attach_children_declaration_refusals += 1;
            }
            MeasuredArrayRoute::AttachmentDataAssets => {
                self.stats.attachment_data_assets_declaration_refusals += 1;
            }
            _ => unreachable!("not a single-object array route"),
        }
    }

    /// Push one row decoded out of a parent payload, named by concatenating
    /// `name`. Addressed inside the payload, not by a declared handle, so its
    /// checksum is null.
    pub(super) fn push_child(
        &mut self,
        handle: u32,
        name: &[&str],
        field: &FlattenedField,
        value: FieldValue,
    ) {
        self.push_field(|names| FieldValues {
            handle,
            field_name: Some(names.intern_fmt(|out| {
                for part in name {
                    out.push_str(part);
                }
            })),
            compatible_checksum: None,
            bit_count: field.bit_count,
            raw_bits: Some(SmallVec::from_slice(&field.raw_bits)),
            value,
        });
    }

    /// Decode a `MultiItemSlot.MultiContents` blob (`TArray<AAresItem*>`) into
    /// one `MultiContents[index]` row per item, the NetGUID in `value_i64` as
    /// for `ItemSlot.Contents`; the parent stays `Raw`. The wire element index
    /// labels the row: arrays are delta-replicated per element, so a re-send may
    /// carry only the changed slot, which arrival order would put in slot 0.
    fn emit_multi_contents(&mut self, raw: &[u8], bit_count: u32) {
        let mut walk = ArrayDecodeStats::default();
        let guids = vrf_decode::decode_unique_object_ref_array(raw, bit_count, &mut walk);
        let Some(guids) = self.stats.accept_array(&walk, guids) else {
            return;
        };
        for (index, guid) in &guids {
            self.emit_struct_sub_field(
                |out| {
                    out.push_str("MultiContents[");
                    push_u32(out, *index);
                    out.push(']');
                },
                Some(i64::from(*guid)),
                None,
            );
            self.stats.multi_contents_items_emitted += 1;
        }
    }

    /// Decode a struct blob with its dedicated decoder and emit one
    /// `{field}[{index}].{member}` row per member that has a value.
    fn decode_struct_blob(&mut self, name: &str, kind: StructBlob, raw: &[u8], bit_count: u32) {
        match kind {
            StructBlob::RoundResults => {
                let Some(rows) = self.decode_blob(raw, bit_count, structs::decode_round_results)
                else {
                    return;
                };
                self.count_decoded_blob(rows.len());
                for rr in rows {
                    let index = rr.round_number;
                    let role = rr.winning_team_role.map(|r| r.as_str().to_owned());
                    let outcome = rr.round_result.map(|o| o.as_str().to_owned());
                    self.emit_blob_members(
                        name,
                        index,
                        [
                            ("RoundNumber", Some(i64::from(rr.round_number)), None),
                            ("WinningTeam", None, rr.winning_team),
                            ("WinningTeamRole", None, role),
                            ("RoundResult", None, outcome),
                            ("WinningTeamMode", rr.winning_team_mode.map(i64::from), None),
                        ],
                    );
                    if let Some(teams) = rr.team_results {
                        self.emit_team_results(name, index, teams);
                    }
                }
            }
            StructBlob::TeamEconomy => {
                let Some(rows) =
                    self.decode_blob(raw, bit_count, structs::decode_team_economy_declared)
                else {
                    return;
                };
                self.count_decoded_blob(rows.len());
                for te in rows {
                    self.emit_blob_members(
                        name,
                        te.index,
                        [
                            ("Index", Some(i64::from(te.index)), None),
                            ("ReplicationId", te.replication_id.map(i64::from), None),
                            ("LoadoutValue", te.loadout_value.map(i64::from), None),
                            (
                                "AverageLoadoutValue",
                                te.average_loadout_value.map(i64::from),
                                None,
                            ),
                        ],
                    );
                }
            }
            StructBlob::RoundInfos => {
                let Some(rows) = self.decode_blob(raw, bit_count, structs::decode_round_infos)
                else {
                    return;
                };
                self.count_decoded_blob(rows.len());
                for ri in rows {
                    self.emit_blob_members(
                        name,
                        ri.index,
                        [
                            ("RoundNumber", ri.round_number.map(i64::from), None),
                            (
                                "StartOfRoundMoney",
                                ri.start_of_round_money.map(i64::from),
                                None,
                            ),
                            (
                                "StartOfRoundLoadoutValue",
                                ri.start_of_round_loadout_value.map(i64::from),
                                None,
                            ),
                            (
                                "EndOfRoundMoney",
                                ri.end_of_round_money.map(i64::from),
                                None,
                            ),
                            (
                                "EndOfRoundLoadoutValue",
                                ri.end_of_round_loadout_value.map(i64::from),
                                None,
                            ),
                        ],
                    );
                }
            }
        }
    }

    /// One decoded blob counts once, however many elements it held; an empty
    /// one counts nothing.
    fn count_decoded_blob(&mut self, elements: usize) {
        if elements != 0 {
            self.stats.struct_blobs_decoded += 1;
        }
    }

    /// One `{name}[{index}].{member}` row per member that carries a value.
    fn emit_blob_members<const N: usize>(
        &mut self,
        name: &str,
        index: u32,
        members: [(&'static str, Option<i64>, Option<String>); N],
    ) {
        for (member, value_i64, value_str) in members {
            if value_i64.is_some() || value_str.is_some() {
                self.emit_struct_sub_field(
                    |out| {
                        out.push_str(name);
                        out.push('[');
                        push_u32(out, index);
                        out.push_str("].");
                        out.push_str(member);
                    },
                    value_i64,
                    value_str,
                );
            }
        }
    }

    /// The nested `TeamResults` of one `RoundResults` element. Only observed
    /// members are emitted: absent sparse entries have no synthetic zero, and
    /// the parent's raw_bits stays intact.
    fn emit_team_results(&mut self, name: &str, index: u32, teams: Vec<structs::TeamRoundResult>) {
        for team in teams {
            let ti = team.index;
            let row = |member: &'static str| {
                move |out: &mut String| {
                    out.push_str(name);
                    out.push('[');
                    push_u32(out, index);
                    out.push_str("].TeamResults[");
                    push_u32(out, ti);
                    out.push_str("].");
                    out.push_str(member);
                }
            };
            if let Some(value) = team.team_name {
                self.emit_struct_sub_field(row("TeamName"), None, Some(value));
            }
            if let Some(value) = team.team_number {
                self.emit_struct_sub_field(row("TeamNumber"), Some(i64::from(value)), None);
            }
            if let Some(value) = team.team_role {
                self.emit_struct_sub_field(row("TeamRole"), None, Some(value.as_str().to_owned()));
            }
            if let Some(value) = team.team_outcome {
                self.emit_struct_sub_field(row("TeamOutcome"), Some(i64::from(value)), None);
            }
        }
    }

    /// Count a struct-blob failure rather than drop it: it costs no rows (the
    /// decoders are additive), but it must not go unsaid.
    fn record_blob_failure(&mut self, err: &dyn std::fmt::Display) {
        self.stats.struct_blobs_failed += 1;
        if self.stats.struct_blob_first_error.is_none() {
            self.stats.struct_blob_first_error = Some(err.to_string());
        }
    }

    /// Run one struct-blob decoder over the blob's declared bit length and
    /// the group's declared names. Every failure, the reader's included, is
    /// recorded here, so the wording cannot drift between the decoders.
    fn decode_blob<T>(
        &mut self,
        raw: &[u8],
        bit_count: u32,
        decode: impl FnOnce(&mut BitReader<'_>, &[Option<&str>]) -> structs::Result<Vec<T>>,
    ) -> Option<Vec<T>> {
        let Ok(mut reader) = BitReader::with_bit_len(raw, u64::from(bit_count)) else {
            self.record_blob_failure(&"declared bit length exceeds buffer");
            return None;
        };
        // The decoded elements own their strings, so once `decode` returns
        // nothing borrows `self.cache` and a failure can be recorded.
        let group = self.cache.get_group_by_path(&self.current_group_path);
        let result = decode(&mut reader, &declared_names(group));
        match result {
            Ok(results) => Some(results),
            Err(err) => {
                self.record_blob_failure(&err);
                None
            }
        }
    }

    /// Emit one struct-blob member row, its name built by `name` straight into
    /// the interner's scratch buffer (no allocation). Only i64 and str are
    /// parameters: no member decodes to a float or a bool.
    fn emit_struct_sub_field(
        &mut self,
        name: impl FnOnce(&mut String),
        value_i64: Option<i64>,
        value_str: Option<String>,
    ) {
        self.push_field(|names| FieldValues {
            handle: 0,
            field_name: Some(names.intern_fmt(name)),
            bit_count: 0,
            raw_bits: None,
            value: FieldValue::from_columns((value_i64, None, None, value_str)),
            ..FieldValues::default()
        });
    }
}

/// Decode one array leaf with its resolved type. Only the wire bytes and
/// width of this leaf are used, even for an RPC named by its parent.
pub(super) fn decode_leaf_with_stats(
    field_type: FieldType,
    field: &FlattenedField,
    failures: &mut u64,
    retain: bool,
) -> FieldValue {
    let value = if retain {
        vrf_decode::decode_field(field_type, &field.raw_bits, field.bit_count)
            .map(|value| FieldValue::from_columns(value.into_columns()))
    } else {
        BitReader::with_bit_len(&field.raw_bits, u64::from(field.bit_count))
            .map_err(vrf_decode::DecodeError::from)
            .and_then(|reader| vrf_decode::validate_field_reader(field_type, reader))
            .map(|()| FieldValue::None)
    };
    value.unwrap_or_else(|_| {
        *failures = failures.saturating_add(1);
        FieldValue::None
    })
}

/// The CombatRoundReports members, by their pre-13.10 handle and name
/// (`tools/combat_reports.py` `NAMES`): the fallback for leaves the overlay has
/// no entry for. A handle alone does not identify a member, because 13.10
/// inserts members and moves the later ones (`Hits` sits where `Damage` did),
/// so a row applies only to its own name, or to an undeclared handle on the
/// legacy layout.
fn combat_report_fallback(handle: u32, declared: Option<&str>, legacy: bool) -> Option<FieldType> {
    let (name, field_type) = match handle {
        3 => ("RoundNum", FieldType::Int32),
        5 => ("RoundNumber", FieldType::Int32),
        11 => ("ParticipantSubject", FieldType::FString),
        12 => ("ParticipantTeamName", FieldType::FName),
        13 => ("ParticipantCharacterIcon", FieldType::ObjectNetGuid),
        18 => ("DamageDealt", FieldType::Float),
        19 => ("HitsDealt", FieldType::Int32),
        20 => ("DamageRecieved", FieldType::Float),
        21 => ("HitsRecieved", FieldType::Int32),
        22 => ("bDidKill", FieldType::Bool),
        23 => ("AssistType", FieldType::EnumByte),
        24 => ("ParticipantsKillerState", FieldType::ObjectNetGuid),
        25 => ("bWasKiller", FieldType::Bool),
        45 | 80 => ("Region", FieldType::EnumByte),
        46 | 81 => ("Hits", FieldType::Int32),
        47 | 82 => ("Damage", FieldType::Float),
        48 | 83 => ("bIsWallPen", FieldType::Bool),
        49 | 84 => ("bIsKill", FieldType::Bool),
        50 | 85 => ("DestroyedArmor", FieldType::ObjectNetGuid),
        96 => ("CombatReportIndex", FieldType::Int32),
        98 => ("ResurrectorPlayerState", FieldType::ObjectNetGuid),
        103 => ("bDied", FieldType::Bool),
        _ => return None,
    };
    declared
        .map_or(legacy, |declared| declared == name)
        .then_some(field_type)
}

#[cfg(test)]
mod tests;
