//! ActiveGameplayEffects has six physical sources, two of them also seen
//! in checkpoints. Check the component, branch and live declarations before
//! exposing an item. A preserved parent and its child count just once.

use super::{
    Error, FieldRecord, NetGuidCache, Signature, SnapshotScope, Value, declares, owned_component,
    require,
};
use vrf_bitio::BitReader;
use vrf_decode::gameplay_effects::{self as effects, Window};
use vrf_export::UNRESOLVED_CLASS_NET_CACHE_PAYLOAD_FIELD_NAME as UNRESOLVED;

pub(crate) const ABILITIES_AND_BUFFS_COMPONENT: &str = "AbilitiesAndBuffsComponent";
pub(crate) const CHAINED_CNC_H1_FIELD_NAME: &str = "__vrfkit_chained_cnc_h1__";
pub(crate) const UNPARSED_REP_LAYOUT_TAIL_FIELD_NAME: &str = "__vrfkit_unparsed_rep_layout_tail__";
pub(in crate::wire) const ACTIVE_GAMEPLAY_EFFECTS: &str = "ActiveGameplayEffects";
const COMPONENT: &str = "/Script/ShooterGame.AresAbilitySystemComponent";
pub(in crate::wire) const CNC: &str =
    "/Script/ShooterGame.AresAbilitySystemComponent_ClassNetCache";
const TRAP: &str = "AbilitySystemComp";
const TRAP_CLASS: &str =
    "/Game/Characters/Nox/S0/Ability_Q/GameObject_Nox_WallTrap.GameObject_Nox_WallTrap_C";

/// Origin of one complete ActiveGameplayEffects update. A replication ID
/// can move between these sources on the same component.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum GameplayEffectSource {
    /// Handle 1 inside a preserved AbilitiesAndBuffsComponent payload.
    AbilitiesAndBuffs,
    /// Handle 1 extracted after a property list.
    Chained,
    /// A complete AresAbilitySystem tail, including the handle prefix.
    RepLayoutTail,
    /// The named ActiveGameplayEffects parent on the class cache.
    Named,
    /// Preserved ClassNetCache block on the Nox wall trap.
    WallTrap,
    /// Property tail on the same wall trap class.
    WallTrapTail,
}

use GameplayEffectSource::*;

impl GameplayEffectSource {
    pub(crate) fn identify(row: &FieldRecord) -> Option<Self> {
        Some(
            match (row.group_path.as_ref(), row.field_name.as_deref()?) {
                (ABILITIES_AND_BUFFS_COMPONENT, "_cnc_h1") => AbilitiesAndBuffs,
                (COMPONENT, CHAINED_CNC_H1_FIELD_NAME) => Chained,
                (COMPONENT, UNPARSED_REP_LAYOUT_TAIL_FIELD_NAME) => RepLayoutTail,
                (CNC, ACTIVE_GAMEPLAY_EFFECTS) => Named,
                (TRAP, UNRESOLVED) => WallTrap,
                (TRAP, UNPARSED_REP_LAYOUT_TAIL_FIELD_NAME) => WallTrapTail,
                _ => return None,
            },
        )
    }

    pub(crate) fn is_trap(self) -> bool {
        matches!(self, WallTrap | WallTrapTail)
    }

