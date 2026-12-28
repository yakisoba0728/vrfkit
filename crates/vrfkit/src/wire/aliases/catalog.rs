//! Measured instance names, slots and supporting declaration groups.

use super::Scope;
use crate::PacketSchema;

const INTERNAL: &str =
    "/Game/Characters/States/InternalBool_StateComponent.InternalBool_StateComponent_C";
const HUD: &str = "/Script/ShooterGame.BlueprintResourceVisualizationComponent";
const MODE: &str = "/Script/ShooterGame.ModeComponent";
const USABLE: &str = "/Script/ShooterGame.UsableComponent";
const RANGE: &str = "/Game/Characters/States/StateComponent_RangeLimited_MultiMapTargeting.StateComponent_RangeLimited_MultiMapTargeting_C";
const CHOOSE: &str = "/Game/Characters/States/ChooseMapLocationOnNavMesh_StateComponent.ChooseMapLocationOnNavMesh_StateComponent_C";
const NATIVE: &str = "/Script/ShooterGame.MapTargetingStateComponent";
const ARMOR: &str = "/Game/Gear/BasicArmorAttachedDamageSection.BasicArmorAttachedDamageSection_C";
const SUB: &str =
    "/Game/Characters/Components/Comp_Ability_Subequippable.Comp_Ability_Subequippable_C";
pub(super) const SECTION: &str = "/Script/ShooterGame.AttachedDamageSectionComponent";
pub(super) const GUN: &str = "/Script/ShooterGame.AbilitySubequippableComponent";
pub(super) const LEGACY_GUN: &str = "Comp_Equippable_Subequippable";

type Paths = &'static [&'static str];
type Field = (&'static str, u32);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    Alive,
    Burst,
    Secondary,
    Rift,
    Useable,
    Trap,
    Consume,
    Force,
    Steroid,
    Ammo,
    Maximum,
    Icon,
    Cursor,
    LegacyGun,
    Gun,
    Life,
    Owner,
}

use Kind::*;

impl Kind {
    pub fn identify(path: &str, slot: u32) -> Option<Self> {
        Some(match (path, slot) {
            ("DamageHandlerComponent", 2) => Alive,
            ("BurstMode", 3) => Burst,
            ("SecondaryMode", 3) => Secondary,
            ("Usable_FakeRift", 1) => Rift,
            ("UseableComponent", 1) => Useable,
            ("TrapComp", 2) => Trap,
            ("InternalBool_NeedsToConsumePoints", 2) => Consume,
            ("InternalBool_ShouldForceFullEquip", 2) => Force,
            ("InternalBool_SteroidActive", 2) => Steroid,
            ("LaserChargeHUDComponent", 2) => Ammo,
            ("LaserChargeHUDComponent", 3) => Maximum,
            ("LaserChargeHUDComponent", 6) => Icon,
            ("MapTargetingState", 2) => Cursor,
            (LEGACY_GUN, 2) => LegacyGun,
            (GUN, 2) => Gun,
            (SECTION, 3) => Life,
            (SECTION, 5) => Owner,
            _ => return None,
        })
    }

    pub fn component(self, path: &str) -> &str {
        match self {
            Gun => "AbilitySubequippable",
            Life | Owner => "AttachedDamageSection",
            _ => path,
        }
    }

    fn signature(self) -> (Paths, Field) {
        match self {
            Alive => (
                &["/Script/ShooterGame.DamageableComponent"],
                ("bAlive", 622178691),
            ),
            Burst | Secondary => (&[MODE], ("NumModes", 2831944953)),
            Rift | Useable => (&[USABLE], ("bIsActive", 2967469237)),
            Trap => (
                &["/Script/ShooterGame.TrapComponent"],
                ("AuthCurrentState", 419838340),
            ),
            Consume | Force | Steroid => (&[INTERNAL], ("InternalBool", 3345644790)),
            Ammo => (&[HUD], ("Ammo", 3606817426)),
            Maximum => (&[HUD], ("MaxAmmo", 1608411625)),
            Icon => (&[HUD], ("Icon", 1854721878)),
            Cursor => (&[RANGE], ("CursorWorldLocation", 3280594315)),
            LegacyGun => (&[SUB], ("Subequippable", 3069725431)),
            Gun => (&[GUN], ("Subequippable", 3069725431)),
            Life => (&[ARMOR], ("Life", 962760191)),
            Owner => (&[ARMOR], ("LastKnownDamageOwner", 205313645)),
        }
    }

