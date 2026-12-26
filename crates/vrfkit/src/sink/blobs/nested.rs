//! Containers inside a flattened array: nested member arrays and `EffectLocations`.

use smallvec::SmallVec;
use vrf_decode::{ArrayDecodeStats, FlattenedField, GroupHashState, StructArrayDecoder};
use vrf_export::FieldValue;
use vrf_schema::NetFieldExportGroup;

use super::declared_at;
use super::framing::{active_blind_array_bits, strict_nested_array_preflight};
use super::leaves::{decode_leaf_with_stats, finite_vector};
use super::rules::{Leaf, NESTED_RULES, leaf_rule, rule_handles};
use crate::sink::measured_routes::RouteSource;
use crate::sink::{ExportStats, MeasuredArrayRoute, TABLE};

// Stage just one container. Only a fully typed set can follow its raw row.
pub(super) type NestedMembers<'a> = SmallVec<[(&'a FlattenedField, &'a str, FieldValue); 4]>;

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
pub(super) fn decode_nested<'a>(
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
        )
        .record(&mut stats.array_leaf_refusals);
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
pub(super) const EFFECT_LOCATIONS_ARRAY: u32 = 9;

const EFFECT_LOCATIONS_ELEMENT: (u32, u32) = (10, 157_437_919);

/// Check the declaring group and both member handles. The outer array
/// can also occur on a class with a different nested layout.
pub(super) fn effect_locations_declared(group: &NetFieldExportGroup) -> bool {
    let Some(parent) = group.get_field(EFFECT_LOCATIONS_ARRAY) else {
        return false;
    };
    let route = MeasuredArrayRoute::lookup(
        RouteSource::Nested,
        &group.path,
        &parent.name,
        Some(parent.compatible_checksum),
    );
    let (handle, checksum) = EFFECT_LOCATIONS_ELEMENT;
    route == Some(MeasuredArrayRoute::AbilityEffectLocations)
        && group
            .get_field(handle)
            .is_some_and(|field| field.name == parent.name && field.compatible_checksum == checksum)
}

/// The `FVector` elements of one cast's `EffectLocations` container, all or
/// nothing: the strict preflight, a clean exact walk, and every element a
/// finite 192-bit window at the element handle with a unique index. Each
/// member's path is shortened to `[index]`. An empty delta carrying one extra
/// zero IntPacked after its index terminator counts one empty trailer.
pub(super) fn decode_effect_locations<'a>(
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
