//! Content-block group-path resolution.
//!
//! Every content block is attributed to a declared export group before any
//! field in it can be named (`resolve_actor_group_path`,
//! `resolve_subobject_group_path`, `NetGuidCache::unique_leaf_match`).
//!
//! # The memo
//!
//! [`BlockPathMemo`] caches the resolution, a pure function of the [`BlockKey`]
//! and of three inputs with their own stamps: the declared group paths
//! (`NetGuidCache::schema_generation`); the GUID -> path and GUID -> outer maps
//! (`NetGuidCache::guid_insert_generation` and `guid_mutate_generation`, which
//! also see the frame-level `vrf_frame::read_export_data` writes that bypass
//! `register_path`); and the channel -> (actor, archetype) map, whose one
//! reading, the actor's archetype, is part of the key, so a channel's actor
//! opening or closing moves no stamp.
//!
//! A schema or mutate stamp moving discards the whole memo. An insert (a GUID
//! that had no path gains one) can only turn a lookup that found nothing into
//! one that finds something, so only the entries that saw such a lookup are
//! kept apart (`provisional`) and discarded; the rest survive. Either way a hit
//! is indistinguishable from a recomputation. The value carries the function
//! count because `resolve_function_count` can replace the path, and the path's
//! hash state, so a hit hashes nothing. Hit rate:
//! docs/PERFORMANCE_NOTES.md#group-path-resolution-memo.

use std::borrow::Cow;
use std::sync::Arc;

use vrf_decode::GroupHashState;
use vrf_net::content::ContentBlockHeader;
use vrf_net::types::NetworkGuid;
use vrf_schema::{
    FxHashMap, NetFieldExportGroup, NetGuidCache, find_class_net_cache_key, find_replay_path_key,
};

use super::{ChannelState, ExportSink};

/// Stably named subobject leaves -> the class path they resolve to, tagged with
/// the block kind each applies to: the fallback when no `class_net_guid` names
/// the class.
///
/// A bare instance can have independent RepLayout and ClassNetCache targets.
/// Only the listed ClassNetCache pairs can route RPCs through this table.
/// In particular, the AbilitySystem cache has an incomplete function table,
/// so its RPC stream stays unresolved. The armour Blueprint declares two
/// functions that its native parent lacks, as well as the inherited life RPC.
///
/// The resolver uses the replay's declaration for the function count. A bare
/// armour section with no Blueprint declaration must keep its raw envelope.
///
/// The pairs are read from the shipped game by `tools/extract_component_classes`
/// (docs/DATA.md, "Reading component classes out of the game", has the
/// procedure, numbers and rejects); `tools/check_component_remaps.py` watches
/// for the symptoms of a rename, which nothing here can detect.
#[rustfmt::skip]
const KNOWN_SUBOBJECT_CLASS_PATHS: &[(&str, &str, GroupKind)] = &[
    ("ReplayEffect", "/Script/ShooterGame.ReplayEffectComponent", GroupKind::ClassNetCache),
    ("EffectManager", "/Script/ShooterGame.EffectManagerComponent", GroupKind::ClassNetCache),
    ("LocationalEffectManager", "/Script/ShooterGame.LocationalEffectManagerComponent", GroupKind::ClassNetCache),
    ("DamageHandlerComponent", "/Script/ShooterGame.DamageableComponent", GroupKind::ClassNetCache),
    ("AttachedDamageSection", "/Game/Gear/BasicArmorAttachedDamageSection.BasicArmorAttachedDamageSection_C", GroupKind::ClassNetCache),
    ("InventoryComponent", "/Script/ShooterGame.AresInventory", GroupKind::RepLayout),
    ("AbilitiesAndBuffsComponent", "/Script/ShooterGame.AresAbilitySystemComponent", GroupKind::RepLayout),
    ("ZoomStateMachine", "/Script/ShooterGame.EquippableStateMachineComponent", GroupKind::RepLayout),
    ("SelectBounceStateMachine", "/Script/ShooterGame.EquippableStateMachineComponent", GroupKind::RepLayout),
    ("StateMachine_Priming", "/Script/ShooterGame.EquippableStateMachineComponent", GroupKind::RepLayout),
    ("TargetingToggle_StateMachine", "/Script/ShooterGame.EquippableStateMachineComponent", GroupKind::RepLayout),
    ("SuppressionRoundsStateMachine", "/Script/ShooterGame.EquippableStateMachineComponent", GroupKind::RepLayout),
    ("BoostStateMachine", "/Script/ShooterGame.EquippableStateMachineComponent", GroupKind::RepLayout),
    ("Gun_StateMachine", "/Script/ShooterGame.EquippableStateMachineComponent", GroupKind::RepLayout),
    ("RewindStateMachine", "/Script/ShooterGame.EquippableStateMachineComponent", GroupKind::RepLayout),
    ("UseAbilityStateMachine", "/Script/ShooterGame.EquippableStateMachineComponent", GroupKind::RepLayout),
    ("Resume_StateMachine", "/Script/ShooterGame.EquippableStateMachineComponent", GroupKind::RepLayout),
    ("Sprint_StateMachine", "/Script/ShooterGame.EquippableStateMachineComponent", GroupKind::RepLayout),
    ("Slide_StateMachine", "/Script/ShooterGame.EquippableStateMachineComponent", GroupKind::RepLayout),
    ("ProjectileStateMachine", "/Script/ShooterGame.EquippableStateMachineComponent", GroupKind::RepLayout),
    ("EquipStateMachine", "/Script/ShooterGame.EquippableStateMachineComponent", GroupKind::RepLayout),
    ("PrimaryTriggerActionStateMachine", "/Script/ShooterGame.EquippableStateMachineComponent", GroupKind::RepLayout),
    ("EquippableStateMachine_Activate", "/Script/ShooterGame.EquippableStateMachineComponent", GroupKind::RepLayout),
    ("LaserStateMachine", "/Script/ShooterGame.EquippableStateMachineComponent", GroupKind::RepLayout),
    ("SelfResStateMachine", "/Script/ShooterGame.EquippableStateMachineComponent", GroupKind::RepLayout),
    ("Ability State Machine (EquippableStateMachine)", "/Script/ShooterGame.EquippableStateMachineComponent", GroupKind::RepLayout),
    ("TimerStateMachine", "/Script/ShooterGame.EquippableStateMachineComponent", GroupKind::RepLayout),
    ("FizzleTimerStateMachine", "/Script/ShooterGame.EquippableStateMachineComponent", GroupKind::RepLayout),
    ("CloakStateMachine", "/Script/ShooterGame.EquippableStateMachineComponent", GroupKind::RepLayout),
    ("SpontaneousEquip_StateMachine", "/Script/ShooterGame.EquippableStateMachineComponent", GroupKind::RepLayout),
    ("EquippableStateMachine_Dart", "/Script/ShooterGame.EquippableStateMachineComponent", GroupKind::RepLayout),
    ("EquippableStateMachine_Attack", "/Script/ShooterGame.EquippableStateMachineComponent", GroupKind::RepLayout),
    ("EquippableStateMachine_PickUpOnCooldown", "/Script/ShooterGame.EquippableStateMachineComponent", GroupKind::RepLayout),
    ("SwapCameras_StateMachine", "/Script/ShooterGame.EquippableStateMachineComponent", GroupKind::RepLayout),
    // Legacy bare state machines (29-build sample): DashStateMachine declares
    // handles 2 (CurrentState, 8/16/24 bits) and 4 (AuthStartWorldTime, 32
    // bits); SlowRound, Reclaim and FireLaser also declare handle 3 (8/16/24).
    ("DashStateMachine", "/Script/ShooterGame.EquippableStateMachineComponent", GroupKind::RepLayout),
    ("SlowRoundStateMachine", "/Script/ShooterGame.EquippableStateMachineComponent", GroupKind::RepLayout),
    ("ReclaimStateMachine", "/Script/ShooterGame.EquippableStateMachineComponent", GroupKind::RepLayout),
    ("EquippableStateMachine_FireLaser", "/Script/ShooterGame.EquippableStateMachineComponent", GroupKind::RepLayout),
    // One native class, two instances; handle 2 is `AuthResourceAmount`
    // (magazine 0..100, reserve 0..200).
    ("MagazineAmmo", "/Script/ShooterGame.AmmoComponent", GroupKind::RepLayout),
    ("ReserveAmmo", "/Script/ShooterGame.AmmoComponent", GroupKind::RepLayout),
    // Legacy bare charge component: handles 2, 5 and 7 all 32 bits
    // (AuthResourceAmount, ChargesBoughtThisRound,
    // TotalChargesAllowedToPurchaseThisRound).
    ("EquipmentChargeComp", "/Script/ShooterGame.EquipmentChargeComponent", GroupKind::RepLayout),
    ("CalloutRegionTracker", "/Script/ShooterGame.CalloutRegionTrackingComponent", GroupKind::RepLayout),
    ("VisionComponent", "/Script/ShooterGame.ShooterCharacterVisionComponent", GroupKind::RepLayout),
    ("HealthDamageSection", "/Script/ShooterGame.ChildDamageSectionComponent", GroupKind::RepLayout),
    ("ShieldDamageSection", "/Script/ShooterGame.ChildDamageSectionComponent", GroupKind::RepLayout),
    ("OverhealDamageSection", "/Script/ShooterGame.ChildDamageSectionComponent", GroupKind::RepLayout),
    ("PreventDeathDamageSection", "/Script/ShooterGame.AttachedDamageSectionComponent", GroupKind::RepLayout),
    ("UsableComponent_EquippableGroundPickup", "/Script/ShooterGame.UsableComponent_EquippableGroundPickups", GroupKind::RepLayout),
    ("Usable_PickUp", "/Script/ShooterGame.UsableComponent", GroupKind::RepLayout),
    ("StealthComp", "/Script/ShooterGame.SimpleVisualTimelineStealthComp", GroupKind::RepLayout),
    ("StealthV1AddedForAISight", "/Script/ShooterGame.StealthComponent", GroupKind::RepLayout),
    ("Collision Static Mesh", "/Script/Engine.StaticMeshComponent", GroupKind::RepLayout),
    ("PMAimToolingPointsTarget", "/Script/InputTooling.AimToolingPointsTargetComponent", GroupKind::RepLayout),
    // Handle 2 `AttachParent` is a packed reference: 16 bits vs the target's 24
    // is the NetGUID's size, not a type disagreement.
    ("PMAimToolingTarget", "/Script/InputTooling.AimToolingSkeletalTargetComponent", GroupKind::RepLayout),
    ("Comp_Ability_CooldownComponent1", "/Game/Characters/Components/Comp_Ability_CooldownComponent.Comp_Ability_CooldownComponent_C", GroupKind::RepLayout),
    ("DamageSection_Vampire_Q_BloodArmor", "/Game/Characters/Vampire/S0/Ability_Q/DamageSection_Vampire_Q_Heal_BloodArmor.DamageSection_Vampire_Q_Heal_BloodArmor_C", GroupKind::RepLayout),
    ("ChooseTeleportSpot_StateComponent", "/Game/Characters/States/ChooseMapLocationOnNavMesh_StateComponent.ChooseMapLocationOnNavMesh_StateComponent_C", GroupKind::RepLayout),
    // The 13.06 armour section. Beside Phoenix's native `PreventDeathDamageSection`,
    // `unique_leaf_match` binds that native parent first (only `bAlive`), so
    // handles 3 and 5 stay unnamed there.
    ("AttachedDamageSection", "/Game/Gear/BasicArmorAttachedDamageSection.BasicArmorAttachedDamageSection_C", GroupKind::RepLayout),
    // GAS attribute sets, runtime subobjects in no cooked asset: wire evidence
    // only (every handle declared by the native group, all at 32 bits).
    ("AresAttributeSet_1", "/Script/ShooterGame.AresAttributeSet", GroupKind::RepLayout),
    ("AresAttributeSet_2", "/Script/ShooterGame.AresAttributeSet", GroupKind::RepLayout),
];

