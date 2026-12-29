//! Component instance aliases verified against an independent live declaration.
//! Bind by instance and handle before checking the branch or live registration.

use crate::{BuildMask, Catalog, DeclarationKey, DeclarationKind};

const HUD: &str = "/Script/ShooterGame.BlueprintResourceVisualizationComponent";
const INTERNAL: &str =
    "/Game/Characters/States/InternalBool_StateComponent.InternalBool_StateComponent_C";
const ARMOR: &str = "/Game/Gear/BasicArmorAttachedDamageSection.BasicArmorAttachedDamageSection_C";
const RANGE: &str = "/Game/Characters/States/StateComponent_RangeLimited_MultiMapTargeting.StateComponent_RangeLimited_MultiMapTargeting_C";
const CHOOSE: &str = "/Game/Characters/States/ChooseMapLocationOnNavMesh_StateComponent.ChooseMapLocationOnNavMesh_StateComponent_C";
const NATIVE: &str = "/Script/ShooterGame.MapTargetingStateComponent";
const GUN: &str = "/Script/ShooterGame.AbilitySubequippableComponent";
const SECTION: &str = "/Script/ShooterGame.AttachedDamageSectionComponent";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Alias {
    pub instance: &'static str,
    pub component: &'static str,
    pub declaration: DeclarationKey<'static>,
    pub coverage: BuildMask,
    primary: &'static str,
}

impl Alias {
    /// True if the source row itself must carry the field's name and checksum.
    pub fn declared(self) -> bool {
        self.instance == GUN
    }

    /// Whether the actor and component use static (odd) network IDs.
    pub fn placed(self) -> bool {
        self.instance == "UseableComponent"
    }

    /// Return the supporting declaration paths after checking live slots.
    /// Missing and contradictory evidence both fail closed.
    pub fn support<'a>(
        &'static self,
        mut field: impl FnMut(&str, u32) -> Option<(&'a str, u32)>,
    ) -> Option<&'static [&'static str]> {
        let d = self.declaration;
        let sig = (d.name(), d.crc());
        if field(d.group(), d.handle())? != sig {
            return None;
        }
        if d.group() == RANGE {
            if field(NATIVE, d.handle()).is_some() {
                return None;
            }
            if let Some(extra) = field(CHOOSE, d.handle()) {
                return (extra == sig).then_some(&[RANGE, CHOOSE]);
            }
        }
        Some(std::slice::from_ref(&self.primary))
    }
}

const fn alias(
    instance: &'static str,
    component: &'static str,
    handle: u32,
    group: &'static str,
    name: &'static str,
    crc: u32,
    coverage: &str,
) -> Alias {
    Alias {
        instance,
        component,
        primary: group,
        declaration: DeclarationKey::new(group, name, handle, crc, DeclarationKind::Property)
            .unwrap(),
        coverage: BuildMask::parse(coverage).unwrap(),
    }
}

#[rustfmt::skip]
pub static ALIASES: &[Alias] = &[
    alias(GUN, "AbilitySubequippable", 2, GUN, "Subequippable", 3069725431, "----------------------BBB-BBB"),
    alias(SECTION, "AttachedDamageSection", 3, ARMOR, "Life", 962760191, "-CCCCCCCCCCC--CC---CCCCCCCCCC"),
    alias(SECTION, "AttachedDamageSection", 5, ARMOR, "LastKnownDamageOwner", 205313645, "-BBBBBBBBBBB--BB---BBBBBBBBBB"),
    alias("BurstMode", "BurstMode", 3, "/Script/ShooterGame.ModeComponent", "NumModes", 2831944953, "BBBBBBBMBBBBBMMB---BBBBBMMBBB"),
    alias("Comp_Equippable_Subequippable", "Comp_Equippable_Subequippable", 2,
        "/Game/Characters/Components/Comp_Ability_Subequippable.Comp_Ability_Subequippable_C", "Subequippable", 3069725431, "---------------B-B-BBB-------"),
    alias("DamageHandlerComponent", "DamageHandlerComponent", 2, "/Script/ShooterGame.DamageableComponent", "bAlive", 622178691, "CCCCCCCCCBCCBCCC---BBCBCCCBBC"),
    alias("InternalBool_NeedsToConsumePoints", "InternalBool_NeedsToConsumePoints", 2, INTERNAL, "InternalBool", 3345644790, "---B--B--------B---BBBB---BBB"),
    alias("InternalBool_ShouldForceFullEquip", "InternalBool_ShouldForceFullEquip", 2, INTERNAL, "InternalBool", 3345644790, "BB-BBBBBBBBBBBBB---BBBBBBMBBB"),
    alias("InternalBool_SteroidActive", "InternalBool_SteroidActive", 2, INTERNAL, "InternalBool", 3345644790, "BBBBBBBBBBBBBBBB---BBBBBMMBB-"),
    alias("LaserChargeHUDComponent", "LaserChargeHUDComponent", 2, HUD, "Ammo", 3606817426, "-------------------BBBBB--BBB"),
    alias("LaserChargeHUDComponent", "LaserChargeHUDComponent", 3, HUD, "MaxAmmo", 1608411625, "-------------------BBBBB--BBB"),
    alias("LaserChargeHUDComponent", "LaserChargeHUDComponent", 6, HUD, "Icon", 1854721878, "-------------------BBBBB--BBB"),
    alias("MapTargetingState", "MapTargetingState", 2, RANGE, "CursorWorldLocation", 3280594315, "------------MBMM---BBBBBBBBBB"),
    alias("SecondaryMode", "SecondaryMode", 3, "/Script/ShooterGame.ModeComponent", "NumModes", 2831944953, "BMBBBBBBBBBBBBMB---BBBBB-BBBB"),
    alias("TrapComp", "TrapComp", 2, "/Script/ShooterGame.TrapComponent", "AuthCurrentState", 419838340, "-M-M-M-M-MM---M----MMMM---MMM"),
    alias("Usable_FakeRift", "Usable_FakeRift", 1, "/Script/ShooterGame.UsableComponent", "bIsActive", 2967469237, "----M-----MM-M-M---MMMM---MM-"),
    alias("UseableComponent", "UseableComponent", 1, "/Script/ShooterGame.UsableComponent", "bIsActive", 2967469237, "BB---B------B-B-BB-BBBBB--BB-"),
];

pub fn lookup(instance: &str, handle: u32) -> Option<&'static Alias> {
    let i = ALIASES
        .binary_search_by_key(&(instance, handle), |a| {
            (a.instance, a.declaration.handle())
        })
        .ok()?;
    Some(&ALIASES[i])
}

impl Catalog {
    pub fn alias(self, instance: &str, handle: u32) -> Option<&'static Alias> {
        lookup(instance, handle).filter(|a| self.admits(a.coverage))
    }
}
