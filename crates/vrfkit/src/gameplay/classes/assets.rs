use super::{Agent, Category, Class};

/// Class-backed display labels and equipment roles. This classification
/// is independent of inventory ownership or event attribution.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[non_exhaustive]
pub enum Asset {
    Body(Agent),
    Primary(&'static str),
    Sidearm(&'static str),
    Armor(&'static str),
    Ability(&'static Class, &'static str),
    Other(&'static str),
}

impl Asset {
    /// Require a full measured path. No label is derived from arbitrary replay text.
    #[must_use]
    #[rustfmt::skip]
    pub fn identify(path: &str) -> Option<Self> {
        use Asset::*;
        Some(match path {
            "/Game/Characters/_Core/Equippable_Unarmed.Equippable_Unarmed_C" => Other("Unarmed"),
            "/Game/Equippables/Melee/Ability_Melee_Base.Ability_Melee_Base_C" => Other("Melee"),
            "/Game/Equippables/Bomb/BombEquippable.BombEquippable_C" => Other("Spike"),
            "/Game/Equippables/Bomb/Bomb_Defuser.Bomb_Defuser_C" => Other("Defuser"),
            "/Game/Equippables/Guns/Sidearms/BasePistol/BasePistol.BasePistol_C" => Sidearm("Classic"),
            "/Game/Equippables/Guns/Sidearms/Slim/SawedOffShotgun.SawedOffShotgun_C" => Sidearm("Shorty"),
            "/Game/Equippables/Guns/Sidearms/AutoPistol/AutomaticPistol.AutomaticPistol_C" => Sidearm("Frenzy"),
            "/Game/Equippables/Guns/Sidearms/Luger/LugerPistol.LugerPistol_C" => Sidearm("Ghost"),
            "/Game/Equippables/Guns/Sidearms/Compact/CompactPistol.CompactPistol_C" => Sidearm("Compact Pistol"),
            "/Game/Equippables/Guns/Sidearms/Revolver/RevolverPistol.RevolverPistol_C" => Sidearm("Sheriff"),
            "/Game/Equippables/Guns/SubMachineGuns/Vector/Vector.Vector_C" => Primary("Stinger"),
            "/Game/Equippables/Guns/SubMachineGuns/MP5/SubMachineGun_MP5.SubMachineGun_MP5_C" => Primary("Spectre"),
            "/Game/Equippables/Guns/Shotguns/PumpShotgun/PumpShotgun.PumpShotgun_C" => Primary("Bucky"),
            "/Game/Equippables/Guns/Shotguns/AutoShotgun/AutomaticShotgun.AutomaticShotgun_C" => Primary("Judge"),
            "/Game/Equippables/Guns/Rifles/Burst/AssaultRifle_Burst.AssaultRifle_Burst_C" => Primary("Bulldog"),
            "/Game/Equippables/Guns/Rifles/BattleRifle/BattleRifle.BattleRifle_C" => Primary("Warden"),
            "/Game/Equippables/Guns/SniperRifles/Dmr/DMR.DMR_C" |
            "/Game/Equippables/Guns/SniperRifles/DMR/DMR.DMR_C" => Primary("Guardian"),
            "/Game/Equippables/Guns/Rifles/Carbine/AssaultRifle_ACR.AssaultRifle_ACR_C" => Primary("Phantom"),
            "/Game/Equippables/Guns/Rifles/AK/AssaultRifle_AK.AssaultRifle_AK_C" => Primary("Vandal"),
            "/Game/Equippables/Guns/SniperRifles/Leversniper/LeverSniperRifle.LeverSniperRifle_C" => Primary("Marshal"),
            "/Game/Equippables/Guns/SniperRifles/Boltsniper/BoltSniper.BoltSniper_C" => Primary("Operator"),
            "/Game/Equippables/Guns/SniperRifles/Doublesniper/DS_Gun.DS_Gun_C" => Primary("Outlaw"),
            "/Game/Equippables/Guns/HvyMachineGuns/LMG/LightMachineGun.LightMachineGun_C" => Primary("Ares"),
            "/Game/Equippables/Guns/HvyMachineGuns/HMG/HeavyMachineGun.HeavyMachineGun_C" => Primary("Odin"),
            "/Game/Gear/HeavyArmorItem.HeavyArmorItem_C" => Armor("Heavy"),
            "/Game/Gear/LightArmorItem.LightArmorItem_C" => Armor("Light"),
            "/Game/Gear/PlasmaArmor/PlasmaArmorItem.PlasmaArmorItem_C" => Armor("Plasma"),
            _ => {
                if let Some(agent) = Agent::from_character_class(path) {
                    return Some(Body(agent));
                }
                let class = super::lookup(path)?;
                let label = match class.path.rsplit_once('.')?.1 {
                    "Gun_Deadeye_Q_Pistol_C" => "Headhunter",
                    "Gun_Deadeye_X_Giantslayer_Prototype_FireRatePrototype_C" => "Tour de Force",
                    "Gun_Sprinter_X_HeavyLightningGun_Production_C" => "Overdrive",
                    "Ability_Cashew_E_Airstrike_C" | "GameObject_Cashew_E_Explosion_C" => "Guided Salvo",
                    "GameObject_Cashew_Q_ShellShockGrenade_C" => "Special Delivery",
                    "Ability_Cashew_X_Airstrike_C" => "Armageddon",
                    "Ability_Grenadier_Q_BasicSemtex_C" => "FRAG/ment",
                    "Ability_Wushu_X_Dagger_Production_C" => "Blade Storm",
                    "Ability_Clay_4_ClusterGrenade_C" | "Projectile_Clay_4_Projectile_Secondary_C" => "Paint Shells",
                    "Ability_Clay_X_RocketLauncher_C" => "Showstopper",
                    "Ability_Hunter_X_LaserMulti_C" => "Hunter's Fury",
                    "GameObject_Hunter_4_ExplosiveBolt_Explosion_C" => "Shock Bolt",
                    "Ability_Phoenix_4_Molotov_Production_C" => "Hot Hands",
                    "Ability_Aggrobot_C_ExplodeyPatch_C" => "Mosh Pit",
                    _ => return None,
                };
                Ability(class,label)
            }
        })
    }

    /// Primary, sidearm or an ability weapon with measured firing evidence.
    #[must_use]
    pub fn firearm(self) -> Option<&'static str> {
        match self {
            Self::Primary(name) | Self::Sidearm(name) => Some(name),
            Self::Ability(class, name) if class.category == Category::AbilityWeapon => Some(name),
            _ => None,
        }
    }

    /// Includes non-firing items and abilities used for display.
    #[must_use]
    pub fn weapon(self) -> Option<&'static str> {
        match self {
            Self::Primary(n) | Self::Sidearm(n) | Self::Ability(_, n) | Self::Other(n) => Some(n),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_exact_catalog_appearances_supply_ability_labels() {
        let mut names = Vec::new();
        let mut guns = Vec::new();
        for class in super::super::CLASSES {
            if let Some(asset @ Asset::Ability(link, label)) = Asset::identify(class.path) {
                assert_eq!(link, class);
                assert_eq!(asset.weapon(), Some(label));
                names.push(label);
                guns.extend(asset.firearm());
                let (_, tail) = class.path.rsplit_once('.').unwrap();
                assert!(Asset::identify(&format!("/Game/Unknown.{tail}")).is_none());
            }
        }
        names.sort_unstable();
        guns.sort_unstable();
        assert_eq!(guns, ["Headhunter", "Overdrive", "Tour de Force"]);
        assert_eq!(
            names,
            [
                "Armageddon",
                "Blade Storm",
                "FRAG/ment",
                "Guided Salvo",
                "Guided Salvo",
                "Headhunter",
                "Hot Hands",
                "Hunter's Fury",
                "Mosh Pit",
                "Overdrive",
                "Paint Shells",
                "Paint Shells",
                "Shock Bolt",
                "Showstopper",
                "Special Delivery",
                "Tour de Force"
            ]
        );
    }

    #[test]
    fn package_case_variants_are_explicit_and_synthetic_suffixes_stay_unknown() {
        for segment in ["Dmr", "DMR"] {
            let s = format!("/Game/Equippables/Guns/SniperRifles/{segment}/DMR.DMR_C");
            let asset = Asset::identify(&s).unwrap();
            assert_eq!(asset.firearm(), Some("Guardian"));
            assert_eq!(Asset::identify(&(s + "_2")), None);
        }
        assert_eq!(Asset::identify("DMR_C"), None);
        assert_eq!(Asset::Armor("Heavy").weapon(), None);
        assert_eq!(Asset::Other("Spike").firearm(), None);
        let defuser =
            Asset::identify("/Game/Equippables/Bomb/Bomb_Defuser.Bomb_Defuser_C").unwrap();
        assert_eq!(defuser.weapon(), Some("Defuser"));
        assert_eq!(defuser.firearm(), None);
        assert_eq!(
            Asset::identify("/Game/Other/Bomb_Defuser.Bomb_Defuser_C"),
            None
        );
    }
}