/// Everything a block's resolution reads that is not cache state. The channel,
/// the actor and four header fields stay in the key though each branch ignores
/// some, and the channel's archetype joins them: it is the one thing the
/// resolution reads from `ChannelState`, so keying on it is what lets an actor
/// open or close leave the memo standing. Dropping a field the resolution does
/// read is silent byte movement, while an over-precise key costs entries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct BlockKey {
    channel_index: u32,
    actor_net_guid: u32,
    class_net_guid: u32,
    object_net_guid: u32,
    is_actor: bool,
    has_rep_layout: bool,
    /// [`channel_archetype`] of an actor block; `None` for a subobject block,
    /// whose resolution never reads it.
    archetype_net_guid: Option<u32>,
}

/// One block's resolution, as [`ExportSink::resolve_block`] memoises it.
#[derive(Debug, Clone)]
struct Resolution {
    path: Arc<str>,
    /// `path`'s overlay hash state, so a hit does not hash the path again.
    group_hash: GroupHashState,
    function_count: u32,
    group_source: &'static str,
    count_source: &'static str,
}

/// Entries one table of the memo holds before it starts over: distinct keys
/// number in the thousands, and the bound stops a
/// hostile stream of fresh GUIDs from growing the table without limit.
const MAX_ENTRIES: usize = 16_384;
const MAX_PATH_BYTES: usize = 8 * 1024 * 1024;

/// Memo for [`ExportSink::resolve_block`]; see the module docs.
#[derive(Debug, Clone, Default)]
pub(super) struct BlockPathMemo {
    /// The (schema, GUID mutate) generations both tables are valid for.
    stamps: (u64, u64),
    /// The GUID insert generation `provisional` is valid for.
    insert_stamp: u64,
    /// Resolutions whose every GUID lookup found a value, or can only change
    /// when the GUID's own entry is rewritten.
    settled: FxHashMap<BlockKey, Resolution>,
    settled_bytes: usize,
    /// Resolutions that saw a GUID with no path (or an outer with none): a new
    /// GUID can change them.
    provisional: FxHashMap<BlockKey, Resolution>,
    provisional_bytes: usize,
}

impl BlockPathMemo {
    /// Drop what the stamps have outdated, then report the entry for `key`.
    fn get(&mut self, key: &BlockKey, stamps: (u64, u64, u64)) -> Option<Resolution> {
        let (schema, mutate, insert) = stamps;
        if self.stamps != (schema, mutate) {
            self.settled.clear();
            self.settled_bytes = 0;
            self.provisional.clear();
            self.provisional_bytes = 0;
            self.stamps = (schema, mutate);
            self.insert_stamp = insert;
            return None;
        }
        if self.insert_stamp != insert {
            self.provisional.clear();
            self.provisional_bytes = 0;
            self.insert_stamp = insert;
        }
        self.settled
            .get(key)
            .or_else(|| self.provisional.get(key))
            .cloned()
    }

