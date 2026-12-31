#![forbid(unsafe_code)]

//! Resolve block identities once per stable schema. An insertion can change a
//! previous GUID miss. A mutation or a group change can change any result.
//! The two cache populations and their hit flag are visible in saved blocks.

use super::names::Names;
use std::hash::{Hash, Hasher};
use std::sync::Arc;
use vrf_net::{ContentBlockContext, ContentBlockHeader};
use vrf_records::{
    CLASS_NET_CACHE_SUFFIX, FxHashMap, NetGuid, Registry, combined_candidate,
    find_class_net_cache_key, find_replay_path_key, has_path_separator,
};

type PathPair = (Option<Arc<str>>, Option<Arc<str>>);

#[derive(Clone, Debug)]
pub(super) struct Binding {
    pub path: Arc<str>,
    pub index: Option<usize>,
    pub source: &'static str,
    pub functions: u32,
    pub width_source: &'static str,
}

impl Binding {
    pub fn update(&mut self, next: &Self) {
        // Adjacent blocks often have the same interned owner. Their width,
        // resolution source and group index can still have changed.
        if !Arc::ptr_eq(&self.path, &next.path) {
            self.path = next.path.clone();
        }
        self.index = next.index;
        self.source = next.source;
        self.functions = next.functions;
        self.width_source = next.width_source;
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Key {
    channel: u32,
    actor: u32,
    class: u32,
    object: u32,
    // Only valid (nonzero) archetypes enter the channel map.
    archetype: u32,
    actor_block: bool,
    properties: bool,
}

impl Hash for Key {
    fn hash<H: Hasher>(&self, state: &mut H) {
        // Mix two identifiers at a time, retaining every bit of the key.
        state.write_u64(u64::from(self.channel) << 32 | u64::from(self.actor));
        state.write_u64(u64::from(self.class) << 32 | u64::from(self.object));
        state.write_u64(
            u64::from(self.archetype) << 2
                | u64::from(self.actor_block) << 1
                | u64::from(self.properties),
        );
    }
}

#[derive(Default)]
struct Population {
    items: FxHashMap<Key, Binding>,
    bytes: usize,
}

impl Population {
    fn reset(&mut self) {
        self.items.clear();
        self.bytes = 0;
    }

    fn insert(&mut self, key: Key, binding: Binding) {
        const MAX: usize = 8 << 20;
        if binding.path.len() > MAX {
            return;
        }
        if self.items.len() >= 16_384 || self.bytes + binding.path.len() > MAX {
            self.reset();
        }
        self.bytes += binding.path.len();
        self.items.insert(key, binding);
    }
}

#[derive(Default)]
pub(super) struct Resolver {
    /// Dormant channels retain the old archetype only for the same actor.
    classes: FxHashMap<u32, (u32, u32)>,
    stamps: (u64, u64, u64),
    resolved: Population,
    pending: Population,
    scratch: String,
}

impl Resolver {
    pub fn open(&mut self, channel: u32, actor: u32, archetype: NetGuid) {
        if archetype.is_valid() {
            self.classes.insert(channel, (actor, archetype.0));
        }
    }

    pub fn retire(&mut self, channel: u32) {
        self.classes.remove(&channel);
    }

    pub fn archetype(&self, channel: u32, actor: u32) -> Option<u32> {
        let &(owner, class) = self.classes.get(&channel)?;
        (owner == actor).then_some(class)
    }

    pub fn actor_paths(registry: &Registry, names: &mut Names, guid: Option<u32>) -> PathPair {
        let Some(id) = guid.filter(|&id| NetGuid(id).is_valid()) else {
            return (None, None);
        };
        let path = registry.get_path_arc_by_guid(id);
        let package = registry.get_outer_path_arc(id);
        let class = match combined_candidate(package.as_deref(), path.as_deref()) {
            Some(parts) if !parts[1].is_empty() => Some(names.join(&parts)),
            _ => package,
        };
        (class, path)
    }

    #[inline]
    pub fn key(&self, ctx: &ContentBlockContext, h: &ContentBlockHeader) -> Key {
        Key {
            channel: ctx.channel_index,
            actor: ctx.actor_net_guid.0,
            class: h.class_net_guid.0,
            object: h.object_net_guid.0,
            archetype: if !h.is_actor {
                0
            } else if ctx.archetype_net_guid.is_valid() {
                ctx.archetype_net_guid.0
            } else {
                // Reopening a dormant actor can omit its old archetype.
                self.archetype(ctx.channel_index, ctx.actor_net_guid.0)
                    .unwrap_or_default()
            },
            actor_block: h.is_actor,
            properties: h.has_rep_layout,
        }
    }

    pub fn resolve<T>(
        &mut self,
        registry: &Registry,
        names: &mut Names,
        key: Key,
        select: impl FnOnce(&Binding) -> T,
    ) -> (T, bool) {
        let stamps = (
            registry.schema_generation(),
            registry.guid_mutate_generation(),
            registry.guid_insert_generation(),
        );
        if self.stamps != stamps {
            if self.stamps.0 != stamps.0 || self.stamps.1 != stamps.1 {
                self.resolved.reset();
            }
            self.pending.reset();
            self.stamps = stamps;
        }
        if let Some(found) = self
            .resolved
            .items
            .get(&key)
            .or_else(|| self.pending.items.get(&key))
        {
            return (select(found), true);
        }
        let mut search = Search {
            registry,
            missed: false,
            properties: key.properties,
        };
        let binding = search.lookup(key, names, &mut self.scratch);
        let result = select(&binding);
        if search.missed {
            self.pending.insert(key, binding);
        } else {
            self.resolved.insert(key, binding);
        }
        (result, false)
    }
}

type Candidate<'a> = (&'a str, &'static str);

struct Search<'a> {
    registry: &'a Registry,
    missed: bool,
    properties: bool,
}

impl<'a> Search<'a> {
    fn path(&mut self, guid: u32) -> Option<&'a str> {
        let name = self.registry.get_path_by_guid(guid);
        self.missed |= name.is_none();
        name.filter(|s| !s.is_empty())
    }

