use super::*;

pub(super) fn register(db: &mut Overlay) {
    damage(db);
    effects(db);
    states(db);
    fields!(db,"/Script/InputTooling.AimToolingSkeletalTargetComponent"; Bool => "bShouldBeAttached");
    fields!(db,native("AbilityRadiusComponent"); Float => "RuntimeRadius");
    fields!(db,native("AbilityRechargeComponent"); Int32 => "CurrentCharges","MaxCharges");
    fields!(db,native("AbilityRechargeCooldownComponent");
        Int32 => "ChargesInUse"; Float => "CooldownFinishTimestamp","CooldownSeconds",
            "TempChargeCooldownFinishTimestamp","TempChargeCooldownSeconds"; Bool => "bCooldownPaused");
    for name in ["AbilityResourceComponent", "ResourceComponent"] {
        fields!(db,native(name); Int32 => "AuthResourceAmount","PredictedResourceAmount");
    }
    fields!(db,native("AbilityTrackingComponent"); Bool => "bHasTrackedSubobjects");
    fields!(db,native("AbilityTrackingDelegateComponent"); ObjectNetGuid => "AbilityTrackingComponent");
    fields!(db,native("AmmoComponent"); Int32 => "AuthResourceAmount");
    fields!(db,native("AresAbilitySystemComponent"); ObjectNetGuid => "CachedAttributeSet");
    fields!(db,native("AresAbilitySystemComponent_ClassNetCache"); Skip => "ClientActivateAbility");
    fields!(db,native("AresAttributeSet"); Float => "BaseValue","CurrentValue");
    fields!(db,native("AresEquippableDataTracker"); FName => "OriginalBuyerTeam");
    fields!(db,native("AresGameStateBase:MulticastResetForRespawn");
        VectorDouble => "249","Scale3D","Translation"; ObjectNetGuid => "ShooterCharacter");
    fields!(db,native("AresInventory");
        ObjectNetGuid => "Character","CurrentEquippable","ItemSlots","NewCurrentEquippable";
        Int32 => "CorrectionIndex","LastSeenClientCorrectionIndex","RespawnNumber"; Float => "NetTimestamp";
        Bool => "bIsActive");
    fields!(db,native("AresPlayerController:ClientGamePhaseBegin"); EnumByte => "NewPhase");
    fields!(db,native("AresPlayerController:ClientGamePhaseEnded"); EnumByte => "OldPhase");
    fields!(db,native("AresWorldSettings"); Float => "TimeDilation","WorldGravityZ");
    fields!(db,native("AutoEquipTransitionContext"); EnumByte => "AutoEquipSpeed","EquipSource");
    fields!(db,native("BaseTeamState"); Int32 => "AverageLoadoutValue","LoadoutValue"; ObjectNetGuid => "TeamExclusiveTeamInfo");
    fields!(db,native("BasicCombatStatsComponent"); Int32 => "AggregateAssists","AggregateDeaths","AggregateKills");
    fields!(db,native("BlindManagerComponent"); Float => "LongestActiveBlindDuration");
    fields!(db,native("BlueprintResourceVisualizationComponent"); ObjectNetGuid => "Icon");
    fields!(db,native("CalloutRegionTrackingComponent"); ObjectNetGuid => "CurrentRegion");
    fields!(db,native("CharacterPrerequisiteComponent"); ObjectNetGuid => "ComponentReference");
    fields!(db,native("CustomPath:MulticastAddPoint"); VectorDouble => "NewPoint");
    for name in [
        "EquipmentChargeComponent",
        "SignatureAbilityResourceComponent",
    ] {
        fields!(db,native(name); Int32 => "AuthResourceAmount","ChargesBoughtThisRound","CurrentTemporaryCharges",
            "PredictedResourceAmount","TotalChargesAllowedToPurchaseThisRound");
    }
    fields!(db,native("EquipmentChargeComponent"); Int32 => "MaxCharges");
    fields!(db,native("SignatureAbilityResourceComponent"); Int32 => "AuthSignatureChargeAmount");
    fields!(db,native("EquippableStateMachineComponent"); Float => "AuthStartWorldTime"; ObjectNetGuid => "CurrentState","TransitionContext");
    fields!(db,native("FiniteSpeedMovementComponent"); Float => "MaximumRange","ProjectileGravityScale","ServerMovementTime");
    fields!(db,native("ForceModuleManagerComponent:NetMulticastApplyForceModule");
        ObjectNetGuid => "Character","ContextActor","Module"; UInt32 => "HandleNumber"; EnumByte => "ModuleType";
        Float => "NetTimestamp"; Int32 => "RespawnNumber"; VectorDouble => "SourceLocation");
    fields!(db,native("GameFeatureTogglesComponent"); Bool => "bMegapacketApplied");
    fields!(db,native("InPerilHandlerComponent:Multicast_OnInPerilAttributeChanged"); ObjectNetGuid => "AbilitySystem"; Float => "NewValue","OldValue");
    fields!(db,native("InteractableUserComponent"); Int32 => "ChangeId","RespawnNumber"; ObjectNetGuid => "Character","CurrentUsingComponent";
        Float => "CurrentUsingStartTime","NetTimestamp"; EnumByte => "UseFinishType");
    fields!(db,native("ItemSlot"); ObjectNetGuid => "Contents");
    fields!(db,native("MeleeAttackStateComponent:MulticastHitImpact"); Bool => "bWasBackstab");
    fields!(db,native("MoneyManagementComponent"); Int32 => "Money","StartOfRoundMoney","TotalMoneyGranted");
    fields!(db,native("MultiItemSlot"); Raw => "MultiContents");
    fields!(db,native("NetworkedRandomNumberGeneratorComponent"); Int32 => "AuthCurrentRandomSeed");
    fields!(db,native("PlayerScoreComponent"); Int32 => "Score");
    fields!(db,native("PrecalculatedProjectileMovementComponent"); Float => "ServerMovementTime");
    fields!(db,native("ProjectileStickComponent"); ObjectNetGuid => "CurrentlyAttachedActor");
    fields!(db,native("PurchasedItemComponent"); EnumByte => "PurchasableTransactionSource";
        ObjectNetGuid => "Purchaseable","PurchasingPlayerState"; Bool => "bIsCurrentSessionPurchase");
    fields!(db,native("ReadyingStateComponent"); EnumByte => "AuthEquipSpeed"; Bool => "bAlwaysFastEquipNormalSpeed");
    fields!(db,native("SimpleVisualTimelineStealthComp"); Bool => "bCanBeConcealed");
    fields!(db,native("SlotModifierComponent"); ObjectNetGuid => "Inventory");
    fields!(db,native("SpawnActorStateComponent:MulticastConfirmActorSpawned"); ObjectNetGuid => "SpawnedActor"; Bool => "bValidActor");
    fields!(db,native("SplineMovementComponent"); Float => "ServerMovementTime","ServerPosition","SpeedAlongSpline");
    fields!(db,native("StealthComponent"); ObjectNetGuid => "SubscribedToComponent"; Bool => "bReplicates","bStealthIsActive");
    fields!(db,native("SyncedTimerComponent:MulticastSetNetExpireTime"); Float => "NewNetExpireTime");
    fields!(db,native("TeamExclusiveTeamInfo"); ObjectNetGuid => "TeamState");
    fields!(db,native("UsableComponent"); Float => "HighestProgress"; Bool => "bIsActive");
    fields!(db,native("ZoomMultiplierComponent"); Float => "SourceFov","SourceFov1P","TargetFov","TargetFov1P","TotalTransitionTimeDuration";
        Int32 => "SourceZoomLevel","TargetZoomLevel");
}