    /// Remember a resolution made under the stamps `get` last saw.
    fn insert(&mut self, key: BlockKey, resolution: Resolution, saw_missing_guid: bool) {
        let (table, bytes) = if saw_missing_guid {
            (&mut self.provisional, &mut self.provisional_bytes)
        } else {
            (&mut self.settled, &mut self.settled_bytes)
        };
        let charge = resolution.path.len();
        if charge > MAX_PATH_BYTES {
            return;
        }
        if table.len() >= MAX_ENTRIES || charge > MAX_PATH_BYTES - *bytes {
            table.clear();
            *bytes = 0;
        }
        *bytes += charge;
        if let Some(old) = table.insert(key, resolution) {
            *bytes -= old.path.len();
        }
    }
}

/// `guid`'s path, noting in `missed` a lookup that found none: a GUID the cache
/// may still learn.
fn traced_path<'c>(cache: &'c NetGuidCache, guid: u32, missed: &mut bool) -> Option<&'c str> {
    let path = cache.get_path_by_guid(guid);
    *missed |= path.is_none();
    path.filter(|p| !p.is_empty())
}

/// `guid`'s outer path, noting in `missed` a lookup a new GUID could fill: an
/// unknown `guid`, or an outer GUID with no path yet. A known GUID with no outer
/// changes only when its own entry is rewritten, which the mutate stamp sees.
fn traced_outer_path<'c>(cache: &'c NetGuidCache, guid: u32, missed: &mut bool) -> Option<&'c str> {
    let outer = cache.get_outer_path(guid);
    if outer.is_none() {
        *missed |= cache.get_path_by_guid(guid).is_none() || cache.get_outer_guid(guid).is_some();
    }
    outer.filter(|p| !p.is_empty())
}

impl ExportSink<'_> {
    /// Resolve one content block, memoised: set `current_group_path` and return
    /// the function count its RPC handles are read against (0 for a RepLayout
    /// block or an unresolved group).
    pub(super) fn resolve_block(
        &mut self,
        channel_index: u32,
        actor_net_guid: NetworkGuid,
        header: &ContentBlockHeader,
    ) -> u32 {
        let key = BlockKey {
            channel_index,
            actor_net_guid: actor_net_guid.0,
            class_net_guid: header.class_net_guid.0,
            object_net_guid: header.object_net_guid.0,
            is_actor: header.is_actor,
            has_rep_layout: header.has_rep_layout,
            archetype_net_guid: header
                .is_actor
                .then(|| channel_archetype(self.channel_state, channel_index, actor_net_guid))
                .flatten()
                .map(|guid| guid.0),
        };
        let stamps = (
            self.cache.schema_generation(),
            self.cache.guid_mutate_generation(),
            self.cache.guid_insert_generation(),
        );
        if let Some(hit) = self.channel_state.block_paths.get(&key, stamps) {
            self.set_current_group_path_hashed(hit.path, hit.group_hash);
            self.current_group_resolution_source = hit.group_source;
            self.current_function_count_source = hit.count_source;
            self.current_resolution_memo_hit = true;
            return hit.function_count;
        }

        let mut missed = false;
        let lookup = BlockLookup {
            cache: self.cache,
            kind: GroupKind::for_block(header),
        };
        let (path, group_source) =
            lookup.resolve(&key, &mut missed, &mut self.channel_state.path_scratch);
        let interned = self.channel_state.names.intern(&path);
        self.set_current_group_path(interned);
        // May replace `current_group_path`, hence before the path is stored.
        let (function_count, count_source) = if header.has_rep_layout {
            (0, "rep_layout_not_applicable")
        } else {
            self.resolve_function_count()
        };
        let group_source = if count_source == "class_net_cache_instance_name" {
            count_source
        } else {
            group_source
        };
        self.current_group_resolution_source = group_source;
        self.current_function_count_source = count_source;
        self.current_resolution_memo_hit = false;
        let resolution = Resolution {
            path: Arc::clone(&self.current_group_path),
            group_hash: self.current_group_hash,
            function_count,
            group_source,
            count_source,
        };
        self.channel_state
            .block_paths
            .insert(key, resolution, missed);
        function_count
    }
}

fn traced_archetype_paths<'a>(
    cache: &'a NetGuidCache,
    archetype: Option<NetworkGuid>,
    missed: &mut bool,
) -> (Option<&'a str>, Option<&'a str>) {
    let Some(guid) = archetype.filter(|guid| guid.is_valid()) else {
        return (None, None);
    };
    (
        traced_outer_path(cache, guid.0, missed),
        traced_path(cache, guid.0, missed),
    )
}

/// A resolution miss can borrow a declared path until the sink interns
/// it. Only a composed path or an unknown GUID needs owned text.
struct BlockLookup<'a> {
    cache: &'a NetGuidCache,
    kind: GroupKind,
}

impl<'a> BlockLookup<'a> {
    fn resolve(
        &self,
        key: &BlockKey,
        missed: &mut bool,
        scratch: &'a mut String,
    ) -> (Cow<'a, str>, &'static str) {
        let (candidate, guid, label) = if key.is_actor {
            let candidate = self.resolve_actor_group_path(
                key.archetype_net_guid.map(NetworkGuid),
                key.actor_net_guid,
                missed,
                scratch,
            );
            (candidate, key.actor_net_guid, "actor_unknown")
        } else {
            let guid = if key.class_net_guid != 0 {
                key.class_net_guid
            } else {
                key.object_net_guid
            };
            (
                self.resolve_subobject_group_path(key, missed),
                guid,
                "subobject_unknown",
            )
        };
        // A fallback is still looked up by its spelling in the field memo.
        // Never give a property row an RPC name via that second lookup.
        candidate
            .filter(|(path, _)| {
                self.kind != GroupKind::RepLayout
                    || !path.ends_with(vrf_schema::CLASS_NET_CACHE_SUFFIX)
                    || self.cache.get_group_by_path(path).is_none()
            })
            .unwrap_or_else(|| (format!("<unknown:{guid}>").into(), label))
    }

    /// Actor blocks: the first group of the wanted kind matched by the combined
    /// archetype candidate, the archetype's outer (package) path, the archetype
    /// path unless it is a CDO, then the actor GUID's own path.
    fn resolve_actor_group_path(
        &self,
        archetype: Option<NetworkGuid>,
        actor_guid: u32,
        missed: &mut bool,
        scratch: &'a mut String,
    ) -> Option<(Cow<'a, str>, &'static str)> {
        let (package_path, archetype_path) = traced_archetype_paths(self.cache, archetype, missed);
        let combined = combined_candidate(package_path, archetype_path)
            .map(|parts| joined_path(scratch, parts));

        // A ClassNetCache block accepts only a `_ClassNetCache` group: the key
        // `AggroBot_PC.AggroBot_PC_C` would otherwise bind the 14-field
        // RepLayout group, not the 4-field ClassNetCache one, and
        // ReadSerializedInt would consume the wrong number of bits.
        if let Some(hit) = self.match_group(combined.as_deref()) {
            return Some((hit.into(), "actor_archetype_combined"));
        }
        if let Some(hit) = self.match_group(package_path) {
            return Some((hit.into(), "actor_archetype_outer"));
        }
        if let Some(arch) = archetype_path {
            if !leaf(arch).starts_with("Default__") {
                if let Some(hit) = self.match_group(Some(arch)) {
                    return Some((hit.into(), "actor_archetype_path"));
                }
            }
        }
        if let Some(actor_path) = traced_path(self.cache, actor_guid, missed) {
            // A static actor arrives as a bare instance name (`AresWorldSettings`).
            return Some(self.resolve_named_path(
                actor_path,
                [
                    "actor_guid_path",
                    "actor_guid_unique_leaf",
                    "actor_guid_known_remap",
                    "actor_guid_unresolved_fallback",
                ],
            ));
        }

        // The best candidate even unmatched: the export needs a path, and the
        // raw bits still ship.
        if let Some(combined) = combined {
            Some((combined, "actor_archetype_combined_unresolved_fallback"))
        } else {
            Some((
                package_path?.into(),
                "actor_archetype_outer_unresolved_fallback",
            ))
        }
    }

