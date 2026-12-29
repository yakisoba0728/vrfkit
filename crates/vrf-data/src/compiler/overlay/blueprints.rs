use super::*;

pub(super) fn register(db: &mut Overlay) {
    pawns(db);
    abilities(db);
    weapons(db);
    game_modes(db);
    fields!(db,game("Abilities/GrenadeExplodeIndicator:MulticastTriggerExplodeIndicator");
        VectorDouble => "IndicatorLocation");
    fields!(db,game("Audio/Core/AmbientAudio:MulticastPlayAmbientAudio"); Int32 => "RandomInt");
    fields!(db,game("Audio/VOComponent/BaseVOComponent:TriggerVOLineToAll");
        Double => "Must Be in Range to Start"; Bool => "ToEnemies");
    fields!(db,game("Audio/VOComponent/BaseVOComponent:TriggerVOLineToTeam");
        Double => "InitialDelay","MustBeInRangeToStart","QueueTimeout"; Int32 => "RandomSeed";
        Bool => "ToAllies","ToSelf","WaitsOnAnnouncer");
    fields!(db,game("BaseGameState:OrbPickedUpRPC"); ObjectNetGuid => "Collectable Orb","Orb Gatherer");
    fields!(db,game("Interactable/RespawningDestructible:OnDie"); ObjectNetGuid => "DamageCauser");
    fields!(db,game("Voting/Surrender/SurrenderNoOption"); Int32 => "Votes","VotesNeeded");
    fields!(db,game("Voting/Surrender/SurrenderVote"); Float => "TotalTimeForCurrentState");
}

fn pawn(db: &mut Overlay, path: &str) {
    fields!(db,path;
        ObjectNetGuid => "PlayerState";
        Skip => "RemoteRole","Role";
        Float => "ReplayLastTransformUpdateTimeStamp";
        VectorNetQuantizeNormal => "ReplicatedGravityDirection";
        Byte => "ReplicatedMovementMode";
        Bool => "bCrouchHeld","bIsPlayerCharacter","bReplicateMovement");
}

fn pawns(db: &mut Overlay) {
    for agent in [
        "AggroBot",
        "BountyHunter",
        "Breach",
        "Cable",
        "Cashew",
        "Clay",
        "Deadeye",
        "Grenadier",
        "Guide",
        "Gumshoe",
        "Hunter",
        "Iris",
        "Killjoy",
        "Mage",
        "Nox",
        "Pandemic",
        "Phoenix",
        "Pine",
        "Rift",
        "Sarge",
        "Sequoia",
        "Smonk",
        "Sprinter",
        "Stealth",
        "Terra",
        "Thorne",
        "Vampire",
        "Wraith",
        "Wushu",
    ] {
        let path = character(&format!("{agent}/{agent}_PC"));
        pawn(db, &path);
        match agent {
            "Sequoia" => db.add(&path, "bAllowCorpseMovement", Bool),
            "Smonk" => db.add(&path, "bShouldUseMeshMaterialManager", Bool),
            _ => {}
        }
        db.add(
            &format!("{path}_ClassNetCache"),
            "MulticastNotifyKilledEnemy",
            Skip,
        );
    }
    for path in [
        "AggroBot/S0/Ability_X/Pawn_Aggrobot_RollyPolly",
        "Hunter/S0/Ability_E/Drone/Pawn_Hunter_E_Drone",
        "Smonk/Smonk_PostDeath_PC",
    ] {
        pawn(db, &character(path));
    }
    for path in [
        "Cashew/S0/Ability_E/AIPawn_Cashew_E_SeekingTargetMissile",
        "Clay/S0/Ability_E/Pawn_Clay_E_Boomba",
        "Guide/S0/Ability_Q/Pawn_Guide_Q_PossessableScout",
        "Gumshoe/S0/Ability_E/Pawn_Gumshoe_E_PossessableCamera",
        "Killjoy/S0/Ability_E/Pawn_Killjoy_E_Turret",
        "Killjoy/S0/Ability_Q/Pawn_Killjoy_Q_StealthAlarmbot",
        "Pine/S0/Ability_E/Pawn_Pine_E_RadEater",
        "Rift/S0/Ability_X/WorldTargeting/Rift_TargetingForm_PC",
        "Stealth/S0/Ability_4/Pawn_Stealth_4_Decoy_V2",
    ] {
        db.add(
            &character(path),
            "ReplayLastTransformUpdateTimeStamp",
            Float,
        );
    }
    fields!(db,character("AggroBot/S0/Ability_Q/Pawn_Aggrobot_SeekerNade");
        Float => "ReplayLastTransformUpdateTimeStamp"; VectorNetQuantizeNormal => "ReplicatedGravityDirection";
        PRECISE => "ReplicatedMovement"; Byte => "ReplicatedMovementMode"; Bool => "bReplicateMovement");
    fields!(db,character("_Core/BaseReplayController"); ObjectNetGuid => "PlayerState"; VectorDouble => "SpawnLocation");
    fields!(db,character("_Core/BaseReplayController_ClassNetCache");
        Skip => "ClientGamePhaseBegin","ClientGamePhaseEnded","ReplaysClientReceiveRemoteCharacterUpdatesSingleArrayNoAutonomous");
    fields!(db,character("_Core/Comp_AbilityStatisticsReplicator");
        ObjectNetGuid => "AffectedPlayer_2_BAF988E34EAAE6B7A1D4758455186559";
        VectorDouble => "CastLocation_21_61F4B6BC47A10FE8CD34D29141FC9B88";
        Float => "CastTime_4_5AE288704801A9B74D6D159DFC2BD147","Time_8_6CD58DD7441CBD0407DD1F89FDD05167",
            "Value_5_203891704B7EF064EDB5528BFECC4807","Value_7_E46F38AE4D245059AF7BB09E301C3C65";
        Int32 => "DestroyedCount_36_5936AB33418F8A2AB3A52DBF4492CF7F","Round_22_905E6CC0448D2C6270A94C9690101E49";
        FText => "LocalizedStat_14_C3A26F5E46CDAD94571AE6B0EDEA058B";
        FString => "Player_11_0963330440D68BDF1A8E34B035420342";
        Byte => "RoundPhase_25_84478C0047988409FEEC9E95C15DFB02","Slot_12_22D571914FAFD5F0EBD400B7E2F28B36";
        EnumByte => "Statistic_2_0868666A4F6501815AB301BB615B2B5C");
    fields!(db,character("_Core/Equippable_Unarmed"); Bool => "bInPersistentData");
}

