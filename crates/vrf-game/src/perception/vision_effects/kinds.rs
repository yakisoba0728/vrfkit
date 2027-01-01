#![forbid(unsafe_code)]

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[non_exhaustive]
pub enum FlashKind {
    SkyeGuidingLight,
    KayoFlashDriveOverhand,
    KayoFlashDriveUnderhand,
    BreachFlashpoint,
    PhoenixCurveballLeft,
    PhoenixCurveballRight,
    VyseArcRose,
    YoruBlindside,
    HushFlashbulbOverhand,
    HushFlashbulbUnderhand,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[non_exhaustive]
pub enum NearsightKind {
    OmenParanoia,
    ReynaLeer,
    HarborStormSurge,
}

use FlashKind::*;
use NearsightKind::*;

impl FlashKind {
    pub(super) fn hush(self) -> bool {
        matches!(self, HushFlashbulbOverhand | HushFlashbulbUnderhand)
    }

    pub(super) fn config(self) -> &'static str {
        match self {
            SkyeGuidingLight => "BlindConfig_Guide_E_Flash_C",
            KayoFlashDriveOverhand | KayoFlashDriveUnderhand => "BlindConfig_Grenadier_Flash_C",
            BreachFlashpoint => "BlindConfig_Breach_Q_Flash_C",
            PhoenixCurveballLeft | PhoenixCurveballRight => "BlindConfig_Phoenix_E_Flash_C",
            VyseArcRose => "BlindConfig_Nox_Flash_C",
            YoruBlindside => "BlindConfig_Stealth_Q_Flash_C",
            HushFlashbulbOverhand | HushFlashbulbUnderhand => "BlindConfig_Paprika_Q_Flash_C",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    Flash(FlashKind),
    Near(NearsightKind),
}
use Kind::*;

/// Accept a complete class path or the exact default archetype. In
/// particular, a Yoru decoy's blind is not a Blindside projectile.
macro_rules! classes {
    ($($folder:literal, $class:literal => $kind:expr, $source:literal;)+) => {
        pub(super) fn classify(path: &str) -> Option<(Kind, bool)> {
            Some(match path {
                $(concat!("/Game/Characters/", $folder, "/", $class, ".", $class, "_C")
                    | concat!("Default__", $class, "_C") => ($kind, $source),)+
                _ => return None,
            })
        }
    };
}

classes! {
    "Guide/S0/Ability_E", "Projectile_Guide_E_HawkFlash" => Flash(SkyeGuidingLight), false;
    "Guide/S0/Ability_E", "GameObject_Guide_E_HawkFlash_FlashSource" => Flash(SkyeGuidingLight), true;
    "Grenadier/S0/Ability_4", "Projectile_C_Grenadier_Flash" => Flash(KayoFlashDriveOverhand), false;
    "Grenadier/S0/Ability_4", "Projectile_C_Grenadier_Flash_Underhand" => Flash(KayoFlashDriveUnderhand), false;
    "Breach/S0/Ability_Q", "Projectile_Breach_Q_ThroughWalls_Flash" => Flash(BreachFlashpoint), false;
    "Phoenix/S0/Ability_E/Production", "Projectile_Phoenix_E_FlareCurve_Synced" => Flash(PhoenixCurveballLeft), false;
    "Phoenix/S0/Ability_E/Production", "Projectile_Phoenix_E_FlareCurve_Synced_Right" => Flash(PhoenixCurveballRight), false;
    "Nox/S0/Ability_E", "GameObject_Nox_StealthingTrap_Flash_2" => Flash(VyseArcRose), false;
    "Stealth/S0/Ability_Q", "Projectile_Stealth_Q_BounceFlash" => Flash(YoruBlindside), false;
    "Paprika/S0/Ability_Q", "Projectile_Paprika_Q_RedirectFlash" => Flash(HushFlashbulbOverhand), false;
    "Paprika/S0/Ability_Q", "Projectile_Paprika_Q_RedirectFlash_Underhand" => Flash(HushFlashbulbUnderhand), false;
    "Wraith/S0/Ability_Q", "Projectile_Wraith_Q_NearsightMissile" => Near(OmenParanoia), false;
    "Vampire/S0/Ability_4", "Projectile_Vampire_4_NearsightAoE" => Near(ReynaLeer), false;
    "Vampire/S0/Ability_4", "GameObject_Vampire_4_NearsightAOE_Source" => Near(ReynaLeer), true;
    "Mage/S0/Ability_4", "Projectile_Mage_4_SplashGrenade" => Near(HarborStormSurge), false;
    "Mage/S0/Ability_4", "GameObject_Mage_4_SplashGrenade" => Near(HarborStormSurge), true;
}