    /// Subobject blocks: the `class_net_guid` path, else the object's outer path
    /// as a group, then its own path.
    fn resolve_subobject_group_path(
        &self,
        key: &BlockKey,
        missed: &mut bool,
    ) -> Option<(Cow<'a, str>, &'static str)> {
        let (class_guid, object_guid) = (key.class_net_guid, key.object_net_guid);

        if class_guid != 0 {
            if let Some(class_path) = traced_path(self.cache, class_guid, missed) {
                return Some(self.resolve_named_path(
                    class_path,
                    [
                        "subobject_class_guid_path",
                        "subobject_class_guid_unique_leaf",
                        "subobject_class_guid_known_remap",
                        "subobject_class_guid_unresolved_fallback",
                    ],
                ));
            }
        }
        if object_guid != 0 {
            if let Some(obj_path) = traced_path(self.cache, object_guid, missed) {
                let outer = traced_outer_path(self.cache, object_guid, missed);
                if let Some(hit) = self.match_group(outer) {
                    return Some((hit.into(), "subobject_object_outer_path"));
                }
                return Some(self.resolve_named_path(
                    obj_path,
                    [
                        "subobject_object_guid_path",
                        "subobject_object_guid_unique_leaf",
                        "subobject_object_guid_known_remap",
                        "subobject_object_guid_unresolved_fallback",
                    ],
                ));
            }
        }
        None
    }

    /// `path` as a declared group of the wanted kind, then as a unique leaf (an
    /// ambiguous leaf binds nothing), then through the remap table (bare
    /// `InventoryComponent` never leaf-matches `AresInventory`), else `path`
    /// itself; `labels` name the four outcomes in that order. The kind guard on
    /// the leaf match keeps a RepLayout group from a ClassNetCache block.
    fn resolve_named_path(
        &self,
        path: &'a str,
        labels: [&'static str; 4],
    ) -> (Cow<'a, str>, &'static str) {
        if let Some(hit) = self.match_group(Some(path)) {
            return (hit.into(), labels[0]);
        }
        if let Some(group) = self.cache.unique_leaf_match(path) {
            if self.kind.accepts(group) {
                return (group.path.as_str().into(), labels[1]);
            }
        }
        let known = resolve_known_subobject_class_path(path, self.kind);
        if let Some(hit) = self.match_group(known) {
            return (hit.into(), labels[2]);
        }
        (path.into(), labels[3])
    }

    /// The canonical path of the first declared group of the requested kind that a
    /// lookup key of `candidate` finds. One function, so no caller can pick the
    /// wrong key generator or skip the `_ClassNetCache` guard.
    fn match_group(&self, candidate: Option<&str>) -> Option<&'a str> {
        let candidate = candidate?;
        self.kind.find(candidate, |key| {
            let group = self.cache.get_group_by_path(key)?;
            self.kind.accepts(group).then_some(group.path.as_str())
        })
    }
}

impl ExportSink<'_> {
    /// Actor opens and closes carry the same class and archetype paths.
    /// Share the cache's exact paths and intern composed class names.
    pub(super) fn actor_paths(
        &mut self,
        archetype: Option<NetworkGuid>,
    ) -> (Option<Arc<str>>, Option<Arc<str>>) {
        let Some(guid) = archetype.filter(|guid| guid.is_valid()) else {
            return (None, None);
        };
        let path = self.cache.get_path_arc_by_guid(guid.0);
        let outer = self.cache.get_outer_path_arc(guid.0);
        let class = match combined_candidate(outer.as_deref(), path.as_deref()) {
            Some(parts) if !parts[1].is_empty() => Some(
                self.channel_state
                    .names
                    .intern_fmt(|name| name.extend(parts)),
            ),
            _ => outer,
        };
        (class, path)
    }

    /// A ClassNetCache block's function count: its group's declared slot count,
    /// the bound its handle is read as a SerializedInt against. 0 when no group
    /// resolves: the payload is then preserved raw and counted as a stream
    /// failure, never dropped. The group resolution already probed every
    /// class and archetype key for a `_ClassNetCache` group, so only the
    /// current path and a bare instance name are left to try.
    fn resolve_function_count(&mut self) -> (u32, &'static str) {
        if let Some(group) = self.cache.get_group_by_path(&self.current_group_path) {
            if is_class_net_cache(group) {
                return (group.len(), "current_resolved_group");
            }
        }
        // A bare instance name -- static actors (`BombDestination_A`), stably
        // named subobjects (`ForceModuleManager`) -- has no archetype or class
        // GUID on the wire: match it against the replay's own `_ClassNetCache`
        // groups by Unreal naming conventions and rebind the block to that
        // group, or its RPCs are named by handle.
        // The inherited cache can appear before the armour Blueprint. Its
        // slot count cannot frame the Blueprint's own calls.
        if &*self.current_group_path != "AttachedDamageSection"
            && is_bare_instance_name(&self.current_group_path)
        {
            if let Some(group) = self
                .cache
                .resolve_cnc_for_instance_name(&self.current_group_path)
            {
                let len = group.len();
                let resolved = self.channel_state.names.intern(&group.path);
                self.set_current_group_path(resolved);
                return (len, "class_net_cache_instance_name");
            }
        }
        (0, "unresolved_class_net_cache")
    }
}

/// Which family of export group a block may bind to. It selects both the
/// lookup-key generator and the acceptance test, which must move together: a
/// ClassNetCache block bound to a RepLayout group reads the wrong handle width,
/// a decode failure, not a naming one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GroupKind {
    RepLayout,
    ClassNetCache,
}

impl GroupKind {
    fn for_block(header: &ContentBlockHeader) -> Self {
        if header.has_rep_layout {
            Self::RepLayout
        } else {
            Self::ClassNetCache
        }
    }

    /// Probe this kind's lookup keys in order until one is accepted. The
    /// generators are visitors, so a path with no alias allocates nothing.
    fn find<T>(self, path: &str, probe: impl FnMut(&str) -> Option<T>) -> Option<T> {
        match self {
            Self::RepLayout => find_replay_path_key(path, probe),
            Self::ClassNetCache => find_class_net_cache_key(path, probe),
        }
    }

    fn accepts(self, group: &NetFieldExportGroup) -> bool {
        match self {
            Self::RepLayout => !is_class_net_cache(group),
            Self::ClassNetCache => is_class_net_cache(group),
        }
    }
}

fn is_class_net_cache(group: &NetFieldExportGroup) -> bool {
    group.path.ends_with(vrf_schema::CLASS_NET_CACHE_SUFFIX)
}

/// A missing object is rendered as a placeholder, never a schema key.
pub(super) fn declared_index(cache: &NetGuidCache, path: &str) -> Option<usize> {
    if path.starts_with("<unknown:") {
        return None;
    }
    cache.group_index_by_path(path)
}

/// A path with no separators and no `<unknown:` marker -- the shape the
/// instance-name resolver is allowed to see.
fn is_bare_instance_name(path: &str) -> bool {
    !vrf_schema::has_path_separator(path) && !path.starts_with('<')
}

