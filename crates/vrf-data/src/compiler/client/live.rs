//! Replay actor facts, grouped by the owning package directory.
//! Each row names a replay slot, a role and a package leaf. A different
//! export spelling must be supplied explicitly. Only complete class paths
//! are used to join this catalog to the client snapshot.

macro_rules! export {
    ($leaf:ident) => {
        stringify!($leaf)
    };
    ($leaf:ident as $name:ident) => {
        stringify!($name)
    };
}

macro_rules! actors {
    ($($dir:literal { $($slot:ident $role:ident $leaf:ident $(as $name:ident)?;)+ })+) => {
        pub(super) const LIVE: &[(&str, &str, &str)] = &[
            $($(
                (concat!("/Game/Characters/", $dir, "/", stringify!($leaf),
                         ".", export!($leaf $(as $name)?), "_C"),
                 stringify!($slot), stringify!($role)),
            )+)+
        ];
    };
}

actors! {
    "AggroBot/S0/Ability_4" {
        Grenade Ability Ability_Aggrobot_C_ExplodeyPatch;
        Grenade GroundZone Patch_Aggrobot_C_ExplodeyPatch;
        Grenade Projectile Projectile_Aggrobot_C_ExplodeyPatch;
    }
    "AggroBot/S0/Ability_E" {
        Ability2 Ability Ability_E_Aggrobot_DiscTurret;
        Ability2 Projectile Projectile_Aggrobot_Zamboni_Rocket;
        Ability2 Projectile Projectile_E_Aggrobot_DiscTurret_PowerWave;
        Ability2 Projectile Projectile_E_Aggrobot_OrbSpawner;
    }
    "AggroBot/S0/Ability_Q" {
        Ability1 Ability Ability_Q_Aggrobot_SeekerNade;
        Ability1 Summon Pawn_Aggrobot_SeekerNade;
    }
    "AggroBot/S0/Ability_X" {
        Ultimate Ability Ability_Aggrobot_X_RollyExplosion;
        Ultimate Ability Ability_Pawn_Aggrobot_RollyExplodey;
        Ultimate ControlledPawn Pawn_Aggrobot_RollyPolly;
    }
    "AggroBot/S0/Passive" {
        Passive Ability Ability_AggroBot_Passive;
    }
    "AggroBot/S0/ReclaimOrbs" {
        Grenade ReclaimOrb GameObject_Aggrobot_Reclaim_Orb_ExplodeyPatch;
        Ability1 ReclaimOrb GameObject_Aggrobot_Reclaim_Orb_SeekerNade;
        Ability1 ReclaimOrb GameObject_Aggrobot_Reclaim_Orb_SeekerNadePlantSuccessful;
        Ability2 ReclaimOrb GameObject_Aggrobot_Reclaim_Orb_Turret;
        Ultimate ReclaimOrb GameObject_Aggrobot_X_Reclaim_Orb;
    }
    "BountyHunter/S0/Ability_4" {
        Grenade Ability Ability_BountyHunter_4_WolfHoundBendable;
        Grenade Summon Pawn_BountyHunter_4_WolfHound;
    }
    "BountyHunter/S0/Ability_E" {
        Ability2 Ability Ability_E_BountyHunter_ReconDivebomb;
        Ability2 Deployable GameObject_BountyHunter_E_LoSReveal_Source_Reactivate;
        Ability2 Projectile Projectile_E_BountyHunter_Divebomb;
    }
    "BountyHunter/S0/Ability_Q" {
        Ability1 Ability Ability_Q_BountyHunter_TetherDivebomb;
        Ability1 Zone GameObject_Q_BountyHunter_Tether_SphereExpansion;
        Ability1 Projectile Projectile_Q_BountyHunter_TetherGrenade_SphereExpansion;
    }
    "BountyHunter/S0/Ability_X" {
        Ultimate Ability Ability_BountyHunter_X_WaveForm;
        Ultimate Zone GameObject_BountyHunter_X_WaveForm;
    }
    "BountyHunter/S0/Global/Trails" {
        Passive Trail Path_BountyHunter_Trail;
    }
    "BountyHunter/S0/Passive" {
        Passive Ability Ability_BountyHunter_Passive;
    }
    "Breach/S0/Ability_4" {
        Grenade Ability Ability_Breach_4_FusionBlast;
        Grenade Zone GameObject_Breach_4_FusionBlast;
        Grenade Projectile Projectile_Breach_4_FusionBlast;
    }
    "Breach/S0/Ability_E" {
        Ability2 Ability Ability_Breach_E_Fissure;
        Ability2 Zone GameObject_Breach_E_SweetSpotFissure;
    }
    "Breach/S0/Ability_Q" {
        Ability1 Ability Ability_Breach_Q_Flash;
        Ability1 Projectile Projectile_Breach_Q_ThroughWalls_Flash;
    }
    "Breach/S0/Ability_X" {
        Ultimate Ability Ability_Breach_X_Shockwave;
        Ultimate Zone GameObject_Breach_X_Shockwave;
    }
    "Cable/S0/Ability_4" {
        Ability2 Ability Ability_Cable_4_NetToss;
        Ability2 AttachedEffect GameObject_Cable_4_RemovableNet;
        Ability2 Proxy NetTossRemovableDebuff;
        Ability2 GroundZone Patch_Cable_4_NetToss;
        Ability2 GroundZone Patch_NetToss;
        Ability2 Projectile Projectile_Cable_4_NetToss;
        Ability2 Projectile Projectile_NetToss;
        Ability2 Projectile Projectile_NetToss_Underhand;
    }
    "Cable/S0/Ability_E" {
        Grenade Ability Ability_Cable_E_CableJam;
        Grenade Deployable GameObject_CableJamRoot;
        Grenade Wall GameObject_CableJam_CableDeployer_Precomputed;
        Grenade Projectile Projectile_CableJam_InAir;
    }
    "Cable/S0/Ability_Q" {
        Ability1 Ability Ability_Cable_Q_SoundSensor;
        Ability1 Zone GameObject_SoundSensor_SweetSpotFissure;
        Ability1 Trap GameObject_StealthingTrap_SoundSensor;
    }
    "Cable/S0/Ability_X" {
        Ultimate Ability Ability_Cable_X_FishingHook;
        Ultimate Projectile Actor_FishingHook;
        Ultimate Warning GameObject_FishingHook_BouncingTrajectoryWarning;
        Ultimate AttachedEffect GameObject_FishingHook_CageSphere;
        Ultimate Warning GameObject_FishingHook_EndOfTrajectoryWarning;
        Ultimate Proxy GameObject_MotherNode;
        Ultimate Proxy GameObject_Spline;
    }
    "Cashew/S0/Ability_4" {
        Grenade Ability Ability_Cashew_4_Spider_Abilities_SelfDestruct;
        Grenade Ability Ability_Cashew_4_Spider_LockOn;
        Grenade Zone GameObject_Cashew_4_SonarPing;
        Grenade ControlledPawn Pawn_Cashew_4_Spider_LockOn;
    }
    "Cashew/S0/Ability_E" {
        Ability2 Projectile AIPawn_Cashew_E_SeekingTargetMissile;
        Ability2 Ability Ability_Cashew_E_Airstrike;
        Ability2 Effect GameObject_Cashew_E_AirStrikeMortar;
        Ability2 Effect GameObject_Cashew_E_Explosion;
        Ability2 Warning GameObject_Cashew_E_MapMissileMarker;
        Ability2 Warning GameObject_Cashew_E_MapMissileMarker_SecondRocket;
    }
    "Cashew/S0/Ability_Q" {
        Ability1 Ability Ability_Cashew_Q_ShellShockGrenade;
        Ability1 Effect GameObject_Cashew_Q_ShellShockGrenade;
        Ability1 Projectile Projectile_Cashew_Q_ShellShockGrenade;
        Ability1 Projectile Projectile_Cashew_Q_ShellShockGrenade_Bounce;
    }
    "Cashew/S0/Ability_X" {
        Ultimate Ability Ability_Cashew_X_Airstrike;
        Ultimate Zone GameObject_Cashew_X_Segment;
        Ultimate Manager GameObject_Cashew_X_SegmentManager;
    }
    "Clay/S0/Ability_4" {
        Ability2 Ability Ability_Clay_4_ClusterGrenade;
        Ability2 Projectile Projectile_Clay_4_ProjectilePrimary;
        Ability2 Projectile Projectile_Clay_4_ProjectileSecondary;
        Ability2 Projectile Projectile_Clay_4_Projectile_Primary;
        Ability2 Projectile Projectile_Clay_4_Projectile_Secondary;
        Ability2 Projectile Projectile_Clay_4_Projectile_SecondarySpawner;
        Ability2 Projectile Projectile_Clay_4_SecondarySpawner;
    }
    "Clay/S0/Ability_E" {
        Grenade Ability Ability_Clay_E_Boomba;
        Grenade Summon Pawn_Clay_E_Boomba;
    }
    "Clay/S0/Ability_Q" {
        Ability1 Ability Ability_Clay_Q_Satchel;
        Ability1 Effect GameObject_Clay_Q_Explosion;
        Ability1 Projectile Projectile_Clay_Q_Satchel_Arming;
    }
    "Clay/S0/Ability_X" {
        Ultimate Ability Ability_Clay_X_RocketLauncher;
        Ultimate Projectile Projectile_Clay_X_Rocket;
    }
    "Deadeye/S0/Ability_4" {
        Grenade Ability Ability_Deadeye_4_Trap;
        Grenade Trap GameObject_Deadeye_E_Trap;
        Grenade GroundZone Patch_Deadeye_E_Slow_Large;
        Grenade Projectile Projectile_Deadeye_4_Trap_Dart;
    }
    "Deadeye/S0/Ability_E" {
        Ability2 Ability Ability_Deadeye_E_Teleporter_Tethers;
        Ability2 TeleportAnchor GameObject_Deadeye_E_Teleporter_Tether;
    }
    "Deadeye/S0/Ability_Q" {
        Ability1 Ability Ability_Deadeye_Q_Pistol;
    }
    "Deadeye/S0/Ability_Q/Gun" {
        Ability1 AbilityWeapon Gun_Deadeye_Q_Pistol;
    }
    "Deadeye/S0/Ability_X" {
        Ultimate Ability Ability_Deadeye_X_Giantslayer_Prototype_DanPrototype;
    }
    "Deadeye/S0/Ability_X/Gun_Giantslayer" {
        Ultimate AbilityWeapon Gun_Deadeye_X_Giantslayer_Prototype_FIreRatePrototype as Gun_Deadeye_X_Giantslayer_Prototype_FireRatePrototype;
    }
    "Grenadier/S0/Ability_4" {
        Ability1 Ability Ability_Grenadier_C_Flash;
        Ability1 Projectile Projectile_C_Grenadier_Flash;
        Ability1 Projectile Projectile_C_Grenadier_Flash_Underhand;
    }
    "Grenadier/S0/Ability_E" {
        Ability2 Ability Ability_E_Grenadier_EMPKnife;
        Ability2 Zone Gameobject_Grenadier_E_SuppressionPulse;
        Ability2 Projectile Projectile_Grenadier_E_SuppressionBlade;
    }
    "Grenadier/S0/Ability_Q" {
        Grenade Ability Ability_Grenadier_Q_BasicSemtex;
        Grenade Projectile Projectile_Grenadier_Q_SemtexBasic;
    }
    "Grenadier/S0/Ability_X" {
        Ultimate Ability Ability_Grenadier_X_OverloadPulse;
        Ultimate Effect Gameobject_Grenadier_X_RechargeUsable;
        Ultimate Zone Gameobject_Grenadier_X_UltPulse;
        Ultimate Manager Gameobject_Grenadier_X_UltPulseManager;
        Ultimate Proxy Grenadier_Recharge_Usable;
        Ultimate Proxy Item_Grenadier_X_RechargeUsable;
    }
    "Guide/S0/Ability_4" {
        Grenade Ability Ability_Guide_4_Heal;
        Grenade Zone GameObject_Guide_4_Heal_AOE;
    }
    "Guide/S0/Ability_E" {
        Ability2 Ability Ability_Guide_E_HawkFlash;
        Ability2 Effect GameObject_Guide_E_HawkFlash_FlashSource;
        Ability2 Projectile Projectile_Guide_E_HawkFlash;
    }
    "Guide/S0/Ability_Q" {
        Ability1 Ability Ability_Guide_Q_PossessableScout;
        Ability1 Ability Ability_Guide_Q_PossessableScout_ScoutAbilities;
        Ability1 ControlledPawn Pawn_Guide_Q_PossessableScout;
    }
    "Guide/S0/Ability_X" {
        Ultimate Ability Ability_Guide_X_Pack;
        Ultimate AbilityWeapon Equippable_Guide_X_Pack_Attack;
        Ultimate AbilityWeapon Equippable_PlaceholderDefault;
        Ultimate Summon Pawn_Guide_X_Pack;
    }
    "Gumshoe/S0/Ability_4" {
        Ability1 Ability Ability_Gumshoe_4_CageTrap;
        Grenade Ability Ability_Gumshoe_4_TripWire;
        Grenade Trap GameObject_Gumshoe_4_TripWire;
        Grenade Trap GameObject_Gumshoe_4_TripWire_SecondWire;
        Ability1 Projectile Projectile_Gumshoe_4_CageTrap;
        Ability1 Smoke Zone_Gumshoe_4_Cage;
    }
    "Gumshoe/S0/Ability_E" {
        Ability2 Ability Ability_Gumshoe_E_Camera;
        Ability2 Ability Ability_Gumshoe_E_Camera_Dart;
        Grenade Ability Ability_Gumshoe_E_TripWire;
        Ability2 Ability Ability_Gumshoe_E_UnpossessCamera;
        Grenade Trap GameObject_Gumshoe_E_TripWire;
        Grenade Trap GameObject_Gumshoe_E_TripWire_SecondWire;
        Ability2 AttachedEffect GameObject_RemovableObject_GumshoeTrackingDart;
        Ability2 ControlledPawn Pawn_Gumshoe_E_PossessableCamera;
        Ability2 Projectile Projectile_Gumshoe_E_CameraTrackingDart;
    }
    "Gumshoe/S0/Ability_Q" {
        Ability1 Ability Ability_Gumshoe_Q_CageTrap;
        Ability2 Ability Ability_Gumshoe_Q_Camera;
        Ability2 Ability Ability_Gumshoe_Q_Camera_Dart;
        Ability2 Ability Ability_Gumshoe_Q_UnpossessCamera;
        Ability1 Deployable GameObject_Gumshoe_Q_CageTrap;
        Ability2 AttachedEffect GameObject_RemovableObject_GumshoeTrackingDart;
        Ability2 ControlledPawn Pawn_Gumshoe_Q_PossessableCamera;
        Ability1 Projectile Projectile_Gumshoe_Q_CageTrap;
        Ability2 Projectile Projectile_Gumshoe_Q_CameraTrackingDart;
        Ability1 Smoke Zone_Gumshoe_Q_Cage;
    }
    "Gumshoe/S0/Ability_X" {
        Ultimate Ability Ability_Gumshoe_X_InterrogateV2;
        Ultimate Effect GameObject_Gumshoe_X_InterrogateHat;
    }
    "Hunter/S0/Ability_4" {
        Ability1 Ability Ability_Hunter_4_BoltExplosive;
        Ability1 Effect GameObject_Hunter_4_ExplosiveBolt_Explosion;
        Ability1 Projectile Projectile_Hunter_4_ExplosiveBolt;
    }
    "Hunter/S0/Ability_4/AnimationUpdatePrototype" {
        Ability1 Effect GameObject_Hunter_4_ExplosiveBolt_Explosion_PrototypeBalance;
        Ability1 Projectile Projectile_Hunter_4_ExplosiveBolt_PrototypeBalance;
    }
    "Hunter/S0/Ability_E/Drone" {
        Grenade Ability Ability_Hunter_E_DeployDrone;
        Grenade Ability Ability_Hunter_E_Drone_Abilities;
        Grenade AttachedEffect GameObject_Hunter_E_Drone_RevealDart;
        Grenade ControlledPawn Pawn_Hunter_E_Drone;
    }
    "Hunter/S0/Ability_Q" {
        Ability2 Ability Ability_Hunter_Q_RevealBolt_Signature;
        Ability2 Deployable GameObject_Hunter_Q_SonarBolt;
        Ability2 Zone GameObject_Hunter_Q_SonarPing;
        Ability2 Projectile Projectile_Hunter_Q_RevealBolt;
    }
    "Hunter/S0/Ability_X" {
        Ultimate Ability Ability_Hunter_X_LaserMulti;
    }
    "Iris/S0/Ability_4" {
        Grenade Ability Ability_Iris_Thumper;
        Grenade Effect GameObject_Thumper_Concuss;
        Grenade Effect GameObject_Thumper_ConcussPulse;
        Grenade Effect GameObject_Thumper_Heal;
        Grenade Projectile Projectile_Thumper_Concuss;
        Grenade Projectile Projectile_Thumper_Heal;
    }
    "Iris/S0/Ability_E" {
        Ability2 Ability Ability_Iris_E_MT_Smoke_Production;
        Ability2 Smoke GameObject_Iris_E_Smoke;
    }
    "Iris/S0/Ability_Q" {
        Ability1 Ability Ability_Iris_Harmonize;
    }
    "Iris/S0/Ability_X" {
        Ultimate Ability Ability_Iris_X_SonicWave;
        Ultimate Zone GameObject_Iris_X_SonicWave;
    }
    "Iris/S0/Ability_X/SonicWave" {
        Ultimate Ability Ability_Iris_X_SonicWave;
        Ultimate Zone GameObject_Iris_X_SonicWave;
    }
    "Killjoy/S0/Ability_4" {
        Grenade Ability Ability_Killjoy_4_RemoteBees_MultiDetonate;
        Grenade GroundZone GameObject_Killjoy_4_BeeSwarm_Damage;
        Grenade Projectile Projectile_Killjoy_4_RemoteBees_MultiDetonate;
    }
    "Killjoy/S0/Ability_E" {
        Ability2 Ability Ability_Killjoy_E_Turret;
        Ability2 Ability Ability_Killjoy_E_TurretAttack;
        Ability2 Summon Pawn_Killjoy_E_Turret;
    }
    "Killjoy/S0/Ability_Q" {
        Ability1 Ability Ability_Killjoy_Q_Alarmbot;
        Ability1 Summon Pawn_Killjoy_Q_StealthAlarmbot;
    }
    "Killjoy/S0/Ability_X" {
        Ultimate Ability Ability_Killjoy_X_Bomb;
        Ultimate Deployable GameObject_Killjoy_X_Bomb;
        Ultimate Zone GameObject_Killjoy_X_Shockwave;
    }
    "Mage/S0/Ability_4" {
        Grenade Ability Ability_Mage_4_SplashGrenade;
        Grenade Effect GameObject_Mage_4_SplashGrenade;
        Grenade Projectile Projectile_Mage_4_SplashGrenade;
    }
    "Mage/S0/Ability_E" {
        Ability2 Ability Ability_Mage_E_WorldSmoke;
        Ability2 Smoke GameObject_Mage_E_WorldSmoke;
        Ability2 Projectile Projectile_Mage_E_WorldSmoke;
    }
    "Mage/S0/Ability_Q" {
        Ability1 Ability Ability_Mage_Q_Wall;
        Ability1 Wall GameObject_Mage_Q_WallManager;
        Ability1 Projectile Projectile_Mage_Q_Wall;
    }
    "Mage/S0/Ability_X" {
        Ultimate Ability Ability_Mage_X_Wave;
        Ultimate Wall GameObject_Mage_X_TidalWave;
        Ultimate Wall GameObject_Mage_X_TidalWave_Chunk;
    }
    "Nox/S0/Ability_4" {
        Grenade Ability Ability_Nox_BarbedWire;
        Grenade Effect GameObject_Nox_BarbedWire;
        Grenade GroundZone Patch_Nox_BarbedWire;
        Grenade Projectile Projectile_Nox_BarbedWire;
    }
    "Nox/S0/Ability_E" {
        Ability2 Ability Ability_Nox_FlashTrap;
        Ability2 Trap GameObject_Nox_StealthingTrap_Flash_2;
    }
    "Nox/S0/Ability_Q" {
        Ability1 Ability Ability_Nox_Wall;
        Ability1 Wall GameObject_Nox_Wall;
        Ability1 Trap GameObject_Nox_WallTrap;
    }
    "Nox/S0/Ability_X" {
        Ultimate Ability Ability_Nox_DisarmPulse;
        Ultimate Zone Gameobject_Nox_DisarmPulse;
    }
    "Pandemic/S0/Ability_4" {
        Ability1 Ability Ability_Pandemic_4_SmokeGrenade;
        Ability1 Smoke GameObject_Pandemic_4_SmokeZone;
        Ability1 Projectile Projectile_Pandemic_4_SmokeGrenade;
    }
    "Pandemic/S0/Ability_E" {
        Ability2 Ability Ability_Pandemic_E_SmokeScreen;
        Ability2 Manager GameObject_Pandemic_E_SmokeScreenManager;
        Ability2 Projectile Projectile_Pandemic_E_SmokeScreen_NoCollision;
    }
    "Pandemic/S0/Ability_Q" {
        Grenade Ability Ability_Pandemic_Q_AcidGrenade;
        Grenade GroundZone Patch_Pandemic_AcidMolotov_NewMolotov;
        Grenade Projectile Projectile_Pandemic_Q_AcidGrenade;
    }
    "Pandemic/S0/Ability_X" {
        Ultimate Ability Ability_Pandemic_X_SmokeSite_New;
        Ultimate GroundZone Patch_Pandemic_X_Circular;
    }
    "Pandemic/S0/Passive" {
        Passive Ability Ability_Pandemic_Passive;
    }
    "Paprika/S0/Ability_4" {
        Grenade Ability Ability_Paprika_4_PullBlast;
        Grenade Effect GameObject_Paprika_4_PullBlast;
    }
    "Paprika/S0/Ability_E" {
        Ability2 Ability Ability_Paprika_E_RedirectPull;
        Ability2 Zone GameObject_Paprika_E_RedirectPullArea;
        Ability2 Projectile Projectile_Paprika_E_RedirectPull;
        Ability2 Projectile Projectile_Paprika_E_RedirectPull_Underhand;
    }
    "Paprika/S0/Ability_Q" {
        Ability1 Ability Ability_Paprika_Q_RedirectFlash;
        Ability1 Projectile Projectile_Paprika_Q_RedirectFlash;
        Ability1 Projectile Projectile_Paprika_Q_RedirectFlash_Underhand;
    }
    "Paprika/S0/Ability_X" {
        Ultimate Ability Ability_Paprika_X_FullBendPop;
        Ultimate Proxy Actor_Paprika_X_ForceModuleProxy;
        Ultimate Manager GameObject_Paprika_X_ForceProxyManager;
        Ultimate Zone GameObject_Paprika_X_LevitateZone;
        Ultimate Projectile Projectile_Paprika_X_FullBendPop;
    }
    "Paprika/S0/Passive" {
        Passive Ability Ability_Paprika_Passive_Telekinesis;
    }
    "Phoenix/S0/Ability_4/Production" {
        Ability1 Ability Ability_Phoenix_4_Molotov_Production;
        Ability1 Projectile Projectile_Phoenix_4_Molotov_Production;
    }
    "Phoenix/S0/Ability_4/Production/NewMolotov" {
        Ability1 GroundZone Patch_Phoenix_MolotovFire;
    }
    "Phoenix/S0/Ability_E/Production" {
        Ability2 Ability Ability_Phoenix_E_FlareCurve_Production;
        Ability2 Projectile Projectile_Phoenix_E_FlareCurve_Synced;
        Ability2 Projectile Projectile_Phoenix_E_FlareCurve_Synced_Right;
    }
    "Phoenix/S0/Ability_Q/Production" {
        Grenade Ability Ability_Phoenix_Q_FireballWall_Production;
        Grenade Wall GameObject_Phoenix_Q_FlameWallManager_Production;
        Grenade Projectile Projectile_Phoenix_Q_FlameWall_ThroughWall;
    }
    "Phoenix/S0/Ability_X/Production" {
        Ultimate Ability Ability_Phoenix_X_SelfRes_Production;
        Ultimate Marker GameObject_Phoenix_X_ResTarget_Production;
    }
    "Phoenix/S0/Passive_Fire" {
        Passive Ability Ability_Phoenix_Passive;
    }
    "Pine/S0/Ability_4" {
        Grenade Ability Ability_Pine_4_UsableTP;
        Grenade TeleportAnchor GameObject_Pine_4_UsableTeleport;
    }
    "Pine/S0/Ability_E" {
        Ability2 Ability Ability_Pine_E_RadEater;
        Ability2 Summon Pawn_Pine_E_RadEater;
        Ability2 Projectile Projectile_Pine_E_RadEaterSpawner;
    }
    "Pine/S0/Ability_Q" {
        Ability1 Ability Ability_Pine_Q_SeizeTrap;
        Ability1 Trap GameObject_Pine_Q_SeizeTrap;
        Ability1 Zone GameObject_Pine_Q_Tether_SphereExpansion;
        Ability1 Projectile Projectile_Pine_Q_TrapGrenade;
        Ability1 Projectile Projectile_Pine_Q_TrapGrenadeUnderhand;
    }
    "Pine/S0/Ability_X" {
        Ultimate Ability Ability_Pine_X_SelfBuffVers_Engineering;
    }
    "Rift/S0/Ability_4/BlackHole" {
        Grenade Ability Ability_Rift_4_BlackHole;
        Grenade Ability Ability_Rift_4_BlackHole_WorldTargeting;
        Grenade Zone GameObject_Rift_4_BlackHole;
    }
    "Rift/S0/Ability_E" {
        Ability2 Ability Ability_Rift_E_TransformRift_Smoke;
        Ability2 Ability Ability_Rift_E_TransformRift_Smoke_WorldTargeting;
        Ability2 Smoke GameObject_Rift_E_SmokeZone;
        Ability2 Smoke GameObject_Rift_E_SmokeZone_Fake;
    }
    "Rift/S0/Ability_Passive" {
        Passive Ability Ability_Rift_Passive_RiftCharges;
    }
    "Rift/S0/Ability_Q" {
        Ability1 Ability Ability_Rift_Q_FlashBurst;
        Ability1 Ability Ability_Rift_Q_FlashBurst_WorldTargeting;
        Ability1 Zone GameObject_Rift_Q_FlashBurst;
    }
    "Rift/S0/Ability_X" {
        Passive Ability Ability_Rift_X_WorldTargetingStart;
        Passive Deployable GameObject_Rift_X_Markers;
    }
    "Rift/S0/Ability_X/WorldTargeting" {
        Passive Ability Ability_Rift_X_WorldTargeting_EquipSlotOnSpawnedCharacter_Melee;
        Passive Ability Ability_Rift_X_WorldTargeting_EquipSlotOnSpawnedCharacter_Secondary;
        Passive Ability Ability_Rift_X_WorldTargeting_Unpossess;
        Passive AlternateForm Rift_TargetingForm_PC;
    }
    "Rift/S0/Ability_X/WorldTargeting/GlobalWall" {
        Ultimate Ability Ability_Rift_X_PlaceMarkers_WorldTargeting_GlobalWall;
        Ultimate Wall GameObject_Rift_X_GlobalWall;
    }
    "Sarge/S0/Ability_MapTargetSmoke" {
        Ability2 Ability Ability_Sarge_4_MapTargetSmoke_Production;
        Ability2 Manager GameObject_Sarge_4_SmokeManager_Production;
        Ability2 Smoke GameObject_Sarge_4_Smoke_ProductionNEW;
    }
    "Sarge/S0/Ability_Molotov" {
        Ability1 Ability Ability_Sarge_Q_Molotov_Production;
        Ability1 GroundZone Patch_Sarge_Q_Molotov_Production;
        Ability1 Projectile Projectile_Sarge_Q_Molotov_Production;
    }
    "Sarge/S0/Ability_OrbitalStrike" {
        Ultimate Ability Ability_Sarge_X_OrbitalStrike;
        Ultimate Zone GameObject_Sarge_X_OrbitalStrike_Production;
    }
    "Sarge/S0/Ability_SpeedStim" {
        Grenade Ability Ability_Sarge_E_SpeedStim;
        Grenade Zone GameObject_Sarge_E_SpeedStim;
        Grenade Projectile Projectile_Sarge_E_SpeedStim;
    }
    "Sequoia/S0/Ability_4" {
        Grenade Ability Ability_Sequoia_4_Wave;
        Grenade Wall GameObject_Sequoia_4_MovingCover;
        Grenade Wall GameObject_Sequoia_4_MovingCover_AltFireSlower;
        Grenade Wall GameObject_Sequoia_4_MovingCover_Slower;
    }
    "Sequoia/S0/Ability_E/WreckingBall" {
        Ability2 Ability Ability_Sequoia_E_WreckingBall;
        Passive Pickup GameObject_Sequoia_E_Orb;
        Ability2 AttachedEffect GameObject_Sequoia_E_Shield;
    }
    "Sequoia/S0/Ability_Q" {
        Ability1 Ability Ability_Sequoia_Q_FragileMissilePrototypeEquipped;
        Ability1 Warning GameObject_Sequoia_Q_FragileMissile_TrajectoryWarning;
        Ability1 Projectile Projectile_Sequoia_Q_FragileMissile;
    }
    "Sequoia/S0/Ability_X" {
        Ultimate Ability Ability_X_Sequoia_ArenaLineCapture;
        Ultimate Arena Actor_Sequoia_X_StandardArena;
        Ultimate Proxy Equippable_Sequoia_X_ArenaTeleport;
        Ultimate ArenaCover GameObject_Sequoia_X_ArenaCover;
        Ultimate Zone GameObject_Sequoia_X_LineCapture;
    }
    "Sequoia/S0/Passive" {
        Passive Ability Ability_Sequoia_Passive;
    }
    "Smonk" {
        Ability2 AlternateForm Smonk_PostDeath_PC;
    }
    "Smonk/S0/Ability_4/ReactiveArmor" {
        Grenade Ability Ability_Smonk_BFArmor_Reactive;
    }
    "Smonk/S0/Ability_E/MapTargetSmoke" {
        Ability2 Ability Ability_Smonk_E_MapTargetSmokeV2;
        Ability2 Ability Ability_Smonk_E_PostDeath;
        Ability2 Smoke GameObject_Smonk_NewSmoke;
        Ability2 Smoke GameObject_Smonk_NewSmoke_PDS;
    }
    "Smonk/S0/Ability_Q/DebuffKnife/DecayLauncher" {
        Ability1 Ability Ability_Q_Smonk_DebuffKnife;
        Ability1 Effect GameObject_Smonk_Q_DecayExplosion;
        Ability1 Projectile Projectile_Smonk_DecayNade;
    }
    "Smonk/S0/Ability_X/ReactiveRes" {
        Ultimate Ability Ability_Smonk_X_PostDeath_ReactiveResStart;
        Ultimate Ability Ability_Smonk_X_ReactiveRes_Engineering;
    }
    "Smonk/S0/Global/PostDeath" {
        Ability2 Proxy Equippable_Smonk_PostDeath_Unarmed;
    }
    "Sprinter/S0/Ability_4" {
        Grenade Ability Ability_Sprinter_4_Tunnel_Production;
        Grenade Wall GameObject_Sprinter_4_Tunnel;
        Grenade Projectile Projectile_Neon_C_Tunnel;
        Grenade Proxy Projectile_Neon_C_Tunnel_Cosmetic;
    }
    "Sprinter/S0/Ability_E" {
        Ability2 Ability Ability_Sprinter_E_Sprint_Production;
    }
    "Sprinter/S0/Ability_Q" {
        Ability1 Ability Ability_Sprinter_Q_GroundStrike_Production;
        Ability1 Zone GameObject_Sprinter_Q_ElectricSphere;
        Ability1 Projectile Projectile_Sprinter_4_GroundStrike;
    }
    "Sprinter/S0/Ability_X" {
        Ultimate Ability Ability_Sprinter_X_LightningGun_Production;
        Ultimate AbilityWeapon Gun_Sprinter_X_HeavyLightningGun_Production;
    }
    "Sprinter/S0/Passive" {
        Passive Ability Ability_Sprinter_Passive;
    }
    "Stealth/S0/Ability_4" {
        Grenade Ability Ability_Stealth_4_Decoy;
        Grenade Deployable GameObject_Stealth_DecoySpawner;
        Grenade Summon Pawn_Stealth_4_Decoy_V2;
    }
    "Stealth/S0/Ability_E" {
        Ability2 Ability Ability_Stealth_E_Teleport;
        Ability2 TeleportAnchor Pawn_Stealth_E_TeleporterMoving_FakeTP;
        Ability2 TeleportAnchor Pawn_Stealth_E_TeleporterStationary_FakeTP;
    }
    "Stealth/S0/Ability_Q" {
        Ability1 Ability Ability_Stealth_Q_BounceFlash;
        Ability1 Projectile Projectile_Stealth_Q_BounceFlash;
    }
    "Stealth/S0/Ability_X" {
        Ultimate Ability Ability_Stealth_X_Cloak_Equip;
    }
    "Terra/S0/Ability_4" {
        Grenade Ability Ability_Terra_C_TimeSlowGrenade;
        Grenade Effect GameObject_Terra_C_TimeSlowGrenade_Explosion;
        Grenade Projectile Projectile_Terra_C_TimeSlowGrenade;
    }
    "Terra/S0/Ability_E" {
        Ability2 Ability Ability_Terra_E_RewindTime;
        Ability2 TeleportAnchor GameObject_Terra_E_RewindTime_RewindTarget;
        Ability2 TeleportAnchor GameObject_Terra_E_Rewind_RewindTarget;
        Ability2 Proxy Projectile_Terra_E_RewindTime_ForObservers;
        Ability2 Proxy Projectile_Terra_E_Rewind_ForObservers;
    }
    "Terra/S0/Ability_Q" {
        Ability1 Ability Ability_Terra_Q_DoubleDash;
    }
    "Terra/S0/Ability_X" {
        Ultimate Ability Ability_Terra_X_DelayedBeam;
        Ultimate Zone GameObject_Terra_X_DelayedBeam_Beam;
        Ultimate Marker GameObject_Terra_X_DelayedBeam_CastBeacon;
    }
    "Thorne/S0/Ability_4" {
        Ability1 Ability Ability_Thorne_4_SlowField_Production;
        Ability1 GroundZone Patch_Thorne_4_SlowField_Production;
        Ability1 Projectile Projectile_Thorne_4_SlowFIeld_Production;
    }
    "Thorne/S0/Ability_E" {
        Grenade Ability Ability_Thorne_E_Wall_Fortifying;
        Grenade Wall GameObject_Thorne_E_Wall_Fortifying;
        Grenade Wall GameObject_Thorne_E_Wall_Segment_Fortifying;
    }
    "Thorne/S0/Ability_Q" {
        Ability2 Ability Ability_Thorne_Q_Heal_Production_New;
    }
    "Thorne/S0/Ability_X" {
        Ultimate Ability Ability_Thorne_X_Resurrect_Production;
    }
    "Vampire/S0/Ability_4" {
        Grenade Ability Ability_Vampire_4_NearsightAoE;
        Grenade Effect GameObject_Vampire_4_NearsightAOE_Source;
        Grenade Projectile Projectile_Vampire_4_NearsightAoE;
    }
    "Vampire/S0/Ability_E" {
        Ability2 Ability Ability_Vampire_E_Escape;
    }
    "Vampire/S0/Ability_Q" {
        Ability1 Ability Ability_Vampire_Q_Heal;
        Passive Pickup GameObject_Vampire_Q_Heal_HealPool_AutoActivate;
        Passive Pickup GameObject_Vampire_Q_Heal_HealPool_High;
    }
    "Vampire/S0/Ability_X" {
        Ultimate Ability Ability_Vampire_X_Frenzy;
    }
    "Vampire/S0/Passive" {
        Passive Ability Ability_Vampire_Passive;
    }
    "Wraith/S0/Ability_4" {
        Ability2 Ability Ability_Wraith_4_Smoke;
        Ability2 Projectile Projectile_Wraith_4_Smoke;
        Ability2 Smoke Zone_Wraith_4_Smoke;
    }
    "Wraith/S0/Ability_E" {
        Grenade Ability Ability_Wraith_E_ShortTeleport;
    }
    "Wraith/S0/Ability_Q" {
        Ability1 Ability Ability_Wraith_Q_NearsightMissile;
        Ability1 Warning GameObject_Wraith_Q_NearsightMissile_TrajectoryWarning;
        Ability1 Projectile Projectile_Wraith_Q_NearsightMissile;
    }
    "Wraith/S0/Ability_X" {
        Ultimate Ability Ability_Wraith_X_GlobalTeleport;
        Ultimate Warning Intention_Wraith_X_GlobalTeleport;
    }
    "Wushu/S0/Ability_4" {
        Grenade Ability Ability_Wushu_4_Smoke;
        Grenade Smoke GameObject_Wushu_4_SmokeZone;
        Grenade Projectile Projectile_Wushu_4_Smoke;
    }
    "Wushu/S0/Ability_E" {
        Ability2 Ability Ability_Wushu_E_Dash;
        Ability2 Ability Ability_Wushu_E_Dash_Production;
    }
    "Wushu/S0/Ability_Q" {
        Ability1 Ability Ability_Wushu_Q_CycloneBoost;
    }
    "Wushu/S0/Ability_X" {
        Ultimate Ability Ability_Wushu_X_Dagger_Production;
    }
    "Wushu/S0/Glide" {
        Passive Ability Ability_Wushu_Passive_Glide;
    }
}
