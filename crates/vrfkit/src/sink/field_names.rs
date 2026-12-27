//! Cache per-handle routes and overlay resolutions by interned group path.
//! Recheck the live name, checksum and declaration status on every hit.
//! A parameter also depends on the function and whether its group exists.
//! A schema change invalidates group positions and parameter-group lookups.

use std::sync::Arc;

use vrf_decode::{GroupHashState, OverlayResolution, group_hash_state, resolve_overlay};
use vrf_schema::{FxHashMap, NetGuidCache};

use super::TABLE;
use super::blobs::{FieldRoute, classify_field_route};
use super::intern::{NameInterner, push_u32};
use super::rpc::ParamRoute;

// Past the interner cap, a block can supply a fresh Arc for every occurrence.
const MAX_GROUPS: usize = 4_096;
const MAX_GROUP_PATH_BYTES: usize = 8 * 1024 * 1024;

// Larger handles bypass the memo.
const MAX_HANDLES: usize = 1_024;

#[derive(Debug, Clone, Default)]
pub(super) struct FieldNameMemo {
    // Each group keeps the Arc alive so its address cannot be reused.
    index: FxHashMap<usize, usize>,
    groups: Vec<GroupNames>,
    path_bytes: usize,
    // Last path address and group index, reused within a block.
    last: Option<(usize, usize)>,
}

#[derive(Debug, Clone)]
pub(super) struct GroupNames {
    path: Arc<str>,
    /// The lookup and the RPC parameter groups are valid for this generation.
    lookup: GroupLookup,
    /// The overlay key's hash state for `path`, computed once.
    hash: GroupHashState,
    /// Slots are sparse. Keep one pointer per hole and allocate the full
    /// plan only for handles that actually occur.
    plans: Vec<Option<Box<FieldPlan>>>,
    /// The `"Function.Param"` pooled name and route of each RPC parameter.
    params: Vec<Option<ParamPlan>>,
    param_groups: Vec<Option<ParamGroupSlot>>,
}

/// One handle's declaration as the cache holds it, and what is derived from it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct FieldPlan {
    /// Declared name or fallback from the handle table.
    pub(super) name: Option<Arc<str>>,
    /// Only a declared field has a checksum, including a declared zero.
    pub(super) checksum: Option<u32>,
    pub(super) route: FieldRoute,
    pub(super) overlay: OverlayResolution,
}

#[derive(Debug, Clone)]
struct ParamPlan {
    info: ParamInfo,
    /// Byte offset of the inserted dot. Either input can contain more dots,
    /// and only the unqualified parameter keys the overlay.
    function_len: usize,
    checksum: Option<u32>,
    // A declared parameter can have the same spelling as a fallback.
    named: bool,
    // The parameter group participates in route classification.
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
    function: Arc<str>,
    group: Option<Arc<str>>,
}

#[derive(Debug, Clone, Copy)]
struct GroupLookup {
    generation: u64,
    group: Option<usize>,
    slots: usize,
}

impl GroupLookup {
    fn new(cache: &NetGuidCache, path: &str) -> Self {
        let group = super::paths::declared_index(cache, path);
        let slots = group
            .and_then(|i| cache.groups().get(i))
            .map_or(0, |g| g.fields.len().min(MAX_HANDLES));
        Self {
            generation: cache.schema_generation(),
            group,
            slots,
        }
    }
}

