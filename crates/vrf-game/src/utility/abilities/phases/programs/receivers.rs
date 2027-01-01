#![forbid(unsafe_code)]

//! Each measured timer component has one encoding and a closed set of
//! receiver classes. Keep dispatch and eligibility in the same table.
const SMOKES: &[&str] = &[
    "GameObject_Iris_E_Smoke_C",
    "GameObject_Mage_E_WorldSmoke_C",
    "GameObject_Rift_E_SmokeZone_C",
    "GameObject_Sarge_4_Smoke_ProductionNEW_C",
    "GameObject_Smonk_NewSmoke_C",
    "GameObject_Smonk_NewSmoke_PDS_C",
    "GameObject_Wushu_4_SmokeZone_C",
    "Zone_Wraith_4_Smoke_C",
];
const FAKE: &str = "GameObject_Rift_E_SmokeZone_Fake_C";
const CASHEW: &[&str] = &[
    "Projectile_Cashew_Q_ShellShockGrenade_Bounce_C",
    "Projectile_Cashew_Q_ShellShockGrenade_C",
];
const PAPRIKA_FLASH: &[&str] = &[
    "Projectile_Paprika_Q_RedirectFlash_C",
    "Projectile_Paprika_Q_RedirectFlash_Underhand_C",
];
const PAPRIKA_PULL: &[&str] = &[
    "Projectile_Paprika_E_RedirectPull_C",
    "Projectile_Paprika_E_RedirectPull_Underhand_C",
];

pub(super) fn alias(name: &str) -> bool {
    matches!(
        name,
        "ActiveTimer"
            | "BlindWindup"
            | "BounceExplosionTimer"
            | "Bubble Timer"
            | "BubbleTimer"
            | "ChaseSelfDestructTimer"
            | "ContractTimer"
            | "Dagger Explosion Timer"
            | "DestroyTimer"
            | "DetonationSyncedTimer"
            | "DropGunsTimer"
            | "EndJamTimer"
            | "EndTelegraph"
            | "ExpandTimer"
            | "Explosion Timer"
            | "Explosion Windup"
            | "Explosion Windup Timer"
            | "ExplosionDelayTimer"
            | "FirstFlashTimer"
            | "Flash Duration Increase Timer"
            | "FlashWindup"
            | "FuseTimer"
            | "HatTravelDelay"
            | "InitialFuseTimer"
            | "PostSeekSelfDestructTimer"
            | "PreExplosionSyncedTimer"
            | "ReactivationTimer"
            | "RedirectFuseTimer"
            | "RestealthTimer"
            | "SeekExplosionWindupTimer"
            | "SeekSelfDestructTimer"
            | "Self Destruct Timer"
            | "StartDelay"
            | "SyncedTimerInitial"
            | "Telegraph Timer"
            | "WallSpawnSyncedTimerComp"
            | "WindupDelayTimer"
            | "WindupTimer"
    )
}

pub(super) fn allows(class: &str, name: &str) -> bool {
    match name {
        "ActiveTimer" | "ContractTimer" | "ExpandTimer" => SMOKES.contains(&class) || class == FAKE,
        "DestroyTimer" => SMOKES.contains(&class) || class == FAKE || CASHEW.contains(&class),
        "EndTelegraph" => SMOKES.contains(&class),
        "BlindWindup" | "RestealthTimer" => class == "GameObject_Nox_StealthingTrap_Flash_2_C",
        "BounceExplosionTimer" | "Explosion Timer" | "Telegraph Timer" => matches!(
            class,
            "Projectile_C_Grenadier_Flash_C" | "Projectile_C_Grenadier_Flash_Underhand_C"
        ),
        "Bubble Timer" | "Self Destruct Timer" => {
            class == "Projectile_E_Aggrobot_DiscTurret_PowerWave_C"
        }
        "BubbleTimer" => class == "Patch_Aggrobot_C_ExplodeyPatch_C",
        "ChaseSelfDestructTimer" | "SeekExplosionWindupTimer" | "SeekSelfDestructTimer" => {
            class == "Pawn_Aggrobot_SeekerNade_C"
        }
        "Dagger Explosion Timer" => class == "Gameobject_Grenadier_E_SuppressionPulse_C",
        "Explosion Windup" => CASHEW.contains(&class),
        "DetonationSyncedTimer" | "PreExplosionSyncedTimer" => matches!(
            class,
            "Projectile_Phoenix_E_FlareCurve_Synced_C"
                | "Projectile_Phoenix_E_FlareCurve_Synced_Right_C"
        ),
        "DropGunsTimer" => class == "GameObject_Paprika_X_LevitateZone_C",
        "EndJamTimer" | "StartDelay" => class == "Gameobject_Nox_DisarmPulse_C",
        "Explosion Windup Timer" => class == "Pawn_Stealth_4_Decoy_V2_C",
        "ExplosionDelayTimer" | "WindupDelayTimer" => {
            class == "GameObject_Cashew_Q_ShellShockGrenade_C"
        }
        "FirstFlashTimer" => class == "GameObject_Guide_E_HawkFlash_FlashSource_C",
        "Flash Duration Increase Timer" => class == "Projectile_Guide_E_HawkFlash_C",
        "FlashWindup" => PAPRIKA_FLASH.contains(&class),
        "InitialFuseTimer" | "RedirectFuseTimer" => {
            PAPRIKA_FLASH.contains(&class) || PAPRIKA_PULL.contains(&class)
        }
        "FuseTimer" => class == "Projectile_Smonk_DecayNade_C",
        "HatTravelDelay" => class == "GameObject_Gumshoe_X_InterrogateHat_C",
        "PostSeekSelfDestructTimer" => class == "Pawn_Clay_E_Boomba_C",
        "ReactivationTimer" => class == "GameObject_Mage_X_TidalWave_C",
        "SyncedTimer" => {
            CASHEW.contains(&class)
                || matches!(
                    class,
                    "Patch_Aggrobot_C_ExplodeyPatch_C"
                        | "GameObject_Sprinter_Q_ElectricSphere_C"
                        | "Projectile_Breach_Q_ThroughWalls_Flash_C"
                        | "Projectile_Stealth_Q_BounceFlash_C"
                )
        }
        "SyncedTimerInitial" => class == "GameObject_Paprika_4_PullBlast_C",
        "SyncedTimer_ActivateWalls" => class == "GameObject_CableJamRoot_C",
        "SyncedTimer_Contract" | "SyncedTimer_Expand" => class == "Patch_Pandemic_X_Circular_C",
        "SyncedTimer_ExpireCanCatch" | "SyncedTimer_WaitTimeBeforeCatch" => {
            matches!(class, "Patch_Cable_4_NetToss_C" | "Patch_NetToss_C")
        }
        "SyncedTimer_FullTimerForSpline" => class == "GameObject_FishingHook_CageSphere_C",
        "SyncedTimer_LollipopHookTime" | "SyncedTimer_StartHook" => class == "Actor_FishingHook_C",
        "SyncedTimer_WallActivate" => class == "GameObject_Sprinter_4_Tunnel_C",
        "WallSpawnSyncedTimerComp" => class == "GameObject_Nox_Wall_C",
        "WindupTimer" => matches!(
            class,
            "GameObject_Smonk_Q_DecayExplosion_C" | "Pawn_Cashew_4_Spider_LockOn_C"
        ),
        _ => false,
    }
}
