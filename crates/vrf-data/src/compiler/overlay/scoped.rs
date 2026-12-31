//! Unaliased exact names. The same compatible checksum can select different
//! representations on different receivers, particularly ReplicatedMovement.

use super::*;

pub(super) fn register(db: &mut Overlay) {
    states(db);
    round_events(db);
    movement(db);
    characters(db);
    effects(db);
    for (path, name, crc, ty) in [
        (
            "NetworkedRandomNumberGeneratorComponent",
            "AuthInitialRandomSeed",
            1366626417,
            Int32,
        ),
        (
            "AresAbilitySystemComponent",
            "AvatarActor",
            1829222345,
            ObjectNetGuid,
        ),
        (
            "AresAbilitySystemComponent",
            "OwnerActor",
            3069409379,
            ObjectNetGuid,
        ),
        (
            "MapTargetingStateComponent:MulticastRespondToValidSingleMapClick",
            "ClickedLocation",
            975869058,
            VectorDouble,
        ),
        (
            "MapTargetingStateComponent",
            "CursorWorldLocation",
            3280594315,
            VectorDouble,
        ),
        (
            "DamageableComponent:MulticastNotifyDamage_Base",
            "DamageIconOverride",
            434003909,
            Byte,
        ),
        (
            "DamageableComponent:MulticastNotifyDamage_Point",
            "DamageIconOverride",
            3769672885,
            Byte,
        ),
        (
            "DamageableComponent:MulticastNotifyOverhealDecay",
            "DecayCauser",
            3648603088,
            ObjectNetGuid,
        ),
        (
            "DamageableComponent:MulticastNotifyHeal",
            "HealCauser",
            546618027,
            ObjectNetGuid,
        ),
        (
            "FiniteSpeedMovementComponent",
            "NumCollisions",
            4158096383,
            UInt32,
        ),
        (
            "ForceModuleManagerComponent:NetMulticastApplyForceModule",
            "Duration",
            1815021954,
            Float,
        ),
        (
            "ForceModuleManagerComponent:NetMulticastApplyForceModule",
            "Source",
            1966913909,
            ObjectNetGuid,
        ),
        (
            "ShooterGameState:MulticastUpdateServerPerformanceInfo",
            "ServerFrameTimeMs",
            1136026074,
            Float,
        ),
        (
            "EffectManagerComponent:ReplayRecordOneShotEffect",
            "TimeStamp",
            799335084,
            Float,
        ),
        (
            "EffectManagerComponent:ReplayRecordOneShotEffect",
            "bLocalOnly",
            1684335163,
            Bool,
        ),
        (
            "CorpseExploitationComponent",
            "bCanBeExploited",
            2677864857,
            Bool,
        ),
        (
            "ShooterCharacter:ClientResetRemoteMovementPrediction",
            "isPossess",
            3522099335,
            Bool,
        ),
    ] {
        db.scope(&native(path), name, crc, ty);
    }
    for method in ["MulticastNotifyOverhealDecay", "MulticastNotifyHeal"] {
        let group = native(&format!("DamageableComponent:{method}"));
        db.scope(&group, "EventInstigator", 3087885251, ObjectNetGuid);
        db.scope(&group, "EventInstigatorPawn", 3901949544, ObjectNetGuid);
    }
    for (name, crc, ty) in [
        ("Character", 3546095736, ObjectNetGuid),
        ("LifeChangeEventIndex", 4106646596, Int32),
        ("NetTimestamp", 80663166, Float),
        ("RespawnNumber", 3939115845, Int32),
        ("bAliveOnServer", 4168057455, Bool),
    ] {
        db.scope(
            &native("DamageableComponent:MulticastSectionLifeChange"),
            name,
            crc,
            ty,
        );
    }
}

