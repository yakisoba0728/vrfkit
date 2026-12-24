//! Per-handle plan memo: which declared group an interned group path names,
//! and, for each handle, everything the hot loop derives from the field's
//! declared name and checksum. Without it every field row hashed its group path
//! into `NetGuidCache::by_path` and its name into the [`NameInterner`], matched
//! the name against every additive pass's literals, and every RPC parameter row
//! also formatted and hashed `"Function.Param"` and hashed its parameter
//! group's long path again.
//!
//! Nothing here can serve a stale answer. The group position and the path's
//! hash state are stamped with `NetGuidCache::schema_generation`, which every
//! path-to-position change bumps; the whole memo starts over when it moves. The
//! field itself is read live from the cache, so a field set after the memo was
//! filled is seen: a [`FieldPlan`] is reused only after the live name text and
//! checksum equal the ones it was built from, and a [`ParamPlan`] only after its
//! function, parameter text and checksum do. A renamed field re-plans instead of
//! shipping the old spelling or the old route. What the memo saves is the
//! hashing and the string matching, not the lookup of the current value.
//!
//! The overlay's resolution lives inside the plan: it is a pure function of the
//! group path (the entry), the handle (the slot), the field name and the
//! checksum, against the static table, and a plan is reused only for the exact
//! name and checksum it was built from. One lookup and one validation therefore
//! serve the route and the resolution of a field. An RPC parameter the group
//! does not declare (or whose function has no parameter group) gets an unnamed
//! plan too, validated against its `"{function}._h{handle}"` text, so only a
//! new (function, handle) pays formatting and resolution.

use std::sync::Arc;

use vrf_decode::{GroupHashState, OverlayResolution, group_hash_state, resolve_overlay};
use vrf_schema::{FxHashMap, NetGuidCache};

use super::TABLE;
use super::blobs::{FieldRoute, classify_field_route};
use super::intern::{NameInterner, push_u32};
use super::rpc::ParamRoute;

/// Group entries held before the memo starts over. Interned paths number in
/// the hundreds; past the interner's cap every
/// block's path is a fresh `Arc`, and this bound is what stops the memo
/// growing with them.
const MAX_GROUPS: usize = 4_096;

/// Handles remembered per group; a handle past it is answered without the
/// memo. Declared slot counts are far below it, but the handle is off the wire.
const MAX_HANDLES: usize = 1_024;

#[derive(Debug, Clone, Default)]
pub(super) struct FieldNameMemo {
    schema_generation: u64,
    /// Keyed by the address of the interned path's text. The entry holds the
    /// `Arc` itself, so the address cannot be freed and reused by other text
    /// while its entry exists.
    index: FxHashMap<usize, usize>,
    /// The entries, in the order they were created; `index` and `last` hold
    /// positions in it.
    groups: Vec<GroupNames>,
    /// The key and position of the entry the last call returned: a block's
    /// fields all name one path, so most calls skip the hash probe.
    last: Option<(usize, usize)>,
}

#[derive(Debug, Clone)]
pub(super) struct GroupNames {
    path: Arc<str>,
    /// Position of the group `path` names in `NetGuidCache::groups`.
    group: Option<usize>,
    /// The overlay key's hash state for `path`, computed once.
    hash: GroupHashState,
    /// Capacity hint shared by the vectors. Allocate each only on first use.
    slots: usize,
    /// What the hot loop derives from each field's declaration, by handle.
    plans: Vec<Option<FieldPlan>>,
    /// The `"Function.Param"` pooled name and route of each RPC parameter.
    params: Vec<Option<ParamPlan>>,
    /// The parameter group each RPC handle's function names, for a block of
    /// this path.
    param_groups: Vec<Option<ParamGroupSlot>>,
}

/// One handle's declaration as the cache holds it, and what is derived from it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct FieldPlan {
    /// The pooled name: the declared one, or the overlay handle table's for a
    /// group declared without names.
    name: Option<Arc<str>>,
    /// Whether the cache declared the field (name and checksum below are then
    /// its own).
    declared: bool,
    checksum: Option<u32>,
    route: FieldRoute,
    /// The overlay's resolution for exactly this name, checksum and handle.
    overlay: OverlayResolution,
}

/// What a field row needs from its handle's [`FieldPlan`].
#[derive(Debug, Clone)]
pub(super) struct FieldInfo {
    pub(super) name: Option<Arc<str>>,
    pub(super) checksum: Option<u32>,
    pub(super) route: FieldRoute,
    pub(super) overlay: OverlayResolution,
}

