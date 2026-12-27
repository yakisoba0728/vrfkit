//! Flattened `TArray` parents: walk, type every leaf, then emit.

use smallvec::SmallVec;
use vrf_decode::{
    ABILITY_CASTS_SCHEMA, ArrayDecodeStats, ArrayMember, COMBAT_ROUNDS_SCHEMA,
    COMBAT_ROUNDS_SCHEMA_1310, FieldType, FlattenedField, GroupHashState, StructArrayDecoder,
};
use vrf_export::FieldValue;
use vrf_schema::NetFieldExportGroup;

use super::framing::{strict_nested_array_preflight, strip_empty_trailer};
use super::leaves::decode_leaf;
use super::nested::{
    EFFECT_LOCATIONS_ARRAY, decode_effect_locations, decode_nested, effect_locations_declared,
};
use super::rules::{
    LEAF_RULES, Leaf, LeafRule, blind_rules, combat_report_fallback, leaf_rule, rule_handles,
};
use super::single_object::single_object_array_spec;
use super::{ArrayKind, declared_at, declared_names};
use crate::groups::{BOMB_COMBAT_REPORT, blind_members, declares};
use crate::sink::{ArrayDecoders, ExportSink, ExportStats, MeasuredArrayRoute, TABLE};

/// One entry per leaf of a walk, in walk order. `None` leaves it untyped.
type Leaves = SmallVec<[Option<Leaf>; 16]>;

/// Verify only the windows whose identity the nesting schema supplies.
/// Legacy path spellings differ from the replay at three combat handles.
/// Blueprint members have an editor suffix and a type-dependent checksum.
fn declared_member(
    group: Option<&NetFieldExportGroup>,
    kind: ArrayKind,
    member: ArrayMember,
) -> bool {
    // Combat-report children lose their declaration checksums in the
    // exported rows. Verify each identity at its original observation.
    if kind == ArrayKind::Rounds && matches!(member.handle, 11 | 12) {
        if let Some(group) = group.filter(|g| g.path == BOMB_COMBAT_REPORT) {
            return member.depth == 2
                && group.get_field(member.handle).is_some_and(|field| {
                    matches!(
                        (
                            member.handle,
                            field.name.as_str(),
                            field.compatible_checksum
                        ),
                        (11, "ParticipantSubject", 1_665_285_997)
                            | (12, "ParticipantTeamName", 857_091_899)
                    )
                });
        }
    }
    let Some(label) = member.schema_name else {
        return !member.is_array;
    };
    let Some(field) = group.and_then(|g| g.get_field(member.handle)) else {
        return false;
    };
    let name = field.name.as_str();
    let checksum = field.compatible_checksum;
    match kind {
        ArrayKind::Rounds => {
            let (wire_name, expected) = match member.handle {
                4 => ("Reports", 385_022_507),
                10 => ("Interactions", 1_722_537_436),
                26 => ("DealtIteractions", 2_666_639_944),
                44 | 45 => ("RegionalDamageInteractions", 1_079_137_736),
                61 | 62 => ("ReceivedInteractions", 3_232_674_248),
                79 | 81 => ("RegionalDamageInteractions", 2_511_148_387),
                _ => return false,
            };
            name == wire_name && checksum == expected
        }
        ArrayKind::AbilityCasts => {
            name.split_once('_').is_some_and(|(base, _)| base == label)
                && matches!(
                    (member.handle, checksum),
                    (13, 4_212_215_710)
                        | (14, 1_046_360_960 | 2_902_927_578)
                        | (15, 1_501_442_154)
                        | (16, 1_381_242_086)
                        | (17, 3_277_153_980)
                        | (18, 1_657_992_962)
                        | (19, 1_155_505_403)
                        | (20, 1_449_763_166)
                )
        }
        ArrayKind::Measured(_) => false,
    }
}