    pub fn declarations(self, schema: PacketSchema<'_>, slot: u32) -> Option<(Paths, Field)> {
        let (paths, field) = self.signature();
        if schema.field(paths[0], slot) != Some(field) {
            return None;
        }
        if self == Cursor {
            // Both measured combinations include Range. No native slot was present.
            if schema.field(NATIVE, slot).is_some() {
                return None;
            }
            if let Some(second) = schema.field(CHOOSE, slot) {
                return (second == field).then_some((&[RANGE, CHOOSE], field));
            }
        }
        Some((paths, field))
    }

    #[rustfmt::skip]
    pub fn measured(self, version: &str, scope: Scope) -> bool {
        let main = scope == Scope::Main;
        let common = matches!(version,
            "11.06" | "11.07" | "11.08" | "11.09" | "11.10" | "11.11" |
            "12.00" | "12.01" | "12.02" | "12.03" | "12.04" | "12.05" | "12.06" | "12.07" | "12.08" | "12.09" |
            "13.01" | "13.02" | "13.04" | "13.05" | "13.06" | "13.08" | "13.09" | "13.10" | "13.11" | "china-13.11");
        match self {
            Alive if main => matches!(version, "12.03" | "12.06" | "13.01" | "13.02" | "13.05" | "13.10" | "13.11"),
            Alive => common,
            Burst => common && (main || !matches!(version, "12.01" | "12.07" | "12.08" | "13.08" | "13.09")),
            Secondary => common && version != "13.08" && (main || !matches!(version, "11.07" | "12.08")),
            Rift => main && matches!(version,
                "11.10" | "12.04" | "12.05" | "12.07" | "12.09" | "13.01" | "13.02" | "13.04" | "13.05" | "13.10" | "13.11"),
            Useable => matches!(version,
                "11.06" | "11.07" | "11.11" | "12.06" | "12.08" | "12.10" | "12.11" |
                "13.01" | "13.02" | "13.04" | "13.05" | "13.06" | "13.10" | "13.11"),
            Trap => main && matches!(version,
                "11.07" | "11.09" | "11.11" | "12.01" | "12.03" | "12.04" | "12.08" |
                "13.01" | "13.02" | "13.04" | "13.05" | "13.10" | "13.11" | "china-13.11"),
            Consume => matches!(version,
                "11.09" | "12.00" | "12.09" | "13.01" | "13.02" | "13.04" | "13.05" | "13.10" | "13.11" | "china-13.11"),
            Force => common && version != "11.08" && (main || version != "13.09"),
            Steroid => common && version != "china-13.11" && (main || !matches!(version, "13.08" | "13.09")),
            Ammo | Maximum | Icon => matches!(version,
                "13.01" | "13.02" | "13.04" | "13.05" | "13.06" | "13.10" | "13.11" | "china-13.11"),
            Cursor => matches!(version, "12.07" | "13.01" | "13.02" | "13.04" | "13.05" |
                "13.06" | "13.08" | "13.09" | "13.10" | "13.11" | "china-13.11")
                || main && matches!(version, "12.06" | "12.08" | "12.09"),
            LegacyGun => matches!(version, "12.09" | "12.11" | "13.01" | "13.02" | "13.04"),
            Gun => matches!(version, "13.05" | "13.06" | "13.08" | "13.10" | "13.11" | "china-13.11"),
            Life | Owner => common && (self == Owner || !main) && !matches!(version, "11.06" | "12.06" | "12.07"),
        }
    }
}