#[derive(Debug, Clone)]
struct ParamPlan {
    qualified: Arc<str>,
    /// Byte offset of the inserted dot. Either input can contain more dots,
    /// and only the unqualified parameter keys the overlay.
    function_len: usize,
    checksum: Option<u32>,
    route: ParamRoute,
    /// The overlay's resolution for this declared parameter name, checksum and
    /// handle in the parameter group.
    overlay: OverlayResolution,
    /// Whether the plan came from a declared parameter name (as opposed to a
    /// synthesized `"{function}._h{handle}"`).
    named: bool,
    /// Whether the route was classified against this entry's path as the
    /// parameter group, or with no parameter group (`None`).
    grouped: bool,
}

/// What an RPC parameter row needs from its handle's [`ParamPlan`].
#[derive(Debug, Clone)]
pub(super) struct ParamInfo {
    pub(super) qualified: Arc<str>,
    pub(super) route: ParamRoute,
    pub(super) overlay: OverlayResolution,
}

#[derive(Debug, Clone)]
struct ParamGroupSlot {
    function: Box<str>,
    group: Option<Arc<str>>,
}

impl FieldNameMemo {
    /// The entry for `path`, created (and the group looked up by text) on first
    /// use and whenever the cache's schema generation has moved.
    pub(super) fn group(&mut self, cache: &NetGuidCache, path: &Arc<str>) -> &mut GroupNames {
        let generation = cache.schema_generation();
        if self.schema_generation != generation {
            self.index.clear();
            self.groups.clear();
            self.last = None;
            self.schema_generation = generation;
        }
        let key = Arc::as_ptr(path).cast::<u8>() as usize;
        let position = match self.last {
            Some((last_key, position)) if last_key == key => position,
            _ => {
                if self.groups.len() >= MAX_GROUPS && !self.index.contains_key(&key) {
                    self.index.clear();
                    self.groups.clear();
                }
                let groups = &mut self.groups;
                let position = *self.index.entry(key).or_insert_with(|| {
                    let group = cache.group_index_by_path(path);
                    let slots = group
                        .and_then(|i| cache.groups().get(i))
                        .map_or(0, |g| g.fields.len().min(MAX_HANDLES));
                    groups.push(GroupNames {
                        path: Arc::clone(path),
                        group,
                        slots,
                        hash: group_hash_state(path),
                        plans: Vec::new(),
                        params: Vec::new(),
                        param_groups: Vec::new(),
                    });
                    groups.len() - 1
                });
                self.last = Some((key, position));
                position
            }
        };
        &mut self.groups[position]
    }
}

impl FieldPlan {
    /// The plan for `handle`, built from what the cache declares there.
    fn build(
        path: &str,
        hash: GroupHashState,
        names: &mut NameInterner,
        handle: u32,
        declared: Option<(&str, u32)>,
    ) -> Self {
        let (name, checksum) = match declared {
            Some((name, checksum)) => (Some(names.intern(name)), Some(checksum)),
            // A group declared without field names: the handle table's name.
            None => (
                TABLE
                    .lookup_handle(path, handle)
                    .map(|name| names.intern(name)),
                None,
            ),
        };
        let route = classify_field_route(path, name.as_deref(), checksum);
        let overlay = resolve_overlay(&TABLE, path, hash, name.as_deref(), handle, checksum);
        Self {
            name,
            declared: declared.is_some(),
            checksum,
            route,
            overlay,
        }
    }

    /// Whether this plan was built from `declared`: the same declared name text
    /// and checksum, or still undeclared.
    fn built_from(&self, declared: Option<(&str, u32)>) -> bool {
        match declared {
            Some((name, checksum)) => {
                self.declared
                    && self.checksum == Some(checksum)
                    && self.name.as_deref() == Some(name)
            }
            None => !self.declared,
        }
    }

    fn info(&self) -> FieldInfo {
        FieldInfo {
            name: self.name.clone(),
            checksum: self.checksum,
            route: self.route,
            overlay: self.overlay,
        }
    }
}

impl GroupNames {
    /// Position of this path's group in `NetGuidCache::groups`, as
    /// `NetGuidCache::group_index_by_path` returned it under this generation.
    pub(super) fn group_index(&self) -> Option<usize> {
        self.group
    }

    /// The overlay key's hash state for this entry's path.
    #[cfg(test)]
    pub(super) fn hash(&self) -> GroupHashState {
        self.hash
    }

