#![forbid(unsafe_code)]

//! Labels for exact packages. An actor leaf alone is never a weapon name.
use super::{Agent, Category, Class};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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
    pub fn identify(path: &str) -> Option<Self> {
        if let Some(agent) = Agent::from_character_class(path) {
            return Some(Self::Body(agent));
        }
        let (package, class) = path.strip_suffix("_C")?.rsplit_once('.')?;
        if package.starts_with("/Game/Characters/") {
            if let Some(entry) = super::lookup(path) {
                return ability_label(class).map(|label| Self::Ability(entry, label));
            }
        }
        // Require both halves of the path to name the same package.
        if package.rsplit_once('/')?.1 != class {
            return None;
        }
        use Asset::{Armor, Other, Primary, Sidearm};
        if let Some(gun) = package.strip_prefix("/Game/Equippables/Guns/") {
            return Some(match gun {
                "Sidearms/BasePistol/BasePistol" => Sidearm("Classic"),
                "Sidearms/Slim/SawedOffShotgun" => Sidearm("Shorty"),
                "Sidearms/AutoPistol/AutomaticPistol" => Sidearm("Frenzy"),
                "Sidearms/Luger/LugerPistol" => Sidearm("Ghost"),
                "Sidearms/Compact/CompactPistol" => Sidearm("Compact Pistol"),
                "Sidearms/Revolver/RevolverPistol" => Sidearm("Sheriff"),
                "SubMachineGuns/Vector/Vector" => Primary("Stinger"),
                "SubMachineGuns/MP5/SubMachineGun_MP5" => Primary("Spectre"),
                "Shotguns/PumpShotgun/PumpShotgun" => Primary("Bucky"),
                "Shotguns/AutoShotgun/AutomaticShotgun" => Primary("Judge"),
                "Rifles/Burst/AssaultRifle_Burst" => Primary("Bulldog"),
                "Rifles/BattleRifle/BattleRifle" => Primary("Warden"),
                "Rifles/Carbine/AssaultRifle_ACR" => Primary("Phantom"),
                "Rifles/AK/AssaultRifle_AK" => Primary("Vandal"),
                "SniperRifles/Dmr/DMR" | "SniperRifles/DMR/DMR" => Primary("Guardian"),
                "SniperRifles/Leversniper/LeverSniperRifle" => Primary("Marshal"),
                "SniperRifles/Boltsniper/BoltSniper" => Primary("Operator"),
                "SniperRifles/Doublesniper/DS_Gun" => Primary("Outlaw"),
                "HvyMachineGuns/LMG/LightMachineGun" => Primary("Ares"),
                "HvyMachineGuns/HMG/HeavyMachineGun" => Primary("Odin"),
                _ => return None,
            });
        }
        Some(match package {
            "/Game/Characters/_Core/Equippable_Unarmed" => Other("Unarmed"),
            "/Game/Equippables/Melee/Ability_Melee_Base" => Other("Melee"),
            "/Game/Equippables/Bomb/BombEquippable" => Other("Spike"),
            "/Game/Equippables/Bomb/Bomb_Defuser" => Other("Defuser"),
            "/Game/Gear/HeavyArmorItem" => Armor("Heavy"),
            "/Game/Gear/LightArmorItem" => Armor("Light"),
            "/Game/Gear/PlasmaArmor/PlasmaArmorItem" => Armor("Plasma"),
            _ => return None,
        })
    }

    pub fn firearm(self) -> Option<&'static str> {
        match self {
            Self::Primary(label) | Self::Sidearm(label) => Some(label),
            Self::Ability(entry, label) if entry.category == Category::AbilityWeapon => Some(label),
            _ => None,
        }
    }

    pub fn weapon(self) -> Option<&'static str> {
        match self {
            Self::Ability(_, label) | Self::Other(label) => Some(label),
            _ => self.firearm(),
        }
    }
}

fn ability_label(class: &str) -> Option<&'static str> {
    Some(match class {
        "Ability_Aggrobot_C_ExplodeyPatch" => "Mosh Pit",
        "Ability_Cashew_E_Airstrike" | "GameObject_Cashew_E_Explosion" => "Guided Salvo",
        "GameObject_Cashew_Q_ShellShockGrenade" => "Special Delivery",
        "Ability_Cashew_X_Airstrike" => "Armageddon",
        "Ability_Clay_4_ClusterGrenade" | "Projectile_Clay_4_Projectile_Secondary" => {
            "Paint Shells"
        }
        "Ability_Clay_X_RocketLauncher" => "Showstopper",
        "Gun_Deadeye_Q_Pistol" => "Headhunter",
        "Gun_Deadeye_X_Giantslayer_Prototype_FireRatePrototype" => "Tour de Force",
        "Ability_Grenadier_Q_BasicSemtex" => "FRAG/ment",
        "Ability_Hunter_X_LaserMulti" => "Hunter's Fury",
        "GameObject_Hunter_4_ExplosiveBolt_Explosion" => "Shock Bolt",
        "Ability_Phoenix_4_Molotov_Production" => "Hot Hands",
        "Gun_Sprinter_X_HeavyLightningGun_Production" => "Overdrive",
        "Ability_Wushu_X_Dagger_Production" => "Blade Storm",
        _ => return None,
    })
}
