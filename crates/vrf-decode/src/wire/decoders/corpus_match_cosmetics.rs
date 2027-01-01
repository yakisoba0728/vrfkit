#![forbid(unsafe_code)]

//! Table-only companions for match settings, votes and cosmetic properties.
//! Resolve the physical receiver and declaration in this packet's namespace.
//! Codes and object references stay numeric. No target identity is implied.

mod arrays;
mod calls;

use crate::wire::{
    capture::BOMB as GAME_CACHE,
    checks::component,
    enums,
    reflection::{Decoder, Value},
};
use crate::{Catalog, Scope, is_zero_padded};
use vrf_records::{FieldRecord, FieldValue, PacketSchema, Registry};

const GAME: &str = "/Game/GameModes/Bomb/BombGameState.BombGameState_C";
const PLAYER: &str = "/Game/GameModes/Bomb/BombPlayerState.BombPlayerState_C";
const SWIFT: &str = "/Game/GameModes/_Development/Swiftplay_EndOfRoundCredits/Swiftplay_EoRCredits_PlayerState.Swiftplay_EoRCredits_PlayerState_C";
const DRAW1: &str = "/Game/Voting/DrawVote/Vote_Draw_Round1.Vote_Draw_Round1_C";
const DRAW2: &str = "/Game/Voting/DrawVote/Vote_Draw_Round2.Vote_Draw_Round2_C";
const DRAW3: &str = "/Game/Voting/DrawVote/Vote_Draw_Round3.Vote_Draw_Round3_C";
const TIMEOUT: &str = "/Game/Voting/TimeoutVote.TimeoutVote_C";
const DOWNED: &str = "/Script/ShooterGame.DownedComponent";
const REQUEST: &str = "/Script/ShooterGame.GunRequestComponent";
const OBSERVER: &str = "/Script/ShooterGame.ObserverViewOptionsComponent";
const RESTORE: &str = "/Script/ShooterGame.RoundRestoreManagerComponent";
const OVERTIME: &str = "/Game/GameModes/Components/Comp_GameMode_Overtime_WinByTwo_Capped.Comp_GameMode_Overtime_WinByTwo_Capped_C";
const CAMERAS: &str =
    "/Game/GameModes/Bomb/BombCinematicsManagerComponent.BombCinematicsManagerComponent_C";
const WINTER: &str =
    "/Game/Equippables/Melee/Winter/Levels/Melee_Winter_Lv1_Skin.Melee_Winter_Lv1_Skin_C";
const MODEL: &str = "/Game/Equippables/Melee/ModelMaker/Levels/Melee_ModelMaker_Lv2_Skin.Melee_ModelMaker_Lv2_Skin_C";
const WATER: &str = "/Game/Equippables/Finishers/WaterBlaster/Functions/FXC_WaterBlaster_Finisher_Destructible.FXC_WaterBlaster_Finisher_Destructible_C";
const GACHA: &str = "/Game/Equippables/Finishers/Gachapon/Functions/FXC_Gachapon_Finisher_Destructible.FXC_Gachapon_Finisher_Destructible_C";
const REPLAY: &str =
    "/Game/Characters/_Core/BaseReplayController.BaseReplayController_C_ClassNetCache";

enum Target {
    Code,
    Scalar,
    Array,
    Omitted,
    Class,
    Modifier,
}

fn eligible(row: &FieldRecord) -> bool {
    row.value.is_none()
        && row.actor_net_guid != 0
        && row.actor_net_guid & 1 == 0
        && row.bit_count != 0
        && row
            .raw_bits
            .as_deref()
            .is_some_and(|b| is_zero_padded(b, row.bit_count))
}

// This list limits the catalog to the intended physical keys. In particular,
// the player-state group also has an unrelated 32-bit field named "A".
fn target(row: &FieldRecord) -> Option<Target> {
    if !eligible(row) {
        return None;
    }
    Some(
        match (row.group_path.as_ref(), row.field_name.as_deref()?) {
            (DOWNED, "DownedTimerState")
            | (DRAW1 | DRAW2 | DRAW3 | TIMEOUT, "CurrentState")
            | (REQUEST, "RequestState")
            | (GAME, "MatchTimeoutState") => Target::Code,
            (PLAYER, "A") if row.bit_count == 8 => Target::Scalar,
            (PLAYER | SWIFT, "bHideCrosshair")
            | (PLAYER, "bShouldInitCoach")
            | (REQUEST, "RequestedGun")
            | (TIMEOUT, "VotePeriodSeconds")
            | (OVERTIME, "bHasOvertimePriorityBeenGranted")
            | (
                OBSERVER,
                "bFriendlyOutlinesEnabled" | "bEnemyOutlinesEnabled" | "bSightLinesEnabled",
            )
            | (
                GAME,
                "MatchTimeoutExpireTimeStamp"
                | "MatchTimeoutCallingPlayer"
                | "PhaseAllowedGameInput"
                | "bIsMatchTimerPaused"
                | "bIsInfiniteAbilitiesEnabled"
                | "bIsIgnoreShoppingRestrictionsEnabled"
                | "bIsInfiniteAmmoEnabled"
                | "bIsInfiniteMoneyEnabled"
                | "bIsInfiniteReserveEnabled"
                | "bShowMegamapPingsInWorld",
            )
            | (WINTER, "InitialSeed" | "Seed")
            | (MODEL, "Random Mat Set")
            | (WATER, "Animation SkelMesh Material" | "Animation_Audio")
            | (
                GACHA,
                "Shoot Cout Down"
                | "Hidden in Game"
                | "Timer Control Enabled"
                | "Chroma Level"
                | "HISM Assets Index",
            ) => Target::Scalar,
            (RESTORE, "SavedSnapshotIDs")
            | (GAME, "LoadedClasses")
            | (CAMERAS, "CinematicCameras" | "AuthActiveCinematicCameraLayers")
            | (WATER | GACHA, "End Ground VFX Particle Info")
            | (
                GACHA,
                "Get Damage VFX Particle Info"
                | "Anim SkelMesh MI Override Index_Array"
                | "Animation SkelMesh Material_Array",
            ) => Target::Array,
            (REPLAY, "ClientOnWinningTeam") => Target::Omitted,
            (
                GAME_CACHE,
                "NetMulticastLoadClass.PackageName" | "NetMulticastReleaseClass.PackageName",
            ) => Target::Class,
            (_, "ClientNotifyValueChanged._h0") => Target::Modifier,
            _ => return None,
        },
    )
}