    /// The plan for the field at `handle`, whose live declaration is `declared`
    /// (`(name, compatible_checksum)`, `None` when the group declares nothing
    /// there): reused only when built from that same declaration.
    pub(super) fn field(
        &mut self,
        names: &mut NameInterner,
        handle: u32,
        declared: Option<(&str, u32)>,
    ) -> FieldInfo {
        let Some(slot) = slot(&mut self.plans, handle, self.slots) else {
            return FieldPlan::build(&self.path, self.hash, names, handle, declared).info();
        };
        if let Some(hit) = slot.as_ref().filter(|plan| plan.built_from(declared)) {
            return hit.info();
        }
        let plan = FieldPlan::build(&self.path, self.hash, names, handle, declared);
        let info = plan.info();
        *slot = Some(plan);
        info
    }

    /// `"{function}.{param}"` pooled, the parameter's route and its overlay
    /// resolution, for the parameter at `handle` whose declared checksum is
    /// `checksum`.
    pub(super) fn param(
        &mut self,
        names: &mut NameInterner,
        handle: u32,
        function: &str,
        param: &str,
        checksum: Option<u32>,
    ) -> ParamInfo {
        let path = &self.path;
        let hash = self.hash;
        let build = |names: &mut NameInterner| ParamPlan {
            qualified: names.intern_fmt(|out| {
                out.push_str(function);
                out.push('.');
                out.push_str(param);
            }),
            function_len: function.len(),
            checksum,
            route: ParamRoute::classify(
                function,
                Some(param),
                handle,
                checksum,
                Some(path.as_ref()),
            ),
            overlay: resolve_overlay(&TABLE, path, hash, Some(param), handle, checksum),
            named: true,
            grouped: true,
        };
        let info = |plan: &ParamPlan| ParamInfo {
            qualified: Arc::clone(&plan.qualified),
            route: plan.route,
            overlay: plan.overlay,
        };
        let Some(slot) = slot(&mut self.params, handle, self.slots) else {
            return info(&build(names));
        };
        if let Some(hit) = slot.as_ref().filter(|hit| {
            hit.named
                && hit.grouped
                && hit.checksum == checksum
                && hit.function_len == function.len()
                && hit.qualified[..hit.function_len] == *function
                && hit.qualified[hit.function_len + 1..] == *param
        }) {
            return info(hit);
        }
        let plan = build(names);
        let out = info(&plan);
        *slot = Some(plan);
        out
    }

    /// The plan for an RPC parameter the group does not declare (or whose
    /// function has no parameter group): `"{function}._h{handle}"`, with
    /// `grouped` telling whether the route is classified against this entry's
    /// path or with no parameter group. Pure in those inputs, so cached beside
    /// the declared plans and revalidated by text and `grouped`.
    pub(super) fn param_unnamed(
        &mut self,
        names: &mut NameInterner,
        handle: u32,
        function: &str,
        grouped: bool,
    ) -> ParamInfo {
        let path = &self.path;
        let hash = self.hash;
        let build = |names: &mut NameInterner| ParamPlan {
            qualified: names.intern_fmt(|out| {
                out.push_str(function);
                out.push_str("._h");
                push_u32(out, handle);
            }),
            function_len: function.len(),
            checksum: None,
            route: ParamRoute::classify(
                function,
                None,
                handle,
                None,
                grouped.then_some(path.as_ref()),
            ),
            overlay: resolve_overlay(&TABLE, path, hash, None, handle, None),
            named: false,
            grouped,
        };
        let info = |plan: &ParamPlan| ParamInfo {
            qualified: Arc::clone(&plan.qualified),
            route: plan.route,
            overlay: plan.overlay,
        };
        let Some(slot) = slot(&mut self.params, handle, self.slots) else {
            return info(&build(names));
        };
        if let Some(hit) = slot.as_ref().filter(|hit| {
            !hit.named
                && hit.grouped == grouped
                && is_unnamed_qualified(&hit.qualified, function, handle)
        }) {
            return info(hit);
        }
        let plan = build(names);
        let out = info(&plan);
        *slot = Some(plan);
        out
    }

    /// The parameter group `function` names for the RPC at `handle`, from
    /// `compute` the first time and whenever the handle's function changes.
    pub(super) fn param_group(
        &mut self,
        handle: u32,
        function: &str,
        compute: impl FnOnce() -> Option<Arc<str>>,
    ) -> Option<Arc<str>> {
        let Some(slot) = slot(&mut self.param_groups, handle, self.slots) else {
            return compute();
        };
        if let Some(hit) = slot.as_ref().filter(|hit| *hit.function == *function) {
            return hit.group.clone();
        }
        let group = compute();
        *slot = Some(ParamGroupSlot {
            function: function.into(),
            group: group.clone(),
        });
        group
    }
}