fn states(db: &mut Overlay) {
    fields!(db,native("OwnerExclusivePlayerInfo");
        EnumRemainingBits => "215","216";
        Raw => "AllPlayersObfuscatedPlayerInformation","LocalizedRewardName","RoundInfos","SubjectUniqueId","TrackedRewards";
        ObjectNetGuid => "AresController","CombatReportComponent";
        EnumByte => "ConnectionStatus","RewardGrantStrategy","Source"; FName => "RewardName";
        Int32 => "EndOfRoundBeforeRewardsMoney","EndOfRoundLoadoutValue","EndOfRoundMoney","InstancesOfReward",
            "NumDeathStreak","RoundNumber","StartOfRoundLoadoutValue","StartOfRoundLoadoutValueCache",
            "StartOfRoundMoney","StartOfRoundMoneyCache"; Bool => "bIsAfk","bLoadoutFinalized");
    fields!(db,native("ShooterCharacter:MulticastItemPickedUp"); Bool => "bCurrentWasDropped");
    let notice = native("ShooterCharacter:MulticastNotifyKilledEnemy");
    for (handle, name, ty) in [
        (0, "KillerCharacter", ObjectNetGuid),
        (1, "KilledCharacter", ObjectNetGuid),
        (2, "MultikillLevel", Int32),
    ] {
        db.add(&notice, name, ty);
        db.handle(&notice, handle, name);
    }
    fields!(db,native("ShooterGameState:MulticastSetPhase"); EnumByte => "NewPhase");
    fields!(db,native("ShooterGameState:MulticastEndRound"); Int32 => "NewRoundNumber");
    fields!(db,native("ShooterGameState:MulticastEnterPlayspace");
        Raw => "NewPlayspace"; ObjectNetGuid => "PlayspaceComponent"; Bool => "bExecuteOnOwner","bLeaveCurrentPlayspaces");
    fields!(db,native("ShooterGameState:MulticastReceivePlayerResurrectEvent");
        Int32 => "KillNumberInRoundForResurrected","KillNumberInRoundForResurrector";
        ObjectNetGuid => "ResurrectedPlayer","ResurrectorPlayer");
    for (kind, response) in [
        ("Base", "DamageResponseData"),
        ("Point", "PointDamageResponseData"),
    ] {
        let path = native(&format!(
            "ShooterGameState:MulticastReceivePlayerTemporaryDeathEvent_{kind}"
        ));
        db.add(&path, response, Raw);
        fields!(db,path; ObjectNetGuid => "DamagerPlayer","DownedPlayer","EquippableUsed"; Bool => "bRecoversInstantly");
    }
}

