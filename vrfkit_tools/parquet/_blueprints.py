"""Published review labels grouped by character and slot.

Each binding maps a package relative to the character directory to an
actor category and optional persistent effect family. Explicit object names
retain observed package/object case differences.
"""

BINDINGS = {
    ('AggroBot', 'Ability1', 'Wingman'): (
        ('S0/Ability_Q/Ability_Q_Aggrobot_SeekerNade', 'ability', None),
        ('S0/Ability_Q/Pawn_Aggrobot_SeekerNade', 'summon', None),
        ('S0/ReclaimOrbs/GameObject_Aggrobot_Reclaim_Orb_SeekerNade', 'reclaim_orb', 'orb'),
        ('S0/ReclaimOrbs/GameObject_Aggrobot_Reclaim_Orb_SeekerNadePlantSuccessful', 'reclaim_orb', 'orb'),
    ),
    ('AggroBot', 'Ability2', 'Dizzy'): (
        ('S0/Ability_E/Ability_E_Aggrobot_DiscTurret', 'ability', None),
        ('S0/Ability_E/Projectile_Aggrobot_Zamboni_Rocket', 'projectile', None),
        ('S0/Ability_E/Projectile_E_Aggrobot_DiscTurret_PowerWave', 'projectile', None),
        ('S0/Ability_E/Projectile_E_Aggrobot_OrbSpawner', 'projectile', None),
        ('S0/ReclaimOrbs/GameObject_Aggrobot_Reclaim_Orb_Turret', 'reclaim_orb', 'orb'),
    ),
    ('AggroBot', 'Grenade', 'Mosh Pit'): (
        ('S0/Ability_4/Ability_Aggrobot_C_ExplodeyPatch', 'ability', None),
        ('S0/Ability_4/Patch_Aggrobot_C_ExplodeyPatch', 'ground_zone', 'damage_zone'),
        ('S0/Ability_4/Projectile_Aggrobot_C_ExplodeyPatch', 'projectile', 'damage_zone'),
        ('S0/ReclaimOrbs/GameObject_Aggrobot_Reclaim_Orb_ExplodeyPatch', 'reclaim_orb', 'orb'),
    ),
    ('AggroBot', 'Passive', 'Globule'): (
        ('S0/Passive/Ability_AggroBot_Passive', 'ability', None),
    ),
    ('AggroBot', 'Ultimate', 'Thrash'): (
        ('S0/Ability_X/Ability_Aggrobot_X_RollyExplosion', 'ability', None),
        ('S0/Ability_X/Ability_Pawn_Aggrobot_RollyExplodey', 'ability', None),
        ('S0/Ability_X/Pawn_Aggrobot_RollyPolly', 'controlled_pawn', None),
        ('S0/ReclaimOrbs/GameObject_Aggrobot_X_Reclaim_Orb', 'reclaim_orb', 'orb'),
    ),
    ('BountyHunter', 'Ability1', 'Seize'): (
        ('S0/Ability_Q/Ability_Q_BountyHunter_TetherDivebomb', 'ability', None),
        ('S0/Ability_Q/GameObject_Q_BountyHunter_Tether_SphereExpansion', 'zone', None),
        ('S0/Ability_Q/Projectile_Q_BountyHunter_TetherGrenade_SphereExpansion', 'projectile', None),
    ),
    ('BountyHunter', 'Ability2', 'Haunt'): (
        ('S0/Ability_E/Ability_E_BountyHunter_ReconDivebomb', 'ability', None),
        ('S0/Ability_E/GameObject_BountyHunter_E_LoSReveal_Source_Reactivate', 'deployable', 'recon'),
        ('S0/Ability_E/Projectile_E_BountyHunter_Divebomb', 'projectile', None),
    ),
    ('BountyHunter', 'Grenade', 'Prowler'): (
        ('S0/Ability_4/Ability_BountyHunter_4_WolfHoundBendable', 'ability', None),
        ('S0/Ability_4/Pawn_BountyHunter_4_WolfHound', 'summon', None),
    ),
    ('BountyHunter', 'Passive', 'Terror Trails'): (
        ('S0/Global/Trails/Path_BountyHunter_Trail', 'trail', None),
        ('S0/Passive/Ability_BountyHunter_Passive', 'ability', None),
    ),
    ('BountyHunter', 'Ultimate', 'Nightfall'): (
        ('S0/Ability_X/Ability_BountyHunter_X_WaveForm', 'ability', None),
        ('S0/Ability_X/GameObject_BountyHunter_X_WaveForm', 'zone', None),
    ),
    ('Breach', 'Ability1', 'Flashpoint'): (
        ('S0/Ability_Q/Ability_Breach_Q_Flash', 'ability', None),
        ('S0/Ability_Q/Projectile_Breach_Q_ThroughWalls_Flash', 'projectile', None),
    ),
    ('Breach', 'Ability2', 'Fault Line'): (
        ('S0/Ability_E/Ability_Breach_E_Fissure', 'ability', None),
        ('S0/Ability_E/GameObject_Breach_E_SweetSpotFissure', 'zone', None),
    ),
    ('Breach', 'Grenade', 'Aftershock'): (
        ('S0/Ability_4/Ability_Breach_4_FusionBlast', 'ability', None),
        ('S0/Ability_4/GameObject_Breach_4_FusionBlast', 'zone', None),
        ('S0/Ability_4/Projectile_Breach_4_FusionBlast', 'projectile', None),
    ),
    ('Breach', 'Ultimate', 'Rolling Thunder'): (
        ('S0/Ability_X/Ability_Breach_X_Shockwave', 'ability', None),
        ('S0/Ability_X/GameObject_Breach_X_Shockwave', 'zone', None),
    ),
    ('Cable', 'Ability1', 'Sonic Sensor'): (
        ('S0/Ability_Q/Ability_Cable_Q_SoundSensor', 'ability', None),
        ('S0/Ability_Q/GameObject_SoundSensor_SweetSpotFissure', 'zone', None),
        ('S0/Ability_Q/GameObject_StealthingTrap_SoundSensor', 'trap', 'trap'),
    ),
    ('Cable', 'Ability2', 'GravNet'): (
        ('S0/Ability_4/Ability_Cable_4_NetToss', 'ability', None),
        ('S0/Ability_4/GameObject_Cable_4_RemovableNet', 'attached_effect', None),
        ('S0/Ability_4/NetTossRemovableDebuff', 'proxy', None),
        ('S0/Ability_4/Patch_Cable_4_NetToss', 'ground_zone', 'slow'),
        ('S0/Ability_4/Patch_NetToss', 'ground_zone', 'slow'),
        ('S0/Ability_4/Projectile_Cable_4_NetToss', 'projectile', 'slow'),
        ('S0/Ability_4/Projectile_NetToss', 'projectile', 'slow'),
        ('S0/Ability_4/Projectile_NetToss_Underhand', 'projectile', 'slow'),
    ),
    ('Cable', 'Grenade', 'Barrier Mesh'): (
        ('S0/Ability_E/Ability_Cable_E_CableJam', 'ability', None),
        ('S0/Ability_E/GameObject_CableJamRoot', 'deployable', 'wall'),
        ('S0/Ability_E/GameObject_CableJam_CableDeployer_Precomputed', 'wall', 'wall'),
        ('S0/Ability_E/Projectile_CableJam_InAir', 'projectile', 'wall'),
    ),
    ('Cable', 'Ultimate', 'Annihilation'): (
        ('S0/Ability_X/Ability_Cable_X_FishingHook', 'ability', None),
        ('S0/Ability_X/Actor_FishingHook', 'projectile', None),
        ('S0/Ability_X/GameObject_FishingHook_BouncingTrajectoryWarning', 'warning', None),
        ('S0/Ability_X/GameObject_FishingHook_CageSphere', 'attached_effect', None),
        ('S0/Ability_X/GameObject_FishingHook_EndOfTrajectoryWarning', 'warning', None),
        ('S0/Ability_X/GameObject_MotherNode', 'proxy', None),
        ('S0/Ability_X/GameObject_Spline', 'proxy', None),
    ),
    ('Cashew', 'Ability1', 'Special Delivery'): (
        ('S0/Ability_Q/Ability_Cashew_Q_ShellShockGrenade', 'ability', None),
        ('S0/Ability_Q/GameObject_Cashew_Q_ShellShockGrenade', 'effect', None),
        ('S0/Ability_Q/Projectile_Cashew_Q_ShellShockGrenade', 'projectile', None),
        ('S0/Ability_Q/Projectile_Cashew_Q_ShellShockGrenade_Bounce', 'projectile', None),
    ),
    ('Cashew', 'Ability2', 'Guided Salvo'): (
        ('S0/Ability_E/AIPawn_Cashew_E_SeekingTargetMissile', 'projectile', None),
        ('S0/Ability_E/Ability_Cashew_E_Airstrike', 'ability', None),
        ('S0/Ability_E/GameObject_Cashew_E_AirStrikeMortar', 'effect', None),
        ('S0/Ability_E/GameObject_Cashew_E_Explosion', 'effect', None),
        ('S0/Ability_E/GameObject_Cashew_E_MapMissileMarker', 'warning', None),
        ('S0/Ability_E/GameObject_Cashew_E_MapMissileMarker_SecondRocket', 'warning', None),
    ),
    ('Cashew', 'Grenade', 'Stealth Drone'): (
        ('S0/Ability_4/Ability_Cashew_4_Spider_Abilities_SelfDestruct', 'ability', None),
        ('S0/Ability_4/Ability_Cashew_4_Spider_LockOn', 'ability', None),
        ('S0/Ability_4/GameObject_Cashew_4_SonarPing', 'zone', 'recon'),
        ('S0/Ability_4/Pawn_Cashew_4_Spider_LockOn', 'controlled_pawn', None),
    ),
    ('Cashew', 'Ultimate', 'Armageddon'): (
        ('S0/Ability_X/Ability_Cashew_X_Airstrike', 'ability', None),
        ('S0/Ability_X/GameObject_Cashew_X_Segment', 'zone', None),
        ('S0/Ability_X/GameObject_Cashew_X_SegmentManager', 'manager', None),
    ),
    ('Clay', 'Ability1', 'Blast Pack'): (
        ('S0/Ability_Q/Ability_Clay_Q_Satchel', 'ability', None),
        ('S0/Ability_Q/GameObject_Clay_Q_Explosion', 'effect', None),
        ('S0/Ability_Q/Projectile_Clay_Q_Satchel_Arming', 'projectile', None),
    ),
    ('Clay', 'Ability2', 'Paint Shells'): (
        ('S0/Ability_4/Ability_Clay_4_ClusterGrenade', 'ability', None),
        ('S0/Ability_4/Projectile_Clay_4_ProjectilePrimary', 'projectile', None),
        ('S0/Ability_4/Projectile_Clay_4_ProjectileSecondary', 'projectile', None),
        ('S0/Ability_4/Projectile_Clay_4_Projectile_Primary', 'projectile', None),
        ('S0/Ability_4/Projectile_Clay_4_Projectile_Secondary', 'projectile', None),
        ('S0/Ability_4/Projectile_Clay_4_Projectile_SecondarySpawner', 'projectile', None),
        ('S0/Ability_4/Projectile_Clay_4_SecondarySpawner', 'projectile', None),
    ),
    ('Clay', 'Grenade', 'Boom Bot'): (
        ('S0/Ability_E/Ability_Clay_E_Boomba', 'ability', None),
        ('S0/Ability_E/Pawn_Clay_E_Boomba', 'summon', None),
    ),
    ('Clay', 'Ultimate', 'Showstopper'): (
        ('S0/Ability_X/Ability_Clay_X_RocketLauncher', 'ability', None),
        ('S0/Ability_X/Projectile_Clay_X_Rocket', 'projectile', None),
    ),
    ('Deadeye', 'Ability1', 'Headhunter'): (
        ('S0/Ability_Q/Ability_Deadeye_Q_Pistol', 'ability', None),
        ('S0/Ability_Q/Gun/Gun_Deadeye_Q_Pistol', 'ability_weapon', None),
    ),
    ('Deadeye', 'Ability2', 'Rendezvous'): (
        ('S0/Ability_E/Ability_Deadeye_E_Teleporter_Tethers', 'ability', None),
        ('S0/Ability_E/GameObject_Deadeye_E_Teleporter_Tether', 'teleport_anchor', None),
    ),
    ('Deadeye', 'Grenade', 'Trademark'): (
        ('S0/Ability_4/Ability_Deadeye_4_Trap', 'ability', None),
        ('S0/Ability_4/GameObject_Deadeye_E_Trap', 'trap', 'trap'),
        ('S0/Ability_4/Patch_Deadeye_E_Slow_Large', 'ground_zone', 'slow'),
        ('S0/Ability_4/Projectile_Deadeye_4_Trap_Dart', 'projectile', 'trap'),
    ),
    ('Deadeye', 'Ultimate', 'Tour De Force'): (
        ('S0/Ability_X/Ability_Deadeye_X_Giantslayer_Prototype_DanPrototype', 'ability', None),
        ('S0/Ability_X/Gun_Giantslayer/Gun_Deadeye_X_Giantslayer_Prototype_FIreRatePrototype.Gun_Deadeye_X_Giantslayer_Prototype_FireRatePrototype_C', 'ability_weapon', None),
    ),
    ('Grenadier', 'Ability1', 'FLASH/drive'): (
        ('S0/Ability_4/Ability_Grenadier_C_Flash', 'ability', None),
        ('S0/Ability_4/Projectile_C_Grenadier_Flash', 'projectile', None),
        ('S0/Ability_4/Projectile_C_Grenadier_Flash_Underhand', 'projectile', None),
    ),
    ('Grenadier', 'Ability2', 'ZERO/point'): (
        ('S0/Ability_E/Ability_E_Grenadier_EMPKnife', 'ability', None),
        ('S0/Ability_E/Gameobject_Grenadier_E_SuppressionPulse', 'zone', None),
        ('S0/Ability_E/Projectile_Grenadier_E_SuppressionBlade', 'projectile', None),
    ),
    ('Grenadier', 'Grenade', 'FRAG/ment'): (
        ('S0/Ability_Q/Ability_Grenadier_Q_BasicSemtex', 'ability', None),
        ('S0/Ability_Q/Projectile_Grenadier_Q_SemtexBasic', 'projectile', None),
    ),
    ('Grenadier', 'Ultimate', 'NULL/cmd'): (
        ('S0/Ability_X/Ability_Grenadier_X_OverloadPulse', 'ability', None),
        ('S0/Ability_X/Gameobject_Grenadier_X_RechargeUsable', 'effect', None),
        ('S0/Ability_X/Gameobject_Grenadier_X_UltPulse', 'zone', None),
        ('S0/Ability_X/Gameobject_Grenadier_X_UltPulseManager', 'manager', None),
        ('S0/Ability_X/Grenadier_Recharge_Usable', 'proxy', None),
        ('S0/Ability_X/Item_Grenadier_X_RechargeUsable', 'proxy', None),
    ),
    ('Guide', 'Ability1', 'Trailblazer'): (
        ('S0/Ability_Q/Ability_Guide_Q_PossessableScout', 'ability', None),
        ('S0/Ability_Q/Ability_Guide_Q_PossessableScout_ScoutAbilities', 'ability', None),
        ('S0/Ability_Q/Pawn_Guide_Q_PossessableScout', 'controlled_pawn', 'recon'),
    ),
    ('Guide', 'Ability2', 'Guiding Light'): (
        ('S0/Ability_E/Ability_Guide_E_HawkFlash', 'ability', None),
        ('S0/Ability_E/GameObject_Guide_E_HawkFlash_FlashSource', 'effect', None),
        ('S0/Ability_E/Projectile_Guide_E_HawkFlash', 'projectile', None),
    ),
    ('Guide', 'Grenade', 'Regrowth'): (
        ('S0/Ability_4/Ability_Guide_4_Heal', 'ability', None),
        ('S0/Ability_4/GameObject_Guide_4_Heal_AOE', 'zone', None),
    ),
    ('Guide', 'Ultimate', 'Seekers'): (
        ('S0/Ability_X/Ability_Guide_X_Pack', 'ability', None),
        ('S0/Ability_X/Equippable_Guide_X_Pack_Attack', 'ability_weapon', None),
        ('S0/Ability_X/Equippable_PlaceholderDefault', 'ability_weapon', None),
        ('S0/Ability_X/Pawn_Guide_X_Pack', 'summon', None),
    ),
    ('Gumshoe', 'Ability1', 'Cyber Cage'): (
        ('S0/Ability_4/Ability_Gumshoe_4_CageTrap', 'ability', None),
        ('S0/Ability_4/Projectile_Gumshoe_4_CageTrap', 'projectile', 'trap'),
        ('S0/Ability_4/Zone_Gumshoe_4_Cage', 'smoke', 'smoke'),
        ('S0/Ability_Q/Ability_Gumshoe_Q_CageTrap', 'ability', None),
        ('S0/Ability_Q/GameObject_Gumshoe_Q_CageTrap', 'deployable', 'trap'),
        ('S0/Ability_Q/Projectile_Gumshoe_Q_CageTrap', 'projectile', 'trap'),
        ('S0/Ability_Q/Zone_Gumshoe_Q_Cage', 'smoke', 'smoke'),
    ),
    ('Gumshoe', 'Ability2', 'Spycam'): (
        ('S0/Ability_E/Ability_Gumshoe_E_Camera', 'ability', None),
        ('S0/Ability_E/Ability_Gumshoe_E_Camera_Dart', 'ability', None),
        ('S0/Ability_E/Ability_Gumshoe_E_UnpossessCamera', 'ability', None),
        ('S0/Ability_E/GameObject_RemovableObject_GumshoeTrackingDart', 'attached_effect', None),
        ('S0/Ability_E/Pawn_Gumshoe_E_PossessableCamera', 'controlled_pawn', 'recon'),
        ('S0/Ability_E/Projectile_Gumshoe_E_CameraTrackingDart', 'projectile', None),
        ('S0/Ability_Q/Ability_Gumshoe_Q_Camera', 'ability', None),
        ('S0/Ability_Q/Ability_Gumshoe_Q_Camera_Dart', 'ability', None),
        ('S0/Ability_Q/Ability_Gumshoe_Q_UnpossessCamera', 'ability', None),
        ('S0/Ability_Q/GameObject_RemovableObject_GumshoeTrackingDart', 'attached_effect', None),
        ('S0/Ability_Q/Pawn_Gumshoe_Q_PossessableCamera', 'controlled_pawn', 'recon'),
        ('S0/Ability_Q/Projectile_Gumshoe_Q_CameraTrackingDart', 'projectile', None),
    ),
    ('Gumshoe', 'Grenade', 'Trapwire'): (
        ('S0/Ability_4/Ability_Gumshoe_4_TripWire', 'ability', None),
        ('S0/Ability_4/GameObject_Gumshoe_4_TripWire', 'trap', 'trap'),
        ('S0/Ability_4/GameObject_Gumshoe_4_TripWire_SecondWire', 'trap', None),
        ('S0/Ability_E/Ability_Gumshoe_E_TripWire', 'ability', None),
        ('S0/Ability_E/GameObject_Gumshoe_E_TripWire', 'trap', 'trap'),
        ('S0/Ability_E/GameObject_Gumshoe_E_TripWire_SecondWire', 'trap', None),
    ),
    ('Gumshoe', 'Ultimate', 'Neural Theft'): (
        ('S0/Ability_X/Ability_Gumshoe_X_InterrogateV2', 'ability', None),
        ('S0/Ability_X/GameObject_Gumshoe_X_InterrogateHat', 'effect', None),
    ),
    ('Hunter', 'Ability1', 'Shock Bolt'): (
        ('S0/Ability_4/Ability_Hunter_4_BoltExplosive', 'ability', None),
        ('S0/Ability_4/AnimationUpdatePrototype/GameObject_Hunter_4_ExplosiveBolt_Explosion_PrototypeBalance', 'effect', None),
        ('S0/Ability_4/AnimationUpdatePrototype/Projectile_Hunter_4_ExplosiveBolt_PrototypeBalance', 'projectile', None),
        ('S0/Ability_4/GameObject_Hunter_4_ExplosiveBolt_Explosion', 'effect', None),
        ('S0/Ability_4/Projectile_Hunter_4_ExplosiveBolt', 'projectile', None),
    ),
    ('Hunter', 'Ability2', 'Recon Bolt'): (
        ('S0/Ability_Q/Ability_Hunter_Q_RevealBolt_Signature', 'ability', None),
        ('S0/Ability_Q/GameObject_Hunter_Q_SonarBolt', 'deployable', 'recon'),
        ('S0/Ability_Q/GameObject_Hunter_Q_SonarPing', 'zone', 'recon'),
        ('S0/Ability_Q/Projectile_Hunter_Q_RevealBolt', 'projectile', 'recon'),
    ),
    ('Hunter', 'Grenade', 'Owl Drone'): (
        ('S0/Ability_E/Drone/Ability_Hunter_E_DeployDrone', 'ability', None),
        ('S0/Ability_E/Drone/Ability_Hunter_E_Drone_Abilities', 'ability', None),
        ('S0/Ability_E/Drone/GameObject_Hunter_E_Drone_RevealDart', 'attached_effect', 'recon'),
        ('S0/Ability_E/Drone/Pawn_Hunter_E_Drone', 'controlled_pawn', 'recon'),
    ),
    ('Hunter', 'Ultimate', "Hunter's Fury"): (
        ('S0/Ability_X/Ability_Hunter_X_LaserMulti', 'ability', None),
    ),
    ('Iris', 'Ability1', 'Harmonize'): (
        ('S0/Ability_Q/Ability_Iris_Harmonize', 'ability', None),
    ),
    ('Iris', 'Ability2', 'Waveform'): (
        ('S0/Ability_E/Ability_Iris_E_MT_Smoke_Production', 'ability', None),
        ('S0/Ability_E/GameObject_Iris_E_Smoke', 'smoke', 'smoke'),
    ),
    ('Iris', 'Grenade', 'M-pulse'): (
        ('S0/Ability_4/Ability_Iris_Thumper', 'ability', None),
        ('S0/Ability_4/GameObject_Thumper_Concuss', 'effect', None),
        ('S0/Ability_4/GameObject_Thumper_ConcussPulse', 'effect', None),
        ('S0/Ability_4/GameObject_Thumper_Heal', 'effect', None),
        ('S0/Ability_4/Projectile_Thumper_Concuss', 'projectile', None),
        ('S0/Ability_4/Projectile_Thumper_Heal', 'projectile', None),
    ),
    ('Iris', 'Ultimate', 'Bassquake'): (
        ('S0/Ability_X/Ability_Iris_X_SonicWave', 'ability', None),
        ('S0/Ability_X/GameObject_Iris_X_SonicWave', 'zone', None),
        ('S0/Ability_X/SonicWave/Ability_Iris_X_SonicWave', 'ability', None),
        ('S0/Ability_X/SonicWave/GameObject_Iris_X_SonicWave', 'zone', None),
    ),
    ('Killjoy', 'Ability1', 'ALARMBOT'): (
        ('S0/Ability_Q/Ability_Killjoy_Q_Alarmbot', 'ability', None),
        ('S0/Ability_Q/Pawn_Killjoy_Q_StealthAlarmbot', 'summon', 'recon'),
    ),
    ('Killjoy', 'Ability2', 'TURRET'): (
        ('S0/Ability_E/Ability_Killjoy_E_Turret', 'ability', None),
        ('S0/Ability_E/Ability_Killjoy_E_TurretAttack', 'ability', None),
        ('S0/Ability_E/Pawn_Killjoy_E_Turret', 'summon', None),
    ),
    ('Killjoy', 'Grenade', 'Nanoswarm'): (
        ('S0/Ability_4/Ability_Killjoy_4_RemoteBees_MultiDetonate', 'ability', None),
        ('S0/Ability_4/GameObject_Killjoy_4_BeeSwarm_Damage', 'ground_zone', 'damage_zone'),
        ('S0/Ability_4/Projectile_Killjoy_4_RemoteBees_MultiDetonate', 'projectile', 'damage_zone'),
    ),
    ('Killjoy', 'Ultimate', 'Lockdown'): (
        ('S0/Ability_X/Ability_Killjoy_X_Bomb', 'ability', None),
        ('S0/Ability_X/GameObject_Killjoy_X_Bomb', 'deployable', None),
        ('S0/Ability_X/GameObject_Killjoy_X_Shockwave', 'zone', None),
    ),
    ('Mage', 'Ability1', 'High Tide'): (
        ('S0/Ability_Q/Ability_Mage_Q_Wall', 'ability', None),
        ('S0/Ability_Q/GameObject_Mage_Q_WallManager', 'wall', 'wall'),
        ('S0/Ability_Q/Projectile_Mage_Q_Wall', 'projectile', 'wall'),
    ),
    ('Mage', 'Ability2', 'Cove'): (
        ('S0/Ability_E/Ability_Mage_E_WorldSmoke', 'ability', None),
        ('S0/Ability_E/GameObject_Mage_E_WorldSmoke', 'smoke', 'smoke'),
        ('S0/Ability_E/Projectile_Mage_E_WorldSmoke', 'projectile', 'smoke'),
    ),
    ('Mage', 'Grenade', 'Storm Surge'): (
        ('S0/Ability_4/Ability_Mage_4_SplashGrenade', 'ability', None),
        ('S0/Ability_4/GameObject_Mage_4_SplashGrenade', 'effect', None),
        ('S0/Ability_4/Projectile_Mage_4_SplashGrenade', 'projectile', None),
    ),
    ('Mage', 'Ultimate', 'Reckoning'): (
        ('S0/Ability_X/Ability_Mage_X_Wave', 'ability', None),
        ('S0/Ability_X/GameObject_Mage_X_TidalWave', 'wall', 'wall'),
        ('S0/Ability_X/GameObject_Mage_X_TidalWave_Chunk', 'wall', 'wall'),
    ),
    ('Nox', 'Ability1', 'Shear'): (
        ('S0/Ability_Q/Ability_Nox_Wall', 'ability', None),
        ('S0/Ability_Q/GameObject_Nox_Wall', 'wall', 'wall'),
        ('S0/Ability_Q/GameObject_Nox_WallTrap', 'trap', 'trap'),
    ),
    ('Nox', 'Ability2', 'Arc Rose'): (
        ('S0/Ability_E/Ability_Nox_FlashTrap', 'ability', None),
        ('S0/Ability_E/GameObject_Nox_StealthingTrap_Flash_2', 'trap', 'trap'),
    ),
    ('Nox', 'Grenade', 'Razorvine'): (
        ('S0/Ability_4/Ability_Nox_BarbedWire', 'ability', None),
        ('S0/Ability_4/GameObject_Nox_BarbedWire', 'effect', 'damage_zone'),
        ('S0/Ability_4/Patch_Nox_BarbedWire', 'ground_zone', 'damage_zone'),
        ('S0/Ability_4/Projectile_Nox_BarbedWire', 'projectile', 'damage_zone'),
    ),
    ('Nox', 'Ultimate', 'Steel Garden'): (
        ('S0/Ability_X/Ability_Nox_DisarmPulse', 'ability', None),
        ('S0/Ability_X/Gameobject_Nox_DisarmPulse', 'zone', None),
    ),
    ('Pandemic', 'Ability1', 'Poison Cloud'): (
        ('S0/Ability_4/Ability_Pandemic_4_SmokeGrenade', 'ability', None),
        ('S0/Ability_4/GameObject_Pandemic_4_SmokeZone', 'smoke', 'smoke'),
        ('S0/Ability_4/Projectile_Pandemic_4_SmokeGrenade', 'projectile', 'smoke'),
    ),
    ('Pandemic', 'Ability2', 'Toxic Screen'): (
        ('S0/Ability_E/Ability_Pandemic_E_SmokeScreen', 'ability', None),
        ('S0/Ability_E/GameObject_Pandemic_E_SmokeScreenManager', 'manager', 'wall'),
        ('S0/Ability_E/Projectile_Pandemic_E_SmokeScreen_NoCollision', 'projectile', 'wall'),
    ),
    ('Pandemic', 'Grenade', 'Snake Bite'): (
        ('S0/Ability_Q/Ability_Pandemic_Q_AcidGrenade', 'ability', None),
        ('S0/Ability_Q/Patch_Pandemic_AcidMolotov_NewMolotov', 'ground_zone', 'damage_zone'),
        ('S0/Ability_Q/Projectile_Pandemic_Q_AcidGrenade', 'projectile', 'damage_zone'),
    ),
    ('Pandemic', 'Passive', 'Toxin'): (
        ('S0/Passive/Ability_Pandemic_Passive', 'ability', None),
    ),
    ('Pandemic', 'Ultimate', "Viper's Pit"): (
        ('S0/Ability_X/Ability_Pandemic_X_SmokeSite_New', 'ability', None),
        ('S0/Ability_X/Patch_Pandemic_X_Circular', 'ground_zone', 'smoke'),
    ),
    ('Paprika', 'Ability1', 'Flashbulb'): (
        ('S0/Ability_Q/Ability_Paprika_Q_RedirectFlash', 'ability', None),
        ('S0/Ability_Q/Projectile_Paprika_Q_RedirectFlash', 'projectile', None),
        ('S0/Ability_Q/Projectile_Paprika_Q_RedirectFlash_Underhand', 'projectile', None),
    ),
    ('Paprika', 'Ability2', 'Displacement'): (
        ('S0/Ability_E/Ability_Paprika_E_RedirectPull', 'ability', None),
        ('S0/Ability_E/GameObject_Paprika_E_RedirectPullArea', 'zone', None),
        ('S0/Ability_E/Projectile_Paprika_E_RedirectPull', 'projectile', None),
        ('S0/Ability_E/Projectile_Paprika_E_RedirectPull_Underhand', 'projectile', None),
    ),
    ('Paprika', 'Grenade', 'Flow'): (
        ('S0/Ability_4/Ability_Paprika_4_PullBlast', 'ability', None),
        ('S0/Ability_4/GameObject_Paprika_4_PullBlast', 'effect', None),
    ),
    ('Paprika', 'Passive', 'Telekinesis'): (
        ('S0/Passive/Ability_Paprika_Passive_Telekinesis', 'ability', None),
    ),
    ('Paprika', 'Ultimate', 'Suspension'): (
        ('S0/Ability_X/Ability_Paprika_X_FullBendPop', 'ability', None),
        ('S0/Ability_X/Actor_Paprika_X_ForceModuleProxy', 'proxy', None),
        ('S0/Ability_X/GameObject_Paprika_X_ForceProxyManager', 'manager', None),
        ('S0/Ability_X/GameObject_Paprika_X_LevitateZone', 'zone', None),
        ('S0/Ability_X/Projectile_Paprika_X_FullBendPop', 'projectile', None),
    ),
    ('Phoenix', 'Ability1', 'Hot Hands'): (
        ('S0/Ability_4/Production/Ability_Phoenix_4_Molotov_Production', 'ability', None),
        ('S0/Ability_4/Production/NewMolotov/Patch_Phoenix_MolotovFire', 'ground_zone', 'damage_zone'),
        ('S0/Ability_4/Production/Projectile_Phoenix_4_Molotov_Production', 'projectile', 'damage_zone'),
    ),
    ('Phoenix', 'Ability2', 'Curveball'): (
        ('S0/Ability_E/Production/Ability_Phoenix_E_FlareCurve_Production', 'ability', None),
        ('S0/Ability_E/Production/Projectile_Phoenix_E_FlareCurve_Synced', 'projectile', None),
        ('S0/Ability_E/Production/Projectile_Phoenix_E_FlareCurve_Synced_Right', 'projectile', None),
    ),
    ('Phoenix', 'Grenade', 'Blaze'): (
        ('S0/Ability_Q/Production/Ability_Phoenix_Q_FireballWall_Production', 'ability', None),
        ('S0/Ability_Q/Production/GameObject_Phoenix_Q_FlameWallManager_Production', 'wall', 'wall'),
        ('S0/Ability_Q/Production/Projectile_Phoenix_Q_FlameWall_ThroughWall', 'projectile', 'wall'),
    ),
    ('Phoenix', 'Passive', 'Inner Fire'): (
        ('S0/Passive_Fire/Ability_Phoenix_Passive', 'ability', None),
    ),
    ('Phoenix', 'Ultimate', 'Run it Back'): (
        ('S0/Ability_X/Production/Ability_Phoenix_X_SelfRes_Production', 'ability', None),
        ('S0/Ability_X/Production/GameObject_Phoenix_X_ResTarget_Production', 'marker', None),
    ),
    ('Pine', 'Ability1', 'Chokehold'): (
        ('S0/Ability_Q/Ability_Pine_Q_SeizeTrap', 'ability', None),
        ('S0/Ability_Q/GameObject_Pine_Q_SeizeTrap', 'trap', 'trap'),
        ('S0/Ability_Q/GameObject_Pine_Q_Tether_SphereExpansion', 'zone', None),
        ('S0/Ability_Q/Projectile_Pine_Q_TrapGrenade', 'projectile', 'trap'),
        ('S0/Ability_Q/Projectile_Pine_Q_TrapGrenadeUnderhand', 'projectile', 'trap'),
    ),
    ('Pine', 'Ability2', 'Interceptor'): (
        ('S0/Ability_E/Ability_Pine_E_RadEater', 'ability', None),
        ('S0/Ability_E/Pawn_Pine_E_RadEater', 'summon', None),
        ('S0/Ability_E/Projectile_Pine_E_RadEaterSpawner', 'projectile', None),
    ),
    ('Pine', 'Grenade', 'Crosscut'): (
        ('S0/Ability_4/Ability_Pine_4_UsableTP', 'ability', None),
        ('S0/Ability_4/GameObject_Pine_4_UsableTeleport', 'teleport_anchor', None),
    ),
    ('Pine', 'Ultimate', 'Evolution'): (
        ('S0/Ability_X/Ability_Pine_X_SelfBuffVers_Engineering', 'ability', None),
    ),
    ('Rift', 'Ability1', 'Nova Pulse'): (
        ('S0/Ability_Q/Ability_Rift_Q_FlashBurst', 'ability', None),
        ('S0/Ability_Q/Ability_Rift_Q_FlashBurst_WorldTargeting', 'ability', None),
        ('S0/Ability_Q/GameObject_Rift_Q_FlashBurst', 'zone', None),
    ),
    ('Rift', 'Ability2', 'Nebula'): (
        ('S0/Ability_E/Ability_Rift_E_TransformRift_Smoke', 'ability', None),
        ('S0/Ability_E/Ability_Rift_E_TransformRift_Smoke_WorldTargeting', 'ability', None),
        ('S0/Ability_E/GameObject_Rift_E_SmokeZone', 'smoke', 'smoke'),
        ('S0/Ability_E/GameObject_Rift_E_SmokeZone_Fake', 'smoke', 'smoke'),
    ),
    ('Rift', 'Grenade', 'Gravity Well'): (
        ('S0/Ability_4/BlackHole/Ability_Rift_4_BlackHole', 'ability', None),
        ('S0/Ability_4/BlackHole/Ability_Rift_4_BlackHole_WorldTargeting', 'ability', None),
        ('S0/Ability_4/BlackHole/GameObject_Rift_4_BlackHole', 'zone', None),
    ),
    ('Rift', 'Passive', 'Astral Form'): (
        ('S0/Ability_Passive/Ability_Rift_Passive_RiftCharges', 'ability', None),
        ('S0/Ability_X/Ability_Rift_X_WorldTargetingStart', 'ability', None),
        ('S0/Ability_X/GameObject_Rift_X_Markers', 'deployable', None),
        ('S0/Ability_X/WorldTargeting/Ability_Rift_X_WorldTargeting_EquipSlotOnSpawnedCharacter_Melee', 'ability', None),
        ('S0/Ability_X/WorldTargeting/Ability_Rift_X_WorldTargeting_EquipSlotOnSpawnedCharacter_Secondary', 'ability', None),
        ('S0/Ability_X/WorldTargeting/Ability_Rift_X_WorldTargeting_Unpossess', 'ability', None),
        ('S0/Ability_X/WorldTargeting/Rift_TargetingForm_PC', 'alternate_form', None),
    ),
    ('Rift', 'Ultimate', 'Cosmic Divide'): (
        ('S0/Ability_X/WorldTargeting/GlobalWall/Ability_Rift_X_PlaceMarkers_WorldTargeting_GlobalWall', 'ability', None),
        ('S0/Ability_X/WorldTargeting/GlobalWall/GameObject_Rift_X_GlobalWall', 'wall', 'wall'),
    ),
    ('Sarge', 'Ability1', 'Incendiary'): (
        ('S0/Ability_Molotov/Ability_Sarge_Q_Molotov_Production', 'ability', None),
        ('S0/Ability_Molotov/Patch_Sarge_Q_Molotov_Production', 'ground_zone', 'damage_zone'),
        ('S0/Ability_Molotov/Projectile_Sarge_Q_Molotov_Production', 'projectile', 'damage_zone'),
    ),
    ('Sarge', 'Ability2', 'Sky Smoke'): (
        ('S0/Ability_MapTargetSmoke/Ability_Sarge_4_MapTargetSmoke_Production', 'ability', None),
        ('S0/Ability_MapTargetSmoke/GameObject_Sarge_4_SmokeManager_Production', 'manager', None),
        ('S0/Ability_MapTargetSmoke/GameObject_Sarge_4_Smoke_ProductionNEW', 'smoke', 'smoke'),
    ),
    ('Sarge', 'Grenade', 'Stim Beacon'): (
        ('S0/Ability_SpeedStim/Ability_Sarge_E_SpeedStim', 'ability', None),
        ('S0/Ability_SpeedStim/GameObject_Sarge_E_SpeedStim', 'zone', None),
        ('S0/Ability_SpeedStim/Projectile_Sarge_E_SpeedStim', 'projectile', None),
    ),
    ('Sarge', 'Ultimate', 'Orbital Strike'): (
        ('S0/Ability_OrbitalStrike/Ability_Sarge_X_OrbitalStrike', 'ability', None),
        ('S0/Ability_OrbitalStrike/GameObject_Sarge_X_OrbitalStrike_Production', 'zone', 'damage_zone'),
    ),
    ('Sequoia', 'Ability1', 'Undercut'): (
        ('S0/Ability_Q/Ability_Sequoia_Q_FragileMissilePrototypeEquipped', 'ability', None),
        ('S0/Ability_Q/GameObject_Sequoia_Q_FragileMissile_TrajectoryWarning', 'warning', None),
        ('S0/Ability_Q/Projectile_Sequoia_Q_FragileMissile', 'projectile', None),
    ),
    ('Sequoia', 'Ability2', 'Double Tap'): (
        ('S0/Ability_E/WreckingBall/Ability_Sequoia_E_WreckingBall', 'ability', None),
        ('S0/Ability_E/WreckingBall/GameObject_Sequoia_E_Shield', 'attached_effect', None),
    ),
    ('Sequoia', 'Grenade', 'Contingency'): (
        ('S0/Ability_4/Ability_Sequoia_4_Wave', 'ability', None),
        ('S0/Ability_4/GameObject_Sequoia_4_MovingCover', 'wall', 'wall'),
        ('S0/Ability_4/GameObject_Sequoia_4_MovingCover_AltFireSlower', 'wall', 'wall'),
        ('S0/Ability_4/GameObject_Sequoia_4_MovingCover_Slower', 'wall', 'wall'),
    ),
    ('Sequoia', 'Passive', 'Focus'): (
        ('S0/Ability_E/WreckingBall/GameObject_Sequoia_E_Orb', 'pickup', 'orb'),
        ('S0/Passive/Ability_Sequoia_Passive', 'ability', None),
    ),
    ('Sequoia', 'Ultimate', 'Kill Contract'): (
        ('S0/Ability_X/Ability_X_Sequoia_ArenaLineCapture', 'ability', None),
        ('S0/Ability_X/Actor_Sequoia_X_StandardArena', 'arena', None),
        ('S0/Ability_X/Equippable_Sequoia_X_ArenaTeleport', 'proxy', None),
        ('S0/Ability_X/GameObject_Sequoia_X_ArenaCover', 'arena_cover', None),
        ('S0/Ability_X/GameObject_Sequoia_X_LineCapture', 'zone', None),
    ),
    ('Smonk', 'Ability1', 'Meddle'): (
        ('S0/Ability_Q/DebuffKnife/DecayLauncher/Ability_Q_Smonk_DebuffKnife', 'ability', None),
        ('S0/Ability_Q/DebuffKnife/DecayLauncher/GameObject_Smonk_Q_DecayExplosion', 'effect', 'damage_zone'),
        ('S0/Ability_Q/DebuffKnife/DecayLauncher/Projectile_Smonk_DecayNade', 'projectile', 'damage_zone'),
    ),
    ('Smonk', 'Ability2', 'Ruse'): (
        ('S0/Ability_E/MapTargetSmoke/Ability_Smonk_E_MapTargetSmokeV2', 'ability', None),
        ('S0/Ability_E/MapTargetSmoke/Ability_Smonk_E_PostDeath', 'ability', None),
        ('S0/Ability_E/MapTargetSmoke/GameObject_Smonk_NewSmoke', 'smoke', 'smoke'),
        ('S0/Ability_E/MapTargetSmoke/GameObject_Smonk_NewSmoke_PDS', 'smoke', 'smoke'),
        ('S0/Global/PostDeath/Equippable_Smonk_PostDeath_Unarmed', 'proxy', None),
        ('Smonk_PostDeath_PC', 'alternate_form', None),
    ),
    ('Smonk', 'Grenade', 'Pick-me-up'): (
        ('S0/Ability_4/ReactiveArmor/Ability_Smonk_BFArmor_Reactive', 'ability', None),
    ),
    ('Smonk', 'Ultimate', 'Not Dead Yet'): (
        ('S0/Ability_X/ReactiveRes/Ability_Smonk_X_PostDeath_ReactiveResStart', 'ability', None),
        ('S0/Ability_X/ReactiveRes/Ability_Smonk_X_ReactiveRes_Engineering', 'ability', None),
    ),
    ('Sprinter', 'Ability1', 'Relay Bolt'): (
        ('S0/Ability_Q/Ability_Sprinter_Q_GroundStrike_Production', 'ability', None),
        ('S0/Ability_Q/GameObject_Sprinter_Q_ElectricSphere', 'zone', None),
        ('S0/Ability_Q/Projectile_Sprinter_4_GroundStrike', 'projectile', None),
    ),
    ('Sprinter', 'Ability2', 'High Gear'): (
        ('S0/Ability_E/Ability_Sprinter_E_Sprint_Production', 'ability', None),
    ),
    ('Sprinter', 'Grenade', 'Fast Lane'): (
        ('S0/Ability_4/Ability_Sprinter_4_Tunnel_Production', 'ability', None),
        ('S0/Ability_4/GameObject_Sprinter_4_Tunnel', 'wall', 'wall'),
        ('S0/Ability_4/Projectile_Neon_C_Tunnel', 'projectile', 'wall'),
        ('S0/Ability_4/Projectile_Neon_C_Tunnel_Cosmetic', 'proxy', None),
    ),
    ('Sprinter', 'Passive', 'Battery'): (
        ('S0/Passive/Ability_Sprinter_Passive', 'ability', None),
    ),
    ('Sprinter', 'Ultimate', 'Overdrive'): (
        ('S0/Ability_X/Ability_Sprinter_X_LightningGun_Production', 'ability', None),
        ('S0/Ability_X/Gun_Sprinter_X_HeavyLightningGun_Production', 'ability_weapon', None),
    ),
    ('Stealth', 'Ability1', 'BLINDSIDE'): (
        ('S0/Ability_Q/Ability_Stealth_Q_BounceFlash', 'ability', None),
        ('S0/Ability_Q/Projectile_Stealth_Q_BounceFlash', 'projectile', None),
    ),
    ('Stealth', 'Ability2', 'GATECRASH'): (
        ('S0/Ability_E/Ability_Stealth_E_Teleport', 'ability', None),
        ('S0/Ability_E/Pawn_Stealth_E_TeleporterMoving_FakeTP', 'teleport_anchor', None),
        ('S0/Ability_E/Pawn_Stealth_E_TeleporterStationary_FakeTP', 'teleport_anchor', None),
    ),
    ('Stealth', 'Grenade', 'FAKEOUT'): (
        ('S0/Ability_4/Ability_Stealth_4_Decoy', 'ability', None),
        ('S0/Ability_4/GameObject_Stealth_DecoySpawner', 'deployable', None),
        ('S0/Ability_4/Pawn_Stealth_4_Decoy_V2', 'summon', None),
    ),
    ('Stealth', 'Ultimate', 'DIMENSIONAL DRIFT'): (
        ('S0/Ability_X/Ability_Stealth_X_Cloak_Equip', 'ability', None),
    ),
    ('Terra', 'Ability1', 'Lightspeed'): (
        ('S0/Ability_Q/Ability_Terra_Q_DoubleDash', 'ability', None),
    ),
    ('Terra', 'Ability2', 'Refract'): (
        ('S0/Ability_E/Ability_Terra_E_RewindTime', 'ability', None),
        ('S0/Ability_E/GameObject_Terra_E_RewindTime_RewindTarget', 'teleport_anchor', None),
        ('S0/Ability_E/GameObject_Terra_E_Rewind_RewindTarget', 'teleport_anchor', None),
        ('S0/Ability_E/Projectile_Terra_E_RewindTime_ForObservers', 'proxy', None),
        ('S0/Ability_E/Projectile_Terra_E_Rewind_ForObservers', 'proxy', None),
    ),
    ('Terra', 'Grenade', 'Saturate'): (
        ('S0/Ability_4/Ability_Terra_C_TimeSlowGrenade', 'ability', None),
        ('S0/Ability_4/GameObject_Terra_C_TimeSlowGrenade_Explosion', 'effect', 'slow'),
        ('S0/Ability_4/Projectile_Terra_C_TimeSlowGrenade', 'projectile', 'slow'),
    ),
    ('Terra', 'Ultimate', 'Convergent Paths'): (
        ('S0/Ability_X/Ability_Terra_X_DelayedBeam', 'ability', None),
        ('S0/Ability_X/GameObject_Terra_X_DelayedBeam_Beam', 'zone', None),
        ('S0/Ability_X/GameObject_Terra_X_DelayedBeam_CastBeacon', 'marker', None),
    ),
    ('Thorne', 'Ability1', 'Slow Orb'): (
        ('S0/Ability_4/Ability_Thorne_4_SlowField_Production', 'ability', None),
        ('S0/Ability_4/Patch_Thorne_4_SlowField_Production', 'ground_zone', 'slow'),
        ('S0/Ability_4/Projectile_Thorne_4_SlowFIeld_Production', 'projectile', 'slow'),
    ),
    ('Thorne', 'Ability2', 'Healing Orb'): (
        ('S0/Ability_Q/Ability_Thorne_Q_Heal_Production_New', 'ability', None),
    ),
    ('Thorne', 'Grenade', 'Barrier Orb'): (
        ('S0/Ability_E/Ability_Thorne_E_Wall_Fortifying', 'ability', None),
        ('S0/Ability_E/GameObject_Thorne_E_Wall_Fortifying', 'wall', 'wall'),
        ('S0/Ability_E/GameObject_Thorne_E_Wall_Segment_Fortifying', 'wall', 'wall'),
    ),
    ('Thorne', 'Ultimate', 'Resurrection'): (
        ('S0/Ability_X/Ability_Thorne_X_Resurrect_Production', 'ability', None),
    ),
    ('Vampire', 'Ability1', 'Devour'): (
        ('S0/Ability_Q/Ability_Vampire_Q_Heal', 'ability', None),
    ),
    ('Vampire', 'Ability2', 'Dismiss'): (
        ('S0/Ability_E/Ability_Vampire_E_Escape', 'ability', None),
    ),
    ('Vampire', 'Grenade', 'Leer'): (
        ('S0/Ability_4/Ability_Vampire_4_NearsightAoE', 'ability', None),
        ('S0/Ability_4/GameObject_Vampire_4_NearsightAOE_Source', 'effect', None),
        ('S0/Ability_4/Projectile_Vampire_4_NearsightAoE', 'projectile', None),
    ),
    ('Vampire', 'Passive', 'Vitality'): (
        ('S0/Ability_Q/GameObject_Vampire_Q_Heal_HealPool_AutoActivate', 'pickup', None),
        ('S0/Ability_Q/GameObject_Vampire_Q_Heal_HealPool_High', 'pickup', None),
        ('S0/Passive/Ability_Vampire_Passive', 'ability', None),
    ),
    ('Vampire', 'Ultimate', 'Empress'): (
        ('S0/Ability_X/Ability_Vampire_X_Frenzy', 'ability', None),
    ),
    ('Wraith', 'Ability1', 'Paranoia'): (
        ('S0/Ability_Q/Ability_Wraith_Q_NearsightMissile', 'ability', None),
        ('S0/Ability_Q/GameObject_Wraith_Q_NearsightMissile_TrajectoryWarning', 'warning', None),
        ('S0/Ability_Q/Projectile_Wraith_Q_NearsightMissile', 'projectile', None),
    ),
    ('Wraith', 'Ability2', 'Dark Cover'): (
        ('S0/Ability_4/Ability_Wraith_4_Smoke', 'ability', None),
        ('S0/Ability_4/Projectile_Wraith_4_Smoke', 'projectile', 'smoke'),
        ('S0/Ability_4/Zone_Wraith_4_Smoke', 'smoke', 'smoke'),
    ),
    ('Wraith', 'Grenade', 'Shrouded Step'): (
        ('S0/Ability_E/Ability_Wraith_E_ShortTeleport', 'ability', None),
    ),
    ('Wraith', 'Ultimate', 'From the Shadows'): (
        ('S0/Ability_X/Ability_Wraith_X_GlobalTeleport', 'ability', None),
        ('S0/Ability_X/Intention_Wraith_X_GlobalTeleport', 'warning', None),
    ),
    ('Wushu', 'Ability1', 'Updraft'): (
        ('S0/Ability_Q/Ability_Wushu_Q_CycloneBoost', 'ability', None),
    ),
    ('Wushu', 'Ability2', 'Tailwind'): (
        ('S0/Ability_E/Ability_Wushu_E_Dash', 'ability', None),
        ('S0/Ability_E/Ability_Wushu_E_Dash_Production', 'ability', None),
    ),
    ('Wushu', 'Grenade', 'Cloudburst'): (
        ('S0/Ability_4/Ability_Wushu_4_Smoke', 'ability', None),
        ('S0/Ability_4/GameObject_Wushu_4_SmokeZone', 'smoke', 'smoke'),
        ('S0/Ability_4/Projectile_Wushu_4_Smoke', 'projectile', 'smoke'),
    ),
    ('Wushu', 'Passive', 'Drift'): (
        ('S0/Glide/Ability_Wushu_Passive_Glide', 'ability', None),
    ),
    ('Wushu', 'Ultimate', 'Blade Storm'): (
        ('S0/Ability_X/Ability_Wushu_X_Dagger_Production', 'ability', None),
    ),
}