impl FieldNameMemo {
    /// Find or create the entry for `path`. Look up the live group by text
    /// once per generation, including on a hit for the last path.
    pub(super) fn group(&mut self, cache: &NetGuidCache, path: &Arc<str>) -> &mut GroupNames {
        let key = Arc::as_ptr(path).cast::<u8>() as usize;
        let position = match self.last {
            Some((last_key, position)) if last_key == key => position,
            _ => {
                // Keep a lone outlier only until another path is requested.
                if (self.groups.len() >= MAX_GROUPS
                    || self.path_bytes.saturating_add(path.len()) > MAX_GROUP_PATH_BYTES)
                    && !self.index.contains_key(&key)
                {
                    self.index.clear();
                    self.groups.clear();
                    self.path_bytes = 0;
                }
                let groups = &mut self.groups;
                let position = *self.index.entry(key).or_insert_with(|| {
                    self.path_bytes += path.len();
                    groups.push(GroupNames {
                        path: Arc::clone(path),
                        lookup: GroupLookup::new(cache, path),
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
        let entry = &mut self.groups[position];
        if entry.lookup.generation != cache.schema_generation() {
            entry.lookup = GroupLookup::new(cache, path);
            // Even an unrelated new group can make a suffix ambiguous.
            // Field and parameter plans validate their complete inputs live.
            entry.param_groups.clear();
        }
        entry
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
            checksum,
            route,
            overlay,
        }
    }

    fn built_from(&self, declared: Option<(&str, u32)>) -> bool {
        match declared {
            Some((name, checksum)) => {
                self.checksum == Some(checksum) && self.name.as_deref() == Some(name)
            }
            None => self.checksum.is_none(),
        }
    }
}

impl GroupNames {
    /// Current position in the schema cache.
    pub(super) fn group_index(&self) -> Option<usize> {
        self.lookup.group
    }

    /// The overlay key's hash state for this entry's path.
    #[cfg(test)]
    pub(super) fn hash(&self) -> GroupHashState {
        self.hash
    }

    pub(super) fn field(
        &mut self,
        names: &mut NameInterner,
        handle: u32,
        declared: Option<(&str, u32)>,
    ) -> FieldPlan {
        let mut build = || FieldPlan::build(&self.path, self.hash, names, handle, declared);
        let Some(slot) = slot(&mut self.plans, handle, self.lookup.slots) else {
            return build();
        };
        slot.take_if(|plan| !plan.built_from(declared));
        slot.get_or_insert_with(|| Box::new(build()))
            .as_ref()
            .clone()
    }

    /// Return a pooled name and decode plan for one RPC parameter.
    /// An absent declaration uses `_h{handle}` for display only. A declared
    /// parameter can have that exact name and still resolve differently.
    pub(super) fn param(
        &mut self,
        names: &mut NameInterner,
        handle: u32,
        function: &str,
        param: Option<&str>,
        checksum: Option<u32>,
        grouped: bool,
    ) -> ParamInfo {
        let slot = slot(&mut self.params, handle, self.lookup.slots);
        if let Some(hit) = slot.as_deref().and_then(Option::as_ref) {
            let text = &hit.info.qualified;
            // The slot fixes the handle, including the generated digits for
            // an unnamed parameter. Only a declared suffix needs comparing.
            if hit.named == param.is_some()
                && hit.grouped == grouped
                && hit.checksum == checksum
                && hit.function_len == function.len()
                && text[..hit.function_len] == *function
                && param.is_none_or(|name| text[hit.function_len + 1..] == *name)
            {
                return hit.info.clone();
            }
        }
        let (qualified, pooled) = names.intern_fmt_with_status(|out| {
            out.push_str(function);
            out.push('.');
            if let Some(name) = param {
                out.push_str(name);
            } else {
                out.push_str("_h");
                push_u32(out, handle);
            }
        });
        let info = ParamInfo {
            qualified,
            route: ParamRoute::classify(
                function,
                param,
                handle,
                checksum,
                grouped.then_some(&self.path),
            ),
            overlay: resolve_overlay(&TABLE, &self.path, self.hash, param, handle, checksum),
        };
        if let Some(slot) = slot.filter(|_| pooled) {
            *slot = Some(ParamPlan {
                info: info.clone(),
                function_len: function.len(),
                checksum,
                named: param.is_some(),
                grouped,
            });
        }
        info
    }

    /// The parameter group `function` names for the RPC at `handle`, from
    /// `compute` the first time and whenever the handle's function changes.
    pub(super) fn param_group(
        &mut self,
        handle: u32,
        function: &Arc<str>,
        compute: impl FnOnce() -> Option<Arc<str>>,
    ) -> Option<Arc<str>> {
        let Some(slot) = slot(&mut self.param_groups, handle, self.lookup.slots) else {
            return compute();
        };
        if let Some(hit) = slot.as_ref().filter(|hit| hit.function == *function) {
            return hit.group.clone();
        }
        let group = compute();
        *slot = Some(ParamGroupSlot {
            function: Arc::clone(function),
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gameplay::tests::{group_sized, set_field};
    use crate::sink::MeasuredArrayRoute;
    use crate::sink::blobs::{ArrayKind, Expansion, PlayerField, StructBlob};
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
            entry.param(interner, 2, f, Some(p), None, true).qualified
        };
        // Equal prefixes and suffixes can put the separator at different offsets.
        for (function, param, expected) in [
            ("Fire", "Damage", "Fire.Damage"),
            ("Fire", "Amount", "Fire.Amount"),
            ("Fir", "e.Amount", "Fir.e.Amount"),
            ("Fire", "Amount", "Fire.Amount"),
            ("Fir", ".Amount", "Fir..Amount"),
            ("Win", ".Amount", "Win..Amount"),
        ] {
            assert_eq!(&*qualified(entry, &mut interner, function, param), expected);
        }
        let far = entry.field(&mut interner, u32::MAX, Some(("Far", 7)));
        assert_eq!(far.name.as_deref(), Some("Far"));
        assert_eq!(far.checksum, Some(7));
    }

    #[test]
    fn a_plan_is_not_reused_for_another_checksum_or_declaredness() {
        let path: Arc<str> = Arc::from("/Script/ShooterGame.OwnerExclusivePlayerInfo");
        let mut interner = NameInterner::default();
        let mut memo = FieldNameMemo::default();
        let cache = NetGuidCache::new();
        let entry = memo.group(&cache, &path);
        let tracked = Some(Expansion::Array(ArrayKind::Measured(
            MeasuredArrayRoute::TrackedRewards,
        )));
        let right = entry.field(&mut interner, 3, Some(("TrackedRewards", 976_048_801)));
        assert_eq!(right.route.expansion, tracked);
        let wrong = entry.field(&mut interner, 3, Some(("TrackedRewards", 1)));
        assert_eq!((wrong.checksum, wrong.route.expansion), (Some(1), None));
        let again = entry.field(&mut interner, 3, Some(("TrackedRewards", 976_048_801)));
        assert_eq!(again.route.expansion, tracked);
        let undeclared = entry.field(&mut interner, 3, None);
        assert_eq!((undeclared.name, undeclared.checksum), (None, None));
        assert_eq!(undeclared.route, FieldRoute::PLAIN);

        let zero = entry.field(&mut interner, 3, Some(("TrackedRewards", 0)));
        assert_eq!(zero.checksum, Some(0));
        assert_eq!(entry.field(&mut interner, 3, None).name, None);
    }

    const PLAYER: &str = "/Game/GameModes/Bomb/BombPlayerState.BombPlayerState_C";
    const GAME: &str = "/Game/GameModes/Bomb/BombGameState.BombGameState_C";
    const OWNER: &str = "/Script/ShooterGame.OwnerExclusivePlayerInfo";
    const MULTI: &str = "/Script/ShooterGame.MultiItemSlot";
    const REPORT: &str = "/Script/ShooterGame.CombatReportComponent";
    const STATS: &str = "/Script/ShooterGame.Comp_AbilityStatisticsReplicator";
    const OTHER: &str = "/Script/ShooterGame.Other";
    const LATE: &str = "/Script/Late.Group";

    type Declaration = (&'static str, u32, &'static str, u32, FieldRoute);

    fn declarations() -> [Declaration; 14] {
        use MeasuredArrayRoute::{FocusProjectiles, TrackedRewards};
        use PlayerField::{Other, SpawnedCharacter, Subject};
        let plain = FieldRoute::PLAIN;
        let player = |player| FieldRoute { player, ..plain };
        let expand = |kind| FieldRoute {
            expansion: Some(kind),
            ..plain
        };
        let array = |kind| expand(Expansion::Array(kind));
        let measured = |route| array(ArrayKind::Measured(route));
        let blob = |kind| expand(Expansion::Blob(kind));
        let focus = FieldRoute {
            player: Other,
            ..measured(FocusProjectiles)
        };
        [
            (PLAYER, 4, "Subject", 11, player(Subject)),
            (PLAYER, 5, "SpawnedCharacter", 12, player(SpawnedCharacter)),
            (PLAYER, 6, "Score", 13, player(Other)),
            (PLAYER, 12, "FocusProjectiles", 957_945_936, focus),
            (GAME, 7, "RoundResults", 14, blob(StructBlob::RoundResults)),
            (GAME, 8, "TeamEconomy", 15, blob(StructBlob::TeamEconomy)),
            (OWNER, 9, "RoundInfos", 16, blob(StructBlob::RoundInfos)),
            (
                OWNER,
                10,
                "TrackedRewards",
                976_048_801,
                measured(TrackedRewards),
            ),
            (OWNER, 11, "TrackedRewards", 5, plain),
            (
                MULTI,
                3,
                "MultiContents",
                17,
                expand(Expansion::MultiContents),
            ),
            (REPORT, 2, "Rounds", 18, array(ArrayKind::Rounds)),
            (
                STATS,
                2,
                "AbilityCastsThisRound",
                19,
                array(ArrayKind::AbilityCasts),
            ),
            (OTHER, 2, "Rounds", 20, plain),
            (OTHER, 3, "Subject", 21, plain),
        ]
    }

    #[test]
    fn cached_plans_equal_freshly_computed_ones() {
        let mut interner = NameInterner::default();
        let mut memo = FieldNameMemo::default();
        let mut cache = NetGuidCache::new();
        // Keep one Arc per path alive across all passes.
        let mut arcs: Vec<Arc<str>> = Vec::new();
        for (path, handle, name, checksum, _) in declarations() {
            let index = match cache.get_group_by_path(path) {
                Some(group) => group.path_name_index,
                None => {
                    arcs.push(path.into());
                    let index = arcs.len() as u32;
                    group_sized(&mut cache, index, path, 32, []);
                    index
                }
            };
            set_field(&mut cache, index, handle, name, checksum);
        }
        arcs.push(LATE.into());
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
                    let fresh = FieldPlan {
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
                        assert_eq!(got, fresh, "{path} {handle}");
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

        let player = cache.get_group_by_path(PLAYER).unwrap().path_name_index;
        set_field(&mut cache, player, 6, "Subject", 13);
        check(&mut memo, &mut interner, &cache);
        let path = arc(PLAYER);
        let renamed = memo
            .group(&cache, &path)
            .field(&mut interner, 6, Some(("Subject", 13)));
        assert_eq!(renamed.route.player, PlayerField::Subject);

        let owner = cache.get_group_by_path(OWNER).unwrap().path_name_index;
        set_field(&mut cache, owner, 10, "TrackedRewards", 5);
        check(&mut memo, &mut interner, &cache);
        let path = arc(OWNER);
        let moved = memo
            .group(&cache, &path)
            .field(&mut interner, 10, Some(("TrackedRewards", 5)));
        assert_eq!(moved.route.expansion, None);

        group_sized(&mut cache, 99, LATE, 4, []);
        check(&mut memo, &mut interner, &cache);
    }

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
                let plan = entry.param(
                    &mut interner,
                    0,
                    function,
                    Some("WorldLocation"),
                    checksum,
                    true,
                );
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
        let other = entry.param(
            &mut interner,
            1,
            function,
            Some("WorldLocation"),
            Some(2_052_180_909),
            true,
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
            let plan = entry.param(&mut names, 1, function, Some(param), Some(7), true);
            assert_eq!(&*plan.qualified, "Fire.Extra.FloatValues");
            assert_eq!(
                plan.route,
                ParamRoute::classify(function, Some(param), 1, Some(7), Some(&path)),
            );
        }
    }

    #[test]
    fn a_schema_change_drops_a_remembered_missing_parameter_group() {
        let block: Arc<str> = Arc::from("/Script/Game.Thing_ClassNetCache");
        let param_path = "/Script/Game.Thing:Fire";
        let mut memo = FieldNameMemo::default();
        let mut cache = NetGuidCache::new();
        let function: Arc<str> = Arc::from("Fire");
        let find = |memo: &mut FieldNameMemo, cache: &NetGuidCache| {
            memo.group(cache, &block).param_group(3, &function, || {
                cache
                    .get_group_by_path(param_path)
                    .map(|g| Arc::from(g.path.as_str()))
            })
        };
        assert_eq!(find(&mut memo, &cache), None);
        let cached = memo.group(&cache, &block).param_groups[3].as_ref().unwrap();
        assert!(Arc::ptr_eq(&function, &cached.function));
        assert_eq!(find(&mut memo, &cache), None);
        group_sized(&mut cache, 2, param_path, 4, []);
        assert_eq!(find(&mut memo, &cache).as_deref(), Some(param_path));
        // A replacement removes the parameter group at that same index.
        group_sized(&mut cache, 2, "/Other", 4, []);
        assert_eq!(find(&mut memo, &cache), None);
        group_sized(&mut cache, 2, param_path, 4, []);
        assert_eq!(find(&mut memo, &cache).as_deref(), Some(param_path));
        let other = memo
            .group(&cache, &block)
            .param_group(3, &Arc::from("Reload"), || None);
        assert_eq!(other, None);
    }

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
            let param = entry.param(&mut interner, 3, "F", Some(name), Some(checksum), true);
            assert_eq!(param.overlay, direct(name, checksum), "{name} / {checksum}");
        }
    }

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
            ("Heal", 1, false),
            ("Reload", 1, false),
            ("Reload", u32::MAX, true),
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
                let plan = entry.param(&mut interner, handle, function, None, None, grouped);
                assert_eq!(&*plan.qualified, qualified.as_str());
                assert_eq!(plan.route, fresh_route);
                assert_eq!(plan.overlay, fresh_overlay);
            }
        }
        // The same display text can be a declaration or a fallback.
        for param in [Some("_h0"), None, Some("_h0")] {
            let plan = entry.param(&mut interner, 0, "Fire", param, None, true);
            assert_eq!(&*plan.qualified, "Fire._h0");
            assert_eq!(entry.params[0].as_ref().unwrap().named, param.is_some());
        }
    }

    #[test]
    fn a_schema_change_refreshes_the_live_position_and_slot_hint() {
        let path: Arc<str> = Arc::from("/Script/Game.Thing");
        let mut memo = FieldNameMemo::default();
        let mut cache = NetGuidCache::new();
        assert_eq!(memo.group(&cache, &path).group_index(), None);
        for count in [4, 12] {
            cache
                .declare_export_group(path.to_string(), 1, count)
                .unwrap();
            let entry = memo.group(&cache, &path);
            assert_eq!(entry.group_index(), Some(0));
            assert_eq!(entry.lookup.slots, count as usize);

            cache.release_group_lookup_tables();
            let entry = memo.group(&cache, &path);
            assert_eq!(entry.group_index(), None);
            assert_eq!(entry.lookup.slots, 0);
        }
    }

    #[test]
    fn an_alias_takeover_and_replacement_refresh_the_live_group() {
        let path: Arc<str> = Arc::from("/X/T");
        let takeover = "Default__/X/T";
        let mut memo = FieldNameMemo::default();
        let mut cache = cache_with("/X/_Core/T", 1, &[(0, "Old")]);
        assert_eq!(memo.group(&cache, &path).group_index(), Some(0));
        for (name, position) in [(takeover, Some(1)), ("/Script/G.New", Some(0))] {
            group_sized(&mut cache, 2, name, 1, []);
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
        assert_eq!(memo.path_bytes, 4);
        memo.path_bytes = MAX_GROUP_PATH_BYTES;
        memo.group(&cache, &first);
        assert_eq!(memo.path_bytes, first.len());
        assert_eq!(memo.groups.len(), 1);
    }

    #[test]
    fn the_pool_and_parameter_plans_bound_generated_text_together() {
        let mut memo = FieldNameMemo::default();
        let mut interner = NameInterner::default();
        let entry = memo.group(&NetGuidCache::new(), &Arc::from("/Script/Game.Thing"));
        let function = "f".repeat(128 * 1024);
        let mut name = |handle| {
            let plan = entry.param(&mut interner, handle, &function, None, None, false);
            assert_eq!(&*plan.qualified, format!("{function}._h{handle}"));
            Arc::clone(&plan.qualified)
        };

        let first = name(0);
        // Each handle has distinct text. Count it once if the pool or a
        // parameter plan still holds a strong reference after the walk.
        let names: Vec<_> = (1..80)
            .chain([u32::MAX - 1])
            .map(|handle| Arc::downgrade(&name(handle)))
            .collect();
        let retained = first.len()
            + names
                .iter()
                .filter_map(std::sync::Weak::upgrade)
                .map(|text| text.len())
                .sum::<usize>();
        assert!(retained <= 8 * 1024 * 1024, "retained {retained} bytes");
        assert!(Arc::ptr_eq(&first, &name(0)));
        // Rows with a repeated new spelling can still share it past the cap.
        assert!(Arc::ptr_eq(&name(80), &name(80)));
    }
}