    fn outer(&mut self, guid: u32) -> Option<&'a str> {
        let package = self.registry.get_outer_path(guid);
        if package.is_none() {
            self.missed |= self.registry.get_path_by_guid(guid).is_none()
                || self.registry.get_outer_guid(guid).is_some();
        }
        package.filter(|s| !s.is_empty())
    }

    fn accepts(&self, path: &str) -> bool {
        path.ends_with(CLASS_NET_CACHE_SUFFIX) != self.properties
    }

    fn declared(&self, path: &str) -> Option<&'a str> {
        let probe = |key: &str| {
            let group = self.registry.get_group_by_path(key)?;
            self.accepts(&group.path).then_some(group.path.as_str())
        };
        if self.properties {
            find_replay_path_key(path, probe)
        } else {
            find_class_net_cache_key(path, probe)
        }
    }

    fn named(&self, name: &'a str, labels: [&'static str; 4]) -> Candidate<'a> {
        if let Some(hit) = self.declared(name) {
            return (hit, labels[0]);
        }
        if let Some(group) = self.registry.unique_leaf_match(name) {
            if self.accepts(&group.path) {
                return (&group.path, labels[1]);
            }
        }
        let remap = component(leaf(name), self.properties);
        match remap.and_then(|s| self.declared(s)) {
            Some(path) => (path, labels[2]),
            None => (name, labels[3]),
        }
    }

    fn object(&mut self, key: Key) -> Option<Candidate<'a>> {
        if key.class != 0 {
            if let Some(class) = self.path(key.class) {
                return Some(self.named(
                    class,
                    [
                        "subobject_class_guid_path",
                        "subobject_class_guid_unique_leaf",
                        "subobject_class_guid_known_remap",
                        "subobject_class_guid_unresolved_fallback",
                    ],
                ));
            }
        }
        if key.object == 0 {
            return None;
        }
        let name = self.path(key.object)?;
        if let Some(found) = self.outer(key.object).and_then(|s| self.declared(s)) {
            return Some((found, "subobject_object_outer_path"));
        }
        Some(self.named(
            name,
            [
                "subobject_object_guid_path",
                "subobject_object_guid_unique_leaf",
                "subobject_object_guid_known_remap",
                "subobject_object_guid_unresolved_fallback",
            ],
        ))
    }

    fn actor<'s>(&mut self, key: Key, scratch: &'s mut String) -> Option<Candidate<'s>>
    where
        'a: 's,
    {
        let (outer, class) = match key.archetype {
            0 => (None, None),
            id => (self.outer(id), self.path(id)),
        };
        let combined = combined_candidate(outer, class).map(|parts| {
            scratch.clear();
            scratch.extend(parts);
            scratch.as_str()
        });
        if let Some(path) = combined.and_then(|s| self.declared(s)) {
            return Some((path, "actor_archetype_combined"));
        }
        if let Some(path) = outer.and_then(|s| self.declared(s)) {
            return Some((path, "actor_archetype_outer"));
        }
        let regular = class.filter(|s| !leaf(s).starts_with("Default__"));
        if let Some(path) = regular.and_then(|s| self.declared(s)) {
            return Some((path, "actor_archetype_path"));
        }
        if let Some(path) = self.path(key.actor) {
            return Some(self.named(
                path,
                [
                    "actor_guid_path",
                    "actor_guid_unique_leaf",
                    "actor_guid_known_remap",
                    "actor_guid_unresolved_fallback",
                ],
            ));
        }
        combined
            .map(|s| (s, "actor_archetype_combined_unresolved_fallback"))
            .or_else(|| outer.map(|s| (s, "actor_archetype_outer_unresolved_fallback")))
    }

    fn lookup(&mut self, key: Key, names: &mut Names, scratch: &mut String) -> Binding {
        let candidate = if key.actor_block {
            self.actor(key, scratch)
        } else {
            self.object(key)
        };
        let allowed = candidate.filter(|(path, _)| {
            !self.properties
                || !path.ends_with(CLASS_NET_CACHE_SUFFIX)
                || self.registry.get_group_by_path(path).is_none()
        });
        let (mut path, mut source) = match allowed {
            Some((s, source)) => (names.get(s), source),
            None => {
                let (id, why) = if key.actor_block {
                    (key.actor, "actor_unknown")
                } else {
                    (
                        if key.class == 0 {
                            key.object
                        } else {
                            key.class
                        },
                        "subobject_unknown",
                    )
                };
                (names.format(format_args!("<unknown:{id}>")), why)
            }
        };
        let mut index = self.registry.group_index_by_path(&path);
        let (functions, width_source) = if self.properties {
            (0, "rep_layout_not_applicable")
        } else if let Some(group) = index
            .map(|i| &self.registry.groups()[i])
            .filter(|g| g.path.ends_with(CLASS_NET_CACHE_SUFFIX))
        {
            (group.len(), "current_resolved_group")
        } else {
            let bare = !path.starts_with('<')
                && path.as_ref() != "AttachedDamageSection"
                && !has_path_separator(&path);
            match bare
                .then(|| self.registry.resolve_cnc_for_instance_name(&path))
                .flatten()
            {
                Some(group) => {
                    path = names.get(&group.path);
                    index = self.registry.group_index_by_path(&path);
                    source = "class_net_cache_instance_name";
                    (group.len(), source)
                }
                None => (0, "unresolved_class_net_cache"),
            }
        };
        if path.starts_with("<unknown:") {
            index = None;
        }
        if scratch.capacity() > 4096 {
            *scratch = String::new();
        }
        Binding {
            path,
            index,
            source,
            functions,
            width_source,
        }
    }
}