fn projectiles(db: &mut Overlay) {
    for path in [
        "AggroBot/S0/Ability_4/Projectile_Aggrobot_C_ExplodeyPatch",
        "AggroBot/S0/Ability_E/Projectile_Aggrobot_Zamboni_Rocket",
        "AggroBot/S0/Ability_E/Projectile_E_Aggrobot_DiscTurret_PowerWave",
        "AggroBot/S0/Ability_E/Projectile_E_Aggrobot_OrbSpawner",
        "Gumshoe/S0/Ability_Q/Projectile_Gumshoe_Q_CageTrap",
        "Hunter/S0/Ability_4/Projectile_Hunter_4_ExplosiveBolt",
        "Mage/S0/Ability_E/GameObject_Mage_E_WorldSmoke",
        "Mage/S0/Ability_Q/Projectile_Mage_Q_Wall",
        "Pandemic/S0/Ability_E/Projectile_Pandemic_E_SmokeScreen_NoCollision",
        "Smonk/S0/Ability_E/MapTargetSmoke/GameObject_Smonk_NewSmoke",
        "Smonk/S0/Ability_E/MapTargetSmoke/GameObject_Smonk_NewSmoke_PDS",
        "Smonk/S0/Ability_Q/DebuffKnife/DecayLauncher/GameObject_Smonk_Q_DecayExplosion",
        "Smonk/S0/Ability_Q/DebuffKnife/DecayLauncher/Projectile_Smonk_DecayNade",
        "Sprinter/S0/Ability_4/Projectile_Neon_C_Tunnel",
        "Terra/S0/Ability_4/GameObject_Terra_C_TimeSlowGrenade_Explosion",
        "Terra/S0/Ability_4/Projectile_Terra_C_TimeSlowGrenade",
        "Vampire/S0/Ability_4/Projectile_Vampire_4_NearsightAoE",
        "Wraith/S0/Ability_4/Projectile_Wraith_4_Smoke",
        "Wraith/S0/Ability_4/Zone_Wraith_4_Smoke",
        "Wraith/S0/Ability_Q/Projectile_Wraith_Q_NearsightMissile",
        "Wushu/S0/Ability_4/Projectile_Wushu_4_Smoke",
    ] {
        db.add(&character(path), "ReplicatedMovement", MOVEMENT);
    }
    for (path, moving) in [
        (
            "BountyHunter/S0/Ability_E/GameObject_BountyHunter_E_LoSReveal_Source_Reactivate",
            false,
        ),
        ("Hunter/S0/Ability_Q/GameObject_Hunter_Q_SonarBolt", false),
        ("Hunter/S0/Ability_Q/GameObject_Hunter_Q_SonarPing", false),
        (
            "BountyHunter/S0/Ability_E/Projectile_E_BountyHunter_Divebomb",
            true,
        ),
        ("Hunter/S0/Ability_Q/Projectile_Hunter_Q_RevealBolt", true),
    ] {
        let group = character(path);
        for (h, name) in [(11, "Owner"), (13, "Instigator")] {
            db.add(&group, name, ObjectNetGuid);
            db.handle(&group, h, name);
        }
        if moving {
            db.add(&group, "ReplicatedMovement", MOVEMENT);
            db.handle(&group, 10, "ReplicatedMovement");
        }
    }
    fields!(db,character("Clay/S0/Ability_Q/Projectile_Clay_Q_Satchel_Arming");
        HUNDREDTHS => "LocationOffset"; RotationShort => "RotationOffset");
    fields!(db,character("Guide/S0/Ability_E/Projectile_Guide_E_HawkFlash");
        Double => "Banking"; VectorDouble => "PostControlVelocity"; MOVEMENT => "ReplicatedMovement");
    fields!(db,character("Gumshoe/S0/Ability_4/Projectile_Gumshoe_4_CageTrap");
        Bool => "HasStopped"; Skip => "RemoteRole","Role"; MOVEMENT => "ReplicatedMovement");
    fields!(db,character("Phoenix/S0/Ability_Q/Production/Projectile_Phoenix_Q_FlameWall_ThroughWall");
        EnumRemainingBits => "215","216"; MOVEMENT => "ReplicatedMovement");
}

