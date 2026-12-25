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
mod tests {
    use super::*;
    use crate::sink::test_fixtures::Rig;
    use crate::sink::{ArrayRoutePlan, ExportStats, MeasuredArrayRoutes, RecordBuffers};
    use std::sync::Arc;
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
            "AuthPlayspaces" => 2,
            "AttachChildren" => 4,
            "AttachmentDataAssets" => 19,
            _ => 0,
        };
        export_array_at(parent_handle, identity, leaves, bits, branch)
    }

    fn array_rig(
        parent_handle: u32,
        identity: (&str, &str, u32),
        leaves: &[(u32, &str, u32)],
    ) -> Rig {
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
        let (records, stats) =
            export_array(FOCUS_PARENT, &[FOCUS_MEMBER], &bits, Some(FOCUS_BUILD));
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
            sink.retain_rows = retain;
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
                sink.retain_rows = retain;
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

    /// `EffectID` is an `int64` (see `LEAF_RULES`): bit 63 set is a
    /// negative ID, not an overflow a `UInt64` read would refuse.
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
            assert_eq!(member, None, "{blocked:?}");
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
                let (records, stats) = export_array(identity, &[leaf], &bits, branch);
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
                let want = MeasuredArrayRoute::ALL
                    .map(|r| u64::from(r == route && admitted.admits(route)));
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

    const ABILITY_GROUP: &str = "/Game/Characters/_Core/Comp_AbilityStatisticsReplicator.Comp_AbilityStatisticsReplicator_C";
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
            let (records, stats) =
                effect_locations_export(&container, branch, EFFECT_NAME, checksums);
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
                Some(
                    "AbilityCastsThisRound[0].EffectLocations_43_87E1E5154C2FB9C8A2D7FABF07AB5AF2"
                ),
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
                    assert_eq!(row.raw_bits.as_deref().map(<[u8]>::len), Some(24));
                    assert!(row.value_str().is_some(), "{branch}: typed VectorDouble");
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
            let (records, stats) =
                effect_locations_export(&container, branch, EFFECT_NAME, checksums);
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
            let (_, stats) =
                effect_locations_export(&unpack(&bytes), branch, EFFECT_NAME, checksums);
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
            &[(4, "Reports", 0), (6, "HUDConfig", 0)],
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
            &[(4, "Reports", 0), (6, "HUDConfig", 0)],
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
                (4, "Reports", 0),
                (10, "Interactions", 0),
                (26, "DealtInteractions", 0),
                (45, "RegionalDamageInteractions", 0),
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
            &[(45, "RegionalDamageInteractions", 0)],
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
            let (rows, stats) = export_array((group, name, 0), &[], &outer, None);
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
                let (records, stats) =
                    export_array(identity, &[declared], &bits, Some(MEASURED_BUILD));
                assert_eq!(records.fields.len(), 1, "{at} {declared:?}");
                assert_eq!(stats.array_leaf_decode_errors, 1, "{at} {declared:?}");
            }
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
            Some(Leaf::Field(FieldType::Float))
        );
        assert_eq!(effects(33, Some(FieldType::Double)), None);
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
            None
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
            sink.retain_rows = retain;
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
}