/// The path's last component, after its final `/`, `.` or `:`.
fn leaf(path: &str) -> &str {
    path.rfind(['/', '.', ':']).map_or(path, |i| &path[i + 1..])
}

/// `package_path` joined with the class name of the archetype's leaf
/// (`Default__` stripped), unless the package path already ends with it:
/// `/Game/Characters/AggroBot/AggroBot_PC` + `Default__AggroBot_PC_C`.
fn combined_candidate<'a>(
    package_path: Option<&'a str>,
    archetype_path: Option<&'a str>,
) -> Option<[&'a str; 3]> {
    let pkg = package_path?;
    let class_leaf = leaf(archetype_path?);
    let class_name = class_leaf.strip_prefix("Default__").unwrap_or(class_leaf);
    if pkg.is_empty() || class_name.is_empty() {
        return None;
    }
    if pkg
        .strip_suffix(class_name)
        .is_some_and(|prefix| prefix.ends_with(['.', ':']))
    {
        return Some([pkg, "", ""]);
    }
    Some([pkg, ".", class_name])
}

/// Most lookup keys fit a small reusable buffer. A long wire name still
/// participates in the lookup without growing the buffer for the whole pass.
pub(super) fn joined_path<'a>(scratch: &'a mut String, parts: [&str; 3]) -> Cow<'a, str> {
    let len = parts.iter().map(|part| part.len()).sum::<usize>();
    if len > 256 {
        return Cow::Owned(parts.concat());
    }
    scratch.clear();
    scratch.reserve(len);
    scratch.extend(parts);
    Cow::Borrowed(scratch)
}

/// The [`KNOWN_SUBOBJECT_CLASS_PATHS`] target for `object_path`'s leaf and kind.
fn resolve_known_subobject_class_path(object_path: &str, want: GroupKind) -> Option<&'static str> {
    let leaf = leaf(object_path);
    KNOWN_SUBOBJECT_CLASS_PATHS
        .iter()
        .find(|(name, _, kind)| *name == leaf && *kind == want)
        .map(|(_, class_path, _)| *class_path)
}

/// An archetype GUID together with the actor it was read for.
///
/// Channel indices are recycled and a *static* actor carries no archetype to
/// displace its predecessor's, so a channel-keyed archetype decodes the new
/// actor under the old class -- and nothing fails: fields get names, values get
/// types, and rows ship under a class the actor never had. Destruction retires
/// the entry; dormancy keeps it (a wake-up need not repeat the archetype), and
/// the actor stamp keeps a surviving dormant entry safe.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct ChannelArchetype {
    actor: NetworkGuid,
    archetype: NetworkGuid,
}

/// Register an archetype for a channel. Called from `on_actor_open`. The memo
/// needs no notice: it keys on the archetype each block reads.
pub(super) fn set_channel_archetype(
    state: &mut ChannelState,
    channel_index: u32,
    actor: NetworkGuid,
    archetype: NetworkGuid,
) {
    let entry = ChannelArchetype { actor, archetype };
    if state.archetypes.get(&channel_index) == Some(&entry) {
        return;
    }
    state.archetypes.insert(channel_index, entry);
}

/// The archetype GUID recorded for `channel_index`, but only if it was read for
/// `actor`. See [`ChannelArchetype`].
pub(super) fn channel_archetype(
    state: &ChannelState,
    channel_index: u32,
    actor: NetworkGuid,
) -> Option<NetworkGuid> {
    state
        .archetypes
        .get(&channel_index)
        .filter(|entry| entry.actor == actor)
        .map(|entry| entry.archetype)
}

/// Retire the archetype state owned by a destroyed channel index.
pub(super) fn retire_channel_archetype(state: &mut ChannelState, channel_index: u32) {
    state.archetypes.remove(&channel_index);
}

#[cfg(test)]
mod tests {
    #![allow(unused_must_use)]

    use super::*;
    use crate::sink::test_fixtures::{Rig, actor_block, channel_open};
    use vrf_decode::GroupHashState;
    use vrf_net::pipeline::ReplicationSink;

    /// Build a cache holding `groups` as declared export groups and mapping
    /// `guid` to `guid_path`, then run one actor content block through a sink
    /// and report the group path it resolved to.
    fn actor_group_path_for(
        groups: &[&str],
        guid: u32,
        guid_path: &str,
        has_rep_layout: bool,
    ) -> String {
        let mut rig = Rig::default();
        for (i, path) in groups.iter().enumerate() {
            rig.cache
                .add_export_group(vrf_schema::NetFieldExportGroup::new(
                    (*path).to_owned(),
                    i as u32 + 1,
                    4,
                ));
        }
        rig.cache.set_net_guid_path(guid, guid_path, None).unwrap();
        let mut sink = rig.sink();

        // No archetype is registered, so only the actor-GUID path is left.
        sink.on_content_block(3, NetworkGuid(guid), &actor_block(has_rep_layout));
        sink.current_group_path.to_string()
    }

    /// An actor whose own NetGUID path is a unique leaf of a declared group
    /// reaches that group, as the class and subobject paths do.
    #[test]
    fn an_actor_path_that_is_a_unique_leaf_reaches_its_declared_group() {
        assert_eq!(
            actor_group_path_for(
                &["/Script/ShooterGame.AresWorldSettings"],
                42,
                "AresWorldSettings",
                true,
            ),
            "/Script/ShooterGame.AresWorldSettings",
        );
    }

    /// A RepLayout declaration alone cannot frame an RPC. The armour section
    /// also has an independent ClassNetCache mapping. Pin the permitted list to
    /// catch accidental remaps such as the incomplete AbilitySystem table.
    #[test]
    fn every_rep_layout_remap_reaches_its_group_and_only_from_rep_layout() {
        let mut rep_layout = 0;
        for (leaf, target, kind) in KNOWN_SUBOBJECT_CLASS_PATHS {
            if *kind != GroupKind::RepLayout {
                continue;
            }
            rep_layout += 1;
            assert_eq!(actor_group_path_for(&[target], 100, leaf, true), *target);
            assert_eq!(
                actor_group_path_for(&[target], 100, leaf, false),
                *leaf,
                "{leaf}: a ClassNetCache block is not handed the RepLayout group",
            );
            assert_eq!(
                resolve_known_subobject_class_path(leaf, GroupKind::ClassNetCache),
                (*leaf == "AttachedDamageSection").then_some(*target),
                "{leaf} ClassNetCache mapping",
            );
        }
        assert_eq!(rep_layout, 55);
        let class_net_cache: Vec<&str> = KNOWN_SUBOBJECT_CLASS_PATHS
            .iter()
            .filter(|(_, _, kind)| *kind == GroupKind::ClassNetCache)
            .map(|(leaf, _, _)| *leaf)
            .collect();
        assert_eq!(
            class_net_cache,
            [
                "ReplayEffect",
                "EffectManager",
                "LocationalEffectManager",
                "DamageHandlerComponent",
                "AttachedDamageSection",
            ],
        );
    }