fn round_events(db: &mut Overlay) {
    // Power-of-two bounds consume exactly the declared number of bits.
    // Omitted RPC arguments have no scalar row and acquire no default.
    const CODE3: FieldType = SerializedInt { max: 8 };
    db.project(
        &game("GameModes/Bomb/PlantedBomb:MulticastBeep"),
        "BombTickState",
        1266963872,
        CODE3,
        None,
    );
    db.project(
        &native("ShooterGameState:MulticastEndRound"),
        "Type",
        3239582843,
        CODE3,
        None,
    );
    db.project(
        &native("ShooterGameState:MulticastEnterPlayspace"),
        "NewPlayspace",
        2470654279,
        ObjectNetGuid,
        None,
    );
    let window = game("Interactable/WindowShield:PlayDoorSounds");
    db.project(&window, "New State", 330103867, CODE3, None);
    db.project(&window, "Old State", 1474932876, CODE3, None);
    db.project(&window, "isMoveTo", 323528737, Bool, None);
    let team = native("BaseTeamState");
    db.project(&team, "Wins", 1645329855, Int32, None);
    db.project(&team, "Points", 438473869, Int32, None);
    db.project(
        &game("GameModes/Bomb/BombGameState"),
        "LocalDisplayRemainingTime",
        1539086331,
        Float,
        None,
    );
    db.project(
        &game("GameModes/Bomb/BombPlayerState"),
        "B",
        2260609057,
        SerializedInt { max: 256 },
        Some(59),
    );
}

fn states(db: &mut Overlay) {
    const PREFIX: &str = "GameModes/_Development/Swiftplay_EndOfRoundCredits/Swiftplay_EoRCredits";
    for player in [
        game("GameModes/Bomb/BombPlayerState"),
        game(&format!("{PREFIX}_PlayerState")),
    ] {
        for (word, crc) in [
            ("A", 988169428),
            ("B", 943211507),
            ("C", 965590766),
            ("D", 1032080829),
        ] {
            db.scope(&player, word, crc, UInt32);
        }
        for crc in [
            379198054, 1496132153, 1616558706, 1791482677, 2893950696, 3408280827, 3409458939,
            3944193776,
        ] {
            db.scope(&player, "B", crc, Byte);
        }
    }
    for path in [
        game("GameModes/Bomb/BombGameState"),
        game(&format!("{PREFIX}_GameState")),
    ] {
        db.scope(&path, "ActiveSlowTimeEffects", 1807371052, Bool);
        db.project(&path, "bIsStoreEnabled", 2088896265, Bool, None);
        db.project(&path, "GameStateHUDConfig", 1566030155, ObjectNetGuid, None);
        db.scope(&path, "LossStreakTeam", 22256526, ObjectNetGuid);
        db.scope(&path, "OverrideMatchTimerText", 4004484071, FTextTree);
        db.scope(&path, "ShouldOverrideMatchTimer", 2889152318, Bool);
    }
    db.scope(
        &game("GameModes/Bomb/BombGameState"),
        "CurrentLossStreak",
        1863385026,
        Int32,
    );
    for directory in ["", "Ceremonies/"] {
        for (ceremony, field, crc) in [
            ("Thrifty", "SalvagingTeam", 936511401),
            ("Closer", "CloserPlayer", 951985780),
            ("Clutch", "ClutchPlayer", 829915424),
            ("Flawless", "FlawlessTeam", 3355379499),
            ("TeamAce", "TeamAcingTeam", 1655581842),
            ("Default", "", 0),
        ] {
            let path = game(&format!("{directory}{ceremony}Ceremony"));
            db.scope(&path, "bShouldDisplayCeremony", 2636440541, Bool);
            if crc != 0 {
                db.scope(&path, field, crc, ObjectNetGuid);
            }
            if ceremony == "Thrifty" {
                db.scope(
                    &path,
                    "BlueTeamStartingAvgInventoryValue",
                    2511444522,
                    Int32,
                );
                db.scope(&path, "RedTeamStartingAvgInventoryValue", 1159482238, Int32);
            }
        }
    }
    db.scope(
        &game("UI/InGame/HUD/Ceremonies/AceCeremony"),
        "bShouldDisplayCeremony",
        2636440541,
        Bool,
    );
}