fn abilities(db: &mut Overlay) {
    projectiles(db);
    fields!(db,character("AggroBot/S0/ReclaimOrbs/GameObject_Aggrobot_Reclaim_Orb_Turret");
        VectorDouble => "Position"; Bool => "bHidden");
    fields!(db,character("BountyHunter/S0/Ability_E/Ability_E_BountyHunter_ReconDivebomb"); Bool => "ProjectileHasBeenDestroyed");
    fields!(db,character("BountyHunter/S0/Global/Trails/Path_BountyHunter_Trail"); Int32 => "OptionalID"; ObjectNetGuid => "TrackedActor");
    fields!(db,character("Breach/S0/Ability_E/GameObject_Breach_E_SweetSpotFissure:SetSizeFromCharge"); Double => "ChargePercent");
    fields!(db,character("Components/Comp_AbilityFuelSystem"); Double => "CurrentFuel"; Bool => "IsFuelDraining");
    fields!(db,character("Components/Comp_Ability_CooldownComponent");
        Bool => "CooldownActive"; Double => "CooldownSeconds","DEPRECATED_CooldownSeconds","StartTimeStamp");
    fields!(db,character("Components/Comp_Ability_ReclaimableUsable"); Bool => "bIsUsable");
    fields!(db,character("Components/Comp_Actor_Concussable"); Float => "ConcussEndTime","ConcussStartTime"; Double => "ConcussLevel");
    fields!(db,character("Components/Comp_Projectile_FloatCurveMovement"); Float => "ServerMovementTime");
    fields!(db,character("Grenadier/S0/Ability_E/Gameobject_Grenadier_E_SuppressionPulse:Expand Sphere"); Double => "Time to Expand");
    fields!(db,character("Guide/S0/Ability_E/GameObject_Guide_E_HawkFlash_FlashSource:MultiCastSetMinimapPulse"); Bool => "Pulsate");
    fields!(db,character("Guide/S0/Ability_E/GameObject_Guide_E_HawkFlash_FlashSource:Multicast Set Flash Duration"); Double => "MaxFlashDuration");
    fields!(db,character("Gumshoe/S0/Ability_4/Ability_Gumshoe_4_CageTrap");
        ObjectNetGuid => "AttachComponent","CreatedByCharacter"; Int32 => "CosmeticRandomSeed";
        HUNDREDTHS => "RelativeScale3D"; Skip => "RemoteRole","Role");
    for key in ["4", "E"] {
        fields!(db,character(&format!("Gumshoe/S0/Ability_{key}/Ability_Gumshoe_{key}_TripWire"));
            ObjectNetGuid => "CreatedByCharacter");
        for suffix in ["", "_SecondWire"] {
            let path = character(&format!(
                "Gumshoe/S0/Ability_{key}/GameObject_Gumshoe_{key}_TripWire{suffix}"
            ));
            db.add(&path, "Deployed", Bool);
            if key == "E" {
                fields!(db,path; Skip => "RemoteRole","Role");
            }
        }
    }
    fields!(db,character("Gumshoe/S0/Ability_Q/Ability_Gumshoe_Q_CageTrap");
        ObjectNetGuid => "CreatedByCharacter"; HUNDREDTHS => "RelativeScale3D");
    fields!(db,character("Iris/S0/Ability_4/Ability_Iris_Thumper:SetAnimSwapEffectData"); Bool => "UsingAltAnims");
    fields!(db,character("Killjoy/S0/Ability_E/Ability_Killjoy_E_Turret"); ObjectNetGuid => "Turret");
    fields!(db,character("Mage/S0/Ability_X/GameObject_Mage_X_TidalWave:MulticastStopWave"); Bool => "FinalEndpointReached");
    fields!(db,character("Mage/S0/Ability_X/GameObject_Mage_X_TidalWave_Chunk:MulticastInitialize");
        Double => "Anchor Spacing In","Velocity In"; Float => "ChunkSpacing";
        Int32 => "ChunkIndex","Generation","Num Chunks","Num Crossfade Anchors In"; ObjectNetGuid => "PreviousChunk");
    fields!(db,character("Mage/S0/Ability_X/GameObject_Mage_X_TidalWave_Chunk:MulticastWallStartLinger");
        Bool => "FinalEndpointReached"; Double => "LingerWallStopPosition");
    fields!(db,character("Nox/S0/Ability_E/Ability_Nox_FlashTrap"); ObjectNetGuid => "FlashTrap");
    let screen = character("Pandemic/S0/Ability_E/GameObject_Pandemic_E_SmokeScreenManager");
    fields!(db,screen; Double => "CurrentFuelLevel"; Bool => "WallActivated");
    fields!(db,format!("{screen}:MulticastAddSmokeScreenPoint");
        ObjectNetGuid => "CreatingProjectile"; VectorDouble => "ProjectileLocation","Scale3D","Translation";
        Double => "ValveDistance");
    fields!(db,format!("{screen}_ClassNetCache"); Skip => "MulticastAddSmokeScreenPoint");
    fields!(db,character("Phoenix/S0/Ability_Q/Production/GameObject_Phoenix_Q_FlameWallManager_Production:MulticastAddSmokeScreenPoint");
        VectorDouble => "Scale3D","Translation");
    fields!(db,character("Rift/Global/Comp_Rift_TargetingPawnHandler"); ObjectNetGuid => "SpawnedTargetingForm");
    fields!(db,character("Rift/S0/Ability_X/GameObject_Rift_X_Markers"); Bool => "Is Placed In World","IsOwnerAlive");
    fields!(db,character("States/PossessableActorComponent:SetRotation");
        Bool => "ClearPossessingController"; RotationShort => "InControlRotation";
        ObjectNetGuid => "OriginalPawn","PossessingController");
    fields!(db,character("States/StateComponent_TimedState_WaitForKill:MulticastKill"); ObjectNetGuid => "KilledActor");
    fields!(db,character("Terra/S0/Ability_E/Ability_Terra_E_RewindTime");
        VectorDouble => "RewindEndPointLocation"; Double => "RewindPathSplineLength"; Bool => "bIsRecording","bIsRewinding");
    fields!(db,character("Thorne/S0/Ability_4/Patch_Thorne_4_SlowField_Production:CallPlayerMovingInSlowField"); Bool => "PlayerMovingInSlowField");
    fields!(db,character("Wushu/S0/Ability_X/Comp_Wushu_X_DaggerResource:Multicast Update Daggers"); Int32 => "DaggersRemaining");
}

