//! Exact actor roles after the gameplay class catalogue check.

pub(super) fn allows(class: &str, component: &str) -> bool {
    match class {
        "GameObject_Iris_E_Smoke_C"
        | "GameObject_Mage_E_WorldSmoke_C"
        | "GameObject_Rift_E_SmokeZone_C"
        | "GameObject_Sarge_4_Smoke_ProductionNEW_C"
        | "GameObject_Smonk_NewSmoke_C"
        | "GameObject_Smonk_NewSmoke_PDS_C"
        | "GameObject_Wushu_4_SmokeZone_C"
        | "Zone_Wraith_4_Smoke_C" => matches!(
            component,
            "ActiveTimer" | "ContractTimer" | "DestroyTimer" | "EndTelegraph" | "ExpandTimer"
        ),
        "GameObject_Rift_E_SmokeZone_Fake_C" => matches!(
            component,
            "ActiveTimer" | "ContractTimer" | "DestroyTimer" | "ExpandTimer"
        ),
        "GameObject_Nox_StealthingTrap_Flash_2_C" => {
            matches!(component, "BlindWindup" | "RestealthTimer")
        }
        "Projectile_C_Grenadier_Flash_C" | "Projectile_C_Grenadier_Flash_Underhand_C" => matches!(
            component,
            "BounceExplosionTimer" | "Explosion Timer" | "Telegraph Timer"
        ),
        "Projectile_E_Aggrobot_DiscTurret_PowerWave_C" => {
            matches!(component, "Bubble Timer" | "Self Destruct Timer")
        }
        "Patch_Aggrobot_C_ExplodeyPatch_C" => matches!(component, "BubbleTimer" | "SyncedTimer"),
        "Pawn_Aggrobot_SeekerNade_C" => matches!(
            component,
            "ChaseSelfDestructTimer" | "SeekExplosionWindupTimer" | "SeekSelfDestructTimer"
        ),
        "Gameobject_Grenadier_E_SuppressionPulse_C" => {
            matches!(component, "Dagger Explosion Timer")
        }
        "Projectile_Cashew_Q_ShellShockGrenade_Bounce_C"
        | "Projectile_Cashew_Q_ShellShockGrenade_C" => {
            matches!(
                component,
                "DestroyTimer" | "Explosion Windup" | "SyncedTimer"
            )
        }
        "Projectile_Phoenix_E_FlareCurve_Synced_C"
        | "Projectile_Phoenix_E_FlareCurve_Synced_Right_C" => matches!(
            component,
            "DetonationSyncedTimer" | "PreExplosionSyncedTimer"
        ),
        "GameObject_Paprika_X_LevitateZone_C" => matches!(component, "DropGunsTimer"),
        "Gameobject_Nox_DisarmPulse_C" => matches!(component, "EndJamTimer" | "StartDelay"),
        "Pawn_Stealth_4_Decoy_V2_C" => matches!(component, "Explosion Windup Timer"),
        "GameObject_Cashew_Q_ShellShockGrenade_C" => {
            matches!(component, "ExplosionDelayTimer" | "WindupDelayTimer")
        }
        "GameObject_Guide_E_HawkFlash_FlashSource_C" => matches!(component, "FirstFlashTimer"),
        "Projectile_Guide_E_HawkFlash_C" => matches!(component, "Flash Duration Increase Timer"),
        "Projectile_Paprika_Q_RedirectFlash_C"
        | "Projectile_Paprika_Q_RedirectFlash_Underhand_C" => matches!(
            component,
            "FlashWindup" | "InitialFuseTimer" | "RedirectFuseTimer"
        ),
        "Projectile_Smonk_DecayNade_C" => matches!(component, "FuseTimer"),
        "GameObject_Gumshoe_X_InterrogateHat_C" => matches!(component, "HatTravelDelay"),
        "Projectile_Paprika_E_RedirectPull_C" | "Projectile_Paprika_E_RedirectPull_Underhand_C" => {
            matches!(component, "InitialFuseTimer" | "RedirectFuseTimer")
        }
        "Pawn_Clay_E_Boomba_C" => matches!(component, "PostSeekSelfDestructTimer"),
        "GameObject_Mage_X_TidalWave_C" => matches!(component, "ReactivationTimer"),
        "GameObject_Sprinter_Q_ElectricSphere_C"
        | "Projectile_Breach_Q_ThroughWalls_Flash_C"
        | "Projectile_Stealth_Q_BounceFlash_C" => matches!(component, "SyncedTimer"),
        "GameObject_Paprika_4_PullBlast_C" => matches!(component, "SyncedTimerInitial"),
        "GameObject_CableJamRoot_C" => matches!(component, "SyncedTimer_ActivateWalls"),
        "Patch_Pandemic_X_Circular_C" => {
            matches!(component, "SyncedTimer_Contract" | "SyncedTimer_Expand")
        }
        "Patch_Cable_4_NetToss_C" | "Patch_NetToss_C" => matches!(
            component,
            "SyncedTimer_ExpireCanCatch" | "SyncedTimer_WaitTimeBeforeCatch"
        ),
        "GameObject_FishingHook_CageSphere_C" => {
            matches!(component, "SyncedTimer_FullTimerForSpline")
        }
        "Actor_FishingHook_C" => matches!(
            component,
            "SyncedTimer_LollipopHookTime" | "SyncedTimer_StartHook"
        ),
        "GameObject_Sprinter_4_Tunnel_C" => matches!(component, "SyncedTimer_WallActivate"),
        "GameObject_Nox_Wall_C" => matches!(component, "WallSpawnSyncedTimerComp"),
        "GameObject_Smonk_Q_DecayExplosion_C" | "Pawn_Cashew_4_Spider_LockOn_C" => {
            matches!(component, "WindupTimer")
        }
        _ => false,
    }
}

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