fn movement(db: &mut Overlay) {
    let mut add =
        |asset: &str, ty| db.scope(&character(asset), "ReplicatedMovement", 2749104612, ty);
    for path in [
        "BountyHunter/S0/Ability_Q/Projectile_Q_BountyHunter_TetherGrenade_SphereExpansion",
        "Breach/S0/Ability_4/Projectile_Breach_4_FusionBlast",
        "Breach/S0/Ability_Q/Projectile_Breach_Q_ThroughWalls_Flash",
        "Cable/S0/Ability_4/Projectile_Cable_4_NetToss",
        "Cable/S0/Ability_4/Projectile_NetToss",
        "Cable/S0/Ability_4/Projectile_NetToss_Underhand",
        "Cable/S0/Ability_E/Projectile_CableJam_InAir",
        "Cashew/S0/Ability_Q/Projectile_Cashew_Q_ShellShockGrenade",
        "Cashew/S0/Ability_Q/Projectile_Cashew_Q_ShellShockGrenade_Bounce",
        "Cashew/S0/Ability_X/GameObject_Cashew_X_SegmentManager",
        "Clay/S0/Ability_4/Projectile_Clay_4_ProjectilePrimary",
        "Clay/S0/Ability_4/Projectile_Clay_4_ProjectileSecondary",
        "Clay/S0/Ability_4/Projectile_Clay_4_Projectile_Primary",
        "Clay/S0/Ability_4/Projectile_Clay_4_Projectile_Secondary",
        "Clay/S0/Ability_4/Projectile_Clay_4_Projectile_SecondarySpawner",
        "Clay/S0/Ability_4/Projectile_Clay_4_SecondarySpawner",
        "Clay/S0/Ability_Q/Projectile_Clay_Q_Satchel_Arming",
        "Clay/S0/Ability_X/Projectile_Clay_X_Rocket",
        "Deadeye/S0/Ability_4/Projectile_Deadeye_4_Trap_Dart",
        "Grenadier/S0/Ability_4/Projectile_C_Grenadier_Flash",
        "Grenadier/S0/Ability_4/Projectile_C_Grenadier_Flash_Underhand",
        "Grenadier/S0/Ability_E/Gameobject_Grenadier_E_SuppressionPulse",
        "Grenadier/S0/Ability_E/Projectile_Grenadier_E_SuppressionBlade",
        "Grenadier/S0/Ability_Q/Projectile_Grenadier_Q_SemtexBasic",
        "Gumshoe/S0/Ability_E/Projectile_Gumshoe_E_CameraTrackingDart",
        "Gumshoe/S0/Ability_Q/Projectile_Gumshoe_Q_CameraTrackingDart",
        "Gumshoe/S0/Ability_Q/Zone_Gumshoe_Q_Cage",
        "Hunter/S0/Ability_4/AnimationUpdatePrototype/Projectile_Hunter_4_ExplosiveBolt_PrototypeBalance",
        "Iris/S0/Ability_4/GameObject_Thumper_Concuss",
        "Iris/S0/Ability_4/GameObject_Thumper_Heal",
        "Iris/S0/Ability_4/Projectile_Thumper_Concuss",
        "Iris/S0/Ability_4/Projectile_Thumper_Heal",
        "Killjoy/S0/Ability_4/Projectile_Killjoy_4_RemoteBees_MultiDetonate",
        "Mage/S0/Ability_4/Projectile_Mage_4_SplashGrenade",
        "Mage/S0/Ability_E/Projectile_Mage_E_WorldSmoke",
        "Nox/S0/Ability_4/Projectile_Nox_BarbedWire",
        "Pandemic/S0/Ability_4/Projectile_Pandemic_4_SmokeGrenade",
        "Pandemic/S0/Ability_Q/Projectile_Pandemic_Q_AcidGrenade",
        "Paprika/S0/Ability_X/Projectile_Paprika_X_FullBendPop",
        "Phoenix/S0/Ability_4/Production/Projectile_Phoenix_4_Molotov_Production",
        "Phoenix/S0/Ability_E/Production/Projectile_Phoenix_E_FlareCurve_Synced",
        "Phoenix/S0/Ability_E/Production/Projectile_Phoenix_E_FlareCurve_Synced_Right",
        "Pine/S0/Ability_E/Projectile_Pine_E_RadEaterSpawner",
        "Pine/S0/Ability_Q/Projectile_Pine_Q_TrapGrenade",
        "Pine/S0/Ability_Q/Projectile_Pine_Q_TrapGrenadeUnderhand",
        "Sarge/S0/Ability_Molotov/Projectile_Sarge_Q_Molotov_Production",
        "Sarge/S0/Ability_SpeedStim/Projectile_Sarge_E_SpeedStim",
        "Sequoia/S0/Ability_Q/Projectile_Sequoia_Q_FragileMissile",
        "Sprinter/S0/Ability_4/Projectile_Neon_C_Tunnel_Cosmetic",
        "Sprinter/S0/Ability_Q/Projectile_Sprinter_4_GroundStrike",
        "Stealth/S0/Ability_Q/Projectile_Stealth_Q_BounceFlash",
        "Thorne/S0/Ability_4/Projectile_Thorne_4_SlowFIeld_Production",
    ] {
        add(path, MOVEMENT);
    }
    for path in [
        "BountyHunter/S0/Ability_4/Pawn_BountyHunter_4_WolfHound",
        "Cashew/S0/Ability_E/AIPawn_Cashew_E_SeekingTargetMissile",
        "Clay/S0/Ability_E/Pawn_Clay_E_Boomba",
        "Guide/S0/Ability_X/Pawn_Guide_X_Pack",
        "Killjoy/S0/Ability_E/Pawn_Killjoy_E_Turret",
        "Killjoy/S0/Ability_Q/Pawn_Killjoy_Q_StealthAlarmbot",
        "Pine/S0/Ability_E/Pawn_Pine_E_RadEater",
        "Stealth/S0/Ability_4/Pawn_Stealth_4_Decoy_V2",
        "Stealth/S0/Ability_E/Pawn_Stealth_E_TeleporterMoving_FakeTP",
        "Stealth/S0/Ability_E/Pawn_Stealth_E_TeleporterStationary_FakeTP",
    ] {
        add(path, PRECISE);
    }
    for path in [
        "Cashew/S0/Ability_E/GameObject_Cashew_E_AirStrikeMortar",
        "Gumshoe/S0/Ability_4/Zone_Gumshoe_4_Cage",
        "Iris/S0/Ability_E/GameObject_Iris_E_Smoke",
    ] {
        add(
            path,
            StationaryRepMovement {
                location: RoundWholeNumber,
            },
        );
    }
    add(
        "Paprika/S0/Ability_X/Actor_Paprika_X_ForceModuleProxy",
        RepMovement {
            rotation: ShortComponents,
            location: RoundWholeNumber,
        },
    );
    for asset in [
        "E/Projectile_Paprika_E_RedirectPull",
        "Q/Projectile_Paprika_Q_RedirectFlash",
    ] {
        for suffix in ["", "_Underhand"] {
            let path = character(&format!("Paprika/S0/Ability_{asset}{suffix}"));
            db.scope(&path, "ReplicatedMovement", 2749104612, MOVEMENT);
            db.scope(&path, "Selected Point", 2469525580, VectorDouble);
        }
    }
}