    #[test]
    fn armor_rpcs_wait_for_the_blueprint_and_use_its_declared_width() {
        const NATIVE: &str = "/Script/ShooterGame.AttachedDamageSectionComponent_ClassNetCache";
        const BLUEPRINT: &str = "/Game/Gear/BasicArmorAttachedDamageSection.BasicArmorAttachedDamageSection_C_ClassNetCache";
        let mut rig = Rig::default();
        rig.cache
            .set_net_guid_path(12, "AttachedDamageSection", None)
            .unwrap();
        let block = ContentBlockHeader {
            object_net_guid: NetworkGuid(12),
            ..ContentBlockHeader::default()
        };
        rig.cache
            .add_export_group(NetFieldExportGroup::new(NATIVE.into(), 1, 3))
            .unwrap();
        {
            let mut sink = rig.sink();
            assert_eq!(sink.on_content_block(3, NetworkGuid(42), &block), 0);
            assert_eq!(&*sink.current_group_path, "AttachedDamageSection");
        }
        // A later Blueprint revision can have more slots than its parent.
        rig.cache
            .add_export_group(NetFieldExportGroup::new(BLUEPRINT.into(), 2, 5))
            .unwrap();
        let mut sink = rig.sink();
        for cached in [false, true] {
            assert_eq!(sink.on_content_block(3, NetworkGuid(42), &block), 5);
            assert_eq!(&*sink.current_group_path, BLUEPRINT);
            assert_eq!(sink.current_resolution_memo_hit, cached);
        }
    }

    /// A component the table does not list keeps its bare path rather than
    /// joining whichever native group looks close.
    #[test]
    fn an_unlisted_component_name_is_not_remapped() {
        assert_eq!(
            actor_group_path_for(
                &["/Script/ShooterGame.AmmoComponent"],
                100,
                "SomeUnlistedComponent",
                true,
            ),
            "SomeUnlistedComponent",
        );
    }

    /// Two declared groups sharing a leaf mark it `AMBIGUOUS_LEAF`: the actor
    /// keeps its raw path rather than binding to whichever came first.
    #[test]
    fn an_ambiguous_actor_leaf_binds_to_nothing() {
        assert_eq!(
            actor_group_path_for(
                &[
                    "/Script/ShooterGame.AresWorldSettings",
                    "/Game/Maps/Ascent.AresWorldSettings",
                ],
                42,
                "AresWorldSettings",
                true,
            ),
            "AresWorldSettings",
        );
    }

    /// A ClassNetCache actor block is not captured by a RepLayout leaf; see the
    /// `_ClassNetCache` guard in `resolve_actor_group_path`.
    #[test]
    fn a_class_net_cache_actor_block_is_not_captured_by_a_rep_layout_leaf() {
        assert_eq!(
            actor_group_path_for(
                &["/Script/ShooterGame.AresWorldSettings"],
                42,
                "AresWorldSettings",
                false,
            ),
            "AresWorldSettings",
        );
    }

    #[test]
    fn rep_layout_never_uses_rpc_declarations_even_for_an_exact_guid_path() {
        use vrf_bitio::BitReader;
        use vrf_net::field::FieldSink;

        let path = "/Script/Game.Actor_ClassNetCache";
        for name in ["Actor_ClassNetCache", path] {
            let mut rig = Rig::default();
            rig.declare_group(1, path, 1, [(0, "Call", 123)]);
            rig.cache.set_net_guid_path(17, name, None).unwrap();
            let mut sink = rig.sink();
            for _ in 0..2 {
                assert_eq!(
                    sink.on_content_block(1, NetworkGuid(17), &actor_block(true)),
                    0
                );
                sink.on_field(0, 3, BitReader::new(&[5]));
                let row = sink.records.fields.last().unwrap();
                assert_eq!(row.raw_bits.as_deref(), Some([5].as_slice()));
                assert_eq!(row.field_name, None, "{name}");
                assert_eq!(row.compatible_checksum, None);
            }
            assert_eq!(
                sink.on_content_block(1, NetworkGuid(17), &actor_block(false)),
                1
            );
            assert_eq!(&*sink.current_group_path, path);
        }
    }

    #[test]
    fn empty_archetype_components_cannot_create_class_paths() {
        for (package, object) in [
            ("", "Class"),
            ("Pkg", "Default__"),
            ("Pkg", "Pkg.Default__"),
        ] {
            assert_eq!(combined_candidate(Some(package), Some(object)), None);
        }
    }

    #[test]
    fn an_empty_guid_path_cannot_supply_an_rpc_count() {
        let mut rig = Rig::default();
        rig.declare_group(1, "_ClassNetCache", 1, [(0, "Call", 123)]);
        rig.cache.set_net_guid_path(17, "", None).unwrap();
        let mut sink = rig.sink();
        assert_eq!(
            sink.on_content_block(1, NetworkGuid(17), &actor_block(false)),
            0
        );
    }

    #[test]
    fn a_display_placeholder_cannot_name_a_property_group() {
        use vrf_bitio::BitReader;
        use vrf_net::field::FieldSink;

        let mut rig = Rig::default();
        rig.declare_group(1, "<unknown:17>", 1, [(0, "Fabricated", 77)]);
        let mut sink = rig.sink();
        sink.on_content_block(1, NetworkGuid(17), &actor_block(true));
        sink.on_field(0, 3, BitReader::new(&[5]));
        let row = &sink.records.fields[0];
        assert_eq!(&*row.group_path, "<unknown:17>");
        assert_eq!(row.field_name, None);
        assert_eq!(row.compatible_checksum, None);
    }

    /// A cache declaring `Smoke_C`, whose archetype (GUID 8) names its class
    /// through its outer (GUID 9).
    fn smoke_rig() -> Rig {
        let mut rig = Rig::default();
        rig.cache
            .add_export_group(vrf_schema::NetFieldExportGroup::new(
                "/Game/Effects/Smoke.Smoke_C".to_owned(),
                1,
                4,
            ));
        rig.cache
            .set_net_guid_path(8, "Default__Smoke_C", Some(NetworkGuid(9)))
            .unwrap();
        rig.cache
            .set_net_guid_path(9, "/Game/Effects/Smoke", None)
            .unwrap();
        rig
    }

    #[test]
    fn a_block_miss_borrows_the_path_until_it_is_interned() {
        let mut rig = smoke_rig();
        rig.cache.set_net_guid_path(10, "Smoke_C", None).unwrap();
        rig.cache.set_net_guid_path(11, "Unmapped", None).unwrap();
        let lookup = BlockLookup {
            cache: &rig.cache,
            kind: GroupKind::RepLayout,
        };
        let declared = "/Game/Effects/Smoke.Smoke_C";
        let mut scratch = String::new();
        for (archetype, actor, path, source) in [
            (
                Some(NetworkGuid(8)),
                0,
                declared,
                "actor_archetype_combined",
            ),
            (None, 10, declared, "actor_guid_unique_leaf"),
            (None, 11, "Unmapped", "actor_guid_unresolved_fallback"),
        ] {
            let mut missed = false;
            let (resolved, label) = lookup
                .resolve_actor_group_path(archetype, actor, &mut missed, &mut scratch)
                .unwrap();
            assert!(matches!(resolved, Cow::Borrowed(hit) if hit == path));
            assert_eq!(label, source);
            assert!(!missed);
        }
        let mut missed = false;
        assert!(
            lookup
                .resolve_actor_group_path(None, 12, &mut missed, &mut scratch)
                .is_none()
        );
        assert!(missed);
    }

    /// A static actor on a recycled channel is not decoded under the previous
    /// actor's archetype; see [`ChannelArchetype`].
    #[test]
    fn a_reused_channel_does_not_inherit_the_previous_actors_archetype() {
        let mut rig = smoke_rig();
        // GUID 77 is a static actor that opens later on the same channel and
        // brings no archetype with it.
        rig.cache
            .set_net_guid_path(77, "SomeStaticProp", None)
            .unwrap();

        let mut sink = rig.sink();
        let header = actor_block(true);

        // The dynamic actor opens on channel 5 and resolves to its class.
        sink.on_actor_open(&channel_open(5, 42, 8));
        sink.on_content_block(5, NetworkGuid(42), &header);
        assert_eq!(
            &*sink.current_group_path, "/Game/Effects/Smoke.Smoke_C",
            "the dynamic actor must reach its own class",
        );

        // It closes, and the channel number is handed to a static actor.
        sink.on_actor_close(5, NetworkGuid(42), false);
        sink.on_actor_open(&channel_open(5, 77, 0));
        sink.on_content_block(5, NetworkGuid(77), &header);
        assert_eq!(
            &*sink.current_group_path, "SomeStaticProp",
            "the static actor must not be decoded under the previous actor's class",
        );
    }