impl ExportSink<'_> {
    /// Flatten a known array field, emitting nested rows after their raw containers.
    pub(super) fn emit_flattened_array(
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
        let route = match kind {
            ArrayKind::Measured(route) => Some(route),
            ArrayKind::Rounds | ArrayKind::AbilityCasts => None,
        };
        if let Some(route) = route {
            if !self.admits(route) {
                return;
            }
            if matches!(
                route,
                MeasuredArrayRoute::VisibleCharacterOverrides | MeasuredArrayRoute::ActiveBlinds
            ) && parent_handle != 2
            {
                self.stats.array_leaf_refusals += 1;
                return;
            }
            if let Some(spec) = single_object_array_spec(route) {
                self.emit_single_object_array(decoder, parent_handle, raw, bit_count, spec);
                return;
            }
        }
        let group = self.cache.get_group_by_path(&self.current_group_path);
        let blinds;
        let rules: &[LeafRule] = if route == Some(MeasuredArrayRoute::ActiveBlinds) {
            let Some(layout) = self.array_routes.effects else {
                return;
            };
            // Even a partial update must agree with the complete indexed layout.
            if layout.source_id() == vrf_decode::continuous_effects::EffectSource::IndexedZero
                && (!group.is_some_and(|g| declares(g, 3, &blind_members(layout.source_first())))
                    || layout.decode_blinds(raw, bit_count).is_err())
            {
                self.stats.array_leaf_refusals += 1;
                return;
            }
            blinds = blind_rules(layout);
            &blinds
        } else {
            LEAF_RULES
        };
        let (schema, array_bits) = match kind {
            ArrayKind::Rounds if self.release_1310_layouts() => {
                (Some(&COMBAT_ROUNDS_SCHEMA_1310), bit_count)
            }
            ArrayKind::Rounds => (Some(&COMBAT_ROUNDS_SCHEMA), bit_count),
            ArrayKind::AbilityCasts => (Some(&ABILITY_CASTS_SCHEMA), bit_count),
            ArrayKind::Measured(route) => {
                let Some(array_bits) =
                    measured_array_bits(route, rules, raw, bit_count, self.stats)
                else {
                    return;
                };
                (None, array_bits)
            }
        };
        let names = declared_names(group);
        let mut walk = ArrayDecodeStats::default();
        // Only a preflighted, counted trailer can shorten the window. The
        // checked walker needs its exact storage as well as its bit length.
        let raw = if array_bits < bit_count {
            raw.strip_suffix(&[0]).unwrap_or(raw)
        } else {
            raw
        };
        let flattened =
            decoder.decode_checked(raw, array_bits, schema, &names, &mut walk, |member| {
                let valid = declared_member(group, kind, member);
                self.stats.array_leaf_refusals += u64::from(!valid);
                valid
            });
        let Some(flattened) = self.stats.accept_array(&walk, flattened) else {
            return;
        };

        // Every leaf is typed before any row is pushed.
        let leaves = type_leaves(
            flattened,
            &names,
            group,
            (&self.current_group_path, self.current_group_hash),
            (kind, rules),
            !self.release_1310_layouts(),
            &mut self.stats.array_leaf_refusals,
        );
        drop(names);
        if route.is_some_and(MeasuredArrayRoute::requires_exact_members)
            && leaves.iter().any(|leaf| leaf.is_none())
        {
            self.stats.array_leaf_decode_errors += 1;
            return;
        }

        let rows_before = self.stats.fields_emitted;
        self.emit_leaves(nested, parent, kind, flattened, leaves);
        if let Some(route) = route {
            *self.stats.route_children(route) += self.stats.fields_emitted - rows_before;
        }
    }

    /// Emit one child per leaf, then the members of each nested container
    /// directly after its raw row. A container that is refused keeps that row
    /// and cannot suppress the next container's children.
    fn emit_leaves(
        &mut self,
        nested: &mut StructArrayDecoder,
        parent: &str,
        kind: ArrayKind,
        flattened: &[FlattenedField],
        leaves: Leaves,
    ) {
        let effect_locations = kind == ArrayKind::AbilityCasts
            && self.admits(MeasuredArrayRoute::AbilityEffectLocations)
            && self
                .cache
                .get_group_by_path(&self.current_group_path)
                .is_some_and(effect_locations_declared);
        for (f, leaf) in flattened.iter().zip(leaves) {
            let value = {
                let errors = &mut self.stats.array_leaf_decode_errors;
                leaf.map_or(FieldValue::None, |leaf| {
                    decode_leaf(leaf, f, errors, self.mode.retain_rows())
                })
            };
            // `f.path` carries its own leading separator: "Rounds[0].RoundNumber".
            self.push_child(f.handle, &[parent, &f.path], f, value);
            let members = if effect_locations && f.handle == EFFECT_LOCATIONS_ARRAY {
                decode_effect_locations(nested, f, self.stats, self.mode.retain_rows())
            } else if let (Some(Leaf::Nested), ArrayKind::Measured(route)) = (leaf, kind) {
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
            for (member, suffix, value) in members.into_iter().flatten() {
                self.push_child(member.handle, &[parent, &f.path, suffix], member, value);
                if kind == ArrayKind::AbilityCasts {
                    *self
                        .stats
                        .route_children(MeasuredArrayRoute::AbilityEffectLocations) += 1;
                }
            }
        }
    }
}