    fn identity(self) -> (u32, &'static str) {
        match self {
            AbilitiesAndBuffs | Chained => (1, ABILITIES_AND_BUFFS_COMPONENT),
            RepLayoutTail => (0, "AresAbilitySystem"),
            Named => (1, "AresAbilitySystem"),
            WallTrap => (u32::MAX, TRAP),
            WallTrapTail => (0, TRAP),
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub(in crate::wire) struct Layout {
    bare: bool,
    common: bool,
    checkpoint_tail: bool,
    trap: bool,
    trap_tail: bool,
}

impl Layout {
    pub(in crate::wire) fn new(version: &str) -> Self {
        let common = super::character_build(version);
        Self {
            bare: common || version == "13.00",
            common,
            checkpoint_tail: matches!(
                version,
                "12.05" | "13.01" | "13.02" | "13.04" | "13.05" | "13.10" | "13.11" | "china-13.11"
            ),
            trap: matches!(
                version,
                "11.07"
                    | "11.09"
                    | "12.01"
                    | "12.04"
                    | "12.08"
                    | "13.01"
                    | "13.02"
                    | "13.04"
                    | "13.05"
                    | "13.10"
                    | "13.11"
            ),
            trap_tail: version == "13.05",
        }
    }

    fn admits(self, scope: SnapshotScope, source: GameplayEffectSource) -> bool {
        use SnapshotScope::*;
        match (scope, source) {
            (_, Chained) => true,
            (Checkpoint, RepLayoutTail) => self.checkpoint_tail,
            (Checkpoint, _) => false,
            (Main, AbilitiesAndBuffs) => self.bare,
            (Main, RepLayoutTail | Named) => self.common,
            (Main, WallTrap) => self.trap,
            (Main, WallTrapTail) => self.trap_tail,
        }
    }

    pub(in crate::wire) fn decode(
        self,
        cache: &NetGuidCache,
        scope: SnapshotScope,
        row: &FieldRecord,
        source: GameplayEffectSource,
        envelope: Option<BitReader<'_>>,
        trap_class: Option<&str>,
    ) -> Result<Value, Error> {
        if !self.admits(scope, source) {
            return Err(Error::Unmeasured);
        }
        let (handle, name) = source.identity();
        // The retained original is available independently of the opt-in
        // child observation. It carries its own complete ClassNetCache header.
        let original = source == AbilitiesAndBuffs
            && row.group_path.as_ref() == ABILITIES_AND_BUFFS_COMPONENT
            && row.field_name.as_deref() == Some(UNRESOLVED)
            && row.handle == u32::MAX
            && envelope.is_none();
        require(
            (original
                || GameplayEffectSource::identify(row) == Some(source) && row.handle == handle)
                && row.compatible_checksum.is_none()
                && row.value.is_none()
                && (!source.is_trap() || trap_class == Some(TRAP_CLASS))
                && owned_component(cache, row, |n| n == name)
                && cache.get_group_by_path(CNC).is_some_and(|g| {
                    g.len() == 37 && declares(g, 1, &[(ACTIVE_GAMEPLAY_EFFECTS, 1_607_966_964)])
                }),
        )?;
        let group = cache
            .get_group_by_path(COMPONENT)
            .filter(|g| g.len() == 63)
            .ok_or(Error::Declaration)?;
        let raw = row.raw_bits.as_deref().ok_or(effects::Error::Window)?;
        let delta = match (source, envelope) {
            // These rows contain just the body. Recheck the enclosing
            // header against all 37 slots while it is still available.
            (AbilitiesAndBuffs | Chained, Some(reader)) => {
                let body = effects::class_net_cache_body(reader)?;
                require(body.matches_remaining(raw, row.bit_count.into()))?;
                effects::decode(raw, row.bit_count, Window::Body)?
            }
            (Named, None) => effects::decode(raw, row.bit_count, Window::Body)?,
            (AbilitiesAndBuffs, None) if original => {
                effects::decode(raw, row.bit_count, Window::ClassNetCache)?
            }
            (RepLayoutTail | WallTrap | WallTrapTail, None) => {
                effects::decode(raw, row.bit_count, Window::ClassNetCache)?
            }
            _ => return Err(Error::Declaration),
        };
        if !delta.changed_items.is_empty() {
            check_members(group, &delta.changed_items)?;
            for item in &delta.changed_items {
                require(
                    cache.get_path_by_guid(item.definition_net_guid).is_some()
                        && item
                            .modified_attributes
                            .iter()
                            .all(|a| cache.get_path_by_guid(a.owner_net_guid).is_some()),
                )?;
            }
        }
        Ok(Value::GameplayEffects {
            source,
            delta: Box::new(delta),
        })
    }
}

// The declaration is sparse. A nested member is required only when an
// element of its list was present. Every change has all 15 direct members.
fn check_members(
    group: &super::NetFieldExportGroup,
    items: &[effects::ActiveGameplayEffect],
) -> Result<(), Error> {
    const DIRECT: &[(u32, Signature)] = &[
        (26, ("Def", 570_893_483)),
        (27, ("ModifiedAttributes", 3_258_848_653)),
        (33, ("Duration", 1_438_116_795)),
        (34, ("Period", 3_375_425_322)),
        (35, ("ChanceToApplyToTarget", 1_101_390_352)),
        (36, ("DynamicGrantedTags", 1_991_420_379)),
        (37, ("DynamicAssetTags", 4_037_501_619)),
        (38, ("Modifiers", 2_195_913_871)),
        (41, ("StackCount", 4_254_687_405)),
        (42, ("GrantedAbilitySpecs", 2_733_838_550)),
        (45, ("EffectContext", 176_308_257)),
        (46, ("Level", 2_278_404_425)),
        (47, ("PredictionKey", 547_449_980)),
        (48, ("GrantedAbilityHandles", 3_806_340_731)),
        (51, ("StartServerWorldTime", 3_431_521_511)),
    ];
    require(
        DIRECT
            .iter()
            .all(|&(slot, sig)| declares(group, slot, &[sig])),
    )?;
    if items.iter().any(|i| !i.modified_attributes.is_empty()) {
        require(declares(
            group,
            28,
            &[
                ("AttributeName", 790_947_287),
                ("Attribute", 840_314_780),
                ("AttributeOwner", 3_584_088_066),
                ("TotalMagnitude", 2_062_819_912),
            ],
        ))?;
    }
    if items.iter().any(|i| !i.evaluated_magnitudes.is_empty()) {
        require(declares(
            group,
            39,
            &[("EvaluatedMagnitude", 3_233_976_608)],
        ))?;
    }
    Ok(())
}
