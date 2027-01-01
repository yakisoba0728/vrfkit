#![forbid(unsafe_code)]

//! Bind each retained name to the live physical property or RPC parameter.
//! Inherited layouts are local to this pass, including their slot bounds.

use super::{EFFECTS, GAME, PLAYER, REPORT, arrays, text};
use crate::{
    Catalog, Scope,
    replicated::value::{self, Kind},
    wire::{checks::component, reflection},
};
use vrf_data::reflection::{Bindings, Layout, LiveBinding, Resize};
use vrf_records::{FieldRecord, FieldValue, PacketSchema};

const SWIFT: &str = "/Game/GameModes/_Development/Swiftplay_EndOfRoundCredits/Swiftplay_EoRCredits_PlayerState.Swiftplay_EoRCredits_PlayerState_C";
const BOMB: &str = "/Game/GameModes/Bomb/BombPlayerState.BombPlayerState_C";
const CACHE: &str = "/Game/GameModes/Skirmish/SkirmishGameState.SkirmishGameState_C_ClassNetCache";
const DRAW: &str = "/Game/Voting/DrawVote/Vote_Draw_Round3.Vote_Draw_Round3_C";
const ARRAY: Layout = Layout::Array(Resize::RequireEdits);

pub(super) fn read(
    catalog: Catalog,
    schema: PacketSchema<'_>,
    row: &FieldRecord,
    before: &mut [FieldRecord],
    free: &mut usize,
) -> Option<FieldValue> {
    let crc = row.compatible_checksum?;
    let field = schema.declaration(row)?;
    let live = reflection::live(schema, row, field, crc)?;
    if live.actor & 1 != 0
        || live.object.is_some_and(|id| id & 1 != 0)
        || live.parameter.is_some() && catalog.scope != Scope::Main
    {
        return None;
    }
    let layout = match row.group_path.as_ref() {
        REPORT
            if live.owns(true)
                && schema.guid(live.object?).is_none()
                && live.slots == 114
                && row.handle == 2
                && crc == 3363157907
                && live.row_name == "Rounds" =>
        {
            ARRAY
        }
        GAME if live.owns(false) && live.slots == 130 => game(live, catalog.scope)?,
        CACHE
            if live.owns(false)
                && live.slots == 33
                && row.handle == 11
                && live.receiver.crc() == 838897005
                && live.row_name == "MulticastEndRound.TeamsOnMatchPoint"
                && field.group_path == "/Script/ShooterGame.ShooterGameState:MulticastEndRound"
                && field.handle == 2
                && crc == 3749552011
                && schema.slot_count(field.group_path) == Some(6) =>
        {
            ARRAY
        }
        PLAYER | SWIFT | BOMB if live.owns(false) && live.slots == 215 => player(live)?,
        DRAW if live.owns(false)
            && live.slots == 25
            && row.handle == 15
            && live.row_name == "CurrentState"
            && crc == 299573704 =>
        {
            Layout::Scalar(Kind::Code(3))
        }
        path if weekly(path) && live.owns(false) && live.slots == 19 => {
            match (row.handle, live.row_name, crc) {
                (15, "Status", 2280432031)
                    if schema.field(path, 16) == Some(("Counter", 3423010364)) =>
                {
                    Layout::Scalar(Kind::Code(8))
                }
                (16, "Counter", 3423010364) => Layout::Scalar(Kind::U32),
                _ => return None,
            }
        }
        "/Game/Characters/Terra/S0/Ability_E/Ability_Terra_E_RewindTime.Ability_Terra_E_RewindTime_C"
            if live.owns(false)
                && live.slots == 69
                && row.handle == 67
                && crc == 3746648612
                && live.row_name == "OptionalTeleporterRoom" =>
        {
            Layout::Scalar(Kind::NetGuid)
        }
        "/Script/ShooterGame.MeleeAttackStateComponent_ClassNetCache"
            if live.slots == 2
                && row.handle == 1
                && live.receiver.crc() == 1443370584
                && live.row_name == "MulticastHitImpact.HitResult"
                && field.group_path
                    == "/Script/ShooterGame.MeleeAttackStateComponent:MulticastHitImpact"
                && schema.slot_count(field.group_path) == Some(3)
                && field.handle == 0
                && crc == 39301996 =>
        {
            return super::melee::read(schema, row);
        }
        "/Script/ShooterGame.MapTargetingStateComponent_ClassNetCache"
            if live.slots == 12
                && row.handle == 2
                && live.receiver.crc() == 1804959646
                && live.row_name == "MulticastInvalidMapClick.WorldLocation"
                && field.group_path
                    == "/Script/ShooterGame.MapTargetingStateComponent:MulticastInvalidMapClick"
                && schema.slot_count(field.group_path) == Some(2)
                && field.handle == 0
                && crc == 1895380861
                && component(schema, row)? == "MapTargetingState" =>
        {
            Layout::Scalar(Kind::Vector)
        }
        "/Game/Audio/VOComponent/CharacterVOComponents/AamirE02VOComponent.AamirE02VOComponent_C_ClassNetCache"
            if live.slots == 3
                && row.handle == 2
                && live.receiver.crc() == 2373596187
                && live.row_name == "TriggerVOLineToTeam.WaitOnCharacter"
                && field.group_path
                    == "/Game/Audio/VOComponent/BaseVOComponent.BaseVOComponent_C:TriggerVOLineToTeam"
                && schema.slot_count(field.group_path) == Some(21)
                && field.handle == 15
                && crc == 1088825813
                && component(schema, row)? == "AamirE02VOComponent" =>
        {
            Layout::Scalar(Kind::NetGuid)
        }
        "/Game/Characters/Cable/S0/Ability_X/GameObject_FishingHook_CageSphere.GameObject_FishingHook_CageSphere_C_ClassNetCache"
            if live.owns(false)
                && live.slots == 3
                && row.handle == 0
                && live.receiver.crc() == 215980662
                && live.row_name == "Multicast Caged Player Died.IsTemporaryDeath"
                && field.group_path
                    == "/Game/Characters/Cable/S0/Ability_X/GameObject_FishingHook_CageSphere.GameObject_FishingHook_CageSphere_C:Multicast Caged Player Died"
                && schema.slot_count(field.group_path) == Some(2)
                && field.handle == 0
                && crc == 281264737 =>
        {
            Layout::Scalar(Kind::Flag)
        }
        _ => measured(schema, row, live)?,
    };
    match layout {
        Layout::Array(_) => arrays::read(
            catalog,
            schema.group(field.group_path)?,
            field.handle,
            row,
            before,
            free,
        ),
        Layout::Scalar(kind) => {
            if row.bit_count > 1024 {
                return None;
            }
            let value = value::decode(row.raw_bits.as_deref()?, row.bit_count, kind).ok()?;
            text::scalar(&value)
        }
        _ => None,
    }
}