fn characters(db: &mut Overlay) {
    for path in [
        "AggroBot/S0/Ability_4/Patch_Aggrobot_C_ExplodeyPatch",
        "Cable/S0/Ability_4/Patch_Cable_4_NetToss",
        "Cable/S0/Ability_4/Patch_NetToss",
        "Deadeye/S0/Ability_4/Patch_Deadeye_E_Slow_Large",
        "Pandemic/S0/Ability_Q/Patch_Pandemic_AcidMolotov_NewMolotov",
        "Phoenix/S0/Ability_4/Production/NewMolotov/Patch_Phoenix_MolotovFire",
        "Sarge/S0/Ability_Molotov/Patch_Sarge_Q_Molotov_Production",
    ] {
        db.scope(&character(path), "Has Succesfully Hit", 1717661931, Bool);
    }
    for path in [
        "Cable/S0/Ability_4/GameObject_Cable_4_RemovableNet",
        "Cable/S0/Ability_4/NetTossRemovableDebuff",
        "Gumshoe/S0/Ability_E/GameObject_RemovableObject_GumshoeTrackingDart",
        "Gumshoe/S0/Ability_Q/GameObject_RemovableObject_GumshoeTrackingDart",
        "Hunter/S0/Ability_E/Drone/GameObject_Hunter_E_Drone_RevealDart",
    ] {
        db.scope(&character(path), "Target", 2924225553, ObjectNetGuid);
    }
    for path in [
        "Hunter/S0/Ability_4/Projectile_Hunter_4_ExplosiveBolt",
        "Hunter/S0/Ability_Q/Projectile_Hunter_Q_RevealBolt",
        "Hunter/S0/Ability_4/AnimationUpdatePrototype/Projectile_Hunter_4_ExplosiveBolt_PrototypeBalance",
    ] {
        db.scope(&character(path), "TrailPosition", 3110715024, VectorDouble);
    }
    for (name, crc, ty, first, second) in [
        (
            "CharacterLocation",
            3040835906,
            VectorDouble,
            "Breach/S0/Ability_E/GameObject_Breach_E_SweetSpotFissure",
            "Cable/S0/Ability_Q/GameObject_SoundSensor_SweetSpotFissure",
        ),
        (
            "Charge",
            4180852283,
            Double,
            "Breach/S0/Ability_4/GameObject_Breach_4_FusionBlast",
            "Breach/S0/Ability_4/Projectile_Breach_4_FusionBlast",
        ),
        (
            "DefaultToTargetViewModeTargeting",
            3409090095,
            Bool,
            "Mage/S0/Ability_E/Ability_Mage_E_WorldSmoke",
            "Wraith/S0/Ability_4/Ability_Wraith_4_Smoke",
        ),
        (
            "DeployedActor",
            2740089937,
            ObjectNetGuid,
            "Killjoy/S0/Ability_E/Ability_Killjoy_E_Turret",
            "Killjoy/S0/Ability_Q/Ability_Killjoy_Q_Alarmbot",
        ),
        (
            "IsActivated",
            1939830999,
            Bool,
            "States/ActivatableActorComponent",
            "States/ActivatableActor_Selectable_Component",
        ),
        (
            "IsPossessed",
            1066899736,
            Bool,
            "Rift/S0/Ability_X/WorldTargeting/Rift_PossessableActorComponent",
            "States/PossessableActorComponent",
        ),
        (
            "Seeking Missile Actor",
            1905883563,
            ObjectNetGuid,
            "Cashew/S0/Ability_E/GameObject_Cashew_E_MapMissileMarker",
            "Cashew/S0/Ability_E/GameObject_Cashew_E_MapMissileMarker_SecondRocket",
        ),
    ] {
        for path in [first, second] {
            db.scope(&character(path), name, crc, ty);
        }
    }
    for path in [
        "Gumshoe/S0/Ability_E/Pawn_Gumshoe_E_PossessableCamera",
        "Gumshoe/S0/Ability_Q/Pawn_Gumshoe_Q_PossessableCamera",
    ] {
        db.scope(&character(path), "IsDeployed", 2029268412, Bool);
        db.scope(&character(path), "Possessed", 2181339745, Bool);
    }
    for path in [
        "Sequoia/S0/Ability_Q/Ability_Sequoia_Q_FragileMissilePrototypeEquipped",
        "Wraith/S0/Ability_Q/Ability_Wraith_Q_NearsightMissile",
    ] {
        db.scope(&character(path), "Projectile", 2321996340, ObjectNetGuid);
        db.scope(&character(path), "WarningActor", 475466788, ObjectNetGuid);
    }
    let missile = character("Cashew/S0/Ability_E/AIPawn_Cashew_E_SeekingTargetMissile");
    db.scope(&missile, "EndingStrikeLocation", 1641873608, VectorDouble);
    db.scope(&missile, "IsCurrentlyDoingInitialFlyOut", 1136330846, Bool);
    db.scope(&missile, "RocketIndex", 244340520, Int32);
    let bot = character("Killjoy/S0/Ability_Q/Pawn_Killjoy_Q_StealthAlarmbot");
    db.scope(&bot, "IsArmed", 3166326863, Bool);
    db.scope(&bot, "IsBurrowed", 2671071791, Bool);
    for (path, name, crc, ty) in [
        (
            "Sequoia/S0/Ability_X/Actor_Sequoia_X_StandardArena",
            "AssignedPlayspace",
            2379229353,
            ObjectNetGuid,
        ),
        (
            "Breach/S0/Ability_4/Projectile_Breach_4_FusionBlast",
            "ChargeDistance",
            261706910,
            Double,
        ),
        (
            "Global/ChargedProjectileTargeting/Comp_Equippable_Charged",
            "CurrentCharge",
            1908355023,
            Double,
        ),
        (
            "States/Contexts/FloatTransitionContext",
            "Float",
            3878297219,
            Double,
        ),
        (
            "Iris/S0/Ability_4/Ability_Iris_Thumper",
            "Is State Concuss",
            501730740,
            Bool,
        ),
        (
            "Thorne/S0/Ability_E/GameObject_Thorne_E_Wall_Segment_Fortifying",
            "IsAlive_0",
            445799890,
            Bool,
        ),
        (
            "Clay/S0/Ability_E/Pawn_Clay_E_Boomba",
            "bAIControlled",
            2583701026,
            Bool,
        ),
        (
            "States/Contexts/EquipRequestTransitionContext",
            "TargetEquippable",
            4028634209,
            ObjectNetGuid,
        ),
    ] {
        db.scope(&character(path), name, crc, ty);
    }
}