fn leaf(s: &str) -> &str {
    s.rsplit(['/', '.', ':']).next().unwrap_or(s)
}

// Bare subobject instances can belong to different property and RPC owners.
// Do not route an ability RPC through the incomplete native function table.
fn component(name: &str, properties: bool) -> Option<&'static str> {
    const ARMOR: &str =
        "/Game/Gear/BasicArmorAttachedDamageSection.BasicArmorAttachedDamageSection_C";
    macro_rules! native {
        ($class:literal) => {
            concat!("/Script/ShooterGame.", $class)
        };
    }
    if !properties {
        return Some(match name {
            "ReplayEffect" => native!("ReplayEffectComponent"),
            "EffectManager" => native!("EffectManagerComponent"),
            "LocationalEffectManager" => native!("LocationalEffectManagerComponent"),
            "DamageHandlerComponent" => native!("DamageableComponent"),
            "AttachedDamageSection" => ARMOR,
            _ => return None,
        });
    }
    Some(match name {
        "InventoryComponent" => native!("AresInventory"),
        "AbilitiesAndBuffsComponent" => native!("AresAbilitySystemComponent"),
        "ZoomStateMachine"
        | "SelectBounceStateMachine"
        | "StateMachine_Priming"
        | "TargetingToggle_StateMachine"
        | "SuppressionRoundsStateMachine"
        | "BoostStateMachine"
        | "Gun_StateMachine"
        | "RewindStateMachine"
        | "UseAbilityStateMachine"
        | "Resume_StateMachine"
        | "Sprint_StateMachine"
        | "Slide_StateMachine"
        | "ProjectileStateMachine"
        | "EquipStateMachine"
        | "PrimaryTriggerActionStateMachine"
        | "EquippableStateMachine_Activate"
        | "LaserStateMachine"
        | "SelfResStateMachine"
        | "Ability State Machine (EquippableStateMachine)"
        | "TimerStateMachine"
        | "FizzleTimerStateMachine"
        | "CloakStateMachine"
        | "SpontaneousEquip_StateMachine"
        | "EquippableStateMachine_Dart"
        | "EquippableStateMachine_Attack"
        | "EquippableStateMachine_PickUpOnCooldown"
        | "SwapCameras_StateMachine"
        | "DashStateMachine"
        | "SlowRoundStateMachine"
        | "ReclaimStateMachine"
        | "EquippableStateMachine_FireLaser" => native!("EquippableStateMachineComponent"),
        "MagazineAmmo" | "ReserveAmmo" => native!("AmmoComponent"),
        "EquipmentChargeComp" => native!("EquipmentChargeComponent"),
        "CalloutRegionTracker" => native!("CalloutRegionTrackingComponent"),
        "VisionComponent" => native!("ShooterCharacterVisionComponent"),
        "HealthDamageSection" | "ShieldDamageSection" | "OverhealDamageSection" => {
            native!("ChildDamageSectionComponent")
        }
        "PreventDeathDamageSection" => native!("AttachedDamageSectionComponent"),
        "UsableComponent_EquippableGroundPickup" => {
            native!("UsableComponent_EquippableGroundPickups")
        }
        "Usable_PickUp" => native!("UsableComponent"),
        "StealthComp" => native!("SimpleVisualTimelineStealthComp"),
        "StealthV1AddedForAISight" => native!("StealthComponent"),
        "Collision Static Mesh" => "/Script/Engine.StaticMeshComponent",
        "PMAimToolingPointsTarget" => "/Script/InputTooling.AimToolingPointsTargetComponent",
        "PMAimToolingTarget" => "/Script/InputTooling.AimToolingSkeletalTargetComponent",
        "Comp_Ability_CooldownComponent1" => {
            "/Game/Characters/Components/Comp_Ability_CooldownComponent.Comp_Ability_CooldownComponent_C"
        }
        "DamageSection_Vampire_Q_BloodArmor" => concat!(
            "/Game/Characters/Vampire/S0/Ability_Q/",
            "DamageSection_Vampire_Q_Heal_BloodArmor.DamageSection_Vampire_Q_Heal_BloodArmor_C"
        ),
        "ChooseTeleportSpot_StateComponent" => {
            "/Game/Characters/States/ChooseMapLocationOnNavMesh_StateComponent.ChooseMapLocationOnNavMesh_StateComponent_C"
        }
        "AttachedDamageSection" => ARMOR,
        "AresAttributeSet_1" | "AresAttributeSet_2" => native!("AresAttributeSet"),
        _ => return None,
    })
}