fn weekly(path: &str) -> bool {
    let Some((package, class)) = path
        .strip_prefix("/Game/Missions/Contracts/Season26-6_Weeklies/Week12/")
        .and_then(|s| s.split_once('.'))
    else {
        return false;
    };
    class.strip_suffix("_C") == Some(package)
        && matches!(
            package,
            "Season26-6_Week12_KillEnemies_Mission"
                | "Season26-6_Week12_DealDamage_Mission"
                | "Season26-6_Week12_UseAbilities_Mission"
        )
}

fn game(live: LiveBinding<'_>, scope: Scope) -> Option<Layout> {
    let key = live.receiver;
    Some(Layout::Scalar(
        match (key.handle(), key.name(), key.crc()) {
            (14, "GameModeClass", 3576505449)
            | (15, "SpectatorClass", 4260609379)
            | (79, "GameStateHUDConfig", 1566030155)
            | (109, "ModifierManager", 2504012730) => Kind::NetGuid,
            (65, "bIsStoreEnabled", 2088896265)
            | (68, "bIsInfiniteReserveEnabled", 4288421792)
            | (69, "bIsInfiniteMoneyEnabled", 3556173634)
            | (128, "MatchPoint", 234538167) => Kind::Flag,
            (124, "ActiveSlowTimeEffects", 1807371052) if scope == Scope::Main => Kind::Flag,
            (51, "WinningTeamPoints", 4138790570) if scope == Scope::Main => Kind::I32,
            (97, "RoundNumber", 3835531187) if scope == Scope::Checkpoint => Kind::I32,
            (98, "Type", 2716306929) if scope == Scope::Checkpoint => Kind::Code(3),
            (16, "PlayerArray", 301884067)
            | (23, "InactivePlayerArray", 1932044746)
            | (53, "TeamStates", 929598027)
            | (81, "RoundResults", 1690573007)
            | (112, "RoundParticipantsInfos", 200612341) => return Some(ARRAY),
            (99, "TeamsOnMatchPoint", 2574452279) if scope == Scope::Checkpoint => {
                return Some(ARRAY);
            }
            (118, "SlowTimeRequests", 3189510968) if scope == Scope::Main => return Some(ARRAY),
            _ => return None,
        },
    ))
}