fn effects(db: &mut Overlay) {
    let core = game("Equippables/Finishers/_Core/FXC_Finisher_Destructible");
    let water =
        game("Equippables/Finishers/WaterBlaster/Functions/FXC_WaterBlaster_Finisher_Destructible");
    for group in [&core, &water] {
        db.scope(group, "Bubble_Destroy_Audio", 945042264, ObjectNetGuid);
        db.scope(group, "Collision Offset Position", 4217858995, VectorDouble);
        db.scope(group, "Hidden in Game", 6924581, Bool);
        db.scope(group, "VFX Offset Position", 470315408, VectorDouble);
    }
    db.scope(&core, "Enable Rotate around Axis", 3404560428, Bool);
    db.scope(&core, "Rotate Axis Location", 2055764079, VectorDouble);
    db.scope(&core, "Rotate Offset", 3642914479, Double);
    db.scope(&core, "Rotate Speed", 6804471, Double);
    db.scope(
        &game("Equippables/Finishers/Rogue/Desturctible/FXC_Rogue_Finisher_Destructible"),
        "Hidden in Game",
        6924581,
        Bool,
    );
    let ninja = game("Equippables/Finishers/Ninja/Finisher_Ninja_Destructible");
    for (name, crc) in [
        ("VFX_Destroy", 1424672044),
        ("VFX_Duration_Ground", 2949030953),
        ("VFX_Duration_Water", 2234578776),
        ("VFX_Ground", 2642729003),
        ("VFX_Spawn", 1816143426),
    ] {
        db.scope(&ninja, name, crc, ObjectNetGuid);
    }
    let effect = game("Personalization/Prototypes/OnKillEffect_Base");
    db.scope(&effect, "Victim FXC", 3224851082, ObjectNetGuid);
    db.scope(&effect, "VictimFXC_Planted", 3421571079, ObjectNetGuid);
    for path in [
        "Environment/Breakables/Rockman/BP_Breakable_Simple_Rockman",
        "Environment/Rook/VFX/Breakables/BP_Breakable_Simple_Saltman_Helmet",
    ] {
        db.scope(&game(path), "Destroyed", 1997410783, Bool);
    }
    for (name, crc, ty) in [
        ("GameplayStartTime", 422586278, Double),
        ("HasPlayed", 1537044997, Bool),
        ("IsDisabled", 2206903017, Bool),
        ("LastUsedTime", 1443783453, Double),
        ("LeverDown", 3871083543, Bool),
    ] {
        db.scope(&game("Interactable/Switch_BlackMarket_2"), name, crc, ty);
    }
}