fn owner(schema: PacketSchema<'_>, row: &FieldRecord) -> bool {
    let expected = match row.group_path.as_ref() {
        DOWNED => "Downed",
        REQUEST => "GunRequestComponent",
        OBSERVER => "ObserverViewOptions",
        RESTORE => "RoundRestoreManager",
        CAMERAS => "BombCinematicsManagerComponent",
        // These are dynamic subobjects with no package-map name.
        WINTER | MODEL | OVERTIME => {
            return row.object_net_guid.is_some_and(|id| {
                id != 0 && id != row.actor_net_guid && id & 1 == 0 && schema.guid(id).is_none()
            });
        }
        _ => return row.object_net_guid.is_none(),
    };
    component(schema, row) == Some(expected)
}

/// Add companions once the table packet is complete. Check the shared
/// budget after earlier readers, and commit multi-row calls as a unit.
pub fn project(catalog: Catalog, registry: &Registry, fields: &mut [FieldRecord]) {
    let schema = registry.packet_schema();
    let decoder = Decoder::from(catalog.build);
    let mut budget = None;
    for i in 0..fields.len() {
        let Some(kind) = target(&fields[i]) else {
            continue;
        };
        let remaining = budget.get_or_insert_with(|| crate::wire::remaining_field_bytes(fields));
        let tail = &mut fields[i..];
        let row = &tail[0];
        let value = match kind {
            Target::Modifier => {
                calls::modifier(catalog, registry, tail, remaining);
                continue;
            }
            _ if !owner(schema, row) => continue,
            Target::Code => code(catalog, schema, row),
            Target::Scalar => scalar(catalog, schema, row),
            Target::Array => decoder
                .array(schema, row, catalog.scope)
                .and_then(Result::ok)
                .and_then(|a| arrays::render(catalog, schema, &a, *remaining)),
            Target::Omitted => calls::omitted(catalog, schema, row),
            Target::Class => {
                calls::class(catalog, schema, tail, remaining);
                continue;
            }
        };
        if let Some(v) = value {
            install(tail, [v], remaining);
        }
    }
}

fn install<const N: usize>(rows: &mut [FieldRecord], values: [FieldValue; N], free: &mut usize) {
    let Some(rows) = rows.first_chunk_mut::<N>() else {
        return;
    };
    if rows.iter().any(|row| !row.value.is_none()) {
        return;
    }
    let Some(left) = values
        .iter()
        .try_fold(*free, |n, v| n.checked_sub(v.as_str().map_or(0, str::len)))
    else {
        return;
    };
    for (row, value) in rows.iter_mut().zip(values) {
        row.value = value;
    }
    *free = left;
}

fn scalar(catalog: Catalog, schema: PacketSchema<'_>, row: &FieldRecord) -> Option<FieldValue> {
    let update = Decoder::from(catalog.build)
        .scalar(schema, row, catalog.scope)?
        .ok()?;
    Some(match update.value {
        Value::Flag(v) => FieldValue::Bool(v),
        Value::I32(n) => FieldValue::I64(n.into()),
        Value::NetGuid(id) => FieldValue::I64(id.into()),
        Value::F32(n) => FieldValue::F64(n.into()),
        Value::Code(n) if update.binding.name == "A" => FieldValue::I64(n.into()),
        _ => return None,
    })
}

fn code(catalog: Catalog, schema: PacketSchema<'_>, row: &FieldRecord) -> Option<FieldValue> {
    // The enum reader proves the slot and signature. Also check the
    // enclosing layout and stream, which are independent of the width.
    let slots = match (row.group_path.as_ref(), catalog.build.version()) {
        (DOWNED, "13.02" | "13.04" | "13.05" | "13.06" | "13.10" | "13.11") => 5,
        (REQUEST, "11.08" | "13.04" | "13.05" | "13.11") if catalog.scope == Scope::Checkpoint => 5,
        (DRAW1 | DRAW2 | DRAW3, "12.04" | "13.01" | "13.05")
        | (DRAW1 | DRAW2, "13.02" | "13.11")
        | (DRAW1, "13.04")
        | (TIMEOUT, "13.02" | "13.04" | "13.05") => 25,
        (DRAW3, "13.02") if catalog.scope == Scope::Main => 25,
        (GAME, "13.02") => 149,
        (GAME, "13.04") => 150,
        (GAME, "13.05") => 154,
        _ => return None,
    };
    if schema.slot_count(&row.group_path)? != slots {
        return None;
    }
    let enums::Update::Direct(code) = enums::Decoder::from(catalog.build)
        .decode(schema, row, catalog.scope)?
        .ok()?
    else {
        return None;
    };
    (code.signature.verifies(row.field_name.as_deref()?) && code.observed())
        .then_some(FieldValue::I64(code.value.into()))
}