fn weapons(db: &mut Overlay) {
    for asset in [
        "Guns/HvyMachineGuns/HMG/HeavyMachineGun",
        "Guns/HvyMachineGuns/LMG/LightMachineGun",
        "Guns/Rifles/AK/AssaultRifle_AK",
        "Guns/Rifles/Burst/AssaultRifle_Burst",
        "Guns/Rifles/Carbine/AssaultRifle_ACR",
        "Guns/Shotguns/AutoShotgun/AutomaticShotgun",
        "Guns/Shotguns/PumpShotgun/PumpShotgun",
        "Guns/Sidearms/BasePistol/BasePistol",
        "Guns/Sidearms/Compact/CompactPistol",
        "Guns/Sidearms/Luger/LugerPistol",
        "Guns/Sidearms/Revolver/RevolverPistol",
        "Guns/Sidearms/Slim/SawedOffShotgun",
        "Guns/SniperRifles/Boltsniper/BoltSniper",
        "Guns/SniperRifles/Dmr/DMR",
        "Guns/SniperRifles/Doublesniper/DS_Gun",
        "Guns/SniperRifles/Leversniper/LeverSniperRifle",
        "Guns/SubMachineGuns/MP5/SubMachineGun_MP5",
        "Melee/Ability_Melee_Base",
    ] {
        fields!(db,game(&format!("Equippables/{asset}")); EnumRemainingBits => "215","216";
            ObjectNetGuid => "AttachComponent","CharmDataAsset","CharmLevelDataAsset","ChromaDataAsset",
                "OwningPrimaryDataAsset","PreventPickupCharacter","SkinDataAsset","SkinLevelDataAsset";
            Int32 => "CosmeticRandomSeed"; Raw => "InPersistentData");
    }
    fields!(db,game("Equippables/Bomb/BombEquippable:MulticastPlayBombPickedUpAudio"); ObjectNetGuid => "NewCharacter");
    fields!(db,game("Equippables/Finishers/Rogue/Desturctible/FXC_Rogue_Finisher_Destructible:Set skeletal Collision");
        VectorDouble => "Collision Static Mesh Scale");
    fields!(db,game("Weapons/WeaponPickups/EquippableGroundPickup");
        EnumRemainingBits => "215","216"; ObjectNetGuid => "LastOwner","MyEquippable");
    fields!(db,game("Weapons/WeaponPickups/EquippablePickupProjectile");
        EnumRemainingBits => "215","216"; ObjectNetGuid => "MyEquippable"; MOVEMENT => "ReplicatedMovement");
    for armor in [
        "HeavyArmorItem",
        "LightArmorItem",
        "PlasmaArmor/PlasmaArmorItem",
    ] {
        fields!(db,game(&format!("Gear/{armor}"));
            ObjectNetGuid => "AttachedDamageSection","MyPawn"; EnumByte => "InInventory"; Int32 => "MaximumAmount");
    }
    fields!(db,game("Gear/PlasmaArmor/PlasmaArmorItem");
        Double => "CurrentRegenPool","MaxRegenPool"; Bool => "RegenActive");
    fields!(db,game("Gear/PlasmaArmor/PlasmaArmorItem:ForceRegenPoolUpdate"); Double => "RegenPool");
    fields!(db,game("Gear/BasicArmorAttachedDamageSection"); ObjectNetGuid => "LastKnownDamageOwner");
    fields!(db,game("Gear/BasicArmorAttachedDamageSection_ClassNetCache"); Skip => "MulticastNotifySetLife");
}