fn damage(db: &mut Overlay) {
    for name in [
        "AttachedDamageSectionComponent",
        "ChildDamageSectionComponent",
        "ChildRegionDamageSectionComponent",
    ] {
        fields!(db,native(name); Bool => "bAlive");
    }
    for name in [
        "AttachedDamageSectionComponent_ClassNetCache",
        "ChildDamageSectionComponent_ClassNetCache",
    ] {
        fields!(db,native(name); Skip => "MulticastNotifySetLife");
    }
    fields!(db,native("ChildDamageSectionComponent"); Float => "Life","MaximumLife");
    fields!(db,native("AttachedDamageSectionComponent:MulticastSetNewDamageOwner"); ObjectNetGuid => "NewDamageOwner");
    fields!(db,native("DamageSectionComponent:MulticastNotifySetLife"); Float => "NewLife"; Bool => "bNewAlive");
    fields!(db,native("DamageableComponent:MulticastNotifyHeal"); Float => "HealTaken");
    fields!(db,native("DamageableComponent:MulticastNotifyOverhealDecay"); Float => "DecayApplied");
    fields!(db,native("DamageableComponent_ClassNetCache"); Skip => "MulticastNotifyDamage_Base","MulticastNotifyDamage_Point");
    for kind in ["Base", "Point"] {
        let group = native(&format!("DamageableComponent:MulticastNotifyDamage_{kind}"));
        for (h, name, ty) in [
            (0, "DamageTaken", Float),
            (1, "DamageDealt", Float),
            (2, "bDamageKilledTarget", Bool),
            (3, "bAliveAfterDamage", Bool),
            (4, "EventInstigator", ObjectNetGuid),
            (5, "DamageCauser", ObjectNetGuid),
            (6, "DamageOrigin", HUNDREDTHS),
            (7, "EquippableUsed", ObjectNetGuid),
            (8, "DamageType", ObjectNetGuid),
            (9, "LifeChangeEvents", Raw),
            (10, "ChangedComponent", ObjectNetGuid),
            (11, "LifeResult", Raw),
            (12, "DeltaLife", Float),
            (13, "bAliveAfterChange", Bool),
            (15, "EventInstigatorPawn", ObjectNetGuid),
            (16, "DamagerPlayerState", ObjectNetGuid),
            (17, "KillCreditPlayerState", ObjectNetGuid),
            (18, "RegionalDamage", EnumByte),
            (19, "Character", ObjectNetGuid),
            (20, "NetTimestamp", Float),
            (21, "RespawnNumber", Int32),
            (22, "LifeChangeEventIndex", Int32),
            (23, "VictimRespawnNumber", Int32),
            (24, "bEquippableUsedZoomed", Bool),
            (25, "bEquippableUsedInFocusMode", Bool),
        ] {
            db.add(&group, name, ty);
            db.handle(&group, h, name);
        }
        for (h, name, ty) in [
            (40, "KillsForKiller", Int32),
            (41, "KillsForVictim", Int32),
            (42, "DeathAnimMontage", ObjectNetGuid),
            (43, "DeathMontageEffectOverride", ObjectNetGuid),
            (44, "DeathMontageEffectOverrideContext", ObjectNetGuid),
            (45, "bDeathMontageEffectOverrideIsQueued", Bool),
        ] {
            db.add(&group, name, ty);
            if kind == "Point" {
                db.handle(&group, h, name);
            }
        }
        if kind == "Point" {
            for (h, name, ty) in [
                (26, "DamagedComponent", ObjectNetGuid),
                (27, "DamagedBone", FName),
                (28, "bIsWallPenetration", Bool),
                (29, "FalloffMultiplier", Float),
                (30, "DamageDirection", VectorNetQuantizeNormal),
                (31, "DamageImpactLocation", WHOLE),
                (32, "DamageImpactNormal", VectorNetQuantizeNormal),
                (33, "DamageImpactBoneRelativeLocation", WHOLE),
                (34, "AssistsList", Raw),
                (35, "AssistType", Raw),
                (36, "Assister", ObjectNetGuid),
                (37, "AssistingEquippableClass", ObjectNetGuid),
                (38, "AssistTag", Raw),
            ] {
                db.add(&group, name, ty);
                db.handle(&group, h, name);
            }
        }
    }
}