// Color bytes and the four unsigned asset words use overlapping names.
fn player(live: LiveBinding<'_>) -> Option<Layout> {
    let key = live.receiver;
    Some(Layout::Scalar(
        match (key.group(), key.handle(), key.name(), key.crc()) {
            (PLAYER, 207, "A", 988169428)
            | (PLAYER, 208, "B", 943211507)
            | (PLAYER, 209, "C", 965590766)
            | (PLAYER, 210, "D", 1032080829) => Kind::U32,
            (PLAYER, 39, "B", 379198054)
            | (PLAYER, 43, "B", 1791482677)
            | (PLAYER, 86, "B", 3409458939)
            | (PLAYER, 90, "B", 2893950696)
            | (PLAYER, 180, "B", 1496132153)
            | (PLAYER, 184, "B", 1616558706)
            | (SWIFT, 46, "A", 237478091)
            | (BOMB, 187, "A", 79348108) => Kind::Code(8),
            (PLAYER | SWIFT, 47, "bUseCustomColor", 2364951296)
            | (PLAYER | SWIFT, 94, "bUseCustomColor", 2950820964)
            | (PLAYER | SWIFT, 191, "bUseCustomCenterDotColor", 475224881)
            | (PLAYER | SWIFT, 60, "bHideCrosshair", 1445466749) => Kind::Flag,
            _ => return None,
        },
    ))
}