    /// A dormant close keeps the channel's archetype entry, so only the actor
    /// stamp stops a different actor reopening there from taking its class.
    #[test]
    fn a_different_actor_after_a_dormant_close_does_not_inherit_the_archetype() {
        let mut rig = smoke_rig();
        rig.cache
            .set_net_guid_path(77, "SomeStaticProp", None)
            .unwrap();

        let mut sink = rig.sink();
        let header = actor_block(true);

        sink.on_actor_open(&channel_open(5, 42, 8));
        sink.on_content_block(5, NetworkGuid(42), &header);
        assert_eq!(&*sink.current_group_path, "/Game/Effects/Smoke.Smoke_C");

        // Dormant, not destroyed: the saved archetype survives the close.
        sink.on_actor_close(5, NetworkGuid(42), true);
        sink.on_actor_open(&channel_open(5, 77, 0));
        sink.on_content_block(5, NetworkGuid(77), &header);
        assert_eq!(
            &*sink.current_group_path, "SomeStaticProp",
            "a dormant channel's archetype must not decode a different actor",
        );
    }

    /// ...while the *same* actor waking from dormancy without re-sending its
    /// archetype keeps its class.
    #[test]
    fn the_same_actor_reopening_without_an_archetype_keeps_its_class() {
        let mut rig = smoke_rig();

        let mut sink = rig.sink();
        let header = actor_block(true);

        sink.on_actor_open(&channel_open(5, 42, 8));
        sink.on_actor_close(5, NetworkGuid(42), true);
        // Woken: same actor, same channel, no archetype on the wire.
        sink.on_actor_open(&channel_open(5, 42, 0));
        sink.on_content_block(5, NetworkGuid(42), &header);
        assert_eq!(
            &*sink.current_group_path, "/Game/Effects/Smoke.Smoke_C",
            "a dormancy wake must not lose the actor's class",
        );
    }

    /// The memo never answers for a block whose inputs moved: a GUID path
    /// declared through `register_path`, or written by frame-level ExportData
    /// straight into the cache between two sinks, moves only
    /// `NetGuidCache::guid_generation`.
    #[test]
    fn a_guid_path_registration_invalidates_the_memo() {
        use vrf_net::net_guid::GuidPathSink;

        for through_sink in [true, false] {
            let mut rig = Rig::default();
            rig.cache
                .add_export_group(vrf_schema::NetFieldExportGroup::new(
                    "/Script/ShooterGame.AresWorldSettings".to_owned(),
                    1,
                    4,
                ));
            let header = actor_block(true);
            let mut sink = rig.sink();
            sink.on_content_block(3, NetworkGuid(42), &header);
            assert_eq!(&*sink.current_group_path, "<unknown:42>");
            if through_sink {
                sink.register_path(42, "AresWorldSettings", NetworkGuid(0));
            } else {
                rig.cache
                    .set_net_guid_path(42, "AresWorldSettings", None)
                    .unwrap();
            }
            let mut sink = rig.sink();
            sink.on_content_block(3, NetworkGuid(42), &header);
            assert_eq!(
                &*sink.current_group_path, "/Script/ShooterGame.AresWorldSettings",
                "through the sink: {through_sink}"
            );
        }
    }

    #[test]
    fn provisional_path_bytes_are_released_at_the_same_boundaries_as_the_memo() {
        let mut rig = Rig::default();
        let mut sink = rig.sink();
        let header = actor_block(true);
        sink.on_content_block(3, NetworkGuid(42), &header);
        let bytes = sink.current_group_path.len();
        let memo = &mut sink.channel_state.block_paths;
        assert_eq!(memo.provisional_bytes, bytes);
        let key = *memo.provisional.keys().next().unwrap();
        let same = memo.provisional[&key].clone();
        memo.insert(key, same.clone(), true);
        assert_eq!(memo.provisional_bytes, bytes);
        memo.provisional_bytes = MAX_PATH_BYTES;
        memo.insert(
            BlockKey {
                channel_index: 8,
                ..key
            },
            same,
            true,
        );
        assert_eq!(memo.provisional_bytes, bytes);
        assert_eq!(memo.provisional.len(), 1);
        assert!(memo.get(&key, (0, 0, 1)).is_none());
        assert_eq!(memo.provisional_bytes, 0);
    }

    /// A repeat registration that changes nothing leaves the memo standing (if
    /// every re-declaration moved a stamp, the hit rate would collapse). The
    /// asserts read the memo's hit flag, so they hold whichever stamp moves.
    #[test]
    fn a_redundant_registration_leaves_the_memo_alone() {
        use vrf_net::net_guid::GuidPathSink;

        let mut rig = Rig::default();
        let mut sink = rig.sink();
        let header = actor_block(true);

        sink.register_path(42, "AresWorldSettings", NetworkGuid(7));
        sink.on_content_block(3, NetworkGuid(42), &header);
        assert!(!sink.current_resolution_memo_hit, "a first resolution hit");
        sink.register_path(42, "AresWorldSettings", NetworkGuid(7));
        sink.on_content_block(3, NetworkGuid(42), &header);
        assert!(
            sink.current_resolution_memo_hit,
            "an unchanged re-declaration invalidated the memo"
        );

        // A different outer is a real change (the `outer_net_guid` column and a
        // resolution input): an invalid outer removes the one the cache held.
        sink.register_path(42, "AresWorldSettings", NetworkGuid(0));
        sink.on_content_block(3, NetworkGuid(42), &header);
        assert!(
            !sink.current_resolution_memo_hit,
            "a changed outer left the memo standing"
        );
        assert_eq!(sink.cache.get_outer_guid(42), None);
    }

    /// One block shape the differential test resolves after every change.
    struct Probe {
        name: &'static str,
        channel: u32,
        actor: u32,
        header: ContentBlockHeader,
    }

    /// What a resolution decided, and whether the memo answered it.
    type Outcome = (String, &'static str, &'static str, GroupHashState, bool);

    fn resolve_through(sink: &mut ExportSink<'_>, probe: &Probe) -> Outcome {
        sink.on_content_block(probe.channel, NetworkGuid(probe.actor), &probe.header);
        (
            sink.current_group_path.to_string(),
            sink.current_group_resolution_source,
            sink.current_function_count_source,
            sink.current_group_hash,
            sink.current_resolution_memo_hit,
        )
    }

    /// Resolve `probe` through the rig's memo, then again from nothing (a copy
    /// of the channel state with an empty memo), and demand the same answer.
    fn resolve_both(rig: &mut Rig, probe: &Probe, step: &str) -> bool {
        let memoised = resolve_through(&mut rig.sink(), probe);
        let mut state = rig.state.clone();
        state.block_paths = BlockPathMemo::default();
        let mut sink =
            ExportSink::new(&mut rig.cache, &mut state, &mut rig.records, &mut rig.stats);
        let fresh = resolve_through(&mut sink, probe);
        assert!(!fresh.4, "{step}/{}: an empty memo cannot hit", probe.name);
        assert_eq!(
            (&memoised.0, memoised.1, memoised.2, memoised.3),
            (&fresh.0, fresh.1, fresh.2, fresh.3),
            "{step}/{}: the memo answered differently from a full resolution",
            probe.name
        );
        assert_eq!(
            memoised.3,
            vrf_decode::group_hash_state(&memoised.0),
            "{step}/{}: the cached hash state is not the path's",
            probe.name
        );
        memoised.4
    }

