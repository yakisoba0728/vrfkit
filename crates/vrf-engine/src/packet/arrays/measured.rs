#![forbid(unsafe_code)]

//! Property arrays first resolve each physical slot. On routes requiring an
//! exact set of members, finish that pass before publishing any child rows.
//! Nested arrays have their own decoder so the outer rows remain borrowed.

use super::{
    ArrayRoute as Route, Decoder, Expansion, Group, Scratch, declares,
    framing::empty_trailer,
    leaves::{self, Leaf},
    objects::Objects,
    preflight, rules, slots,
};
use smallvec::SmallVec;
use vrf_data::{Catalog, DeclarationKey, DeclarationKind};
use vrf_decode::{
    ABILITY_CASTS_SCHEMA, ArrayDecodeStats, ArrayMember, FieldType, FlattenedField, GroupHashState,
    OVERLAY_TABLE, StructArrayDecoder,
    continuous_effects::{EffectSource, Layout},
    group_hash_state, resolve_field_type_with_checksum_hashed,
};
use vrf_records::FieldValue;

const REPORTS: &str =
    "/Game/GameModes/Bomb/Bomb_CombatReportComponent.Bomb_CombatReportComponent_C";

fn admits_member(group: Option<&Group>, kind: Expansion, member: ArrayMember) -> bool {
    let h = member.handle;
    if matches!(kind, Expansion::Rounds) && matches!(h, 11 | 12) {
        if let Some(g) = group.filter(|g| g.path == REPORTS) {
            return member.depth == 2
                && if h == 11 {
                    declares(g, h, "ParticipantSubject", 1_665_285_997)
                } else {
                    declares(g, h, "ParticipantTeamName", 857_091_899)
                };
        }
    }
    let Some(label) = member.schema_name else {
        return !member.is_array;
    };
    let Some(d) = group.and_then(|g| g.get_field(h)) else {
        return false;
    };
    match kind {
        Expansion::Rounds => matches!(
            (h, d.name.as_str(), d.compatible_checksum),
            (4, "Reports", 385_022_507)
                | (10, "Interactions", 1_722_537_436)
                | (26, "DealtIteractions", 2_666_639_944)
                | (44 | 45, "RegionalDamageInteractions", 1_079_137_736)
                | (61 | 62, "ReceivedInteractions", 3_232_674_248)
                | (79 | 81, "RegionalDamageInteractions", 2_511_148_387)
        ),
        Expansion::Ability => {
            d.name
                .split_once('_')
                .is_some_and(|(base, _)| base == label)
                && matches!(
                    (h, d.compatible_checksum),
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
        _ => false,
    }
}

fn locations(catalog: Catalog, group: &Group) -> bool {
    let Some(d) = group.get_field(9) else {
        return false;
    };
    let key = DeclarationKey::new(
        &group.path,
        &d.name,
        9,
        d.compatible_checksum,
        DeclarationKind::Member,
    );
    key.and_then(|key| catalog.expansion(key)) == Some(Route::AbilityEffectLocations)
        && declares(group, 10, &d.name, 157_437_919)
}

struct Types<'a> {
    path: &'a str,
    hash: GroupHashState,
    group: Option<&'a Group>,
    layout: Layout,
    legacy: bool,
    // Restrict the linear memo to common repeated slots. Distinct untrusted
    // handles must never turn the lookup into a quadratic scan.
    cache: SmallVec<[(u32, Option<FieldType>); 16]>,
}

impl Types<'_> {
    fn select(
        &mut self,
        kind: Expansion,
        nested: bool,
        field: &FlattenedField,
        refusals: &mut u64,
    ) -> Option<Leaf> {
        let h = field.handle;
        let declaration = self.group.and_then(|g| g.get_field(h));
        let name = declaration.map(|d| d.name.as_str());
        let ty = match self.cache.iter().find(|e| e.0 == h) {
            Some(hit) => hit.1,
            None => {
                let ty = resolve_field_type_with_checksum_hashed(
                    &OVERLAY_TABLE,
                    self.path,
                    self.hash,
                    name,
                    Some(h),
                    None,
                );
                if self.cache.len() < 16 {
                    self.cache.push((h, ty));
                }
                ty
            }
        };
        if let Expansion::Route(route) = kind {
            return rules::select(route, self.layout, nested, field, declaration, ty, refusals);
        }
        match ty {
            None if matches!(kind, Expansion::Rounds) => {
                rules::combat(h, name, self.legacy).map(Leaf::Scalar)
            }
            Some(FieldType::Raw | FieldType::Skip) | None => None,
            Some(t) => Some(Leaf::Scalar(t)),
        }
    }
}