/// `handle`'s slot in `slots`, grown on demand; `None` past [`MAX_HANDLES`].
fn slot<T: Clone>(slots: &mut Vec<Option<T>>, handle: u32, hint: usize) -> Option<&mut Option<T>> {
    let index = usize::try_from(handle).ok().filter(|&i| i < MAX_HANDLES)?;
    if slots.len() <= index {
        if slots.capacity() == 0 {
            slots.reserve_exact(hint.max(index + 1));
        }
        slots.resize(index + 1, None);
    }
    slots.get_mut(index)
}

/// Whether `text` is exactly the canonical `"{function}._h{handle}"`.
fn is_unnamed_qualified(text: &str, function: &str, handle: u32) -> bool {
    let Some(rest) = text
        .strip_prefix(function)
        .and_then(|rest| rest.strip_prefix("._h"))
    else {
        return false;
    };
    let bytes = rest.as_bytes();
    if bytes.is_empty() || (bytes.len() > 1 && bytes[0] == b'0') {
        return false;
    }
    let mut value = 0u32;
    for &byte in bytes {
        if !byte.is_ascii_digit() {
            return false;
        }
        let Some(next) = value
            .checked_mul(10)
            .and_then(|v| v.checked_add(u32::from(byte - b'0')))
        else {
            return false;
        };
        value = next;
    }
    value == handle
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sink::MeasuredArrayRoute;
    use crate::sink::blobs::{ArrayKind, PlayerField, StructBlob};
    use vrf_schema::{NetFieldExport, NetFieldExportGroup};

    fn cache_with(path: &str, index: u32, fields: &[(u32, &str)]) -> NetGuidCache {
        let mut cache = NetGuidCache::new();
        let mut group = NetFieldExportGroup::new(path.to_owned(), index, 8);
        for &(handle, name) in fields {
            assert!(group.set_field(NetFieldExport {
                handle,
                compatible_checksum: 0,
                name: name.to_owned(),
            }));
        }
        cache.add_export_group(group).unwrap();
        cache
    }

    /// A remembered plan is compared with the cache's current text: a rename
    /// re-plans rather than shipping the old spelling.
    #[test]
    fn a_renamed_field_is_not_served_its_old_name() {
        let path: Arc<str> = Arc::from("/Script/Game.Thing");
        let mut interner = NameInterner::default();
        let mut memo = FieldNameMemo::default();
        let cache = cache_with(&path, 1, &[(2, "Health")]);
        let entry = memo.group(&cache, &path);
        assert_eq!(entry.group_index(), Some(0));
        let name = |entry: &mut GroupNames, interner: &mut NameInterner, declared| {
            entry.field(interner, 2, Some(declared)).name.unwrap()
        };
        assert_eq!(&*name(entry, &mut interner, ("Health", 0)), "Health");
        assert_eq!(&*name(entry, &mut interner, ("Shield", 0)), "Shield");
        let qualified = |entry: &mut GroupNames, interner: &mut NameInterner, f, p| {
            entry.param(interner, 2, f, p, None).qualified
        };
        assert_eq!(
            &*qualified(entry, &mut interner, "Fire", "Damage"),
            "Fire.Damage"
        );
        assert_eq!(
            &*qualified(entry, &mut interner, "Fire", "Amount"),
            "Fire.Amount"
        );
        assert_eq!(
            &*qualified(entry, &mut interner, "Fir", "e.Amount"),
            "Fir.e.Amount"
        );
        // The same byte length, function prefix and parameter suffix still
        // need a separator in the right place. Check the function text too.
        for (function, param, expected) in [
            ("Fire", "Amount", "Fire.Amount"),
            ("Fir", ".Amount", "Fir..Amount"),
            ("Win", ".Amount", "Win..Amount"),
        ] {
            assert_eq!(&*qualified(entry, &mut interner, function, param), expected);
        }
        // Past the remembered handles the answer is still right.
        let far = entry.field(&mut interner, u32::MAX, Some(("Far", 7)));
        assert_eq!(far.name.as_deref(), Some("Far"));
        assert_eq!(far.checksum, Some(7));
    }

    /// The same checksum change that leaves a name alone still re-plans: a
    /// plan is only reused for the declaration it was built from.
    #[test]
    fn a_plan_is_not_reused_for_another_checksum_or_declaredness() {
        let path: Arc<str> = Arc::from("/Script/ShooterGame.OwnerExclusivePlayerInfo");
        let mut interner = NameInterner::default();
        let mut memo = FieldNameMemo::default();
        let cache = NetGuidCache::new();
        let entry = memo.group(&cache, &path);
        let tracked = Some(ArrayKind::Measured(MeasuredArrayRoute::TrackedRewards));
        let right = entry.field(&mut interner, 3, Some(("TrackedRewards", 976_048_801)));
        assert_eq!(right.route.array, tracked);
        let wrong = entry.field(&mut interner, 3, Some(("TrackedRewards", 1)));
        assert_eq!((wrong.checksum, wrong.route.array), (Some(1), None));
        let again = entry.field(&mut interner, 3, Some(("TrackedRewards", 976_048_801)));
        assert_eq!(again.route.array, tracked);
        let undeclared = entry.field(&mut interner, 3, None);
        assert_eq!((undeclared.name, undeclared.checksum), (None, None));
        assert_eq!(undeclared.route, FieldRoute::PLAIN);
    }

    /// Every declaration the additive passes own, as (group, handle, name,
    /// declared checksum, expected route).
    fn declarations() -> Vec<(&'static str, u32, &'static str, u32, FieldRoute)> {
        let plain = FieldRoute::PLAIN;
        let player = |player| FieldRoute { player, ..plain };
        let measured = |route| FieldRoute {
            array: Some(ArrayKind::Measured(route)),
            ..plain
        };
        vec![
            (
                "/Game/GameModes/Bomb/BombPlayerState.BombPlayerState_C",
                4,
                "Subject",
                11,
                player(PlayerField::Subject),
            ),
            (
                "/Game/GameModes/Bomb/BombPlayerState.BombPlayerState_C",
                5,
                "SpawnedCharacter",
                12,
                player(PlayerField::SpawnedCharacter),
            ),
            (
                "/Game/GameModes/Bomb/BombPlayerState.BombPlayerState_C",
                6,
                "Score",
                13,
                player(PlayerField::Other),
            ),
            (
                "/Game/GameModes/Bomb/BombGameState.BombGameState_C",
                7,
                "RoundResults",
                14,
                FieldRoute {
                    blob: Some(StructBlob::RoundResults),
                    ..plain
                },
            ),
            (
                "/Game/GameModes/Bomb/BombGameState.BombGameState_C",
                8,
                "TeamEconomy",
                15,
                FieldRoute {
                    blob: Some(StructBlob::TeamEconomy),
                    ..plain
                },
            ),
            (
                "/Script/ShooterGame.OwnerExclusivePlayerInfo",
                9,
                "RoundInfos",
                16,
                FieldRoute {
                    blob: Some(StructBlob::RoundInfos),
                    ..plain
                },
            ),
            (
                "/Script/ShooterGame.OwnerExclusivePlayerInfo",
                10,
                "TrackedRewards",
                976_048_801,
                measured(MeasuredArrayRoute::TrackedRewards),
            ),
            (
                "/Script/ShooterGame.OwnerExclusivePlayerInfo",
                11,
                "TrackedRewards",
                5,
                plain,
            ),
            (
                "/Script/ShooterGame.MultiItemSlot",
                3,
                "MultiContents",
                17,
                FieldRoute {
                    multi_contents: true,
                    ..plain
                },
            ),
            (
                "/Script/ShooterGame.CombatReportComponent",
                2,
                "Rounds",
                18,
                FieldRoute {
                    array: Some(ArrayKind::Rounds),
                    ..plain
                },
            ),
            (
                "/Script/ShooterGame.Comp_AbilityStatisticsReplicator",
                2,
                "AbilityCastsThisRound",
                19,
                FieldRoute {
                    array: Some(ArrayKind::AbilityCasts),
                    ..plain
                },
            ),
            ("/Script/ShooterGame.Other", 2, "Rounds", 20, plain),
            ("/Script/ShooterGame.Other", 3, "Subject", 21, plain),
        ]
    }

    /// A cached plan equals one computed from scratch, hit after hit and across
    /// a live rename and a schema change.
    #[test]
    fn cached_plans_equal_freshly_computed_ones() {
        let mut interner = NameInterner::default();
        let mut memo = FieldNameMemo::default();
        let mut cache = NetGuidCache::new();
        let mut index = 0;
        let mut paths: Vec<(&str, u32)> = Vec::new();
        for (path, handle, name, checksum, _) in declarations() {
            let group = match paths.iter().find(|(known, _)| *known == path) {
                Some(&(_, group)) => group,
                None => {
                    index += 1;
                    cache
                        .add_export_group(NetFieldExportGroup::new(path.to_owned(), index, 32))
                        .unwrap();
                    paths.push((path, index));
                    index
                }
            };
            assert!(cache.set_field_on_group(
                group,
                NetFieldExport {
                    handle,
                    compatible_checksum: checksum,
                    name: name.to_owned()
                },
            ));
        }
        // One `Arc` per path for the whole test: the memo keys on its address,
        // so only a held handle is ever served from an earlier pass.
        let mut arcs: Vec<Arc<str>> = declarations()
            .iter()
            .map(|d| d.0)
            .chain(["/Script/Late.Group"])
            .map(Arc::from)
            .collect();
        arcs.dedup();
        let arc = |path: &str| arcs.iter().find(|a| &***a == path).cloned().unwrap();
        let live = |cache: &NetGuidCache, path: &str, handle| {
            let group = cache.get_group_by_path(path).unwrap();
            let field = group.get_field(handle).unwrap();
            (field.name.clone(), field.compatible_checksum)
        };
        let check =
            |memo: &mut FieldNameMemo, interner: &mut NameInterner, cache: &NetGuidCache| {
                for path in &arcs {
                    let entry = memo.group(cache, path);
                    assert_eq!(
                        entry.group_index(),
                        cache.group_index_by_path(path),
                        "{path}"
                    );
                    assert_eq!(entry.hash(), group_hash_state(path), "{path}");
                }
                for (path, handle, ..) in declarations() {
                    let path = arc(path);
                    let (name, checksum) = live(cache, &path, handle);
                    let fresh = FieldInfo {
                        name: Some(Arc::from(name.as_str())),
                        checksum: Some(checksum),
                        route: classify_field_route(&path, Some(&name), Some(checksum)),
                        overlay: resolve_overlay(
                            &TABLE,
                            &path,
                            group_hash_state(&path),
                            Some(&name),
                            handle,
                            Some(checksum),
                        ),
                    };
                    let entry = memo.group(cache, &path);
                    for _ in 0..3 {
                        let got = entry.field(interner, handle, Some((&name, checksum)));
                        assert_eq!(got.name, fresh.name, "{path} {handle}");
                        assert_eq!((got.checksum, got.route), (fresh.checksum, fresh.route));
                        assert_eq!(got.overlay, fresh.overlay, "{path} {handle}");
                    }
                }
            };
        check(&mut memo, &mut interner, &cache);
        for (path, handle, _, _, route) in declarations() {
            let path = arc(path);
            let (name, checksum) = live(&cache, &path, handle);
            let got =
                memo.group(&cache, &path)
                    .field(&mut interner, handle, Some((&name, checksum)));
            assert_eq!(got.route, route, "{path} {handle} {name}");
        }

        // A live rename moves no stamp; the plan follows the declaration.
        let player_group = paths[0].1;
        assert!(cache.set_field_on_group(
            player_group,
            NetFieldExport {
                handle: 6,
                compatible_checksum: 13,
                name: "Subject".to_owned()
            },
        ));
        check(&mut memo, &mut interner, &cache);
        let path = arc(paths[0].0);
        let renamed = memo
            .group(&cache, &path)
            .field(&mut interner, 6, Some(("Subject", 13)));
        assert_eq!(renamed.route.player, PlayerField::Subject);

        // The same name under another checksum is a different array identity.
        let owner = paths
            .iter()
            .find(|(path, _)| path.ends_with("OwnerExclusivePlayerInfo"))
            .unwrap()
            .1;
        assert!(cache.set_field_on_group(
            owner,
            NetFieldExport {
                handle: 10,
                compatible_checksum: 5,
                name: "TrackedRewards".to_owned()
            },
        ));
        check(&mut memo, &mut interner, &cache);
        let path = arc("/Script/ShooterGame.OwnerExclusivePlayerInfo");
        let moved = memo
            .group(&cache, &path)
            .field(&mut interner, 10, Some(("TrackedRewards", 5)));
        assert_eq!(moved.route.array, None);

        // A schema change starts the memo over, and the answers still match.
        cache
            .add_export_group(NetFieldExportGroup::new(
                "/Script/Late.Group".to_owned(),
                99,
                4,
            ))
            .unwrap();
        check(&mut memo, &mut interner, &cache);
    }

    /// A cached parameter route equals a freshly classified one, and a changed
    /// declared checksum re-classifies rather than reusing the old identity.
    #[test]
    fn cached_parameter_routes_equal_freshly_classified_ones() {
        let path: Arc<str> = Arc::from(
            "/Script/ShooterGame.MapTargetingStateComponent:MulticastRespondToValidMapClick",
        );
        let mut interner = NameInterner::default();
        let mut memo = FieldNameMemo::default();
        let cache = NetGuidCache::new();
        let function = "MulticastRespondToValidMapClick";
        let entry = memo.group(&cache, &path);
        for checksum in [Some(2_052_180_909), Some(1), None, Some(2_052_180_909)] {
            let fresh =
                ParamRoute::classify(function, Some("WorldLocation"), 0, checksum, Some(&path));
            for _ in 0..2 {
                let plan = entry.param(&mut interner, 0, function, "WorldLocation", checksum);
                assert_eq!(plan.route, fresh, "{checksum:?}");
                assert_eq!(
                    &*plan.qualified,
                    "MulticastRespondToValidMapClick.WorldLocation"
                );
                assert_eq!(
                    plan.overlay,
                    resolve_overlay(
                        &TABLE,
                        &path,
                        group_hash_state(&path),
                        Some("WorldLocation"),
                        0,
                        checksum
                    ),
                    "{checksum:?}"
                );
            }
            assert_eq!(fresh.targeting_for_test(), checksum == Some(2_052_180_909));
        }
        // Another handle of the same entry is classified for its own handle.
        let other = entry.param(
            &mut interner,
            1,
            function,
            "WorldLocation",
            Some(2_052_180_909),
        );
        assert!(
            !other.route.targeting_for_test(),
            "targeting is the handle-0 parameter"
        );
    }

    #[test]
    fn a_qualified_name_does_not_identify_the_parameter_boundary() {
        let path: Arc<str> = Arc::from("/Script/Game.Thing:Fire");
        let mut memo = FieldNameMemo::default();
        let entry = memo.group(&NetGuidCache::new(), &path);
        let mut names = NameInterner::default();
        // A dot is allowed in both declarations. Only the unqualified
        // parameter name determines the effect-array route.
        for (function, param) in [
            ("Fire", "Extra.FloatValues"),
            ("Fire.Extra", "FloatValues"),
            ("Fire", "Extra.FloatValues"),
        ] {
            let plan = entry.param(&mut names, 1, function, param, Some(7));
            assert_eq!(&*plan.qualified, "Fire.Extra.FloatValues");
            assert_eq!(
                plan.route,
                ParamRoute::classify(function, Some(param), 1, Some(7), Some(&path)),
            );
        }
    }

    /// The parameter group a handle's function names is recomputed after a
    /// schema change: a group declared late is found, not shadowed by the
    /// earlier "none".
    #[test]
    fn a_schema_change_drops_a_remembered_missing_parameter_group() {
        let block: Arc<str> = Arc::from("/Script/Game.Thing_ClassNetCache");
        let param_path = "/Script/Game.Thing:Fire";
        let mut memo = FieldNameMemo::default();
        let mut cache = NetGuidCache::new();
        let find = |memo: &mut FieldNameMemo, cache: &NetGuidCache| {
            memo.group(cache, &block).param_group(3, "Fire", || {
                cache
                    .get_group_by_path(param_path)
                    .map(|g| Arc::from(g.path.as_str()))
            })
        };
        assert_eq!(find(&mut memo, &cache), None);
        assert_eq!(find(&mut memo, &cache), None);
        cache
            .add_export_group(NetFieldExportGroup::new(param_path.to_owned(), 2, 4))
            .unwrap();
        assert_eq!(find(&mut memo, &cache).as_deref(), Some(param_path));
        // A replacement removes the parameter group at that same index.
        cache
            .add_export_group(NetFieldExportGroup::new("/Other".into(), 2, 4))
            .unwrap();
        assert_eq!(find(&mut memo, &cache), None);
        cache
            .add_export_group(NetFieldExportGroup::new(param_path.to_owned(), 2, 4))
            .unwrap();
        assert_eq!(find(&mut memo, &cache).as_deref(), Some(param_path));
        // Another function at the same handle is not served the first's group.
        let other = memo.group(&cache, &block).param_group(3, "Reload", || None);
        assert_eq!(other, None);
    }

    /// A plan's overlay resolution is served only for the name and checksum it
    /// was built from: `Owner` resolves by name (an engine object reference),
    /// an unknown name does not, and the same handle must not carry one to
    /// the other.
    #[test]
    fn a_plan_overlay_is_only_reused_for_its_own_inputs() {
        let path: Arc<str> = Arc::from("/Script/Game.Thing");
        let state = group_hash_state(&path);
        let cache = NetGuidCache::new();
        let mut memo = FieldNameMemo::default();
        let mut interner = NameInterner::default();
        let inputs = [
            ("Owner", 0),
            ("NotAFieldAnywhere", 0),
            ("Owner", 0),
            ("NotAFieldAnywhere", 1_435_614_478),
            ("NotAFieldAnywhere", 0),
        ];
        let direct =
            |name, checksum| resolve_overlay(&TABLE, &path, state, Some(name), 3, Some(checksum));
        assert_ne!(direct("Owner", 0), direct("NotAFieldAnywhere", 0));
        assert_ne!(
            direct("NotAFieldAnywhere", 1_435_614_478),
            direct("NotAFieldAnywhere", 0),
            "the checksum must change the resolution"
        );
        let entry = memo.group(&cache, &path);
        for (name, checksum) in inputs {
            let got = entry.field(&mut interner, 3, Some((name, checksum)));
            assert_eq!(got.overlay, direct(name, checksum), "{name} / {checksum}");
            // The parameter plan resolves under the same rules.
            let param = entry.param(&mut interner, 3, "F", name, Some(checksum));
            assert_eq!(param.overlay, direct(name, checksum), "{name} / {checksum}");
        }
    }

    /// An undeclared parameter's plan is cached for its exact function, handle
    /// and route-group mode, and equals a freshly computed one.
    #[test]
    fn an_unnamed_parameter_plan_is_reused_only_for_its_inputs() {
        let path: Arc<str> = Arc::from("/Script/Game.Thing_ClassNetCache");
        let mut interner = NameInterner::default();
        let mut memo = FieldNameMemo::default();
        let cache = NetGuidCache::new();
        let entry = memo.group(&cache, &path);
        let state = group_hash_state(&path);
        for (function, handle, grouped) in [
            ("Fire", 0, true),
            ("Fire", 1, true),
            ("Fire", 1, false),
            ("Reload", 1, false),
        ] {
            let fresh_route = ParamRoute::classify(
                function,
                None,
                handle,
                None,
                grouped.then_some(path.as_ref()),
            );
            let fresh_overlay = resolve_overlay(&TABLE, &path, state, None, handle, None);
            let qualified = format!("{function}._h{handle}");
            for _ in 0..2 {
                let plan = entry.param_unnamed(&mut interner, handle, function, grouped);
                assert_eq!(&*plan.qualified, qualified.as_str());
                assert_eq!(plan.route, fresh_route);
                assert_eq!(plan.overlay, fresh_overlay);
            }
        }
        assert!(is_unnamed_qualified("Fire._h0", "Fire", 0));
        assert!(is_unnamed_qualified("Fire._h4294967295", "Fire", u32::MAX));
        assert!(!is_unnamed_qualified("Fire._h00", "Fire", 0));
        assert!(!is_unnamed_qualified("Fire._h", "Fire", 0));
        assert!(!is_unnamed_qualified("Fire._h4294967296", "Fire", 0));
        assert!(!is_unnamed_qualified("Fire._h2x", "Fire", 2));
        assert!(!is_unnamed_qualified("Fire._h3", "Fire", 2));
    }

    /// A schema change discards the remembered position, so a path the cache
    /// moved is looked up again.
    #[test]
    fn a_schema_change_drops_the_remembered_group() {
        let path: Arc<str> = Arc::from("/Script/Game.Thing");
        let mut memo = FieldNameMemo::default();
        let mut cache = NetGuidCache::new();
        assert_eq!(memo.group(&cache, &path).group_index(), None);
        let group = NetFieldExportGroup::new(path.to_string(), 1, 4);
        cache.add_export_group(group).unwrap();
        assert_eq!(memo.group(&cache, &path).group_index(), Some(0));
    }

    #[test]
    fn an_alias_takeover_and_replacement_refresh_the_live_group() {
        let path: Arc<str> = Arc::from("/Game/Characters/Jett/Jett.Jett_C");
        let takeover = "/Game/_Core/Characters/Jett/Jett.Jett_C";
        let mut memo = FieldNameMemo::default();
        let mut cache = cache_with(&path, 1, &[(0, "Old")]);
        assert_eq!(memo.group(&cache, &path).group_index(), Some(0));
        for (name, position) in [(takeover, Some(1)), ("/Script/G.New", Some(0))] {
            cache
                .add_export_group(NetFieldExportGroup::new(name.into(), 2, 1))
                .unwrap();
            assert_eq!(memo.group(&cache, &path).group_index(), position);
        }
        cache.clear();
        assert_eq!(memo.group(&cache, &path).group_index(), None);
    }

    #[test]
    fn a_full_memo_keeps_hits_and_caps_new_entries() {
        let cache = NetGuidCache::new();
        let mut memo = FieldNameMemo::default();
        let first = Arc::from("First");
        memo.group(&cache, &first);
        for i in 1..MAX_GROUPS {
            memo.group(&cache, &Arc::from(i.to_string()));
        }
        memo.group(&cache, &first);
        assert_eq!(memo.groups.len(), MAX_GROUPS);
        memo.group(&cache, &Arc::from("Last"));
        assert_eq!(memo.groups.len(), 1);
    }
}