    fn probes() -> Vec<Probe> {
        let actor = |name, channel, actor| Probe {
            name,
            channel,
            actor,
            header: actor_block(true),
        };
        let sub = |name, channel, actor, class_net_guid, object_net_guid| Probe {
            name,
            channel,
            actor,
            header: ContentBlockHeader {
                class_net_guid: NetworkGuid(class_net_guid),
                object_net_guid: NetworkGuid(object_net_guid),
                has_rep_layout: true,
                ..ContentBlockHeader::default()
            },
        };
        vec![
            actor("by-archetype", 5, 42),
            actor("by-actor-path", 6, 77),
            actor("archetype-unknown", 9, 90),
            sub("class-known", 5, 42, 200, 0),
            sub("object-unknown", 5, 42, 0, 300),
            actor("outer-unknown", 11, 110),
        ]
    }

    /// The memoised resolution equals a full one after every kind of change to
    /// its inputs, and the memo still keeps what an insert or an actor
    /// open/close cannot have changed.
    #[test]
    fn the_memo_matches_a_full_resolution_across_every_input_change() {
        use vrf_net::net_guid::GuidPathSink;

        let mut rig = smoke_rig();
        rig.cache
            .set_net_guid_path(77, "SomeStaticProp", None)
            .unwrap();
        rig.cache
            .set_net_guid_path(200, "/Game/Effects/Smoke.Smoke_C", None)
            .unwrap();
        let probes = probes();
        let all = |rig: &mut Rig, step: &str| -> Vec<bool> {
            probes
                .iter()
                .map(|probe| resolve_both(rig, probe, step))
                .collect()
        };
        let [
            by_arch,
            by_actor,
            arch_unknown,
            class_known,
            obj_unknown,
            outer_unknown,
        ] = [0, 1, 2, 3, 4, 5];

        rig.sink().on_actor_open(&channel_open(5, 42, 8));
        rig.sink().on_actor_open(&channel_open(6, 77, 0));
        rig.sink().on_actor_open(&channel_open(9, 90, 55));
        // A known archetype whose outer GUID has no path yet.
        rig.cache
            .set_net_guid_path(60, "Default__Smoke_C", Some(NetworkGuid(61)))
            .unwrap();
        rig.cache
            .set_net_guid_path(110, "SomeOtherProp", None)
            .unwrap();
        rig.sink().on_actor_open(&channel_open(11, 110, 60));
        assert_eq!(all(&mut rig, "cold"), [false; 6], "nothing is memoised yet");
        assert_eq!(all(&mut rig, "warm"), [true; 6], "every repeat is a hit");

        // An insert unrelated to a probe leaves its entry alone, and settles
        // only the answers that had seen no missing GUID.
        rig.sink()
            .register_path(500, "/Game/Unrelated", NetworkGuid(0));
        let after_insert = all(&mut rig, "unrelated insert");
        assert!(after_insert[by_arch] && after_insert[by_actor] && after_insert[class_known]);
        assert!(
            !after_insert[arch_unknown]
                && !after_insert[obj_unknown]
                && !after_insert[outer_unknown],
            "an answer that saw a missing GUID cannot survive an insert: {after_insert:?}"
        );
        assert_eq!(all(&mut rig, "settled again"), [true; 6]);

        // The GUIDs the missing answers waited for arrive.
        rig.sink()
            .register_path(300, "/Game/Effects/Smoke.Smoke_C", NetworkGuid(0));
        all(&mut rig, "object guid inserted");
        rig.sink()
            .register_path(55, "Default__Smoke_C", NetworkGuid(9));
        all(&mut rig, "archetype guid inserted");
        assert_eq!(all(&mut rig, "after inserts"), [true; 6]);

        // Actor opens and closes move no stamp: only the channel's own probe
        // can change, and the others keep hitting.
        rig.sink().on_actor_close(6, NetworkGuid(77), false);
        let after_close = all(&mut rig, "close");
        assert!(after_close[by_arch] && after_close[class_known] && after_close[obj_unknown]);
        rig.sink().on_actor_open(&channel_open(6, 77, 8));
        let after_open = all(&mut rig, "reopen with an archetype");
        assert!(after_open[by_arch] && after_open[class_known] && after_open[arch_unknown]);
        assert_eq!(all(&mut rig, "after open").len(), 6);
        rig.sink().on_actor_close(5, NetworkGuid(42), true);
        rig.sink().on_actor_open(&channel_open(5, 77, 0));
        all(&mut rig, "channel reused by another actor");

        // Rewriting a known GUID's path or outer invalidates everything.
        rig.sink()
            .register_path(9, "/Game/Effects/Other", NetworkGuid(0));
        assert_eq!(
            all(&mut rig, "mutated outer path"),
            [false; 6],
            "a mutation must discard the whole memo"
        );
        rig.sink()
            .register_path(8, "Default__Smoke_C", NetworkGuid(0));
        assert_eq!(all(&mut rig, "mutated outer link"), [false; 6]);

        // A schema change discards it too, and a group declared late is found.
        assert_eq!(all(&mut rig, "settled"), [true; 6]);
        rig.cache
            .add_export_group(vrf_schema::NetFieldExportGroup::new(
                "/Game/Effects/Other.Smoke_C".to_owned(),
                2,
                4,
            ));
        assert_eq!(all(&mut rig, "schema update"), [false; 6]);
        rig.cache
            .set_net_guid_path(90, "SomeStaticProp", None)
            .unwrap();
        all(&mut rig, "actor guid path inserted");
    }

    #[test]
    fn long_utf8_combined_candidates_match_aliases_and_preserve_fallback() {
        let name = format!("{}\u{e9}", "x".repeat(240));
        let class_leaf = format!("Smoke_C{}", "\u{e9}".repeat(8));
        let package = format!("/Game/Characters/{name}");
        let archetype = format!("Default__{class_leaf}");
        let combined = format!("{package}.{class_leaf}");
        let core = format!("/Game/Characters/_Core/{name}.{class_leaf}");
        assert!(combined.len() > 256 && core.len() > 256);
        let run = |group: Option<&str>| -> (String, &'static str) {
            let mut rig = Rig::default();
            if let Some(group) = group {
                rig.cache
                    .add_export_group(NetFieldExportGroup::new(group.to_owned(), 1, 4))
                    .unwrap();
            }
            rig.cache
                .set_net_guid_path(8, &archetype, Some(NetworkGuid(9)))
                .unwrap();
            rig.cache.set_net_guid_path(9, &package, None).unwrap();
            let mut sink = rig.sink();
            sink.on_actor_open(&channel_open(5, 42, 8));
            assert_eq!(
                sink.records.actors[0].class_path.as_deref(),
                Some(combined.as_str())
            );
            sink.on_content_block(5, NetworkGuid(42), &actor_block(true));
            (
                sink.current_group_path.to_string(),
                sink.current_group_resolution_source,
            )
        };
        assert_eq!(run(Some(&core)), (core, "actor_archetype_combined"));
        assert_eq!(
            run(None),
            (combined, "actor_archetype_combined_unresolved_fallback")
        );
    }
}
