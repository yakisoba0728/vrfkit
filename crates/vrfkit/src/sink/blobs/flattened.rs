//! Flattened `TArray` parents: walk, type every leaf, then emit.

use smallvec::SmallVec;
use vrf_decode::{
    ABILITY_CASTS_SCHEMA, ArrayDecodeStats, COMBAT_ROUNDS_SCHEMA, COMBAT_ROUNDS_SCHEMA_1310,
    FieldType,
};
use vrf_export::FieldValue;

use super::framing::{active_blind_array_bits, strict_nested_array_preflight};
use super::leaves::decode_leaf;
use super::nested::{
    EFFECT_LOCATIONS_ARRAY, decode_effect_locations, decode_nested, effect_locations_declared,
};
use super::rules::{LEAF_RULES, Leaf, combat_report_fallback, leaf_rule, rule_handles};
use super::single_object::single_object_array_spec;
use super::{ArrayKind, declared_at, declared_names};
use crate::sink::{ArrayDecoders, ExportSink, MeasuredArrayRoute, TABLE};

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
}