fn game_modes(db: &mut Overlay) {
    fields!(db,game("GameModes/Bomb/BombDestination:MulticastActivateBombSiteEffects"); VectorDouble => "BombLocation");
    fields!(db,game("GameModes/Bomb/BombDetonationActor:ReplicateBombHit"); ObjectNetGuid => "HitCharacter");
    fields!(db,game("GameModes/Bomb/BombGameState");
        Float => "AuthGameplayEndTimestamp","AuthGameplayStartTimestamp","DisplayRemainingTime","GamePhaseElapsedTime","StateRemainingTime";
        FOUR_BITS => "BombState","CompletionState"; ObjectNetGuid => "ChosenCeremonyForRound","WinningTeam";
        Int32 => "ElapsedTime","NetServerMaxTickRate","RoundNumber"; FString => "MatchID"; FName => "MatchState";
        EnumByte => "Phase"; Double => "ReplicatedWorldTimeSecondsDouble";
        Raw => "RoundParticipantsInfos","RoundResults","TeamEconomy";
        Bool => "bBotDesiredCharactersReady","bReplicatedHasBegunPlay","bShouldPerformanceInstabilityTrackingBeEnabled");
    fields!(db,game("GameModes/Bomb/BombGameState:SoundTheAlarm"); ObjectNetGuid => "CallingCharacter");
    fields!(db,game("GameModes/Bomb/BombGameState_ClassNetCache");
        Skip => "ClientBuyPhaseEnd","ClientResetRound","ClientRoundStart","Multicast Side Switch Event",
            "MulticastEndRound","MulticastEnterPlayspace","MulticastReceivePlayerResurrectEvent",
            "MulticastReceivePlayerTemporaryDeathEvent_Base","MulticastReceivePlayerTemporaryDeathEvent_Point",
            "MulticastResetForRespawn","MulticastSetPhase");
    fields!(db,game("GameModes/Bomb/BombPlayerState");
        ObjectNetGuid => "AFKDetectionComponent","PlayerInfo","PlayerMatchStatsComponent","PlayerScoreComponent",
            "PossessedCharacter","SpawnedCharacter","SpectatedPlayer";
        Float => "CenterDotOpacity","CenterDotSize","FiringErrorScale","LineLength","LineLengthVertical","LineOffset",
            "LineThickness","MovementErrorScale","Opacity","OutlineOpacity","OutlineThickness";
        Int32 => "CompetitiveTier","NumUltimatePoints","PlayerID","PlayerId","TotalAcquiredUltimatePoints";
        Byte => "G","R"; PING => "Ping"; FString => "ProfileName","Subject"; UniqueNetIdRepl => "UniqueId";
        Bool => "bAllowVertScaling","bDisplayCenterDot","bFadeCrosshairWithFiringError","bFixMinErrorAcrossWeapons",
            "bHasOutline","bShowLines","bShowMinError","bShowMovementError","bShowShootingError",
            "bShowSpectatedPlayerCrosshair","bUltimateActive","bUseAdvancedOptions",
            "bUseCustomCrosshairOnAllPrimary","bUsePrimaryCrosshairForADS");
    fields!(db,game("GameModes/Bomb/Bomb_CombatReportComponent");
        EnumByte => "AssistType","GamePhase","Region";
        Int32 => "CombatReportIndex","Hits","HitsDealt","HitsRecieved","RoundNum","RoundNumber";
        Float => "Damage","DamageDealt","DamageRecieved","GameTime","StateRemainingTime";
        ObjectNetGuid => "DamageIcon","DamageType","DestroyedArmor","HUDConfig","ParticipantCharacterIcon",
            "ParticipantsKillerState","ResurrectorPlayerState";
        Raw => "DealtIteractions","Interactions","ReceivedInteractions","RegionalDamageInteractions","Reports","Rounds";
        VectorDouble => "DeathLocation"; FString => "ParticipantSubject"; FName => "ParticipantTeamName";
        Bool => "bDidKill","bDied","bIsKill","bIsWallPen","bWasKiller");
    fields!(db,game("GameModes/Bomb/TimedBomb");
        EnumRemainingBits => "215","216"; EnumByte => "BombDefuseState","PlantedAtSite";
        Bool => "BombHasBeenDefused","BombInitializeComplete"; Int32 => "CurrentDefuseSection";
        ObjectNetGuid => "CurrentDefuser"; Double => "DefuseProgress","TimeRemainingToExplode");
    fields!(db,game("GameModes/Common/BaseReplayPlayerState");
        Raw => "AllPlayersObfuscatedPlayerInformation","SubjectUniqueId"; EnumByte => "ConnectionStatus";
        ObjectNetGuid => "RemoteRole"; Bool => "bIsAfk","bOnlySpectator");
    fields!(db,game("GameModes/_Development/Swiftplay_EndOfRoundCredits/Swiftplay_EoRCredits_PlayerState");
        ObjectNetGuid => "AssignedTeamState");
    let events = game("GameModes/Components/Comp_BombEvents");
    for (rpc, field) in [
        ("BombCarrierKilledRPC", "OldCarrier"),
        ("BombDefuseStartRPC", "Defuser"),
        ("BombDefusedRPC", "DefusingCharacter"),
        ("BombDroppedRPC", "OldBombHolder"),
        ("BombPickedUpRPC", "NewBombHolder"),
        ("BombPlantStartRPC", "Planter"),
    ] {
        db.add(&format!("{events}:{rpc}"), field, ObjectNetGuid);
    }
    fields!(db,format!("{events}:BombDefuseCheckpointReachedRPC"); Int32 => "CheckpointNumber"; Double => "Progress");
    fields!(db,format!("{events}:BombPlantedRPC"); ObjectNetGuid => "BombPlanter"; VectorDouble => "PlantLocation"; EnumByte => "PlantSite");
}