/// The framing checks a measured parent passes before its walk, and the bit
/// count to walk. `None` keeps only the raw parent; the reason is counted here.
fn measured_array_bits(
    route: MeasuredArrayRoute,
    rules: &[LeafRule],
    raw: &[u8],
    bit_count: u32,
    stats: &mut ExportStats,
) -> Option<u32> {
    let blinds = route == MeasuredArrayRoute::ActiveBlinds;
    let visible = route == MeasuredArrayRoute::VisibleCharacterOverrides;
    let array_bits = if blinds || visible {
        strip_empty_trailer(raw, bit_count)
    } else {
        bit_count
    };
    if array_bits != bit_count {
        if visible {
            stats.visible_character_overrides_empty_trailers += 1;
        } else {
            stats.active_blinds_empty_trailers += 1;
        }
    }
    // Require declared handles and explicit terminators on these routes.
    if route.requires_exact_members()
        && !strict_nested_array_preflight(raw, array_bits, &rule_handles(rules, route))
    {
        stats.array.errors += 1;
        return None;
    }
    // The sole measured empty variant: capacity one, the index-zero terminator
    // and an opaque zero byte. A literal, not a relaxation.
    if route == MeasuredArrayRoute::TrackedRewards && bit_count == 24 && raw == [2, 0, 0] {
        stats.tracked_rewards_opaque_empty_variants += 1;
        return None;
    }
    Some(array_bits)
}

/// Type each leaf by the overlay keyed on the declared name, resolved once per
/// handle: an ordinary field's resolution order minus the checksum-keyed steps
/// (scoped types, checksum fallback), which type none of the untyped array
/// leaves measured. `legacy` is the pre-13.10 layout.
fn type_leaves(
    flattened: &[FlattenedField],
    names: &[Option<&str>],
    group: Option<&NetFieldExportGroup>,
    (group_path, group_hash): (&str, GroupHashState),
    (kind, rules): (ArrayKind, &[LeafRule]),
    legacy: bool,
    refusals: &mut u64,
) -> Leaves {
    let mut resolved_cache: SmallVec<[(u32, Option<FieldType>); 16]> = SmallVec::new();
    flattened
        .iter()
        .map(|f| {
            let name = declared_at(names, f.handle);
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
            leaf_for((kind, rules), f, name, group, resolved, legacy, refusals)
        })
        .collect()
}

/// One leaf's type, from what the overlay `resolved` for it.
fn leaf_for(
    (kind, rules): (ArrayKind, &[LeafRule]),
    field: &FlattenedField,
    name: Option<&str>,
    group: Option<&NetFieldExportGroup>,
    resolved: Option<FieldType>,
    legacy: bool,
    refusals: &mut u64,
) -> Option<Leaf> {
    let ArrayKind::Measured(route) = kind else {
        // An entry that says Raw or Skip is a decision, not a gap: only no
        // entry at all falls through to the CombatReport names.
        let field_type = match resolved {
            None if kind == ArrayKind::Rounds => combat_report_fallback(field.handle, name, legacy),
            Some(FieldType::Raw | FieldType::Skip) => None,
            typed => typed,
        };
        return field_type.map(Leaf::Field);
    };
    // Treat a placeholder Raw overlay entry for this measured leaf as no
    // entry: the route's exact checksum and 408-bit width are the evidence.
    let resolved = match route {
        MeasuredArrayRoute::AllPlayersObfuscatedPlayerInformation if field.handle == 48 => {
            resolved.filter(|t| *t != FieldType::Raw)
        }
        _ => resolved,
    };
    let checksum = group
        .and_then(|group| group.get_field(field.handle))
        .map(|field| field.compatible_checksum);
    leaf_rule(
        rules,
        route,
        field.handle,
        field.bit_count,
        name,
        checksum,
        resolved,
    )
    .record(refusals)
}