fn effects(db: &mut Overlay) {
    for mode in ["Continuous", "OneShot"] {
        fields!(db,native(&format!("AresEquippable:MulticastPlay{mode}EffectFromClient"));
            VectorDouble => "249","Scale3D","Translation"; ObjectNetGuid => "EffectManagerComponent");
        fields!(db,native(&format!("EffectManagerComponent:MulticastPlay{mode}Effect"));
            VectorDouble => "249","Scale3D","Translation"; EnumByte => "AllianceFilter"; FName => "AttachSocket";
            ObjectNetGuid => "ClientControllerThatTriggered","EffectContainer","WaitOnReplicationActor";
            Raw => "FloatValues","ObjectValues"; Float => "StartMovementTime");
    }
    fields!(db,native("EffectManagerComponent"); EnumByte => "AllianceFilter"; ObjectNetGuid => "EffectType","WaitOnReplicationActor";
        Raw => "ServerActiveEffects"; FName => "Socket"; Float => "StartTimeStamp");
    for group in [
        "EffectManagerComponent",
        "EffectManagerComponent:MulticastPlayContinuousEffect",
        "EffectManagerComponent:MulticastUpdateContinuousEffect",
    ] {
        fields!(db,native(group); Int64 => "EffectID"; FName => "SourceID"; Bool => "bLocalEffect","bTransient");
    }
    fields!(db,native("EffectManagerComponent:MulticastUpdateContinuousEffect"); Raw => "FloatValues"; ObjectNetGuid => "WaitOnReplicationActor");
    fields!(db,native("EffectManagerComponent:MulticastStopContinuousEffect"); Float => "StopMovementTime");
    for group in [
        "EffectManagerComponent:ReplayRecordContinuousEffect",
        "EffectManagerComponent:ReplayRecordOneShotEffect",
        "LocationalEffectManagerComponent:ClientPlayOneShotEffectAtLocation",
        "ReplayEffectComponent:ReplayPlayOneShotEffectAtLocation",
    ] {
        fields!(db,native(group); VectorDouble => "248"; RotationShort => "249");
    }
    fields!(db,native("EffectManagerComponent_ClassNetCache"); Skip => "MulticastPlayContinuousEffect","MulticastPlayOneShotEffect",
        "MulticastStopContinuousEffect","MulticastUpdateContinuousEffect");
    fields!(db,native("ReplayEffectComponent_ClassNetCache"); Skip => "ReplayPlayContinuousEffectAtLocation",
        "ReplayPlayOneShotEffectAtLocation","ReplayStopContinuousEffectAtLocation");
    let path = native("ReplayEffectComponent:ReplayPlayContinuousEffectAtLocation");
    db.add(&path, "249", RotationShort);
    for (h, name, ty) in [
        (1, "EffectID", Int64),
        (2, "SourceID", FName),
        (3, "bLocalEffect", Bool),
        (4, "bTransient", Bool),
        (5, "WaitOnReplicationActor", ObjectNetGuid),
        (6, "FloatValues", Raw),
        (10, "VectorValues", Raw),
        (14, "ObjectValues", Raw),
        (26, "Location", VectorDouble),
        (27, "Rotation", RotationShort),
        (28, "AllianceFilter", EnumByte),
        (29, "StartMovementTime", Float),
    ] {
        db.add(&path, name, ty);
        db.handle(&path, h, name);
    }
}