impl Decoder<'_> {
    fn array_width(
        &mut self,
        route: Route,
        layout: Layout,
        group: Option<&Group>,
        raw: &[u8],
        bits: u32,
    ) -> Option<u32> {
        if route == Route::ActiveBlinds
            && layout.source_id() == EffectSource::IndexedZero
            && (!group.is_some_and(|g| rules::blind_group(layout, g))
                || layout.decode_blinds(raw, bits).is_err())
        {
            self.stats.array_leaf_refusals += 1;
            return None;
        }
        let mut width = bits;
        if matches!(
            route,
            Route::ActiveBlinds | Route::VisibleCharacterOverrides
        ) && empty_trailer(raw, bits)
        {
            width -= 8;
            if route == Route::ActiveBlinds {
                self.stats.active_blinds_empty_trailers += 1;
            } else {
                self.stats.visible_character_overrides_empty_trailers += 1;
            }
        }
        if route.expansion().exact_members && !preflight(raw, width, rules::strict_handles(route)) {
            self.stats.array.errors += 1;
            return None;
        }
        if route == Route::TrackedRewards && bits == 24 && raw == [2, 0, 0] {
            self.stats.tracked_rewards_opaque_empty_variants += 1;
            return None;
        }
        Some(width)
    }

    pub(super) fn flattened(
        &mut self,
        storage: &mut Scratch,
        group: Option<&Group>,
        kind: Expansion,
        (handle, parent): (u32, &str),
        (raw, bits): (&[u8], u32),
    ) {
        let layout = Layout::from(self.catalog.build);
        let (schema, width, route) = match kind {
            Expansion::Rounds => (Some(self.catalog.build.combat_rounds()), bits, None),
            Expansion::Ability => (Some(&ABILITY_CASTS_SCHEMA), bits, None),
            Expansion::Route(route) => {
                if matches!(
                    route,
                    Route::ActiveBlinds | Route::VisibleCharacterOverrides
                ) && handle != 2
                {
                    self.stats.array_leaf_refusals += 1;
                    return;
                }
                if let Some(objects) = Objects::select(route) {
                    objects.emit(self, &mut storage.outer, group, handle, raw, bits);
                    return;
                }
                let Some(width) = self.array_width(route, layout, group, raw, bits) else {
                    return;
                };
                (None, width, Some(route))
            }
            _ => unreachable!(),
        };
        let data = if bits == width {
            raw
        } else {
            raw.strip_suffix(&[0]).unwrap_or(raw)
        };
        let names = slots(group);
        let mut stats = ArrayDecodeStats::default();
        let rows =
            storage
                .outer
                .decode_checked(data, width, schema, &names, &mut stats, |member| {
                    let allowed = admits_member(group, kind, member);
                    self.stats.array_leaf_refusals += u64::from(!allowed);
                    allowed
                });
        let Some(rows) = self.stats.accept_array(&stats, rows) else {
            return;
        };
        let path = self.binding.path.clone();
        let mut types = Types {
            path: &path,
            hash: group_hash_state(&path),
            group,
            layout,
            legacy: self.catalog.build.version() < "13.10",
            cache: SmallVec::new(),
        };
        let leaves: SmallVec<[_; 16]> = rows
            .iter()
            .map(|f| types.select(kind, false, f, &mut self.stats.array_leaf_refusals))
            .collect();
        if route.is_some_and(|r| r.expansion().exact_members) && leaves.iter().any(Option::is_none)
        {
            self.stats.array_leaf_decode_errors += 1;
            return;
        }
        let has_locations =
            matches!(kind, Expansion::Ability) && group.is_some_and(|g| locations(self.catalog, g));
        let before = self.stats.fields_emitted;
        for (f, leaf) in rows.iter().zip(leaves) {
            let value = leaf.map_or(FieldValue::None, |ty| {
                leaves::decode(
                    ty,
                    f,
                    &mut self.stats.array_leaf_decode_errors,
                    self.mode.rows(),
                )
            });
            self.child(f.handle, &[parent, &f.path], f, value);
            if has_locations && f.handle == 9 {
                self.nested(
                    &mut storage.nested,
                    &mut types,
                    Route::AbilityEffectLocations,
                    parent,
                    f,
                    &[],
                );
            } else if let (Some(Leaf::Nested), Some(route)) = (leaf, route) {
                self.nested(&mut storage.nested, &mut types, route, parent, f, &names);
            }
        }
        if let Some(r) = route {
            self.stats.children(r, self.stats.fields_emitted - before);
        }
    }

    fn nested(
        &mut self,
        decoder: &mut StructArrayDecoder,
        types: &mut Types<'_>,
        route: Route,
        parent: &str,
        container: &FlattenedField,
        names: &[Option<&str>],
    ) {
        let raw = &container.raw_bits;
        let bits = container.bit_count;
        let points = route == Route::AbilityEffectLocations;
        if points && empty_trailer(raw, bits) {
            self.stats.ability_effect_locations_empty_trailers += 1;
            return;
        }
        let allowed = if points {
            &[10][..]
        } else {
            rules::nested_handles(route)
        };
        if !preflight(raw, bits, allowed) {
            self.stats.array.errors += 1;
            return;
        }
        let mut stats = ArrayDecodeStats::default();
        let leaves = decoder.decode_unique(raw, bits, None, names, &mut stats);
        let Some(leaves) = self.stats.accept_array(&stats, leaves) else {
            return;
        };
        let mut values = SmallVec::<[(&str, FieldValue); 4]>::new();
        for f in leaves {
            if points {
                let Some(value) = f
                    .path
                    .split_once('.')
                    .map(|p| p.0)
                    .zip(leaves::vector(f, self.mode.rows()))
                else {
                    self.stats.array_leaf_decode_errors += 1;
                    return;
                };
                values.push(value);
            } else {
                let leaf = types.select(
                    Expansion::Route(route),
                    true,
                    f,
                    &mut self.stats.array_leaf_refusals,
                );
                let Some(Leaf::Scalar(ty)) = leaf else {
                    self.stats.array_leaf_decode_errors += 1;
                    return;
                };
                let value = leaves::scalar(ty, f, &mut self.stats.array_leaf_decode_errors, true);
                if value.is_none() {
                    return;
                }
                values.push((&f.path, value));
            }
        }
        for (f, (suffix, value)) in leaves.iter().zip(values) {
            self.child(f.handle, &[parent, &container.path, suffix], f, value);
            if points {
                self.stats.route_children_ability_effect_locations += 1;
            }
        }
    }
}