fn measured(schema: PacketSchema<'_>, row: &FieldRecord, live: LiveBinding<'_>) -> Option<Layout> {
    let key = live.field();
    let path = live.receiver.group();
    // No other inherited missions or votes are enabled by the new pass.
    match live.row_name {
        "Status" | "Counter"
            if !matches!(
                path,
                "/Game/Missions/BTE/BTEMilestone2Mission1.BTEMilestone2Mission1_C"
                    | "/Game/Missions/BTE/BTEMilestone2Mission2.BTEMilestone2Mission2_C"
                    | "/Game/Missions/BTE/BTEMilestone2Mission3.BTEMilestone2Mission3_C"
                    | "/Game/Missions/Common/Objectives/InGame/PurchaseWeaponObjective.PurchaseWeaponObjective_C"
            ) =>
        {
            return None;
        }
        "Requester" if path != DRAW => return None,
        "CurrentState" if path != "/Game/Voting/Remake/RemakeVoteNew.RemakeVoteNew_C" => {
            return None;
        }
        _ => {}
    }
    let table = match key.crc() {
        755671117 | 3301618856 | 2906939783 | 1932044746 | 274764589 | 2834432806 | 1988749543
        | 2086708991 | 1586954979 | 3810534704 | 641767524 | 1307891182 | 3082188509
        | 1006746728 => Bindings::Arrays,
        _ if matches!(
            live.row_name,
            "Counter"
                | "Status"
                | "CurrentState"
                | "Requester"
                | "Seed"
                | "InitialSeed"
                | "Random Mat Set"
                | "Lookat Random Player Index"
                | "AttachSocket"
                | "CooldownTimer"
                | "CooldownPausedDuringPreRound"
                | "bIsPenalizedForBeingAway"
                | "Started Defusing"
                | "OwnerDiedOrSupressedBeforeFirstArm"
                | "Cocoon "
                | "Game Object Spline"
                | "TriggerVOLineToTeam.WaitOnCharacter"
                | "HideSatchelStuckToLocalPawn.108"
                | "MulticastApplyLastSeenMinimapSnapshot.SnapshotFacing"
                | "MulticastApplyLastSeenMinimapSnapshot.SnapshotLocation"
                | "MulticastClearClickedLocations.bShouldPlayFXC"
                | "SetBracelet3PParticlesVisible.Visible"
                | "MulticastUpdateWallCollisionWhenMoving.BasePlayerCharacter"
                | "MulticastUpdateWallCollisionWhenMoving.bShouldIgnore"
                | "ClientNotifyValueChanged.CallingPlayer"
                | "ClientNotifyValueChanged.NewValue"
                | "Anim Effect Length"
                | "AnimToPlay"
                | "Animation SkelMesh"
                | "Animation SkelMesh Material"
                | "Animation_Audio"
                | "Collision Skel Mesh"
                | "Collision Static Mesh"
                | "Effect Invulnerable Time"
                | "Owner Actor Name"
                | "Socket Name"
                | "Victim"
                | "bSavedLooping"
                | "bSavedPlaying"
        ) || live.row_name.starts_with("Set skeletal Collision.") =>
        {
            Bindings::Properties
        }
        _ => return None,
    };
    let mut candidates = table
        .by_receiver(key.crc(), live.receiver.group())
        .copied()
        .filter_map(|mut b| {
            // One trailing cache slot was removed. Keep the full function
            // checksum and inherited parameter group checks in both layouts.
            if matches!(
                (key.crc(), b.slots, live.slots),
                (4100644276 | 1209804392, 18, 17) | (343773536, 19, 18)
            ) {
                b.slots = live.slots;
            }
            b.matches_live(live).then_some(b)
        });
    let binding = candidates.next()?;
    if candidates.any(|b| b.layout != binding.layout)
        || binding
            .counter()
            .is_some_and(|k| schema.field(k.group(), k.handle()) != Some((k.name(), k.crc())))
    {
        return None;
    }
    if !binding.component {
        return Some(binding.layout);
    }
    let owner = match path {
        EFFECTS => "EffectManager",
        "/Script/ShooterGame.RoundRestoreManagerComponent" => "RoundRestoreManager",
        "/Script/ShooterGame.ShooterCharacterVisionComponent" => "VisionComponent",
        "/Script/ShooterGame.MapTargetingStateComponent_ClassNetCache" => "MapTargetingState",
        "/Script/ShooterGame.LifeStateEventsComponent_ClassNetCache" => "LifeStateEventsComponent",
        "/Script/ShooterGame.RoundBasedAFKDetectionComponent" => {
            return schema
                .guid(live.object?)
                .is_none()
                .then_some(binding.layout);
        }
        _ if path.starts_with("/Game/Equippables/Melee/") => {
            return schema
                .guid(live.object?)
                .is_none()
                .then_some(binding.layout);
        }
        _ => path
            .strip_suffix("_ClassNetCache")
            .unwrap_or(path)
            .rsplit_once('.')?
            .1
            .strip_suffix("_C")?,
    };
    (component(schema, row)? == owner).then_some(binding.layout)
}
